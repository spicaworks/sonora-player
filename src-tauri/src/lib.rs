pub mod audio;
pub mod commands;
pub mod config;
pub mod intelligence;
pub mod library;
pub mod spotify;
pub mod system;

use crate::audio::analyzer::AudioAnalyzer;
use crate::audio::controller::{
    AudioController, ControllerEvents, PlaybackStatus, PlayerCommand, PlayerSnapshot, PositionTick,
};
use crate::commands::AppState;
use crate::config::{AppPaths, ConfigManager};
use crate::intelligence::dj::DjSet;
use crate::library::db::LibraryDb;
use crate::system::smtc::SmtcBridge;
use crate::system::tray::setup_tray;
use parking_lot::Mutex;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::http::Response;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

struct TauriControllerEvents {
    app: AppHandle,
    smtc: Arc<Mutex<Option<SmtcBridge>>>,
    last_smtc_key: Arc<Mutex<(Option<i64>, PlaybackStatus)>>,
}

impl ControllerEvents for TauriControllerEvents {
    fn on_state(&self, snapshot: PlayerSnapshot) {
        let cur_id = snapshot.current_track.as_ref().map(|t| t.id);
        let cur_status = snapshot.status;
        {
            let mut key_guard = self.last_smtc_key.lock();
            if *key_guard != (cur_id, cur_status) {
                *key_guard = (cur_id, cur_status);
                if let Some(ref smtc) = *self.smtc.lock() {
                    smtc.update(cur_status, snapshot.current_track.as_ref());
                }
            }
        }
        let _ = self.app.emit("audio://state", snapshot);
    }

    fn on_position(&self, tick: PositionTick) {
        let _ = self.app.emit("audio://position", tick);
    }

    fn on_device_disconnected(&self, device_name: String, message: String) {
        let _ = self.app.emit(
            "audio://device-disconnected",
            serde_json::json!({ "device_name": device_name, "message": message }),
        );
    }

    fn on_error(&self, message: String) {
        let _ = self.app.emit("audio://error", message);
    }

    fn on_dj_set_updated(&self, set: DjSet) {
        let _ = self.app.emit("audio://dj-set-updated", set);
    }
}

