// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod books;
mod corrections;
mod discord;
mod journal_views;
mod library;
mod manual;
mod reader_launch;
mod reader_protocol;
mod settings;
mod today;
mod tracker;
mod updates;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use library::{Library, COVER_SCHEME};
use reader_protocol::{ReaderSession, ReaderSessions, SCHEME};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tracker::Tracker;

/// Where the shared renderer build lives: bundled beside the app, or the repository's build in development.
fn reader_shell(app: &AppHandle) -> PathBuf {
    if let Ok(resources) = app.path().resource_dir() {
        let bundled = resources.join("reader");
        if bundled.join("index.html").is_file() {
            return bundled;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Reader/desktop/reader/dist")
}

/// The page hands every `stillleaf-reader-event` to the host with its window's token, main frame only,
/// as the Mac's `readerEvents` message handler does.
fn bridge_script(token: &str) -> String {
    let token = serde_json::to_string(token).unwrap();
    format!(
        "(() => {{ const token = {token}; const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke; \
         if (!invoke) return; window.addEventListener('stillleaf-reader-event', e => {{ \
         invoke('reader_event', {{ token, event: e.detail }}).catch(() => {{}}); }}); }})();"
    )
}

fn new_session_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn open_reader(
    app: &AppHandle,
    id: String,
    session: ReaderSession,
    title: &str,
) -> Result<WebviewWindow, String> {
    let sessions = app.state::<ReaderSessions>();
    sessions.load_shell(&reader_shell(app))?;
    let script = bridge_script(&session.token);
    sessions.insert(id.clone(), session);
    let url = format!("{SCHEME}://localhost/{id}/index.html");
    let allowed = format!("https://{SCHEME}.localhost/{id}/");
    let window = WebviewWindowBuilder::new(
        app,
        format!("reader-{id}"),
        WebviewUrl::CustomProtocol(url.parse().unwrap()),
    )
    .title(title)
    .inner_size(1024.0, 768.0)
    .min_inner_size(520.0, 440.0)
    .use_https_scheme(true)
    .initialization_script(script)
    // The reader never leaves its session: no links out, no other pages.
    .on_navigation(move |url| url.as_str().starts_with(&allowed))
    .build()
    .map_err(|e| e.to_string())?;
    let label_id = id.clone();
    let handle = app.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Destroyed = event {
            handle.state::<ReaderSessions>().remove(&label_id);
            if let Some(tracker) = handle.try_state::<Arc<Tracker>>() {
                tracker.close_reader(&label_id);
            }
        }
    });
    Ok(window)
}

#[tauri::command]
fn open_sample_reader(app: AppHandle) -> Result<(), String> {
    let session = ReaderSession {
        token: new_session_id(),
        files: vec![],
        payload: Mutex::new(None),
        publication: None,
    };
    open_reader(&app, new_session_id(), session, "Stillleaf").map(|_| ())
}

