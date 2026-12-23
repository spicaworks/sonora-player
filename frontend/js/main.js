import { api, coverUrl, escapeHtml, formatDuration } from './api.js';
import { state } from './state.js';
import { updateAmbientFromCover } from './color-extract.js';
import { initLibraryView } from './views/library.js';
import { initQueueView } from './views/queue.js';
import { initImmersiveView } from './views/immersive.js';
import { initVisualizer } from './views/visualizer.js';
import { initSignalPathPopover } from './views/signal-path.js';
import { initDjView } from './views/dj.js';
import { initSpotifyView } from './views/spotify.js';

const toastStack = document.getElementById('toast-stack');
const modalBackdrop = document.getElementById('modal-backdrop');
const modalCard = document.getElementById('modal-card');

function showToast(message, type = 'info') {
  const el = document.createElement('div');
  el.className = `toast-item ${type}`;
  el.textContent = message;
  toastStack.appendChild(el);
  setTimeout(() => el.remove(), 4600);
}

function closeModal() {
  modalBackdrop.classList.add('hidden');
  modalCard.innerHTML = '';
}
modalBackdrop?.addEventListener('click', (e) => {
  if (e.target === modalBackdrop) closeModal();
});

async function openCreatePlaylistModal() {
  modalCard.innerHTML = `
    <div class="modal-title">新建自定义歌单</div>
    <input id="modal-pl-name" class="modal-input" placeholder="输入歌单名称..." />
    <div class="modal-actions">
      <button id="modal-cancel" class="btn-subtle" style="flex:0 0 auto;white-space:nowrap;">取消</button>
      <button id="modal-confirm" class="btn-primary">创建</button>
    </div>
  `;
  modalBackdrop.classList.remove('hidden');
  const inp = document.getElementById('modal-pl-name');
  inp.focus();
  document.getElementById('modal-cancel').onclick = closeModal;
  const submit = async () => {
    const val = inp.value.trim();
    if (!val) return;
    try {
      await api.createPlaylist(val);
      closeModal();
      await refreshSidebar();
    } catch (e) {
      showToast(String(e), 'warn');
    }
  };
  document.getElementById('modal-confirm').onclick = submit;
  inp.onkeydown = (e) => { if (e.key === 'Enter') submit(); };
}

async function openAddToPlaylistModal(trackIds) {
  const pls = await api.getPlaylists();
  if (!pls.length) {
    showToast('请先在左侧边栏创建一个歌单');
    return;
  }
  modalCard.innerHTML = `
    <div class="modal-title">添加到歌单（${trackIds.length} 首）</div>
    <div style="display:flex;flex-direction:column;gap:6px;max-height:240px;overflow-y:auto;margin-bottom:14px;">
      ${pls
        .map(
          (p) => `
          <button class="nav-item pick-pl-btn" data-pid="${p.id}">
            <span>♪ ${escapeHtml(p.name)}</span>
            <span style="margin-left:auto;color:var(--text-muted);font-size:12px;">${p.track_count}</span>
          </button>
        `
        )
        .join('')}
    </div>
    <div class="modal-actions">
      <button id="modal-cancel" class="btn-subtle" style="flex:0 0 auto;white-space:nowrap;">关闭</button>
    </div>
  `;
  modalBackdrop.classList.remove('hidden');
  document.getElementById('modal-cancel').onclick = closeModal;
  modalCard.querySelectorAll('.pick-pl-btn').forEach((btn) => {
    btn.onclick = async () => {
      await api.addTracksToPlaylist(Number(btn.dataset.pid), trackIds);
      closeModal();
      await refreshSidebar();
      showToast('已添加到歌单');
    };
  });
}

