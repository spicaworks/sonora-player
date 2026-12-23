const invoke = (...args) => window.__TAURI__.core.invoke(...args);
const listen = (...args) => window.__TAURI__.event.listen(...args);

export const api = {
  // 曲库与设置
  getSettings: () => invoke('get_settings'),
  updateSettings: (payload) => invoke('update_settings', payload),
  getLibraryOverview: () => invoke('get_library_overview'),
  addMusicFolder: (folderPath) => invoke('add_music_folder', { folderPath }),
  removeMusicFolder: (folderPath) => invoke('remove_music_folder', { folderPath }),
  rescanLibrary: () => invoke('rescan_library'),
  getAlbums: (query = null) => invoke('get_albums', { query }),
  getAlbumTracks: (album, albumArtist) => invoke('get_album_tracks', { album, albumArtist }),
  getArtists: (query = null) => invoke('get_artists', { query }),
  getArtistTracks: (artist) => invoke('get_artist_tracks', { artist }),
  getAllTracks: (query = null) => invoke('get_all_tracks', { query }),
  getFolderTree: () => invoke('get_folder_tree'),
  getFolderTracks: (folderDir, recursive = true) => invoke('get_folder_tracks', { folderDir, recursive }),
  getPlaylists: () => invoke('get_playlists'),
  createPlaylist: (name) => invoke('create_playlist', { name }),
  renamePlaylist: (id, newName) => invoke('rename_playlist', { id, newName }),
  deletePlaylist: (id) => invoke('delete_playlist', { id }),
  addTracksToPlaylist: (playlistId, trackIds) => invoke('add_tracks_to_playlist', { playlistId, trackIds }),
  removeTrackFromPlaylist: (playlistId, position) => invoke('remove_track_from_playlist', { playlistId, position }),
  getPlaylistTracks: (playlistId) => invoke('get_playlist_tracks', { playlistId }),
  getFavoriteIds: () => invoke('get_favorite_ids'),
  getFavoriteTracks: (query = null) => invoke('get_favorite_tracks', { query }),
  toggleFavorite: (trackId) => invoke('toggle_favorite', { trackId }),
  setTracksFavorite: (trackIds, favorited) => invoke('set_tracks_favorite', { trackIds, favorited }),
  getLyrics: (trackId) => invoke('get_lyrics', { trackId }),
  importDroppedPaths: (paths, playImmediately = true) => invoke('import_dropped_paths', { paths, playImmediately }),

  // 播控与音频设备
  playTracks: (trackIds, startIndex = 0) => invoke('play_tracks', { trackIds, startIndex }),
  togglePlay: () => invoke('toggle_play'),
  pause: () => invoke('pause_playback'),
  resume: () => invoke('resume_playback'),
  nextTrack: () => invoke('next_track'),
  prevTrack: () => invoke('prev_track'),
  seekTo: (positionMs) => invoke('seek_to', { positionMs: Math.round(positionMs) }),
  getAudioDevices: () => invoke('get_audio_devices'),
  setOutputDevice: (deviceId) => invoke('set_output_device', { deviceId }),
  setOutputMode: (mode) => invoke('set_output_mode', { mode }),
  setExclusiveDelivery: (delivery) => invoke('set_exclusive_delivery', { delivery }),
  setBitPerfectLock: (locked) => invoke('set_bit_perfect_lock', { locked }),
  setVolume: (volume) => invoke('set_volume', { volume }),
  setMuted: (muted) => invoke('set_muted', { muted }),
  setRepeatMode: (mode) => invoke('set_repeat_mode', { mode }),
  setShuffle: (shuffle) => invoke('set_shuffle', { shuffle }),
  setShuffleMode: (mode) => invoke('set_shuffle_mode', { mode }),
  getAnalysisStatus: () => invoke('get_analysis_status'),
  startAcousticAnalysis: () => invoke('start_acoustic_analysis'),
  generateDjSet: (vibe, playNow = true, waitForSpeech = false) => invoke('generate_dj_set', { vibe, playNow, waitForSpeech }),
  playDjTracks: (trackIds, startIndex = 0, vibe = null) => invoke('play_dj_tracks', { trackIds, startIndex, vibe }),
  releaseAudioForSpeech: () => invoke('release_audio_for_speech'),
  updateDjSettings: ({ voiceEnabled = null, continuous = null, llmEndpoint = null, llmModel = null, llmApiKey = null }) =>
    invoke('update_dj_settings', { voiceEnabled, continuous, llmEndpoint, llmModel, llmApiKey }),
  getSpotifyStatus: () => invoke('get_spotify_status'),
  spotifySaveClientId: (clientId) => invoke('spotify_save_client_id', { clientId }),
  spotifyLogin: (clientId = null) => invoke('spotify_login', { clientId }),
  spotifyDisconnect: () => invoke('spotify_disconnect'),
  spotifyGetPlaylists: () => invoke('spotify_get_playlists'),
  spotifySyncPlaylistToLocal: (playlistId, playlistName, isLikedSongs) =>
    invoke('spotify_sync_playlist_to_local', { playlistId, playlistName, isLikedSongs }),
  pickImportFile: () => invoke('pick_import_file'),
  importSpotifyFileToLocal: (filePath) => invoke('import_spotify_file_to_local', { filePath }),
  reorderQueue: (fromIndex, toIndex) => invoke('reorder_queue', { fromIndex, toIndex }),
  removeFromQueue: (index) => invoke('remove_from_queue', { index }),
  clearQueue: () => invoke('clear_queue'),
  getPlayerSnapshot: () => invoke('get_player_snapshot'),
  setMeterVisible: (visible) => invoke('set_meter_visible', { visible }),

  // 对话框与事件
  pickMusicFolder: () => invoke('pick_music_folder'),
  listen,
};

export function coverUrl(hash, size = 'thumb') {
  if (!hash) return null;
  // Windows WebView2 中 Tauri v2 自定义协议映射为 http://<scheme>.localhost/
  return `http://sonora.localhost/cover/${hash}?size=${size}`;
}

export function formatDuration(ms) {
  if (!ms || ms < 0) return '00:00';
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export function formatSpecBadge(track) {
  if (!track) return '';
  if (track.bit_depth === 1) {
    return `${track.format}`;
  }
  const khz = (track.sample_rate / 1000).toFixed(track.sample_rate % 1000 === 0 ? 0 : 1);
  return `${track.format} ${track.bit_depth}/${khz}k`;
}

export function escapeHtml(str) {
  if (str == null) return '';
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

export function heartSvg(className = 'heart-icon') {
  return `<svg viewBox="0 0 24 24" class="${className}" aria-hidden="true"><path d="M12 20.6l-1.45-1.32C5.4 14.66 2 11.58 2 7.8 2 4.72 4.42 2.4 7.5 2.4c1.74 0 3.41.81 4.5 2.09C13.09 3.21 14.76 2.4 16.5 2.4 19.58 2.4 22 4.72 22 7.8c0 3.78-3.4 6.86-8.55 11.49L12 20.6z"/></svg>`;
}