pub fn run() {
    tracing_subscriber::fmt::init();

    let paths = AppPaths::init().expect("初始化 Sonora 数据目录失败");
    let config = ConfigManager::load(paths.config_path.clone());
    let db = LibraryDb::open(&paths.db_path).expect("打开 Sonora 曲库数据库失败");
    let covers_dir_for_proto = paths.covers_dir.clone();
    let covers_dir_for_smtc = paths.covers_dir.clone();

    let quitting_flag = Arc::new(AtomicBool::new(false));
    let quitting_for_tray = Arc::clone(&quitting_flag);
    let quitting_for_win = Arc::clone(&quitting_flag);

    tauri::Builder::default()
        .register_uri_scheme_protocol("sonora", move |_ctx, request| {
            let uri_str = request.uri().to_string();
            // 解析封面哈希与尺寸参数：sonora://localhost/cover/<hash>?size=thumb|full
            let path_part = request.uri().path().trim_start_matches('/');
            let query = request.uri().query().unwrap_or("");
            let is_full = query.contains("size=full");
            let suffix = if is_full { "full" } else { "thumb" };

            if let Some(raw_hash) = path_part.strip_prefix("cover/") {
                let clean_hash: String = raw_hash
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect();
                if !clean_hash.is_empty() {
                    let file_path = covers_dir_for_proto.join(format!("{clean_hash}_{suffix}.jpg"));
                    if let Ok(bytes) = fs::read(&file_path) {
                        return Response::builder()
                            .status(200)
                            .header("Content-Type", "image/jpeg")
                            .header("Cache-Control", "public, max-age=31536000")
                            .body(bytes)
                            .unwrap();
                    }
                }
            }

            let _ = uri_str;
            Response::builder()
                .status(404)
                .header("Content-Type", "text/plain")
                .body(Vec::new())
                .unwrap()
        })
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let app_for_meter = app_handle.clone();
            let analyzer = AudioAnalyzer::spawn(move |frame| {
                let _ = app_for_meter.emit("audio://meter", frame);
            });

            let smtc_slot = Arc::new(Mutex::new(None));
            let events = TauriControllerEvents {
                app: app_handle.clone(),
                smtc: Arc::clone(&smtc_slot),
                last_smtc_key: Arc::new(Mutex::new((None, PlaybackStatus::Stopped))),
            };

            let dj_exclude_ids = Arc::new(Mutex::new(std::collections::HashSet::new()));
            let controller = AudioController::spawn(
                config.clone(),
                db.clone(),
                analyzer.clone(),
                Arc::clone(&dj_exclude_ids),
                events,
            );

            // 初始化 Windows SMTC 桥接
            if let Some(main_win) = app.get_webview_window("main") {
                let bridge = SmtcBridge::init(&main_win, controller.clone(), covers_dir_for_smtc);
                *smtc_slot.lock() = Some(bridge);
            }

            // 恢复上次播放队列与精确进度（暂停待命状态，绝不突然外放）
            let cfg_snapshot = config.get();
            if !cfg_snapshot.last_queue.is_empty() {
                if let Ok(restored) = db.get_tracks_by_ids(&cfg_snapshot.last_queue) {
                    if !restored.is_empty() {
                        controller.send(PlayerCommand::RestoreSession {
                            tracks: restored,
                            track_id: cfg_snapshot.last_track_id,
                            position_ms: cfg_snapshot.last_position_ms,
                        });
                    }
                }
            }

            // 注册系统托盘与关闭拦截
            let _ = setup_tray(&app_handle, controller.clone(), quitting_for_tray);
            if let Some(main_win) = app.get_webview_window("main") {
                let cfg_for_close = config.clone();
                let ctrl_for_close = controller.clone();
                let win_clone = main_win.clone();
                main_win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        if quitting_for_win.load(Ordering::SeqCst) {
                            return;
                        }
                        if cfg_for_close.get().minimize_to_tray {
                            api.prevent_close();
                            let _ = win_clone.hide();
                        } else {
                            ctrl_for_close.send(PlayerCommand::Shutdown);
                        }
                    }
                });
            }

            app.manage(AppState {
                paths,
                config,
                db,
                controller,
                analyzer,
                scanning: Arc::new(AtomicBool::new(false)),
                analyzing: Arc::new(AtomicBool::new(false)),
                dj_exclude_ids,
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::update_settings,
            commands::get_library_overview,
            commands::add_music_folder,
            commands::remove_music_folder,
            commands::rescan_library,
            commands::get_albums,
            commands::get_album_tracks,
            commands::get_artists,
            commands::get_artist_tracks,
            commands::get_all_tracks,
            commands::get_folder_tree,
            commands::get_folder_tracks,
            commands::get_playlists,
            commands::create_playlist,
            commands::rename_playlist,
            commands::delete_playlist,
            commands::add_tracks_to_playlist,
            commands::remove_track_from_playlist,
            commands::get_playlist_tracks,
            commands::get_favorite_ids,
            commands::get_favorite_tracks,
            commands::toggle_favorite,
            commands::set_tracks_favorite,
            commands::get_lyrics,
            commands::import_dropped_paths,
            commands::play_tracks,
            commands::toggle_play,
            commands::pause_playback,
            commands::resume_playback,
            commands::next_track,
            commands::prev_track,
            commands::seek_to,
            commands::get_audio_devices,
            commands::set_output_device,
            commands::set_output_mode,
            commands::set_exclusive_delivery,
            commands::set_bit_perfect_lock,
            commands::set_volume,
            commands::set_muted,
            commands::set_repeat_mode,
            commands::set_shuffle,
            commands::set_shuffle_mode,
            commands::get_analysis_status,
            commands::start_acoustic_analysis,
            commands::generate_dj_set,
            commands::play_dj_tracks,
            commands::release_audio_for_speech,
            commands::update_dj_settings,
            commands::get_spotify_status,
            commands::spotify_save_client_id,
            commands::spotify_login,
            commands::spotify_disconnect,
            commands::spotify_get_playlists,
            commands::spotify_sync_playlist_to_local,
            commands::pick_import_file,
            commands::import_spotify_file_to_local,
            commands::reorder_queue,
            commands::remove_from_queue,
            commands::clear_queue,
            commands::get_player_snapshot,
            commands::set_meter_visible,
            commands::pick_music_folder,
        ])
        .run(tauri::generate_context!())
        .expect("运行 Sonora 应用程序失败");
}