async function refreshSidebar() {
  const [overview, playlists, favIds] = await Promise.all([
    api.getLibraryOverview(),
    api.getPlaylists(),
    api.getFavoriteIds(),
  ]);
  state.overview = overview;
  state.playlists = playlists;
  state.favoriteIds = new Set(favIds);

  document.getElementById('library-stats').textContent =
    `${overview.album_count} 专辑 · ${overview.track_count} 曲目`;

  syncFavCountBadge();

  const plContainer = document.getElementById('playlist-nav-list');
  plContainer.innerHTML = playlists
    .map(
      (p) => `
      <button class="playlist-nav-item ${state.nav === 'playlist' && state.activePlaylistId === p.id ? 'active' : ''}" data-pid="${p.id}">
        <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(p.name)}</span>
        <span class="playlist-nav-count tabular-num">${p.track_count}</span>
      </button>
    `
    )
    .join('');

  plContainer.querySelectorAll('.playlist-nav-item').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.nav = 'playlist';
      state.subView = null;
      state.activePlaylistId = Number(btn.dataset.pid);
      syncNavHighlight();
      libraryView.render();
    });
  });
}

function syncNavHighlight() {
  document.querySelectorAll('.nav-item[data-nav]').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.nav === state.nav);
  });
  document.querySelectorAll('.playlist-nav-item').forEach((btn) => {
    btn.classList.toggle(
      'active',
      state.nav === 'playlist' && Number(btn.dataset.pid) === state.activePlaylistId
    );
  });
}

function syncFavCountBadge() {
  const badge = document.getElementById('nav-fav-count');
  if (!badge) return;
  const count = state.favoriteIds.size;
  badge.textContent = String(count);
  badge.classList.toggle('has-items', count > 0);
}

function syncDockFavoriteBtn() {
  const btn = document.getElementById('btn-dock-fav');
  if (!btn) return;
  const tid = state.player.current_track?.id ?? null;
  if (tid == null) {
    btn.classList.add('hidden');
    btn.classList.remove('favorited');
    btn.setAttribute('aria-pressed', 'false');
    return;
  }
  const isFav = state.favoriteIds.has(tid);
  btn.classList.remove('hidden');
  btn.classList.toggle('favorited', isFav);
  btn.setAttribute('aria-pressed', String(isFav));
  btn.title = isFav ? '取消收藏当前曲目 (F)' : '收藏当前曲目 (F)';
}

function syncAllFavoriteUI(rerenderFavoritesPage = false) {
  syncFavCountBadge();
  syncDockFavoriteBtn();
  immersiveView.syncFavorite();
  if (state.queueOpen) queueView.syncFavoriteButtons();
  if (rerenderFavoritesPage && state.nav === 'favorites' && !state.subView) {
    libraryView.render();
  } else {
    libraryView.syncFavoriteButtons();
  }
}

async function toggleFavoriteTrack(trackId) {
  if (trackId == null) return;
  try {
    const isFav = await api.toggleFavorite(trackId);
    if (isFav) {
      state.favoriteIds.add(trackId);
    } else {
      state.favoriteIds.delete(trackId);
    }
    syncAllFavoriteUI(true);
    showToast(isFav ? '已加入「我的收藏」' : '已从「我的收藏」移除');
  } catch (e) {
    showToast(String(e), 'warn');
  }
}

async function setTracksFavoriteBatch(trackIds, favorited) {
  if (!trackIds?.length) return;
  try {
    await api.setTracksFavorite(trackIds, favorited);
    for (const id of trackIds) {
      if (favorited) state.favoriteIds.add(id);
      else state.favoriteIds.delete(id);
    }
    syncAllFavoriteUI(true);
    showToast(
      favorited
        ? `已将 ${trackIds.length} 首曲目加入「我的收藏」`
        : `已将 ${trackIds.length} 首曲目移出「我的收藏」`
    );
  } catch (e) {
    showToast(String(e), 'warn');
  }
}

const visualizer = initVisualizer();
const signalPopover = initSignalPathPopover(visualizer);
const queueView = initQueueView({ toggleFavoriteTrack });
const immersiveView = initImmersiveView({ toggleFavoriteTrack });

async function handleAddFolder() {
  const folder = await api.pickMusicFolder();
  if (!folder) return;
  try {
    await api.addMusicFolder(folder);
    await refreshSidebar();
    await libraryView.render();
  } catch (e) {
    showToast(String(e), 'warn');
  }
}

const djView = initDjView({ showToast, toggleFavoriteTrack });
const spotifyView = initSpotifyView({ showToast, refreshSidebar });

