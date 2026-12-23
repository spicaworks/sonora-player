use crate::audio::analyzer::AudioAnalyzer;
use crate::audio::controller::{AudioController, PlayerCommand, PlayerSnapshot};
use crate::audio::features::{run_background_analysis, AnalysisProgress};
use crate::audio::wasapi_engine::list_output_devices;
use crate::audio::AudioDeviceInfo;
use crate::config::{
    AppConfig, AppPaths, ConfigManager, ExclusiveDeliveryMode, OutputMode, RepeatMode, ShuffleMode,
};
use crate::intelligence::dj::{curate_dj_set, polish_dj_script_with_llm, DjSet, DjVibe};
use crate::library::db::{
    AlbumSummary, ArtistSummary, FolderNode, LibraryDb, LibraryOverview, PlaylistRecord,
    TrackRecord,
};
use crate::library::lyrics::{load_lyrics_for_track, LyricsPayload};
use crate::library::scanner::{import_paths_to_tracks, scan_folders, ScanResult};
use crate::spotify::matcher::{
    match_tracks_to_local, parse_spotify_csv, parse_spotify_json, SpotifyMatchReport,
};
use crate::spotify::oauth::{
    disconnect as spotify_oauth_disconnect, fetch_playlist_tracks, fetch_user_playlists,
    load_status_summary, start_pkce_login, SpotifyPlaylistSummary, SpotifyStatus,
};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

pub struct AppState {
    pub paths: AppPaths,
    pub config: ConfigManager,
    pub db: LibraryDb,
    pub controller: AudioController,
    pub analyzer: AudioAnalyzer,
    pub scanning: Arc<AtomicBool>,
    pub analyzing: Arc<AtomicBool>,
    pub dj_exclude_ids: Arc<Mutex<HashSet<i64>>>,
}

#[derive(serde::Serialize)]
pub struct AnalysisStatus {
    pub analyzing: bool,
    pub analyzed_tracks: u32,
    pub total_tracks: u32,
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> AppConfig {
    let mut cfg = state.config.get();
    // 绝不把 LLM API Key 明文下发给前端视图，仅返回脱敏占位状态
    if cfg.dj_llm_api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
        cfg.dj_llm_api_key = Some("********".to_string());
    }
    cfg
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    theme: Option<String>,
    minimize_to_tray: Option<bool>,
) -> Result<AppConfig, String> {
    state.config.update(|c| {
        if let Some(t) = theme {
            c.theme = t;
        }
        if let Some(m) = minimize_to_tray {
            c.minimize_to_tray = m;
        }
    })
}

#[tauri::command]
pub fn get_library_overview(state: State<'_, AppState>) -> Result<LibraryOverview, String> {
    let folders = state.config.get().music_folders;
    state.db.get_overview(folders)
}

#[tauri::command]
pub fn add_music_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder_path: String,
) -> Result<ScanResult, String> {
    let clean = folder_path.trim().to_string();
    if clean.is_empty() || !Path::new(&clean).is_dir() {
        return Err("无效的音乐文件夹路径".to_string());
    }
    let cfg = state.config.update(|c| {
        if !c
            .music_folders
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&clean))
        {
            c.music_folders.push(clean);
        }
    })?;
    run_scan_internal(&app, &state, &cfg.music_folders)
}

#[tauri::command]
pub fn remove_music_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    folder_path: String,
) -> Result<ScanResult, String> {
    let cfg = state.config.update(|c| {
        c.music_folders
            .retain(|f| !f.eq_ignore_ascii_case(&folder_path));
    })?;
    run_scan_internal(&app, &state, &cfg.music_folders)
}

#[tauri::command]
pub fn rescan_library(app: AppHandle, state: State<'_, AppState>) -> Result<ScanResult, String> {
    let folders = state.config.get().music_folders;
    run_scan_internal(&app, &state, &folders)
}

