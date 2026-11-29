mod batch;
mod file_associations;
mod log_files;
mod mcp;
mod note_assets;
mod opened_files;
#[cfg(feature = "remote-ui")]
mod remote_ui;
mod update_guard;
mod window_commands;

// The bridge pulls in an AGPL-3.0-only crate. Making this a hard build failure rather than a note
// in a README means a shipped binary cannot acquire that copyleft by way of someone typing
// `--features remote-ui` out of habit, or a CI job inheriting the flag from a shell profile.
#[cfg(all(feature = "remote-ui", not(debug_assertions)))]
compile_error!(
    "the `remote-ui` feature is dev-only: tauri-remote-ui is AGPL-3.0-only and must never be \
     linked into a release build. Use `bun run dev:remote`."
);

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{Emitter, Manager};
use tauri_plugin_sql::{Migration, MigrationKind};

static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn get_platform_info() -> (String, String) {
    (
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.to_string(),
    )
}

#[tauri::command]
fn exit_after_flush(app: tauri::AppHandle) {
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let migrations = vec![
        Migration {
            version: 1,
            description: "create initial tables",
            sql: include_str!("../migrations/001_initial.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 2,
            description: "add api client tables",
            sql: include_str!("../migrations/002_api_client.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 3,
            description: "add note tags column",
            sql: include_str!("../migrations/003_notes_tags.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 4,
            description: "add history metadata columns",
            sql: include_str!("../migrations/004_history_metadata.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 5,
            description: "add snippets folder column",
            sql: include_str!("../migrations/005_snippets_folder.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 6,
            description: "add user prompt templates table",
            sql: include_str!("../migrations/006_prompt_templates.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 7,
            description: "add prompt template authors",
            sql: include_str!("../migrations/007_prompt_template_authors.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 8,
            description: "add notes sort order",
            sql: include_str!("../migrations/008_notes_sort_order.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 9,
            description: "backfill nullable persistence columns",
            sql: include_str!("../migrations/009_persistence_backfills.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 11,
            description: "add API history response snapshots",
            sql: include_str!("../migrations/011_api_history_response.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 12,
            description: "add snippet favorites",
            sql: include_str!("../migrations/012_snippets_favorite.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 13,
            description: "add shared resource folders",
            sql: include_str!("../migrations/013_resource_folders.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 14,
            description: "add durable trash",
            sql: include_str!("../migrations/014_durable_trash.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 15,
            description: "add structured note tasks",
            sql: include_str!("../migrations/015_note_tasks.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 16,
            description: "add stable note link index",
            sql: include_str!("../migrations/016_note_links.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 17,
            description: "add snippet fragments and descriptions",
            sql: include_str!("../migrations/017_snippet_fragments.sql"),
            kind: MigrationKind::Up,
        },
        // Version 18 is burned. A withdrawn migration held that number, so databases that ran it
        // record 18 as applied and would skip any new migration numbered 18.
        Migration {
            version: 19,
            description: "repair prompt template categories",
            sql: include_str!("../migrations/019_prompt_template_category_repair.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 20,
            description: "add external keys to notes",
            sql: include_str!("../migrations/020_note_external_key.sql"),
            kind: MigrationKind::Up,
        },
        Migration {
            version: 21,
            description: "track sensitive API request query parameters",
            sql: include_str!("../migrations/021_api_sensitive_query_params.sql"),
            kind: MigrationKind::Up,
        },
    ];

    let builder = tauri::Builder::default();

    // Registered before every other plugin, as the plugin requires. On Windows and Linux a second
    // "Open With" launches a second process; without this the user gets a second devdrivr window
    // instead of the file appearing in the one already open.
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        if let Some(window) = app.webview_windows().values().next() {
            // Focus alone does not raise a minimized window on Windows or Linux. Without this the
            // file opens into a window the user cannot see, and nothing appears to happen.
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        // `cwd` is the second instance's working directory, which is where its relative arguments
        // make sense — not this process's own.
        let paths = opened_files::paths_from_args(argv, std::path::Path::new(&cwd));
        opened_files::accept(app, paths);
    }));

    #[cfg(feature = "remote-ui")]
    let builder = builder.plugin(tauri_remote_ui::init());

    builder
        .setup(|app| {
            // Windows and Linux deliver the launch path here. macOS uses `RunEvent::Opened` below.
            let launch_paths =
                opened_files::paths_from_args(std::env::args(), &opened_files::current_dir());
            opened_files::accept(app.handle(), launch_paths);
            #[cfg(feature = "remote-ui")]
            remote_ui::start(app.handle());
            Ok(())
        })
        .plugin(
            tauri_plugin_sql::Builder::default()
                // Legacy filename kept deliberately so existing installations retain their data.
                .add_migrations("sqlite:cockpit.db", migrations)
                .build(),
        )
        .plugin(tauri_plugin_fs::init())
        // Register after fs. It restores the fs scope that earlier dialogs granted.
        .plugin(tauri_plugin_persisted_scope::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_dialog::init())
        // Links rendered inside the app (Markdown preview, docs, notes) must leave for the user's
        // browser rather than navigate this webview: there is no back button, so following one
        // in-place strands the user on a web page with the app gone.
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        // Refuses a downgrade: an older signed release that a changed manifest calls newer.
        .plugin(
            tauri_plugin_updater::Builder::new()
                .default_version_comparator(|current, release| {
                    release.version > current && update_guard::signed_after_this_build(&release)
                })
                .build(),
        )
        .manage(opened_files::OpenedFiles::default())
        .manage(mcp::McpManager::default())
        .manage(batch::BatchDb::default())
        .manage(note_assets::PendingNoteAssetRestores::default())
        .invoke_handler(tauri::generate_handler![
            get_platform_info,
            exit_after_flush,
            file_associations::file_association_set,
            file_associations::file_associations_status,
            log_files::log_file_read,
            window_commands::window_close,
            window_commands::window_focus,
            window_commands::window_get_state,
            window_commands::window_minimize,
            window_commands::window_start_resize,
            window_commands::window_toggle_fullscreen,
            window_commands::window_toggle_maximize,
            batch::db_execute_batch,
            mcp::mcp_apply_settings,
            mcp::mcp_rotate_key,
            mcp::mcp_restart,
            mcp::mcp_start,
            mcp::mcp_status,
            mcp::mcp_stop,
            note_assets::note_asset_import,
            note_assets::note_asset_resolve,
            note_assets::note_assets_delete_orphans,
            note_assets::note_assets_export,
            note_assets::note_assets_find_orphans,
            note_assets::note_assets_finalize_restore,
            note_assets::note_assets_restore,
            note_assets::note_assets_rollback_restore,
            opened_files::opened_file_read,
            opened_files::opened_files_take,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            match event {
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    // A restart cannot be prevented, and with no window no frontend can answer.
                    // Both cases exit at once. The window close handler already flushed.
                    let restarting = code == Some(tauri::RESTART_EXIT_CODE);
                    let has_window = !app.webview_windows().is_empty();
                    if !restarting && has_window && !EXIT_REQUESTED.swap(true, Ordering::SeqCst) {
                        api.prevent_exit();
                        let _ = app.emit("app:flush-before-exit", ());

                        let fallback_app = app.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_secs(3));
                            fallback_app.exit(0);
                        });
                    }
                }
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Opened { urls } => {
                    // macOS sends associated files through the application delegate.
                    let paths: Vec<String> = urls
                        .iter()
                        .filter_map(|url| url.to_file_path().ok())
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect();
                    opened_files::accept(app, paths);
                }
                _ => {}
            }
        });
}
