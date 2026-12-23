export const state = {
  theme: 'dark',
  nav: 'albums', // 'albums' | 'artists' | 'tracks' | 'favorites' | 'folders' | 'playlist' | 'dj' | 'spotify'
  subView: null, // { type: 'album', album, albumArtist } | { type: 'artist', artist }
  activePlaylistId: null,
  activeFolderPath: null,
  searchQuery: '',
  playlists: [],
  favoriteIds: new Set(),
  overview: { track_count: 0, album_count: 0, artist_count: 0, favorite_count: 0, folders: [] },
  player: {
    status: 'stopped',
    current_track: null,
    queue: [],
    queue_index: null,
    position_ms: 0,
    duration_ms: 0,
    output_device_id: null,
    output_device_name: null,
    output_mode: 'exclusive',
    bit_perfect_lock: true,
    volume: 1.0,
    muted: false,
    supports_hardware_volume: false,
    repeat_mode: 'off',
    shuffle: false,
    shuffle_mode: 'off',
    dj_active: false,
    smart_added_ids: [],
    signal_path: { quality: 'idle', summary_badge: 'WASAPI 就绪', stages: [] },
    last_error: null,
  },
  djSet: null,
  spotifyStatus: null,
  analysisStatus: { analyzing: false, analyzed_tracks: 0, total_tracks: 0 },
  immersiveOpen: false,
  popoverOpen: false,
  queueOpen: false,
  vizMode: 'spectrum', // 'spectrum' | 'vu'
};

const listeners = new Set();

export function subscribe(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function notify(topic) {
  for (const fn of listeners) {
    fn(topic, state);
  }
}