const libraryView = initLibraryView({
  onAddFolder: handleAddFolder,
  refreshSidebar,
  openAddToPlaylistModal,
  toggleFavoriteTrack,
  setTracksFavoriteBatch,
  djView,
  spotifyView,
});

function renderPlayerDock() {
  const p = state.player;
  const t = p.current_track;

  const dockCover = document.getElementById('dock-cover');
  const dockPh = document.getElementById('dock-cover-placeholder');
  const dockTitle = document.getElementById('dock-title');
  const dockArtist = document.getElementById('dock-artist');

  if (t) {
    dockTitle.textContent = t.title;
    dockArtist.textContent = `${t.artist} · ${t.album}`;
    const cov = coverUrl(t.cover_hash, 'thumb');
    if (cov) {
      dockCover.src = cov;
      dockCover.classList.remove('hidden');
      dockPh.classList.add('hidden');
      updateAmbientFromCover(t.cover_hash, cov);
    } else {
      dockCover.classList.add('hidden');
      dockPh.classList.remove('hidden');
      updateAmbientFromCover(null, null);
    }
  } else {
    dockTitle.textContent = '未播放';
    dockArtist.textContent = '拖入无损音乐文件或添加目录开始聆听';
    dockCover.classList.add('hidden');
    dockPh.classList.remove('hidden');
    updateAmbientFromCover(null, null);
  }

  const isPlaying = p.status === 'playing';
  document.getElementById('icon-play').classList.toggle('hidden', isPlaying);
  document.getElementById('icon-pause').classList.toggle('hidden', !isPlaying);

  const pct = p.duration_ms > 0 ? Math.min(100, (p.position_ms / p.duration_ms) * 100) : 0;
  document.getElementById('dock-progress-fill').style.width = `${pct}%`;
  document.getElementById('time-current').textContent = formatDuration(p.position_ms);
  document.getElementById('time-total').textContent = formatDuration(p.duration_ms);

  const shufMode = p.shuffle_mode || (p.shuffle ? 'standard' : 'off');
  const shufBtn = document.getElementById('btn-shuffle');
  shufBtn.classList.toggle('active', shufMode === 'standard');
  shufBtn.classList.toggle('smart-active', shufMode === 'smart');
  document.getElementById('smart-shuffle-badge')?.classList.toggle('hidden', shufMode !== 'smart');
  shufBtn.title = shufMode === 'smart'
    ? '随机模式：✦ 智能随机（声学平滑 + 品味加权）'
    : shufMode === 'standard'
      ? '随机模式：普通随机'
      : '随机模式：顺序播放';
  document.getElementById('btn-repeat').classList.toggle('active', p.repeat_mode !== 'off');
  document.getElementById('repeat-badge').classList.toggle('hidden', p.repeat_mode !== 'one');

  document.getElementById('icon-vol').classList.toggle('hidden', p.muted);
  document.getElementById('icon-muted').classList.toggle('hidden', !p.muted);

  const volSlider = document.getElementById('volume-slider');
  volSlider.value = Math.round((p.bit_perfect_lock ? 1 : p.volume) * 100);
  volSlider.classList.toggle('disabled-locked', p.bit_perfect_lock);
  document.getElementById('btn-bp-lock').classList.toggle('locked', p.bit_perfect_lock);

  syncDockFavoriteBtn();
  signalPopover.render();
  if (state.queueOpen) queueView.render();
  if (state.immersiveOpen) immersiveView.syncTrack(false);
}

// 绑定 DOM 控件事件
document.querySelectorAll('.nav-item[data-nav]').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.nav = btn.dataset.nav;
    state.subView = null;
    state.activePlaylistId = null;
    syncNavHighlight();
    libraryView.render();
  });
});

document.getElementById('btn-new-playlist')?.addEventListener('click', openCreatePlaylistModal);
document.getElementById('btn-add-folder')?.addEventListener('click', handleAddFolder);
document.getElementById('btn-rescan')?.addEventListener('click', async () => {
  try {
    await api.rescanLibrary();
    await refreshSidebar();
    await libraryView.render();
  } catch (e) {
    showToast(String(e), 'warn');
  }
});