fn run_scan_internal(
    app: &AppHandle,
    state: &AppState,
    folders: &[String],
) -> Result<ScanResult, String> {
    if state
        .scanning
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("曲库正在扫描中，请稍候".to_string());
    }
    let result = scan_folders(&state.db, &state.paths.covers_dir, folders, |prog| {
        let _ = app.emit("library://scan-progress", prog);
    });
    state.scanning.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
pub fn get_albums(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<AlbumSummary>, String> {
    state.db.get_albums(query.as_deref())
}

#[tauri::command]
pub fn get_album_tracks(
    state: State<'_, AppState>,
    album: String,
    album_artist: String,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_album_tracks(&album, &album_artist)
}

#[tauri::command]
pub fn get_artists(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<ArtistSummary>, String> {
    state.db.get_artists(query.as_deref())
}

#[tauri::command]
pub fn get_artist_tracks(
    state: State<'_, AppState>,
    artist: String,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_artist_tracks(&artist)
}

#[tauri::command]
pub fn get_all_tracks(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_all_tracks(query.as_deref())
}

#[tauri::command]
pub fn get_folder_tree(state: State<'_, AppState>) -> Result<Vec<FolderNode>, String> {
    let roots = state.config.get().music_folders;
    state.db.get_folder_tree(&roots)
}

#[tauri::command]
pub fn get_folder_tracks(
    state: State<'_, AppState>,
    folder_dir: String,
    recursive: bool,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_folder_tracks(&folder_dir, recursive)
}

#[tauri::command]
pub fn get_playlists(state: State<'_, AppState>) -> Result<Vec<PlaylistRecord>, String> {
    state.db.get_playlists()
}

#[tauri::command]
pub fn create_playlist(
    state: State<'_, AppState>,
    name: String,
) -> Result<PlaylistRecord, String> {
    state.db.create_playlist(&name)
}

#[tauri::command]
pub fn rename_playlist(
    state: State<'_, AppState>,
    id: i64,
    new_name: String,
) -> Result<(), String> {
    state.db.rename_playlist(id, &new_name)
}

#[tauri::command]
pub fn delete_playlist(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    state.db.delete_playlist(id)
}

#[tauri::command]
pub fn add_tracks_to_playlist(
    state: State<'_, AppState>,
    playlist_id: i64,
    track_ids: Vec<i64>,
) -> Result<(), String> {
    state.db.add_tracks_to_playlist(playlist_id, &track_ids)
}

#[tauri::command]
pub fn remove_track_from_playlist(
    state: State<'_, AppState>,
    playlist_id: i64,
    position: i64,
) -> Result<(), String> {
    state.db.remove_track_from_playlist(playlist_id, position)
}

#[tauri::command]
pub fn get_playlist_tracks(
    state: State<'_, AppState>,
    playlist_id: i64,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_playlist_tracks(playlist_id)
}

#[tauri::command]
pub fn get_favorite_ids(state: State<'_, AppState>) -> Result<Vec<i64>, String> {
    state.db.get_favorite_track_ids()
}

#[tauri::command]
pub fn get_favorite_tracks(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<TrackRecord>, String> {
    state.db.get_favorite_tracks(query.as_deref())
}

#[tauri::command]
pub fn toggle_favorite(state: State<'_, AppState>, track_id: i64) -> Result<bool, String> {
    state.db.toggle_favorite(track_id)
}

#[tauri::command]
pub fn set_tracks_favorite(
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
    favorited: bool,
) -> Result<usize, String> {
    state.db.set_tracks_favorite(&track_ids, favorited)
}

#[tauri::command]
pub fn get_lyrics(state: State<'_, AppState>, track_id: i64) -> Result<Option<LyricsPayload>, String> {
    let Some(track) = state.db.get_track_by_id(track_id)? else {
        return Ok(None);
    };
    Ok(load_lyrics_for_track(
        Path::new(&track.file_path),
        track.cue_path.as_deref().map(Path::new),
        &track.title,
    ))
}

#[tauri::command]
pub fn import_dropped_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
    play_immediately: bool,
) -> Result<Vec<TrackRecord>, String> {
    let tracks = import_paths_to_tracks(&state.db, &state.paths.covers_dir, &paths)?;
    if play_immediately && !tracks.is_empty() {
        state.controller.send(PlayerCommand::PlayTracks {
            tracks: tracks.clone(),
            start_index: 0,
            initial_position_ms: 0,
        });
    }
    Ok(tracks)
}

#[tauri::command]
pub fn play_tracks(
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
    start_index: usize,
) -> Result<(), String> {
    let tracks = state.db.get_tracks_by_ids(&track_ids)?;
    if tracks.is_empty() {
        return Err("未找到可播放的曲目".to_string());
    }
    state.controller.send(PlayerCommand::PlayTracks {
        tracks,
        start_index,
        initial_position_ms: 0,
    });
    Ok(())
}

#[tauri::command]
pub fn toggle_play(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::TogglePlay);
}

#[tauri::command]
pub fn pause_playback(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::Pause);
}