/// Opens one of the Library's EPUBs in a new reader window.
fn open_edition(app: &AppHandle, edition_id: &str) -> Result<(), String> {
    let library = app
        .try_state::<Arc<Library>>()
        .ok_or("The library is not open yet.")?;
    let (publication, directory) = library.publication(edition_id)?;
    // A damaged saved state is not a reason to refuse the book: it opens at the start instead.
    let state = library
        .reader_states
        .load(&publication)
        .ok()
        .flatten()
        .and_then(|data| serde_json::from_slice(&data).ok());
    let maps = library.page_maps.load(&publication);
    let page_maps = (!maps.is_empty()).then(|| serde_json::to_value(&maps).unwrap_or_default());
    let id = new_session_id();
    let prepared = reader_launch::prepare(&publication, &directory, &id, state, page_maps)?;
    let title = publication.title.clone();
    let spine = publication.spine.clone();
    let book = library.book(&format!("epub:{edition_id}"));
    let session = ReaderSession {
        token: new_session_id(),
        files: prepared.files,
        payload: Mutex::new(Some(prepared.payload)),
        publication: Some(publication),
    };
    let window = open_reader(app, id.clone(), session, &title)?;
    // Reading time is credited only for a book the journal knows, in a reader that is in front.
    if let (Some(book), Some(tracker), Ok(hwnd)) =
        (book, app.try_state::<Arc<Tracker>>(), window.hwnd())
    {
        tracker.open_reader(&id, hwnd.0 as isize, book, spine);
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct TodaySummary {
    today: today::Today,
    tracker: tracker::TrackerStatus,
}

/// The Today screen: totals, goal and streak in the tracker's calendar zone, plus what is being read now.
#[tauri::command]
fn today_summary(
    library: State<'_, Arc<Library>>,
    tracker: State<'_, Arc<Tracker>>,
) -> Result<TodaySummary, String> {
    let status = tracker.status();
    let today = library
        .with_store(|store| {
            today::today(store, &status.timezone_id, stillleaf_core::SwiftDate::now())
        })
        .map_err(|e| e.to_string())?;
    Ok(TodaySummary {
        today,
        tracker: status,
    })
}

/// Removes a book and its reading history from this PC (and, through sync, from other devices). An
/// imported EPUB goes to the Recycle Bin, with its saved place, bookmarks and highlights.
#[tauri::command]
async fn remove_book(app: AppHandle, book_id: String) -> Result<(), String> {
    let library = app.state::<Arc<Library>>();
    let tracker = app.state::<Arc<Tracker>>();
    if tracker.recording() {
        return Err("Close the book you're reading first.".into());
    }
    let edition = book_id
        .strip_prefix("epub:")
        .filter(|id| stillleaf_epub::is_edition_id(id))
        .map(str::to_owned);
    if let Some(edition) = &edition {
        if app
            .state::<ReaderSessions>()
            .open_editions()
            .contains(edition)
        {
            return Err("Close this book's reader window first.".into());
        }
        if library.paths.publications.join(edition).is_dir() {
            stillleaf_epub::remove_publication(
                &library.paths.publications,
                edition,
                None,
                |path| {
                    trash::delete(path).map_err(std::io::Error::other)?;
                    Ok(path.to_path_buf())
                },
            )
            .map_err(|e| e.to_string())?;
        }
        for name in [format!("{edition}.json"), format!("{edition}.json.bak")] {
            let _ = std::fs::remove_file(library.paths.reader_state.join(name));
        }
    }
    library
        .with_store(|store| store.delete_book(&book_id))
        .map_err(|e| e.to_string())?;
    tracker.rebuild()?;
    app.state::<Arc<settings::Settings>>()
        .remember_deleted_book(&book_id)?;
    Ok(())
}

/// "Add reading" for time or pages read away from the reader. Like the Mac, the tracker starts again
/// from the journal afterwards; it refuses while a session is being recorded rather than cut it short.
#[tauri::command]
fn add_reading(
    library: State<'_, Arc<Library>>,
    tracker: State<'_, Arc<Tracker>>,
    entry: manual::NewReading,
) -> Result<String, String> {
    if tracker.recording() {
        return Err("Close the book you're reading first, so the two don't overlap.".into());
    }
    let zone = tracker.status().timezone_id;
    let title = library.with_store(|store| manual::add(store, &entry, &zone))?;
    tracker.rebuild()?;
    Ok(title)
}

#[tauri::command]
fn library_snapshot(library: State<'_, Arc<Library>>) -> Result<library::Snapshot, String> {
    library.snapshot()
}

/// Asks for EPUBs and imports each in turn. Import never opens a reader or credits reading.
#[tauri::command]
async fn import_epubs(app: AppHandle) -> Result<Vec<library::ImportResult>, String> {
    use tauri_plugin_dialog::DialogExt;
    let Some(files) = app
        .dialog()
        .file()
        .set_title("Add EPUBs to your Library")
        .add_filter("EPUB books", &["epub"])
        .blocking_pick_files()
    else {
        return Ok(vec![]);
    };
    let library = app.state::<Arc<Library>>();
    Ok(files
        .into_iter()
        .filter_map(|file| file.into_path().ok())
        .map(|path| library.import(&path))
        .collect())
}

#[tauri::command]
fn open_book(app: AppHandle, edition_id: String) -> Result<(), String> {
    if !stillleaf_epub::is_edition_id(&edition_id) {
        return Err("That book is not in this Library.".into());
    }
    open_edition(&app, &edition_id)
}

/// The user data folder. Development runs can point it elsewhere so tests never touch real data.
fn data_root(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(debug_assertions)]
    if let Some(folder) = std::env::var_os("STILLLEAF_DATA_DIR") {
        return Ok(PathBuf::from(folder));
    }
    app.path().app_data_dir().map_err(|e| e.to_string())
}

/// Async so that saving reader state runs off the window thread.
#[tauri::command]
async fn reader_event(
    window: WebviewWindow,
    sessions: State<'_, ReaderSessions>,
    library: State<'_, Arc<Library>>,
    token: String,
    event: serde_json::Value,
) -> Result<(), String> {
    let id = window
        .label()
        .strip_prefix("reader-")
        .ok_or("not a reader window")?;
    let session = sessions.session(id).ok_or("reader session ended")?;
    if session.token != token {
        return Err("untrusted reader event".into());
    }
    if let Some(tracker) = window.app_handle().try_state::<Arc<Tracker>>() {
        tracker.reader_event(id, &event);
    }
    let kind = event.get("type").and_then(|t| t.as_str()).unwrap_or("?");
    #[cfg(debug_assertions)]
    eprintln!("reader {id}: {kind}");
    match kind {
        // The renderer's API is ready: hand it the book once.
        "available" => {
            if let Some(payload) = session.payload.lock().unwrap().take() {
                window
                    .eval(format!("window.StillleafReader.open({payload})"))
                    .map_err(|e| e.to_string())?;
            }
        }
        // Development smoke: turn pages once the book is ready, to check that the place is saved.
        #[cfg(debug_assertions)]
        "ready" => {
            if let Some(turns) = std::env::var("STILLLEAF_SMOKE_TURNS")
                .ok()
                .and_then(|t| t.parse::<u32>().ok())
            {
                let script = format!(
                    "(async () => {{ await new Promise(r => setTimeout(r, 3000)); for (let i = 0; i < {turns}; i++) {{ await window.StillleafReader.next(); await new Promise(r => setTimeout(r, 1500)); }} }})()"
                );
                window.eval(script).map_err(|e| e.to_string())?;
            }
        }
        // The in-page Library button, after the renderer has finished its own close work.
        "close-request" => window.close().map_err(|e| e.to_string())?,
        // Position persistence is independent of reading credit: restore and reflow cannot make time or pages.
        "state" => {
            if let (Some(publication), Some(state)) = (&session.publication, event.get("state")) {
                let data = serde_json::to_vec(state).map_err(|e| e.to_string())?;
                library
                    .reader_states
                    .save(&data, publication)
                    .map_err(|e| format!("Reading changes could not be saved: {e}"))?;
            }
        }
        // Layout-only screen counts so a reopened book shows them at once.
        "pageMap" => {
            if let (Some(publication), Some(map)) = (&session.publication, event.get("pageMap")) {
                if let Ok(data) = serde_json::to_vec(map) {
                    library.page_maps.record(&data, publication);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The `.epub` paths Windows passes when someone opens books with Stillleaf: absolute, never the
/// executable itself or a switch, as the Electron host's `epubArguments` decided.
fn epub_arguments(argv: &[String]) -> Vec<PathBuf> {
    argv.iter()
        .skip(1)
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
        })
        .collect()
}

/// Imports books opened from File Explorer and opens the last one; import never credits reading.
fn open_from_explorer(app: &AppHandle, argv: &[String]) {
    let files = epub_arguments(argv);
    if files.is_empty() {
        return;
    }
    let Some(library) = app.try_state::<Arc<Library>>() else {
        return;
    };
    // Every file is imported; the last one that made it into the Library is opened.
    let mut edition = None;
    for file in &files {
        if let Some(id) = library.import(file).edition_id {
            edition = Some(id);
        }
    }
    if let Some(edition) = edition {
        let _ = open_edition(app, &edition);
    }
}

/// Plain words for the failures a person can do something about.
fn startup_message(error: &str) -> String {
    if error.contains("0x800700AA") || error.contains("in use") {
        "Stillleaf is still closing from last time. Wait a few seconds and open it again.".into()
    } else if error.contains("WebView2") {
        format!("Stillleaf needs Microsoft Edge WebView2, which is part of Windows 11. Install or repair it from Microsoft, then open Stillleaf again.\n\n{error}")
    } else {
        format!("Stillleaf could not open its data or windows.\n\n{error}")
    }
}

fn main() {
    let app = tauri::Builder::default()
        // One Stillleaf per user: a second launch (an .epub opened from Explorer, a second Start-menu click)
        // brings the running Library forward instead of fighting over the WebView2 data folder.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(library) = app.get_webview_window("library") {
                let _ = library.unminimize();
                let _ = library.set_focus();
            }
            open_from_explorer(app, &argv);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        // Sign-in starts pass --minimized, so the Library waits in the taskbar instead of popping up.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .manage(ReaderSessions::default())
        .manage(updates::Updates::default())
        .manage(journal_views::HistoryNavigation::default())
        .register_uri_scheme_protocol(SCHEME, |ctx, request| {
            ctx.app_handle().state::<ReaderSessions>().respond(&request)
        })
        .register_uri_scheme_protocol(COVER_SCHEME, |ctx, request| {
            match ctx.app_handle().try_state::<Arc<Library>>() {
                Some(library) => library.respond(&request),
                None => tauri::http::Response::builder()
                    .status(404)
                    .body(Vec::new())
                    .unwrap(),
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_sample_reader,
            reader_event,
            library_snapshot,
            today_summary,
            settings::commands::settings_snapshot,
            settings::commands::save_reading_goals,
            settings::commands::set_tracking,
            settings::commands::choose_sync_folder,
            settings::commands::sync_now,
            settings::commands::stop_syncing,
            settings::commands::open_at_login,
            settings::commands::set_open_at_login,
            updates::commands::about_build,
            updates::commands::check_for_updates,
            updates::commands::open_update_page,
            updates::open_source_notices,
            add_reading,
            remove_book,
            corrections::commands::delete_sessions,
            corrections::commands::set_interval_credited,
            corrections::commands::split_interval,
            corrections::commands::edit_interval,
            books::commands::merge_books,
            books::commands::unmerge_book,
            books::commands::set_book_exclusions,
            books::commands::move_session,
            settings::commands::export_history,
            settings::commands::export_csv,
            settings::commands::backup_history,
            settings::commands::restore_history,
            settings::commands::delete_all_data,
            settings::commands::onboarding_needed,
            settings::commands::finish_onboarding,
            import_epubs,
            open_book,
            journal_views::history_view,
            journal_views::finished_timeline,
            journal_views::book_reviews,
            journal_views::save_book_rating,
            journal_views::save_book_review,
            journal_views::mark_book_finished,
            journal_views::start_view,
            discord::commands::discord_settings,
            discord::commands::set_discord_sharing,
            discord::commands::save_discord_details
        ])
        .setup(|app| {
            let root = data_root(app.handle())?;
            let library = Arc::new(Library::open(&root)?);
            app.manage(Arc::clone(&library));
            // Development: throwaway sample data for the journal screens.
            #[cfg(debug_assertions)]
            journal_views::import_sample(&library)?;
            let settings = Arc::new(settings::Settings::open(&root));
            let tracker = Tracker::start(Arc::clone(&library))?;
            tracker.set_enabled(settings.tracking_enabled());
            let timezone = tracker.status().timezone_id;
            library.with_store(|store| settings::seed_default_goal(store, &timezone))?;
            // A first sync pass once the library has loaded, as on the Mac.
            settings.sync_automatically(Arc::clone(&library), Arc::clone(&tracker), vec![]);
            // Optional Discord sharing, off by default; nothing runs until it is turned on.
            app.manage(discord::Sharing::start(
                &root,
                Arc::clone(&library),
                Arc::clone(&tracker),
            )?);
            app.manage(tracker);
            app.manage(settings);
            // An .epub double-clicked in File Explorer starts Stillleaf with its path.
            let argv: Vec<String> = std::env::args().collect();
            open_from_explorer(app.handle(), &argv);
            // The Library starts hidden (tauri.conf.json `visible: false`) so it never flashes white
            // before the page paints; the page shows it after its first frame (ui/titlebar.js).
            if let Some(window) = app.get_webview_window("library") {
                if argv.iter().any(|a| a == "--minimized") {
                    // Minimised while hidden, then shown: a taskbar button, no window on screen.
                    let _ = window.minimize();
                    let _ = window.show();
                } else {
                    // Should the page never get as far as showing it, show it anyway.
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        if !window.is_visible().unwrap_or(true) {
                            let _ = window.show();
                        }
                    });
                }
            }
            // Development smoke: open a reader at launch to check the protocol and the event bridge.
            #[cfg(debug_assertions)]
            if std::env::var_os("STILLLEAF_OPEN_SAMPLE_READER").is_some() {
                open_sample_reader(app.handle().clone())?;
            }
            #[cfg(debug_assertions)]
            if let Some(path) = std::env::var_os("STILLLEAF_OPEN_EPUB") {
                let library = app.state::<Arc<Library>>();
                if let Some(message) = library.import(Path::new(&path)).message {
                    return Err(message.into());
                }
                if let Some(edition) = library.snapshot()?.first_edition() {
                    open_edition(app.handle(), &edition)?;
                }
            }
            Ok(())
        })
        // Focus moving between Stillleaf windows (or a reader being minimised) can start or pause reading.
        .on_window_event(|window, event| {
            if matches!(
                event,
                tauri::WindowEvent::Focused(_) | tauri::WindowEvent::Resized(_)
            ) {
                if let Some(tracker) = window.app_handle().try_state::<Arc<Tracker>>() {
                    tracker.nudge();
                }
            }
            // EPUBs dropped on the Library are imported (never opened or credited); the page then refreshes.
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                if window.label() == "library" {
                    let app = window.app_handle().clone();
                    let paths = paths.clone();
                    std::thread::spawn(move || {
                        let Some(library) = app.try_state::<Arc<Library>>() else { return };
                        let results: Vec<library::ImportResult> = paths
                            .iter()
                            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("epub")))
                            .map(|p| library.import(p))
                            .collect();
                        if let (Some(window), Ok(json)) =
                            (app.get_webview_window("library"), serde_json::to_string(&results))
                        {
                            let _ = window.eval(format!(
                                "window.dispatchEvent(new CustomEvent('stillleaf-imported', {{ detail: {json} }}))"
                            ));
                        }
                    });
                }
            }
            // Returning to the Library syncs, at most once a minute, as the Mac does on reactivation.
            if let tauri::WindowEvent::Focused(true) = event {
                let app = window.app_handle();
                if window.label() == "library" {
                    if let (Some(settings), Some(library), Some(tracker)) = (
                        app.try_state::<Arc<settings::Settings>>(),
                        app.try_state::<Arc<Library>>(),
                        app.try_state::<Arc<Tracker>>(),
                    ) {
                        let busy = app.state::<ReaderSessions>().open_editions();
                        settings.sync_automatically(
                            Arc::clone(&library),
                            Arc::clone(&tracker),
                            busy,
                        );
                    }
                }
            }
        })
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(error) => {
            stillleaf_platform::show_startup_error(&startup_message(&error.to_string()));
            std::process::exit(1);
        }
    };
    app.run(|app, event| {
        // Close the running session cleanly so its last seconds are saved.
        if let tauri::RunEvent::Exit = event {
            if let Some(tracker) = app.try_state::<Arc<Tracker>>() {
                tracker.stop();
            }
            // Quitting clears the Discord card.
            if let Some(sharing) = app.try_state::<Arc<discord::Sharing>>() {
                sharing.shutdown();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_epub_paths_are_taken_from_the_command_line() {
        let argv: Vec<String> = [
            r"C:\Program Files\Stillleaf\Stillleaf.exe",
            "--minimized",
            r"C:\Books\One.EPUB",
            "relative.epub",
            r"C:\Books\notes.pdf",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            epub_arguments(&argv),
            vec![PathBuf::from(r"C:\Books\One.EPUB")]
        );
    }

    #[test]
    fn startup_failures_get_plain_words() {
        assert!(
            startup_message("WebView2 error: HRESULT(0x800700AA) in use").contains("still closing")
        );
        assert!(startup_message("WebView2 runtime not found").contains("WebView2"));
    }
}
