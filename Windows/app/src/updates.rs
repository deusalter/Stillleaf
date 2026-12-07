//! "Check for updates" on Windows, as on the Mac (`UpdateChecker.swift`): one HTTPS request for the
//! website's feed, no redirects, size-limited, identified only as `Stillleaf/<version>`. Stillleaf never
//! downloads or installs anything; it offers to open the release page in the browser.
//!
//! Only builds made with `STILLLEAF_UPDATE_FEED_URL` set can check. Development builds have no feed
//! and never contact the network for updates.

use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use stillleaf_rules::update_feed::{SystemVersion, UpdateAvailability, UpdateFeed};

/// The feed this build checks (`https://<domain>/updates/windows.json`), fixed at build time.
pub const FEED_URL: Option<&str> = option_env!("STILLLEAF_UPDATE_FEED_URL");
/// Increases with every commit on main (set by build.rs); the feed's build is compared with this.
pub const BUILD: &str = env!("STILLLEAF_BUILD");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The identity the feed must name, so a Mac feed can never be offered to Windows.
pub const BUNDLE_IDENTIFIER: &str = "com.stillleaf.windows";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// `upToDate`, `available`, `needsNewerWindows`, `failed` or `notConfigured`.
    state: &'static str,
    message: String,
    version: Option<String>,
}

/// The release page from the last check that found an update; the only page `open_update_page` opens.
#[derive(Default)]
pub struct Updates {
    page: Mutex<Option<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutBuild {
    version: &'static str,
    build: &'static str,
    can_check: bool,
}

pub fn about() -> AboutBuild {
    AboutBuild {
        version: VERSION,
        build: BUILD,
        can_check: FEED_URL.is_some(),
    }
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(format!("Stillleaf/{VERSION}"))
        .http_status_as_error(false)
        .build()
        .into();
    let response = agent
        .get(url)
        .call()
        .map_err(|_| "Stillleaf could not reach its website.".to_owned())?;
    match response.status().as_u16() {
        200 => {}
        301 | 302 | 303 | 307 | 308 => {
            return Err("The update feed moved; Stillleaf does not follow redirects.".into())
        }
        404 => return Err("No release is published yet.".into()),
        code => return Err(format!("The website answered {code}.")),
    }
    let mut body = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(UpdateFeed::MAXIMUM_SIZE as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| "The update feed could not be read.".to_owned())?;
    if body.len() > UpdateFeed::MAXIMUM_SIZE {
        return Err("The update feed is too large.".into());
    }
    Ok(body)
}

fn build_number() -> i64 {
    BUILD.parse().unwrap_or(0)
}

impl Updates {
    pub fn check(&self) -> UpdateStatus {
        let status = |state, message: String, version: Option<String>| UpdateStatus {
            state,
            message,
            version,
        };
        let Some(url) = FEED_URL else {
            return status(
                "notConfigured",
                "This build does not check for updates.".into(),
                None,
            );
        };
        let feed = match fetch(url)
            .and_then(|data| UpdateFeed::parse(&data, BUNDLE_IDENTIFIER).map_err(|e| e.to_string()))
        {
            Ok(feed) => feed,
            Err(message) => return status("failed", message, None),
        };
        let (major, minor, build) = stillleaf_platform::system_version();
        let system = SystemVersion::new(major, minor, build);
        match feed.availability(build_number(), system) {
            UpdateAvailability::UpToDate => {
                *self.page.lock().unwrap() = None;
                status(
                    "upToDate",
                    format!("Stillleaf {VERSION} is the latest version."),
                    None,
                )
            }
            UpdateAvailability::Available(release) => {
                *self.page.lock().unwrap() = Some(release.page_url().to_owned());
                status(
                    "available",
                    format!("Stillleaf {} is available.", release.version),
                    Some(release.version),
                )
            }
            UpdateAvailability::RequiresNewerSystem(release) => status(
                "needsNewerWindows",
                format!(
                    "Stillleaf {} needs a newer version of Windows.",
                    release.version
                ),
                Some(release.version),
            ),
        }
    }

    pub fn page(&self) -> Option<String> {
        self.page.lock().unwrap().clone()
    }
}

pub mod commands {
    use tauri::{AppHandle, Manager, State};
    use tauri_plugin_opener::OpenerExt;

    use super::{AboutBuild, UpdateStatus, Updates};

    #[tauri::command]
    pub fn about_build() -> AboutBuild {
        super::about()
    }

    #[tauri::command]
    pub async fn check_for_updates(app: AppHandle) -> UpdateStatus {
        app.state::<Updates>().check()
    }

    /// Opens the release page the last check found, in the browser. Nothing else can be opened here.
    #[tauri::command]
    pub fn open_update_page(app: AppHandle, updates: State<'_, Updates>) -> Result<(), String> {
        let page = updates.page().ok_or("Check for updates first.")?;
        app.opener()
            .open_url(page, None::<&str>)
            .map_err(|e| e.to_string())
    }
}

/// The open-source notices shipped with the app: the Rust crates this build uses, and the shared
/// reader's JavaScript packages and fonts. Read from the installed resources, or the repository in
/// development builds.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notices {
    windows: String,
    shared: String,
}

pub fn notices(app: &tauri::AppHandle) -> Notices {
    use tauri::Manager;
    let read = |installed: &str, development: &str| {
        let bundled = app
            .path()
            .resource_dir()
            .ok()
            .map(|dir| dir.join(installed));
        bundled
            .filter(|path| path.is_file())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .or_else(|| {
                std::fs::read_to_string(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(development),
                )
                .ok()
            })
            .unwrap_or_else(|| "The notices file is missing from this build.".into())
    };
    Notices {
        windows: read(
            "THIRD_PARTY_NOTICES-Windows.md",
            "../THIRD_PARTY_NOTICES.md",
        ),
        shared: read("THIRD_PARTY_NOTICES.md", "../../THIRD_PARTY_NOTICES.md"),
    }
}

#[tauri::command]
pub fn open_source_notices(app: tauri::AppHandle) -> Notices {
    notices(&app)
}
