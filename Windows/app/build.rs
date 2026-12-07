fn main() {
    // Declaring the app's commands makes Tauri's permission system cover them, so each window
    // gets only what its capability grants (reader windows may only report reader events).
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "reader_event",
            "open_sample_reader",
            "library_snapshot",
            "today_summary",
            "import_epubs",
            "open_book",
        ]),
    ))
    .expect("failed to run tauri-build");
}
