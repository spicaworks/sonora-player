import { api, coverUrl, escapeHtml } from '../api.js';
import { state } from '../state.js';

export function initImmersiveView(deps = {}) {
  const overlay = document.getElementById('immersive-overlay');
  const coverEl = document.getElementById('immersive-cover');
  const placeholderEl = document.getElementById('immersive-cover-placeholder');
  const titleEl = document.getElementById('immersive-title');
  const artistEl = document.getElementById('immersive-artist');
  const albumEl = document.getElementById('immersive-album');
  const badgesEl = document.getElementById('immersive-badges');
  const favBtn = document.getElementById('btn-immersive-fav');
  const lyricsCol = document.querySelector('.immersive-lyrics-col');
  const lyricsBox = document.getElementById('lyrics-container');

  let loadedTrackId = null;
  let currentLyrics = null;
  let activeLineIdx = -1;

  document.getElementById('btn-close-immersive')?.addEventListener('click', () => close());
  favBtn?.addEventListener('click', () => {
    const tid = state.player.current_track?.id;
    if (tid != null && deps.toggleFavoriteTrack) {
      deps.toggleFavoriteTrack(tid);
    }
  });

  function syncFavorite() {
    if (!favBtn) return;
    const tid = state.player.current_track?.id ?? null;
    if (tid == null) {
      favBtn.classList.add('hidden');
      favBtn.classList.remove('favorited');
      favBtn.setAttribute('aria-pressed', 'false');
      return;
    }
    const isFav = state.favoriteIds.has(tid);
    favBtn.classList.remove('hidden');
    favBtn.classList.toggle('favorited', isFav);
    favBtn.setAttribute('aria-pressed', String(isFav));
    favBtn.title = isFav ? '取消收藏当前曲目 (F)' : '收藏当前曲目 (F)';
  }

  function open() {
    state.immersiveOpen = true;
    overlay.classList.remove('hidden');
    syncTrack(true);
  }

  function close() {
    state.immersiveOpen = false;
    overlay.classList.add('hidden');
  }

  function toggle() {
    if (state.immersiveOpen) close();
    else open();
  }

  async function syncTrack(forceReloadLyrics = false) {
    const t = state.player.current_track;
    syncFavorite();
    if (!t) {
      titleEl.textContent = '未播放';
      artistEl.textContent = '';
      albumEl.textContent = '';
      badgesEl.innerHTML = '';
      coverEl.classList.add('hidden');
      placeholderEl.classList.remove('hidden');
      lyricsBox.innerHTML = '<div class="lyrics-empty">暂无正在播放的曲目</div>';
      return;
    }

    titleEl.textContent = t.title;
    artistEl.textContent = t.artist;
    albumEl.textContent = t.album + (t.year ? ` (${t.year})` : '');

    const cov = coverUrl(t.cover_hash, 'full');
    if (cov) {
      coverEl.src = cov;
      coverEl.classList.remove('hidden');
      placeholderEl.classList.add('hidden');
    } else {
      coverEl.classList.add('hidden');
      placeholderEl.classList.remove('hidden');
    }

    const srText = t.bit_depth === 1
      ? `1-bit / ${(t.sample_rate / 1_000_000).toFixed(4)} MHz`
      : `${t.bit_depth}-bit / ${(t.sample_rate / 1000).toFixed(1)} kHz`;
    const sigBadge = state.player.signal_path?.summary_badge || '';
    const specLine = [t.format, srText, sigBadge].filter(Boolean).join(' · ');
    badgesEl.className = 'immersive-spec-line tabular-num';
    badgesEl.textContent = specLine;

    if (forceReloadLyrics || loadedTrackId !== t.id) {
      loadedTrackId = t.id;
      activeLineIdx = -1;
      lyricsBox.innerHTML = '<div class="lyrics-empty">正在载入歌词...</div>';
      try {
        currentLyrics = await api.getLyrics(t.id);
      } catch {
        currentLyrics = null;
      }
      renderLyricsList();
    }
    updateActiveLyric(state.player.position_ms);
  }

  function renderLyricsList() {
    if (!currentLyrics || !currentLyrics.lines?.length) {
      lyricsBox.innerHTML = `
        <div class="lyrics-empty">
          <div style="font-size:22px;color:var(--text-secondary);margin-bottom:8px;">纯音乐或未找到 LRC 歌词</div>
          <div style="font-size:14px;">请尽情享受高解析原生直通声场</div>
        </div>
      `;
      return;
    }

    lyricsBox.innerHTML = currentLyrics.lines
      .map((line, idx) => `
        <div class="lyric-line" data-lidx="${idx}">
          <div class="lyric-main">${escapeHtml(line.text || '···')}</div>
          ${line.translation ? `<div class="lyric-trans">${escapeHtml(line.translation)}</div>` : ''}
        </div>
      `)
      .join('');

    if (currentLyrics.synced) {
      lyricsBox.querySelectorAll('.lyric-line').forEach((el) => {
        el.addEventListener('click', () => {
          const idx = Number(el.dataset.lidx);
          const ms = currentLyrics.lines[idx]?.time_ms;
          if (ms != null) api.seekTo(ms);
        });
      });
    }
  }

  function updateActiveLyric(posMs) {
    if (!state.immersiveOpen || !currentLyrics?.synced || !currentLyrics.lines?.length) return;
    const lines = currentLyrics.lines;
    let found = -1;
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].time_ms != null && lines[i].time_ms <= posMs + 120) {
        found = i;
      } else {
        break;
      }
    }
    if (found === activeLineIdx) return;
    activeLineIdx = found;

    const domLines = lyricsBox.querySelectorAll('.lyric-line');
    domLines.forEach((el, idx) => {
      el.classList.toggle('active', idx === found);
    });
    if (found >= 0 && domLines[found]) {
      const target = domLines[found];
      const top = target.offsetTop - lyricsCol.clientHeight / 2 + target.clientHeight / 2;
      lyricsCol.scrollTo({ top: Math.max(0, top), behavior: 'smooth' });
    }
  }

  return { open, close, toggle, syncTrack, syncFavorite, updateActiveLyric };
}