#[tauri::command]
pub fn resume_playback(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::Resume);
}

#[tauri::command]
pub fn next_track(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::Next);
}

#[tauri::command]
pub fn prev_track(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::Prev);
}

#[tauri::command]
pub fn seek_to(state: State<'_, AppState>, position_ms: u64) {
    state.controller.send(PlayerCommand::Seek(position_ms));
}

#[tauri::command]
pub fn get_audio_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    list_output_devices()
}

#[tauri::command]
pub fn set_output_device(state: State<'_, AppState>, device_id: Option<String>) {
    state.controller.send(PlayerCommand::SetOutputDevice(device_id));
}

#[tauri::command]
pub fn set_output_mode(state: State<'_, AppState>, mode: OutputMode) {
    state.controller.send(PlayerCommand::SetOutputMode(mode));
}

#[tauri::command]
pub fn set_exclusive_delivery(state: State<'_, AppState>, delivery: ExclusiveDeliveryMode) {
    state
        .controller
        .send(PlayerCommand::SetExclusiveDelivery(delivery));
}

#[tauri::command]
pub fn set_bit_perfect_lock(state: State<'_, AppState>, locked: bool) {
    state.controller.send(PlayerCommand::SetBitPerfectLock(locked));
}

#[tauri::command]
pub fn set_volume(state: State<'_, AppState>, volume: f32) {
    state.controller.send(PlayerCommand::SetVolume(volume));
}

#[tauri::command]
pub fn set_muted(state: State<'_, AppState>, muted: bool) {
    state.controller.send(PlayerCommand::SetMuted(muted));
}

#[tauri::command]
pub fn set_repeat_mode(state: State<'_, AppState>, mode: RepeatMode) {
    state.controller.send(PlayerCommand::SetRepeatMode(mode));
}

#[tauri::command]
pub fn set_shuffle(state: State<'_, AppState>, shuffle: bool) {
    state.controller.send(PlayerCommand::SetShuffle(shuffle));
}

#[tauri::command]
pub fn set_shuffle_mode(state: State<'_, AppState>, mode: ShuffleMode) {
    state.controller.send(PlayerCommand::SetShuffleMode(mode));
}

#[tauri::command]
pub fn get_analysis_status(state: State<'_, AppState>) -> Result<AnalysisStatus, String> {
    let (analyzed_tracks, total_tracks) = state.db.count_analyzed_tracks()?;
    Ok(AnalysisStatus {
        analyzing: state.analyzing.load(Ordering::SeqCst),
        analyzed_tracks,
        total_tracks,
    })
}

#[tauri::command]
pub fn start_acoustic_analysis(app: AppHandle, state: State<'_, AppState>) -> Result<bool, String> {
    if state
        .analyzing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(false);
    }
    let db = state.db.clone();
    let flag = Arc::clone(&state.analyzing);
    std::thread::Builder::new()
        .name("sonora-acoustic-analyzer".into())
        .spawn(move || {
            run_background_analysis(&db, flag, |prog: AnalysisProgress| {
                let _ = app.emit("library://analysis-progress", prog);
            });
        })
        .map_err(|e| format!("启动后台声学分析线程失败: {e}"))?;
    Ok(true)
}

