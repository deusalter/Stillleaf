// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod reader_protocol;

use std::path::PathBuf;

use reader_protocol::{ReaderSession, ReaderSessions, SCHEME};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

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

fn open_reader(
    app: &AppHandle,
    session: ReaderSession,
    title: &str,
) -> Result<WebviewWindow, String> {
    let sessions = app.state::<ReaderSessions>();
    sessions.load_shell(&reader_shell(app))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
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
        }
    });
    Ok(window)
}

#[tauri::command]
fn open_sample_reader(app: AppHandle) -> Result<(), String> {
    let session = ReaderSession {
        token: uuid::Uuid::new_v4().simple().to_string(),
        files: vec![],
    };
    open_reader(&app, session, "Stillleaf").map(|_| ())
}

#[tauri::command]
fn reader_event(
    window: WebviewWindow,
    sessions: State<'_, ReaderSessions>,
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
    let kind = event.get("type").and_then(|t| t.as_str()).unwrap_or("?");
    #[cfg(debug_assertions)]
    eprintln!("reader {id}: {kind}");
    let _ = kind;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .manage(ReaderSessions::default())
        .register_uri_scheme_protocol(SCHEME, |ctx, request| {
            ctx.app_handle().state::<ReaderSessions>().respond(&request)
        })
        .invoke_handler(tauri::generate_handler![open_sample_reader, reader_event])
        .setup(|app| {
            // Development smoke: open a reader at launch to check the protocol and the event bridge.
            #[cfg(debug_assertions)]
            if std::env::var_os("STILLLEAF_OPEN_SAMPLE_READER").is_some() {
                open_sample_reader(app.handle().clone())?;
            }
            let _ = app;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Stillleaf could not start");
}