let searchTimer = null;
document.getElementById('global-search')?.addEventListener('input', (e) => {
  state.searchQuery = e.target.value;
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    state.subView = null;
    libraryView.render();
  }, 140);
});

document.getElementById('btn-theme-toggle')?.addEventListener('click', async () => {
  state.theme = state.theme === 'dark' ? 'light' : 'dark';
  document.documentElement.setAttribute('data-theme', state.theme);
  await api.updateSettings({ theme: state.theme });
  if (state.popoverOpen) visualizer.drawOnce();
});

document.getElementById('btn-toggle-queue')?.addEventListener('click', () => queueView.toggle());
document.getElementById('dock-now-playing')?.addEventListener('click', () => immersiveView.open());
document.getElementById('btn-dock-fav')?.addEventListener('click', (e) => {
  e.stopPropagation();
  const tid = state.player.current_track?.id;
  if (tid != null) toggleFavoriteTrack(tid);
});

document.getElementById('btn-play-pause')?.addEventListener('click', () => api.togglePlay());
document.getElementById('btn-prev')?.addEventListener('click', () => api.prevTrack());
document.getElementById('btn-next')?.addEventListener('click', () => api.nextTrack());
document.getElementById('btn-shuffle')?.addEventListener('click', () => {
  const order = ['off', 'standard', 'smart'];
  const cur = state.player.shuffle_mode || (state.player.shuffle ? 'standard' : 'off');
  const next = order[(order.indexOf(cur) + 1) % order.length];
  api.setShuffleMode(next);
  const label = next === 'smart' ? '已开启 ✦ 智能随机（声学平滑 + 品味加权）' : next === 'standard' ? '已开启普通随机' : '已切换为顺序播放';
  showToast(label);
});
document.getElementById('btn-repeat')?.addEventListener('click', () => {
  const order = ['off', 'all', 'one'];
  const next = order[(order.indexOf(state.player.repeat_mode) + 1) % order.length];
  api.setRepeatMode(next);
});
document.getElementById('btn-mute')?.addEventListener('click', () => api.setMuted(!state.player.muted));
document.getElementById('btn-bp-lock')?.addEventListener('click', () => {
  api.setBitPerfectLock(!state.player.bit_perfect_lock);
});
document.getElementById('volume-slider')?.addEventListener('input', (e) => {
  if (state.player.bit_perfect_lock) {
    showToast('已启用 100% Bit-Perfect 直通锁，点击右侧锁图标解锁后可调节音量');
    e.target.value = 100;
    return;
  }
  api.setVolume(Number(e.target.value) / 100);
});

document.getElementById('dock-progress-wrap')?.addEventListener('click', (e) => {
  const dur = state.player.duration_ms;
  if (!dur) return;
  const rect = e.currentTarget.getBoundingClientRect();
  const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
  api.seekTo(dur * ratio);
});

// 全局快捷键
document.addEventListener('keydown', (e) => {
  if (['INPUT', 'TEXTAREA', 'SELECT'].includes(e.target.tagName)) return;
  if (e.code === 'Space') {
    e.preventDefault();
    api.togglePlay();
  } else if (e.code === 'ArrowRight' && e.ctrlKey) {
    e.preventDefault();
    api.nextTrack();
  } else if (e.code === 'ArrowLeft' && e.ctrlKey) {
    e.preventDefault();
    api.prevTrack();
  } else if (e.code === 'ArrowRight') {
    e.preventDefault();
    api.seekTo(Math.min(state.player.duration_ms, state.player.position_ms + 5000));
  } else if (e.code === 'ArrowLeft') {
    e.preventDefault();
    api.seekTo(Math.max(0, state.player.position_ms - 5000));
  } else if (e.key === 'm' || e.key === 'M') {
    api.setMuted(!state.player.muted);
  } else if (e.key === 'f' || e.key === 'F') {
    const tid = state.player.current_track?.id;
    if (tid != null) toggleFavoriteTrack(tid);
  } else if (e.key === 'l' || e.key === 'L') {
    immersiveView.toggle();
  } else if (e.key === 'p' || e.key === 'P') {
    document.getElementById('signal-pill')?.click();
  } else if (e.key === 'q' || e.key === 'Q') {
    queueView.toggle();
  } else if (e.key === 'Escape') {
    if (state.popoverOpen) signalPopover.close();
    else if (state.immersiveOpen) immersiveView.close();
    else if (!modalBackdrop.classList.contains('hidden')) closeModal();
  }
});

