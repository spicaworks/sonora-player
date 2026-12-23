import { api, coverUrl, escapeHtml, formatDuration, formatSpecBadge, heartSvg } from '../api.js';
import { state } from '../state.js';

export function initLibraryView(deps) {
  const canvas = document.getElementById('content-canvas');
  const breadcrumb = document.getElementById('breadcrumb-bar');
  let currentAlbumTrackIds = null;

  async function render() {
    const q = state.searchQuery.trim() || null;

    if (state.subView) {
      if (state.subView.type === 'album') {
        await renderAlbumDetail(state.subView.album, state.subView.albumArtist);
        return;
      }
      if (state.subView.type === 'artist') {
        currentAlbumTrackIds = null;
        await renderArtistDetail(state.subView.artist);
        return;
      }
    }

    currentAlbumTrackIds = null;

    switch (state.nav) {
      case 'albums':
        breadcrumb.textContent = q ? `专辑画廊 · “${q}”` : '专辑画廊';
        await renderAlbumsGrid(q);
        break;
      case 'artists':
        breadcrumb.textContent = q ? `艺术家 · “${q}”` : '艺术家';
        await renderArtistsGrid(q);
        break;
      case 'tracks':
        breadcrumb.textContent = q ? `全部曲目 · “${q}”` : '全部曲目';
        await renderAllTracks(q);
        break;
      case 'favorites':
        breadcrumb.textContent = q ? `我的收藏 · “${q}”` : '我的收藏';
        await renderFavoritesView(q);
        break;
      case 'folders':
        breadcrumb.textContent = '文件夹目录树';
        await renderFolderTreeView();
        break;
      case 'playlist':
        await renderPlaylistView(state.activePlaylistId);
        break;
      case 'dj':
        breadcrumb.textContent = '✦ 私人 AI DJ';
        await deps.djView.render(canvas);
        break;
      case 'spotify':
        breadcrumb.textContent = 'Spotify 联动';
        await deps.spotifyView.render(canvas);
        break;
    }
  }

  function renderEmptyState() {
    canvas.innerHTML = `
      <div class="empty-gallery">
        <div class="empty-vinyl">◎</div>
        <h2>您的高解析音乐画廊尚为空白</h2>
        <p>添加本地音乐文件夹，或直接将 FLAC / WAV / DSD / CUE 文件拖放至此开始纯音聆听</p>
        <button id="empty-add-btn" class="btn-primary">+ 选择音乐文件夹</button>
      </div>
    `;
    document.getElementById('empty-add-btn')?.addEventListener('click', deps.onAddFolder);
  }

  async function renderAlbumsGrid(query) {
    const albums = await api.getAlbums(query);
    if (!albums.length) {
      renderEmptyState();
      return;
    }

    const html = `<div class="album-grid">${albums
      .map((a, idx) => {
        const cov = coverUrl(a.cover_hash, 'thumb');
        const hiRes = a.max_bit_depth === 1
          ? a.primary_format
          : (a.max_sample_rate > 44100 || a.max_bit_depth > 16)
            ? `${a.max_bit_depth}/${Math.round(a.max_sample_rate / 1000)}k`
            : '';
        const metaParts = [a.album_artist];
        if (a.year) metaParts.push(String(a.year));
        if (hiRes) metaParts.push(hiRes);
        return `
          <div class="album-card" data-idx="${idx}">
            <div class="album-art-box">
              ${cov ? `<img src="${cov}" loading="lazy" alt="${escapeHtml(a.album)}" />` : `<div class="album-art-placeholder">♪</div>`}
              <button class="album-play-fab" data-play-idx="${idx}" title="播放整张专辑">▶</button>
            </div>
            <div class="album-card-title">${escapeHtml(a.album)}</div>
            <div class="album-card-sub tabular-num">${escapeHtml(metaParts.join(' · '))}</div>
          </div>
        `;
      })
      .join('')}</div>`;
    canvas.innerHTML = html;

    canvas.querySelectorAll('.album-card').forEach((card) => {
      const idx = Number(card.dataset.idx);
      const alb = albums[idx];
      card.addEventListener('click', (e) => {
        if (e.target.closest('.album-play-fab')) return;
        state.subView = { type: 'album', album: alb.album, albumArtist: alb.album_artist };
        render();
      });
    });

    canvas.querySelectorAll('.album-play-fab').forEach((btn) => {
      btn.addEventListener('click', async (e) => {
        e.stopPropagation();
        const idx = Number(btn.dataset.playIdx);
        const alb = albums[idx];
        const tracks = await api.getAlbumTracks(alb.album, alb.album_artist);
        if (tracks.length) {
          await api.playTracks(tracks.map((t) => t.id), 0);
        }
      });
    });
  }

  async function renderAlbumDetail(album, albumArtist) {
    const tracks = await api.getAlbumTracks(album, albumArtist);
    breadcrumb.innerHTML = `<button class="breadcrumb-back" id="back-to-albums">← 返回专辑画廊</button><span>${escapeHtml(album)}</span>`;
    document.getElementById('back-to-albums')?.addEventListener('click', () => {
      state.subView = null;
      render();
    });

    const first = tracks[0];
    const cov = coverUrl(first?.cover_hash, 'full');
    const totalMs = tracks.reduce((sum, t) => sum + (t.duration_ms || 0), 0);
    const maxSpec = first ? formatSpecBadge(first) : '';
    const trackIds = tracks.map((t) => t.id);
    currentAlbumTrackIds = trackIds;
    const allFavorited = trackIds.length > 0 && trackIds.every((id) => state.favoriteIds.has(id));

    canvas.innerHTML = `
      <div class="detail-hero">
        <div class="detail-cover">
          ${cov ? `<img src="${cov}" alt="${escapeHtml(album)}" />` : '♪'}
        </div>
        <div class="detail-info">
          <h1>${escapeHtml(album)}</h1>
          <div class="detail-artist">${escapeHtml(albumArtist)}</div>
          <div class="detail-specs tabular-num">${tracks.length} 首曲目 · ${formatDuration(totalMs)}${maxSpec ? ` · ${escapeHtml(maxSpec)}` : ''}</div>
          <div class="detail-actions">
            <button id="btn-play-album" class="btn-primary">▶ 播放全部</button>
            <button id="btn-fav-album" class="btn-subtle btn-fav-album ${allFavorited ? 'favorited' : ''}">
              ${heartSvg('heart-icon-sm')}
              <span>${allFavorited ? '已收藏整张专辑' : '收藏整张专辑'}</span>
            </button>
            <button id="btn-add-album-pl" class="btn-subtle">+ 添加到歌单</button>
          </div>
        </div>
      </div>
      ${buildTrackTableHtml(tracks)}
    `;

    document.getElementById('btn-play-album')?.addEventListener('click', () => {
      if (tracks.length) api.playTracks(trackIds, 0);
    });
    document.getElementById('btn-fav-album')?.addEventListener('click', () => {
      if (!trackIds.length) return;
      const isAllFav = trackIds.every((id) => state.favoriteIds.has(id));
      deps.setTracksFavoriteBatch(trackIds, !isAllFav);
    });
    document.getElementById('btn-add-album-pl')?.addEventListener('click', () => {
      deps.openAddToPlaylistModal(trackIds);
    });
    bindTrackTableEvents(tracks);
  }

  async function renderArtistsGrid(query) {
    const artists = await api.getArtists(query);
    if (!artists.length) {
      renderEmptyState();
      return;
    }
    canvas.innerHTML = `<div class="artist-grid">${artists
      .map((a, idx) => {
        const cov = coverUrl(a.cover_hash, 'thumb');
        return `
          <div class="artist-card" data-idx="${idx}">
            <div class="artist-avatar">
              ${cov ? `<img src="${cov}" loading="lazy" alt="${escapeHtml(a.artist)}" />` : escapeHtml(a.artist.slice(0, 1).toUpperCase())}
            </div>
            <div class="album-card-title">${escapeHtml(a.artist)}</div>
            <div class="album-card-sub tabular-num">${a.album_count} 张专辑 · ${a.track_count} 曲</div>
          </div>
        `;
      })
      .join('')}</div>`;

    canvas.querySelectorAll('.artist-card').forEach((el) => {
      el.addEventListener('click', () => {
        const a = artists[Number(el.dataset.idx)];
        state.subView = { type: 'artist', artist: a.artist };
        render();
      });
    });
  }

  async function renderArtistDetail(artist) {
    const tracks = await api.getArtistTracks(artist);
    breadcrumb.innerHTML = `<button class="breadcrumb-back" id="back-to-artists">← 返回艺术家</button><span>${escapeHtml(artist)}</span>`;
    document.getElementById('back-to-artists')?.addEventListener('click', () => {
      state.subView = null;
      render();
    });
    canvas.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:20px;">
        <div class="detail-specs tabular-num" style="margin:0;">共 ${tracks.length} 首曲目</div>
        <button id="btn-play-artist" class="btn-primary">▶ 全部播放</button>
      </div>
      ${buildTrackTableHtml(tracks, { showAlbum: true })}
    `;
    document.getElementById('btn-play-artist')?.addEventListener('click', () => {
      if (tracks.length) api.playTracks(tracks.map((t) => t.id), 0);
    });
    bindTrackTableEvents(tracks);
  }

  async function renderAllTracks(query) {
    const tracks = await api.getAllTracks(query);
    if (!tracks.length) {
      renderEmptyState();
      return;
    }
    canvas.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:14px;">
        <div class="detail-specs tabular-num" style="margin:0;">共 ${tracks.length} 首无损曲目</div>
        <button id="btn-play-all" class="btn-primary">▶ 从头播放</button>
      </div>
      ${buildTrackTableHtml(tracks, { showAlbum: true })}
    `;
    document.getElementById('btn-play-all')?.addEventListener('click', () => {
      api.playTracks(tracks.map((t) => t.id), 0);
    });
    bindTrackTableEvents(tracks);
  }

  async function renderFavoritesView(query) {
    const tracks = await api.getFavoriteTracks(query);
    if (!tracks.length) {
      canvas.innerHTML = `
        <div class="empty-gallery">
          <div class="empty-vinyl empty-fav-mark">${heartSvg('heart-icon-lg')}</div>
          <h2>${query ? `未找到匹配 “${escapeHtml(query)}” 的收藏曲目` : '还没有收藏的曲目'}</h2>
          <p>${query ? '试试更换其他关键词，或清空搜索框查看全部收藏。' : '点击任意曲目行、播控台或沉浸视界的红心图标，或直接按 F 键收藏正在播放的曲目。'}</p>
        </div>
      `;
      return;
    }
    const totalMs = tracks.reduce((sum, t) => sum + (t.duration_ms || 0), 0);
    const trackIds = tracks.map((t) => t.id);
    canvas.innerHTML = `
      <div class="favorites-header-bar">
        <div>
          <div class="detail-specs tabular-num" style="margin:0;">共 ${tracks.length} 首收藏曲目 · 总时长 ${formatDuration(totalMs)}</div>
        </div>
        <div class="detail-actions">
          <button id="btn-play-favs" class="btn-primary">▶ 播放全部收藏</button>
          <button id="btn-favs-to-pl" class="btn-subtle" style="flex:0 0 auto;">+ 加入自定义歌单</button>
        </div>
      </div>
      ${buildTrackTableHtml(tracks, { showAlbum: true, useRowIndex: true })}
    `;
    document.getElementById('btn-play-favs')?.addEventListener('click', () => {
      api.playTracks(trackIds, 0);
    });
    document.getElementById('btn-favs-to-pl')?.addEventListener('click', () => {
      deps.openAddToPlaylistModal(trackIds);
    });
    bindTrackTableEvents(tracks);
  }

  async function renderFolderTreeView() {
    const roots = await api.getFolderTree();
    if (!roots.length) {
      renderEmptyState();
      return;
    }
    if (!state.activeFolderPath) {
      state.activeFolderPath = roots[0].path;
    }

    const renderNode = (node) => {
      const activeCls = state.activeFolderPath === node.path ? 'active' : '';
      const childrenHtml = node.children.length
        ? `<div class="folder-children">${node.children.map(renderNode).join('')}</div>`
        : '';
      return `
        <div>
          <button class="folder-node-btn ${activeCls}" data-folder="${escapeHtml(node.path)}">
            <span>📁 ${escapeHtml(node.name)}</span>
            <span class="tabular-num" style="font-size:11px;color:var(--text-muted);">${node.track_count}</span>
          </button>
          ${childrenHtml}
        </div>
      `;
    };

    const tracks = await api.getFolderTracks(state.activeFolderPath, true);
    canvas.innerHTML = `
      <div class="folder-split">
        <div class="folder-tree-panel">${roots.map(renderNode).join('')}</div>
        <div class="folder-tracks-panel">
          <div class="folder-tracks-header">
            <div class="folder-path-text">${escapeHtml(state.activeFolderPath)}</div>
            <button id="btn-play-folder" class="btn-primary">▶ 播放此目录</button>
          </div>
          ${buildTrackTableHtml(tracks, { showAlbum: true })}
        </div>
      </div>
    `;

    canvas.querySelectorAll('.folder-node-btn').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.activeFolderPath = btn.dataset.folder;
        renderFolderTreeView();
      });
    });
    document.getElementById('btn-play-folder')?.addEventListener('click', () => {
      if (tracks.length) api.playTracks(tracks.map((t) => t.id), 0);
    });
    bindTrackTableEvents(tracks);
  }

  async function renderPlaylistView(playlistId) {
    const pl = state.playlists.find((p) => p.id === playlistId);
    if (!pl) {
      state.nav = 'albums';
      await render();
      return;
    }
    breadcrumb.textContent = `歌单 · ${pl.name}`;
    const tracks = await api.getPlaylistTracks(playlistId);
    canvas.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;margin-bottom:20px;">
        <div class="detail-specs tabular-num" style="margin:0;">${tracks.length} 首曲目</div>
        <div style="display:flex;gap:10px;">
          <button id="btn-play-pl" class="btn-primary">▶ 播放歌单</button>
          <button id="btn-del-pl" class="btn-subtle">删除歌单</button>
        </div>
      </div>
      ${tracks.length ? buildTrackTableHtml(tracks, { showAlbum: true, playlistId }) : '<div class="lyrics-empty">该歌单暂无曲目，可在任意专辑或曲目行点击“＋”添加。</div>'}
    `;

    document.getElementById('btn-play-pl')?.addEventListener('click', () => {
      if (tracks.length) api.playTracks(tracks.map((t) => t.id), 0);
    });
    document.getElementById('btn-del-pl')?.addEventListener('click', async () => {
      await api.deletePlaylist(playlistId);
      state.nav = 'albums';
      state.activePlaylistId = null;
      await deps.refreshSidebar();
      await render();
    });
    bindTrackTableEvents(tracks, playlistId);
  }

  function buildTrackTableHtml(tracks, opts = {}) {
    const curId = state.player.current_track?.id;
    return `
      <table class="track-table">
        <thead>
          <tr>
            <th>#</th>
            <th>曲目</th>
            ${opts.showAlbum ? '<th>专辑</th>' : ''}
            <th>音质规格</th>
            <th style="text-align:right;">时长</th>
            <th></th>
          </tr>
        </thead>
        <tbody>
          ${tracks
            .map((t, idx) => {
              const playing = t.id === curId ? 'playing' : '';
              const num = !opts.useRowIndex && t.track_no > 0 ? t.track_no : idx + 1;
              const isFav = state.favoriteIds.has(t.id);
              return `
                <tr class="track-row ${playing}" data-idx="${idx}">
                  <td class="track-num tabular-num">${num}</td>
                  <td>
                    <div>${escapeHtml(t.title)}</div>
                    <div class="track-sub-artist">${escapeHtml(t.artist)}</div>
                  </td>
                  ${opts.showAlbum ? `<td>${escapeHtml(t.album)}</td>` : ''}
                  <td><span class="track-spec-text tabular-num">${escapeHtml(formatSpecBadge(t))}</span></td>
                  <td class="tabular-num" style="text-align:right;color:var(--text-muted);">${formatDuration(t.duration_ms)}</td>
                  <td class="track-actions-cell">
                    <button class="row-mini-btn fav-btn btn-row-fav ${isFav ? 'favorited' : ''}" data-fav-tid="${t.id}" title="${isFav ? '取消收藏' : '加入我的收藏'}" aria-pressed="${isFav}">${heartSvg('heart-icon-sm')}</button>
                    <button class="row-mini-btn btn-row-pl" data-tid="${t.id}" title="加入歌单">＋</button>
                    ${opts.playlistId != null ? `<button class="row-mini-btn btn-row-rm" data-pos="${idx}" title="移出歌单">✕</button>` : ''}
                  </td>
                </tr>
              `;
            })
            .join('')}
        </tbody>
      </table>
    `;
  }

  function bindTrackTableEvents(tracks, playlistId = null) {
    canvas.querySelectorAll('.track-row').forEach((row) => {
      row.addEventListener('click', (e) => {
        if (e.target.closest('.row-mini-btn')) return;
        const idx = Number(row.dataset.idx);
        api.playTracks(tracks.map((t) => t.id), idx);
      });
    });
    canvas.querySelectorAll('.btn-row-fav').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        deps.toggleFavoriteTrack(Number(btn.dataset.favTid));
      });
    });
    canvas.querySelectorAll('.btn-row-pl').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        deps.openAddToPlaylistModal([Number(btn.dataset.tid)]);
      });
    });
    if (playlistId != null) {
      canvas.querySelectorAll('.btn-row-rm').forEach((btn) => {
        btn.addEventListener('click', async (e) => {
          e.stopPropagation();
          await api.removeTrackFromPlaylist(playlistId, Number(btn.dataset.pos));
          await deps.refreshSidebar();
          await render();
        });
      });
    }
  }

  function syncFavoriteButtons() {
    canvas.querySelectorAll('[data-fav-tid]').forEach((btn) => {
      const tid = Number(btn.dataset.favTid);
      const isFav = state.favoriteIds.has(tid);
      btn.classList.toggle('favorited', isFav);
      btn.setAttribute('aria-pressed', String(isFav));
      btn.title = isFav ? '取消收藏' : '加入我的收藏';
    });
    const albumFavBtn = document.getElementById('btn-fav-album');
    if (albumFavBtn && currentAlbumTrackIds?.length) {
      const allFav = currentAlbumTrackIds.every((id) => state.favoriteIds.has(id));
      albumFavBtn.classList.toggle('favorited', allFav);
      const labelSpan = albumFavBtn.querySelector('span');
      if (labelSpan) {
        labelSpan.textContent = allFav ? '已收藏整张专辑' : '收藏整张专辑';
      }
    }
  }

  function highlightCurrentRow() {
    const curId = state.player.current_track?.id;
    canvas.querySelectorAll('.track-row').forEach((row) => {
      row.classList.toggle('playing', false);
    });
    if (curId != null) {
      canvas.querySelectorAll('.btn-row-pl').forEach((btn) => {
        if (Number(btn.dataset.tid) === curId) {
          btn.closest('.track-row')?.classList.add('playing');
        }
      });
    }
  }

  return { render, highlightCurrentRow, syncFavoriteButtons };
}