#[tauri::command]
pub async fn generate_dj_set(
    state: State<'_, AppState>,
    vibe: String,
    play_now: bool,
    wait_for_speech: bool,
) -> Result<DjSet, String> {
    let all_tracks = state.db.get_all_tracks(None)?;
    let features = state.db.get_track_features_map()?;
    let history = state.db.get_play_history_map()?;
    let taste = state.db.get_spotify_taste_map()?;
    let exclude = state.dj_exclude_ids.lock().clone();

    let requested_vibe = DjVibe::from_str_or_auto(&vibe);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(777);

    let mut set = curate_dj_set(
        &all_tracks,
        &features,
        &history,
        &taste,
        requested_vibe,
        &exclude,
        seed,
    )?;

    // 若用户配置了可选 OpenAI 兼容端点，尝试润色导赏文案
    let cfg = state.config.get();
    if let (Some(ep), Some(mdl)) = (cfg.dj_llm_endpoint.as_deref(), cfg.dj_llm_model.as_deref()) {
        polish_dj_script_with_llm(ep, mdl, cfg.dj_llm_api_key.as_deref(), &mut set).await;
    }

    {
        let mut ex = state.dj_exclude_ids.lock();
        for ct in &set.tracks {
            ex.insert(ct.track.id);
        }
        if ex.len() > (all_tracks.len() * 3 / 4).max(8) {
            ex.clear();
        }
    }

    let _ = state.config.update(|c| c.dj_vibe = vibe);

    if play_now && !set.tracks.is_empty() {
        let tracks: Vec<TrackRecord> = set.tracks.iter().map(|c| c.track.clone()).collect();
        state.controller.send(PlayerCommand::PlayDjSet {
            tracks,
            start_index: 0,
            vibe: set.vibe_resolved.clone(),
            start_paused_for_speech: wait_for_speech,
        });
    }

    Ok(set)
}

#[tauri::command]
pub fn play_dj_tracks(
    state: State<'_, AppState>,
    track_ids: Vec<i64>,
    start_index: usize,
    vibe: Option<String>,
) -> Result<(), String> {
    let tracks = state.db.get_tracks_by_ids(&track_ids)?;
    if tracks.is_empty() {
        return Err("未找到可播放的曲目".to_string());
    }
    let resolved_vibe = vibe.unwrap_or_else(|| state.config.get().dj_vibe);
    state.controller.send(PlayerCommand::PlayDjSet {
        tracks,
        start_index,
        vibe: resolved_vibe,
        start_paused_for_speech: false,
    });
    Ok(())
}

#[tauri::command]
pub fn release_audio_for_speech(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::ReleaseOutputForSpeech);
}

