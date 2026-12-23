import { api, escapeHtml, formatSpecBadge } from '../api.js';
import { state } from '../state.js';

export function initSpotifyView(deps) {
  let playlists = [];
  let lastReport = null;
  let loadingPlaylists = false;

  async function render(container) {
    const [status, settings] = await Promise.all([
      api.getSpotifyStatus(),
      api.getSettings(),
    ]);
    state.spotifyStatus = status;

    container.innerHTML = `
      <div class="intel-page">
        <div class="intel-header">
          <div>
            <h1 class="intel-headline">连接 Spotify 歌单与听歌品味，以本地无损直通播放</h1>
            <p class="intel-lead">
              正片回放全程使用本地硬盘里的 FLAC / WAV / DSD 无损母带直通 WASAPI 独占输出，同时将你在 Spotify 收藏的艺人品味反哺给智能随机与私人 DJ。
            </p>
          </div>
        </div>

        <div class="intel-split-grid" style="border-top:none;padding-top:0;">
          <div class="intel-section">
            <h2>官方 Spotify OAuth 2.0 直连</h2>
            <p>
              状态：${status.connected ? `<strong style="color:var(--accent);">已连接（${escapeHtml(status.display_name || 'Spotify 用户')}）</strong>` : '未连接'} · 已同步品味艺人 ${status.taste_artist_count} 位
            </p>
            <p style="font-size:var(--text-sm);color:var(--text-muted);">
              在 Spotify Developer Dashboard 创建免费应用，将 Redirect URI 设为：<br/>
              <code class="intel-code-line">${escapeHtml(status.redirect_uri)}</code>
            </p>
            <input id="sp-client-id" class="intel-input" placeholder="输入 Spotify Client ID..." value="${escapeHtml(settings.spotify_client_id || '')}" />
            <div style="display:flex;gap:8px;flex-wrap:wrap;">
              ${status.connected ? `
                <button id="btn-sp-fetch-pls" class="btn-primary">${loadingPlaylists ? '拉取中...' : '刷新我的歌单'}</button>
                <button id="btn-sp-disconnect" class="btn-subtle" style="flex:0 0 auto;white-space:nowrap;">断开授权</button>
              ` : `
                <button id="btn-sp-login" class="btn-primary">打开浏览器授权登录</button>
              `}
            </div>
          </div>

          <div class="intel-section">
            <h2>免开发者账号导入（Exportify CSV / JSON）</h2>
            <p>无需申请 Spotify API，直接导入由 Exportify 或 Spotify 导出的歌单文件。Sonora 会自动洗去 Remastered 等后缀，并优先匹配本地 DSD / 24-bit Hi-Res 无损版本。</p>
            <div style="margin-top:auto;display:flex;gap:10px;">
              <button id="btn-sp-import-file" class="btn-primary">选择 CSV / JSON 歌单文件导入</button>
            </div>
          </div>
        </div>

        ${playlists.length ? `
          <div style="padding-top:16px;border-top:1px solid var(--border-subtle);">
            <div class="nav-label" style="padding:0 0 10px;">你的 Spotify 歌单（点击生成本地无损镜像歌单）</div>
            <div class="spotify-playlist-grid">
              ${playlists.map((pl, idx) => `
                <div class="spotify-pl-row">
                  <div style="min-width:0;">
                    <div class="album-card-title">${escapeHtml(pl.name)}</div>
                    <div class="album-card-sub tabular-num">${pl.track_count} 首 · ${escapeHtml(pl.owner)}</div>
                  </div>
                  <button class="btn-subtle btn-sync-sp-pl" data-idx="${idx}" style="flex:0 0 auto;white-space:nowrap;">同步匹配</button>
                </div>
              `).join('')}
            </div>
          </div>
        ` : ''}

        ${lastReport ? renderReportHtml(lastReport) : ''}
      </div>
    `;

    document.getElementById('btn-sp-login')?.addEventListener('click', async () => {
      const cid = document.getElementById('sp-client-id').value.trim();
      if (!cid) {
        deps.showToast('请先输入 Spotify Client ID，或使用右侧免账号 CSV 导入', 'warn');
        return;
      }
      try {
        deps.showToast('请在弹出的系统浏览器中完成 Spotify 授权...');
        await api.spotifyLogin(cid);
        deps.showToast('Spotify 授权连接成功');
        playlists = await api.spotifyGetPlaylists();
        render(container);
      } catch (e) {
        deps.showToast(String(e), 'warn');
      }
    });

    document.getElementById('btn-sp-fetch-pls')?.addEventListener('click', async () => {
      loadingPlaylists = true;
      render(container);
      try {
        playlists = await api.spotifyGetPlaylists();
      } catch (e) {
        deps.showToast(String(e), 'warn');
      } finally {
        loadingPlaylists = false;
        render(container);
      }
    });

    document.getElementById('btn-sp-disconnect')?.addEventListener('click', async () => {
      await api.spotifyDisconnect();
      playlists = [];
      deps.showToast('已断开 Spotify 授权');
      render(container);
    });

    document.getElementById('btn-sp-import-file')?.addEventListener('click', async () => {
      try {
        const filePath = await api.pickImportFile();
        if (!filePath) return;
        lastReport = await api.importSpotifyFileToLocal(filePath);
        await deps.refreshSidebar();
        deps.showToast(`导入完成：命中 ${lastReport.matched_count} / ${lastReport.total} 首本地曲目`);
        render(container);
      } catch (e) {
        deps.showToast(String(e), 'warn');
      }
    });

    container.querySelectorAll('.btn-sync-sp-pl').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const pl = playlists[Number(btn.dataset.idx)];
        btn.textContent = '匹配中...';
        try {
          lastReport = await api.spotifySyncPlaylistToLocal(pl.id, pl.name, pl.is_liked_songs);
          await deps.refreshSidebar();
          deps.showToast(`已生成「${lastReport.playlist_name}」(${lastReport.matched_count}/${lastReport.total})`);
          render(container);
        } catch (e) {
          deps.showToast(String(e), 'warn');
          btn.textContent = '同步匹配';
        }
      });
    });

    document.getElementById('btn-play-matched-pl')?.addEventListener('click', () => {
      if (lastReport?.matched_tracks?.length) {
        api.playTracks(lastReport.matched_tracks.map((m) => m.matched_track.id), 0);
      }
    });
  }

  function renderReportHtml(rep) {
    const rate = rep.total > 0 ? Math.round((rep.matched_count / rep.total) * 100) : 0;
    return `
      <div class="match-report-section">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;">
          <div>
            <h2 style="font-size:var(--text-heading);font-weight:650;">${escapeHtml(rep.playlist_name)}</h2>
            <div style="font-size:var(--text-sm);color:var(--text-secondary);" class="tabular-num">
              本地曲库命中 ${rep.matched_count} / ${rep.total} 首 (${rate}%) · 已吸收 ${rep.taste_artists_updated} 位艺人品味
            </div>
          </div>
          ${rep.matched_tracks.length ? `<button id="btn-play-matched-pl" class="btn-primary">▶ 立即无损播放</button>` : ''}
        </div>

        ${rep.matched_tracks.length ? `
          <div class="match-list-scroll">
            ${rep.matched_tracks.map((m) => `
              <div class="match-item-row">
                <span>✓ ${escapeHtml(m.matched_track.title)} · <span style="color:var(--text-secondary);">${escapeHtml(m.matched_track.artist)}</span></span>
                <span class="track-spec-text tabular-num">${escapeHtml(formatSpecBadge(m.matched_track))}</span>
              </div>
            `).join('')}
          </div>
        ` : ''}

        ${rep.unmatched.length ? `
          <details style="font-size:var(--text-sm);color:var(--text-secondary);">
            <summary style="cursor:pointer;">查看本地曲库暂缺的 ${rep.unmatched.length} 首曲目</summary>
            <div class="match-list-scroll" style="margin-top:8px;">
              ${rep.unmatched.map((u) => `<div>· ${escapeHtml(u.title)} · ${escapeHtml(u.artist)}</div>`).join('')}
            </div>
          </details>
        ` : ''}
      </div>
    `;
  }

  return { render };
}
