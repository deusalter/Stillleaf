fn main() {
    // The build number the update check compares, as the Mac stamps CFBundleVersion: the number of
    // commits on this history, so each later commit on main gets a larger one. Release builds may
    // set STILLLEAF_BUILD explicitly; an export without git history builds as 0.
    let build = std::env::var("STILLLEAF_BUILD").ok().unwrap_or_else(|| {
        std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|text| text.trim().to_owned())
            .filter(|text| text.parse::<u64>().is_ok())
            .unwrap_or_else(|| "0".into())
    });
    println!("cargo:rustc-env=STILLLEAF_BUILD={build}");
    println!("cargo:rerun-if-env-changed=STILLLEAF_BUILD");
    println!("cargo:rerun-if-env-changed=STILLLEAF_UPDATE_FEED_URL");

    // Declaring the app's commands makes Tauri's permission system cover them, so each window
    // gets only what its capability grants (reader windows may only report reader events).
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "reader_event",
            "open_sample_reader",
            "library_snapshot",
            "today_summary",
            "settings_snapshot",
            "save_reading_goals",
            "set_tracking",
            "choose_sync_folder",
            "sync_now",
            "stop_syncing",
            "open_at_login",
            "set_open_at_login",
            "export_history",
            "export_csv",
            "backup_history",
            "restore_history",
            "delete_all_data",
            "onboarding_needed",
            "finish_onboarding",
            "import_epubs",
            "open_book",
            "history_view",
            "finished_timeline",
            "book_reviews",
            "save_book_rating",
            "save_book_review",
            "mark_book_finished",
            "start_view",
            "about_build",
            "check_for_updates",
            "open_update_page",
            "open_source_notices",
            "add_reading",
            "remove_book",
            "delete_sessions",
            "set_interval_credited",
            "split_interval",
            "edit_interval",
            "merge_books",
            "unmerge_book",
            "set_book_exclusions",
            "move_session",
            "discord_settings",
            "set_discord_sharing",
            "save_discord_details",
        ]),
    ))
    .expect("failed to run tauri-build");
}