#[tauri::command]
pub fn update_dj_settings(
    state: State<'_, AppState>,
    voice_enabled: Option<bool>,
    continuous: Option<bool>,
    llm_endpoint: Option<String>,
    llm_model: Option<String>,
    llm_api_key: Option<String>,
) -> Result<(), String> {
    state.config.update(|c| {
        if let Some(v) = voice_enabled {
            c.dj_voice_enabled = v;
        }
        if let Some(cont) = continuous {
            c.dj_continuous = cont;
        }
        if let Some(ep) = llm_endpoint {
            let trimmed = ep.trim().to_string();
            c.dj_llm_endpoint = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(m) = llm_model {
            let trimmed = m.trim().to_string();
            c.dj_llm_model = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(k) = llm_api_key {
            if k != "********" {
                let trimmed = k.trim().to_string();
                c.dj_llm_api_key = if trimmed.is_empty() { None } else { Some(trimmed) };
            }
        }
    })?;
    if let Some(cont) = continuous {
        state.controller.send(PlayerCommand::SetDjContinuous(cont));
    }
    Ok(())
}

#[tauri::command]
pub fn get_spotify_status(state: State<'_, AppState>) -> SpotifyStatus {
    let cfg = state.config.get();
    let taste_count = state.db.get_spotify_taste_map().map(|m| m.len()).unwrap_or(0);
    load_status_summary(
        &state.paths.spotify_token_path,
        cfg.spotify_client_id.as_deref(),
        taste_count,
    )
}

#[tauri::command]
pub fn spotify_save_client_id(
    state: State<'_, AppState>,
    client_id: String,
) -> Result<SpotifyStatus, String> {
    let clean = client_id.trim().to_string();
    let cfg = state.config.update(|c| {
        c.spotify_client_id = if clean.is_empty() { None } else { Some(clean) };
    })?;
    let taste_count = state.db.get_spotify_taste_map().map(|m| m.len()).unwrap_or(0);
    Ok(load_status_summary(
        &state.paths.spotify_token_path,
        cfg.spotify_client_id.as_deref(),
        taste_count,
    ))
}

#[tauri::command]
pub async fn spotify_login(
    state: State<'_, AppState>,
    client_id: Option<String>,
) -> Result<SpotifyStatus, String> {
    let cid = if let Some(c) = client_id.filter(|s| !s.trim().is_empty()) {
        let trimmed = c.trim().to_string();
        let _ = state
            .config
            .update(|cfg| cfg.spotify_client_id = Some(trimmed.clone()));
        trimmed
    } else {
        state
            .config
            .get()
            .spotify_client_id
            .ok_or_else(|| "请先输入 Spotify Client ID".to_string())?
    };

    let mut status = start_pkce_login(&state.paths.spotify_token_path, &cid).await?;
    status.taste_artist_count = state.db.get_spotify_taste_map().map(|m| m.len()).unwrap_or(0);
    Ok(status)
}

#[tauri::command]
pub fn spotify_disconnect(state: State<'_, AppState>) -> Result<SpotifyStatus, String> {
    spotify_oauth_disconnect(&state.paths.spotify_token_path)?;
    Ok(get_spotify_status(state))
}

#[tauri::command]
pub async fn spotify_get_playlists(
    state: State<'_, AppState>,
) -> Result<Vec<SpotifyPlaylistSummary>, String> {
    let cid = state
        .config
        .get()
        .spotify_client_id
        .ok_or_else(|| "缺少 Spotify Client ID".to_string())?;
    fetch_user_playlists(&state.paths.spotify_token_path, &cid).await
}

#[tauri::command]
pub async fn spotify_sync_playlist_to_local(
    state: State<'_, AppState>,
    playlist_id: String,
    playlist_name: String,
    is_liked_songs: bool,
) -> Result<SpotifyMatchReport, String> {
    let cid = state
        .config
        .get()
        .spotify_client_id
        .ok_or_else(|| "缺少 Spotify Client ID".to_string())?;
    let ext_tracks = fetch_playlist_tracks(
        &state.paths.spotify_token_path,
        &cid,
        &playlist_id,
        is_liked_songs,
    )
    .await?;

    persist_spotify_match_result(&state.db, &playlist_name, &ext_tracks)
}

#[tauri::command]
pub async fn pick_import_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(pick_import_file_win32)
        .await
        .map_err(|e| format!("文件选择任务异常: {e}"))?
}

#[tauri::command]
pub fn import_spotify_file_to_local(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<SpotifyMatchReport, String> {
    let p = Path::new(&file_path);
    let bytes = std::fs::read(p).map_err(|e| format!("读取导入文件失败: {e}"))?;
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext_tracks = if ext == "json" {
        parse_spotify_json(&bytes)?
    } else {
        parse_spotify_csv(&bytes)?
    };
    let name = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Spotify 导入歌单");
    persist_spotify_match_result(&state.db, name, &ext_tracks)
}

fn persist_spotify_match_result(
    db: &LibraryDb,
    source_name: &str,
    ext_tracks: &[crate::spotify::matcher::SpotifyExternalTrack],
) -> Result<SpotifyMatchReport, String> {
    let local = db.get_all_tracks(None)?;
    let (mut report, taste) = match_tracks_to_local(source_name, ext_tracks, &local);
    let _ = db.upsert_spotify_taste_batch(&taste);

    if !report.matched_tracks.is_empty() {
        let base_name = format!("Spotify · {source_name}");
        let mut target_name = base_name.clone();
        let existing = db.get_playlists().unwrap_or_default();
        if existing.iter().any(|p| p.name.eq_ignore_ascii_case(&target_name)) {
            let ts = crate::library::db::now_unix_secs() % 10000;
            target_name = format!("{base_name} ({ts})");
        }
        if let Ok(pl) = db.create_playlist(&target_name) {
            let ids: Vec<i64> = report
                .matched_tracks
                .iter()
                .map(|m| m.matched_track.id)
                .collect();
            let _ = db.add_tracks_to_playlist(pl.id, &ids);
            report.created_playlist_id = Some(pl.id);
            report.playlist_name = target_name;
        }
    }

    Ok(report)
}

#[tauri::command]
pub fn reorder_queue(state: State<'_, AppState>, from_index: usize, to_index: usize) {
    state.controller.send(PlayerCommand::ReorderQueue {
        from_index,
        to_index,
    });
}

#[tauri::command]
pub fn remove_from_queue(state: State<'_, AppState>, index: usize) {
    state.controller.send(PlayerCommand::RemoveFromQueue(index));
}

#[tauri::command]
pub fn clear_queue(state: State<'_, AppState>) {
    state.controller.send(PlayerCommand::ClearQueue);
}

#[tauri::command]
pub fn get_player_snapshot(state: State<'_, AppState>) -> PlayerSnapshot {
    state.controller.snapshot()
}

#[tauri::command]
pub fn set_meter_visible(state: State<'_, AppState>, visible: bool) {
    state.analyzer.set_ui_visible(visible);
}

/// 调用 Windows 原生 COM IFileOpenDialog 选择文件夹（零 rfd 外部构建脚本依赖）
#[tauri::command]
pub async fn pick_music_folder() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| pick_music_folder_win32())
        .await
        .map_err(|e| format!("文件夹选择任务异常: {e}"))?
}

