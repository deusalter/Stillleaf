fn main() {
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
            "export_history",
            "export_csv",
            "backup_history",
            "restore_history",
            "import_epubs",
            "open_book",
            "history_view",
            "finished_timeline",
            "book_reviews",
            "save_book_rating",
            "save_book_review",
            "mark_book_finished",
            "start_view",
        ]),
    ))
    .expect("failed to run tauri-build");
}
