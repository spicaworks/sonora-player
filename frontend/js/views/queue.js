import { api, coverUrl, escapeHtml, formatDuration, heartSvg } from '../api.js';
import { state } from '../state.js';

export function initQueueView(deps = {}) {
  const drawer = document.getElementById('queue-drawer');
  const listEl = document.getElementById('queue-list');
  const countEl = document.getElementById('queue-count');

  document.getElementById('btn-close-queue')?.addEventListener('click', () => {
    state.queueOpen = false;
    drawer.classList.add('hidden');
  });

  document.getElementById('btn-clear-queue')?.addEventListener('click', () => {
    api.clearQueue();
  });

  function render() {
    const queue = state.player.queue || [];
    const curIdx = state.player.queue_index;
    countEl.textContent = `${queue.length} 首曲目`;

    if (!queue.length) {
      listEl.innerHTML = `<div style="padding:28px 14px;text-align:center;color:var(--text-muted);font-size:12.5px;">队列为空</div>`;
      return;
    }

    const smartSet = new Set(state.player.smart_added_ids || []);
    listEl.innerHTML = queue
      .map((t, idx) => {
        const cov = coverUrl(t.cover_hash, 'thumb');
        const active = idx === curIdx ? 'active' : '';
        const smartBadge = smartSet.has(t.id) ? ` · 智能发现` : '';
        const isFav = state.favoriteIds.has(t.id);
        return `
          <div class="queue-item ${active}" data-qidx="${idx}">
            ${cov ? `<img class="queue-item-thumb" src="${cov}" alt="" />` : `<div class="queue-item-thumb">♪</div>`}
            <div class="queue-item-info">
              <div class="queue-item-title">${escapeHtml(t.title)}</div>
              <div class="queue-item-sub">${escapeHtml(t.artist)} · ${formatDuration(t.duration_ms)}${smartBadge}</div>
            </div>
            <button class="fav-btn queue-fav ${isFav ? 'favorited' : ''}" data-fav-tid="${t.id}" title="${isFav ? '取消收藏' : '加入我的收藏'}" aria-pressed="${isFav}">${heartSvg('heart-icon-sm')}</button>
            <button class="queue-remove" data-rm="${idx}" title="移除">✕</button>
          </div>
        `;
      })
      .join('');

    listEl.querySelectorAll('.queue-item').forEach((item) => {
      item.addEventListener('click', (e) => {
        if (e.target.closest('.queue-remove') || e.target.closest('.queue-fav')) return;
        const idx = Number(item.dataset.qidx);
        api.playTracks(queue.map((t) => t.id), idx);
      });
    });

    listEl.querySelectorAll('.queue-fav').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        if (deps.toggleFavoriteTrack) {
          deps.toggleFavoriteTrack(Number(btn.dataset.favTid));
        }
      });
    });

    listEl.querySelectorAll('.queue-remove').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        api.removeFromQueue(Number(btn.dataset.rm));
      });
    });
  }

  function syncFavoriteButtons() {
    listEl.querySelectorAll('.queue-fav').forEach((btn) => {
      const tid = Number(btn.dataset.favTid);
      const isFav = state.favoriteIds.has(tid);
      btn.classList.toggle('favorited', isFav);
      btn.setAttribute('aria-pressed', String(isFav));
      btn.title = isFav ? '取消收藏' : '加入我的收藏';
    });
  }

  function toggle() {
    state.queueOpen = !state.queueOpen;
    drawer.classList.toggle('hidden', !state.queueOpen);
    if (state.queueOpen) render();
  }

  return { render, syncFavoriteButtons, toggle };
}