// 初始化并连接 Rust 事件总线
async function bootstrap() {
  const [settings, snap] = await Promise.all([api.getSettings(), api.getPlayerSnapshot()]);
  state.theme = settings.theme === 'light' ? 'light' : 'dark';
  document.documentElement.setAttribute('data-theme', state.theme);
  state.player = snap;

  await refreshSidebar();
  await libraryView.render();
  renderPlayerDock();

  let lastTrackId = snap.current_track?.id ?? null;

  await api.listen('audio://state', (ev) => {
    state.player = ev.payload;
    const newId = state.player.current_track?.id ?? null;
    if (newId !== lastTrackId) {
      lastTrackId = newId;
      libraryView.highlightCurrentRow();
    }
    renderPlayerDock();
  });

  await api.listen('audio://position', (ev) => {
    const pos = ev.payload.position_ms || 0;
    const dur = ev.payload.duration_ms || state.player.duration_ms || 0;
    state.player.position_ms = pos;
    state.player.duration_ms = dur;
    const pct = dur > 0 ? Math.min(100, (pos / dur) * 100) : 0;
    document.getElementById('dock-progress-fill').style.width = `${pct}%`;
    document.getElementById('time-current').textContent = formatDuration(pos);
    document.getElementById('time-total').textContent = formatDuration(dur);
    if (state.immersiveOpen) {
      immersiveView.updateActiveLyric(pos);
    }
  });

  await api.listen('audio://meter', (ev) => {
    visualizer.pushFrame(ev.payload);
  });

  await api.listen('audio://device-disconnected', (ev) => {
    showToast(ev.payload?.message || '音频输出设备已断开，已安全暂停', 'warn');
  });

  await api.listen('audio://error', (ev) => {
    showToast(String(ev.payload), 'warn');
  });

  await api.listen('audio://dj-set-updated', (ev) => {
    djView.onAutoSetUpdated(ev.payload);
    showToast('✦ 私人 DJ 已无缝衔接下一组无损曲目');
  });

  const scanBanner = document.getElementById('scan-banner');
  const scanText = document.getElementById('scan-text');
  const scanFill = document.getElementById('scan-progress-fill');
  await api.listen('library://scan-progress', (ev) => {
    const p = ev.payload;
    if (p.phase === 'done') {
      scanBanner.classList.add('hidden');
      refreshSidebar();
      libraryView.render();
      // 曲库扫描完成后低优先后台自动提取新曲目的声学特征
      api.startAcousticAnalysis().catch(() => {});
    } else {
      scanBanner.classList.remove('hidden');
      const pct = p.total > 0 ? Math.round((p.scanned / p.total) * 100) : 0;
      scanText.textContent = `正在扫描 (${p.scanned}/${p.total}): ${p.current_file}`;
      scanFill.style.width = `${pct}%`;
    }
  });

  await api.listen('library://analysis-progress', (ev) => {
    const p = ev.payload;
    if (p.phase === 'done' && state.nav === 'dj') {
      libraryView.render();
    }
  });

  // Tauri v2 原生文件拖放事件
  const dragOverlay = document.getElementById('drag-overlay');
  await api.listen('tauri://drag-enter', () => dragOverlay.classList.remove('hidden'));
  await api.listen('tauri://drag-leave', () => dragOverlay.classList.add('hidden'));
  await api.listen('tauri://drag-drop', async (ev) => {
    dragOverlay.classList.add('hidden');
    const paths = ev.payload?.paths || [];
    if (!paths.length) return;
    try {
      const tracks = await api.importDroppedPaths(paths, true);
      if (tracks.length) {
        await refreshSidebar();
        await libraryView.render();
        showToast(`已载入并播放 ${tracks.length} 首无损曲目`);
      } else {
        showToast('未在拖放路径中发现支持的音频文件', 'warn');
      }
    } catch (e) {
      showToast(String(e), 'warn');
    }
  });
}

bootstrap();