fn pick_music_folder_win32() -> Result<Option<String>, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };

    unsafe {
        let need_uninit = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)
                    .map_err(|e| format!("创建原生文件夹选择框失败: {e}"))?;
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ = dialog.SetOptions(
                opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
            );
            let title_w: Vec<u16> = OsStr::new("选择高解析音乐目录")
                .encode_wide()
                .chain(Some(0))
                .collect();
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));

            if let Err(err) = dialog.Show(None) {
                if err.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(format!("打开文件夹选择框失败: {err}"));
            }

            let item = dialog
                .GetResult()
                .map_err(|e| format!("获取选中目录失败: {e}"))?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("读取目录路径失败: {e}"))?;
            let path = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            if path.is_empty() {
                Ok(None)
            } else {
                Ok(Some(path))
            }
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

fn pick_import_file_win32() -> Result<Option<String>, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };

    unsafe {
        let need_uninit = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)
                    .map_err(|e| format!("创建文件选择框失败: {e}"))?;
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);

            let label: Vec<u16> = OsStr::new("Spotify 导出歌单 (CSV / JSON)")
                .encode_wide()
                .chain(Some(0))
                .collect();
            let pat: Vec<u16> = OsStr::new("*.csv;*.json")
                .encode_wide()
                .chain(Some(0))
                .collect();
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(label.as_ptr()),
                pszSpec: PCWSTR(pat.as_ptr()),
            }];
            let _ = dialog.SetFileTypes(&filters);

            let title_w: Vec<u16> = OsStr::new("选择 Exportify CSV 或 Spotify JSON 文件")
                .encode_wide()
                .chain(Some(0))
                .collect();
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));

            if let Err(err) = dialog.Show(None) {
                if err.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(format!("打开文件选择框失败: {err}"));
            }

            let item = dialog
                .GetResult()
                .map_err(|e| format!("获取选中文件失败: {e}"))?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("读取文件路径失败: {e}"))?;
            let path = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            if path.is_empty() {
                Ok(None)
            } else {
                Ok(Some(path))
            }
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}
