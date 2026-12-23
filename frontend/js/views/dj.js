import { api, coverUrl, escapeHtml, formatDuration, formatSpecBadge, heartSvg } from '../api.js';
import { state } from '../state.js';

const VIBES = [
  { id: 'auto', label: '智能时段适配' },
  { id: 'late_night', label: '深夜暗房' },
  { id: 'gallery_afternoon', label: '午后画廊' },
  { id: 'high_energy', label: '高能脉冲' },
  { id: 'hidden_gems', label: '高解析遗珠' },
  { id: 'taste_blend', label: 'Spotify 品味融合' },
];

export function initDjView(deps) {
  let selectedVibe = 'auto';
  let currentSet = state.djSet || null;
  let busy = false;

  async function render(container) {
    const [settings, analysis] = await Promise.all([
      api.getSettings(),
      api.getAnalysisStatus(),
    ]);
    state.analysisStatus = analysis;
    if (!currentSet && settings.dj_vibe) {
      selectedVibe = settings.dj_vibe;
    }

    const voiceOn = Boolean(settings.dj_voice_enabled);
    const continuousOn = settings.dj_continuous !== false;
    const analyzedPct = analysis.total_tracks > 0
      ? Math.round((analysis.analyzed_tracks / analysis.total_tracks) * 100)
      : 0;

    container.innerHTML = `
      <div class="intel-page">
        <div class="intel-header">
          <div class="intel-header-top">
            <h1 class="intel-headline">${escapeHtml(currentSet ? currentSet.headline : '由声学引擎为你策展无损连播电台')}</h1>
            <button id="btn-dj-curate" class="btn-primary">${busy ? '策展中...' : (currentSet ? '✦ 换一组氛围选曲' : '✦ 开启私人 DJ')}</button>
          </div>

          <div class="vibe-segmented" role="radiogroup" aria-label="DJ 氛围选择">
            ${VIBES.map((v) => `
              <button class="vibe-seg-btn ${selectedVibe === v.id ? 'active' : ''}" data-vibe="${v.id}">${v.label}</button>
            `).join('')}
          </div>

          <div class="intel-actions-bar">
            <div class="intel-btn-group">
              <div id="btn-dj-continuous-toggle" class="switch-control" role="switch" aria-checked="${continuousOn}" tabindex="0" title="播完本组 5 首后自动无缝策展下一组，持续播放不停歇">
                <span class="switch-track"></span>
                <span>无限电台续播（${continuousOn ? '自动接力' : '单组 5 首'}）</span>
              </div>
              <div id="btn-dj-voice-toggle" class="switch-control" role="switch" aria-checked="${voiceOn}" tabindex="0" title="开启后将在切组间隙播报导赏，随后立即恢复 WASAPI 独占直通">
                <span class="switch-track"></span>
                <span>间隙语音导赏</span>
              </div>
              ${currentSet ? `<button id="btn-dj-replay" class="btn-subtle">▶ 重新播这一组</button>` : ''}
            </div>
            <span class="intel-meta-text tabular-num">
              ${currentSet?.used_llm ? '已接入 AI 润色导赏词' : '本地声学策展 · 零音染直通'}
            </span>
          </div>
        </div>

        ${currentSet ? `
          <div class="dj-editorial-note">
            <div class="dj-editorial-label">${escapeHtml(currentSet.vibe_label)}</div>
            <div>${escapeHtml(currentSet.intro_script)}</div>
          </div>

          <div class="dj-track-list">
            ${currentSet.tracks.map((item, idx) => {
              const t = item.track;
              const cov = coverUrl(t.cover_hash, 'thumb');
              const isPlaying = state.player.current_track?.id === t.id;
              const isFav = state.favoriteIds.has(t.id);
              const bpmTxt = item.bpm ? `${Math.round(item.bpm)} BPM` : '分析中';
              return `
                <div class="dj-track-row ${isPlaying ? 'playing' : ''}" data-dj-idx="${idx}">
                  ${cov ? `<img class="dj-track-cover" src="${cov}" alt="" />` : `<div class="dj-track-cover">♪</div>`}
                  <div style="min-width:0;">
                    <div class="dj-track-title">${escapeHtml(t.title)}</div>
                    <div class="dj-track-sub">${escapeHtml(t.artist)} · ${escapeHtml(t.album)} · ${escapeHtml(item.reason_tag)}</div>
                  </div>
                  <div class="dj-track-right tabular-num">
                    <div>${escapeHtml(formatSpecBadge(t))}</div>
                    <div class="dj-track-right-sub">${bpmTxt} · ${formatDuration(t.duration_ms)}</div>
                  </div>
                  <button class="fav-btn dj-track-fav ${isFav ? 'favorited' : ''}" data-fav-tid="${t.id}" title="${isFav ? '取消收藏' : '加入我的收藏'}" aria-pressed="${isFav}">${heartSvg('heart-icon-sm')}</button>
                </div>
              `;
            }).join('')}
          </div>
        ` : ''}

        <div class="intel-split-grid">
          <div class="intel-section">
            <h2>离线声学指纹库</h2>
            <p class="tabular-num">已提取 BPM、能量、动态范围与频谱明亮度：${analysis.analyzed_tracks} / ${analysis.total_tracks} 首 (${analyzedPct}%)</p>
            <div style="display:flex;gap:10px;align-items:center;">
              <button id="btn-run-analysis" class="btn-subtle">
                ${analysis.analyzing ? '后台分析中...' : '立即扫描分析未分析曲目'}
              </button>
            </div>
          </div>

          <div class="intel-section">
            <h2>接入可选模型润色串场词</h2>
            <p>不填写也可离线运行；填入 OpenAI 兼容地址后将自动润色更细腻的导赏词。</p>
            <input id="dj-llm-ep" class="intel-input" placeholder="接口地址 (如 http://127.0.0.1:11434/v1)" value="${escapeHtml(settings.dj_llm_endpoint || '')}" />
            <div style="display:flex;gap:8px;">
              <input id="dj-llm-model" class="intel-input" placeholder="模型名 (如 gpt-4o-mini / gemini-2.5-flash)" value="${escapeHtml(settings.dj_llm_model || '')}" />
              <input id="dj-llm-key" type="password" class="intel-input" placeholder="API Key (可选)" value="${escapeHtml(settings.dj_llm_api_key || '')}" />
            </div>
            <div style="display:flex;justify-content:flex-end;">
              <button id="btn-save-dj-llm" class="btn-subtle">保存串场模型配置</button>
            </div>
          </div>
        </div>
      </div>
    `;

    // 事件绑定
    container.querySelectorAll('.vibe-seg-btn').forEach((btn) => {
      btn.addEventListener('click', () => {
        selectedVibe = btn.dataset.vibe;
        container.querySelectorAll('.vibe-seg-btn').forEach((b) => b.classList.remove('active'));
        btn.classList.add('active');
      });
    });

    document.getElementById('btn-dj-curate')?.addEventListener('click', async () => {
      if (busy) return;
      await triggerCurateAndPlay(container, voiceOn);
    });

    document.getElementById('btn-dj-replay')?.addEventListener('click', async () => {
      if (!currentSet?.tracks?.length) return;
      await playCuratedWithOptionalSpeech(currentSet, voiceOn);
    });

    document.getElementById('btn-dj-continuous-toggle')?.addEventListener('click', async () => {
      const next = !continuousOn;
      await api.updateDjSettings({ continuous: next });
      deps.showToast(next ? '已开启无限电台续播：播完自动无缝衔接下一组' : '已切换为单组 5 首播放');
      render(container);
    });

    document.getElementById('btn-dj-voice-toggle')?.addEventListener('click', async () => {
      const next = !voiceOn;
      await api.updateDjSettings({ voiceEnabled: next });
      deps.showToast(next ? '已开启间隙语音导赏（正片依然保持 WASAPI 独占直通）' : '已切换为安静文字导赏模式');
      render(container);
    });

    document.getElementById('btn-run-analysis')?.addEventListener('click', async () => {
      try {
        const started = await api.startAcousticAnalysis();
        deps.showToast(started ? '已启动后台声学特征提取' : '声学分析正在进行中');
      } catch (e) {
        deps.showToast(String(e), 'warn');
      }
    });

    document.getElementById('btn-save-dj-llm')?.addEventListener('click', async () => {
      const ep = document.getElementById('dj-llm-ep').value;
      const mdl = document.getElementById('dj-llm-model').value;
      const key = document.getElementById('dj-llm-key').value;
      await api.updateDjSettings({ llmEndpoint: ep, llmModel: mdl, llmApiKey: key });
      deps.showToast('已保存 DJ 串场模型设置');
    });

    container.querySelectorAll('.dj-track-row').forEach((card) => {
      card.addEventListener('click', (e) => {
        if (e.target.closest('.dj-track-fav')) return;
        if (!currentSet?.tracks?.length) return;
        const idx = Number(card.dataset.djIdx);
        api.playDjTracks(currentSet.tracks.map((c) => c.track.id), idx, selectedVibe);
      });
    });

    container.querySelectorAll('.dj-track-fav').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        if (deps.toggleFavoriteTrack) {
          deps.toggleFavoriteTrack(Number(btn.dataset.favTid));
        }
      });
    });
  }

  async function triggerCurateAndPlay(container, voiceOn) {
    busy = true;
    const btn = document.getElementById('btn-dj-curate');
    if (btn) btn.textContent = '策展中...';
    try {
      const waitSpeech = voiceOn && typeof window.speechSynthesis !== 'undefined';
      const set = await api.generateDjSet(selectedVibe, true, waitSpeech);
      currentSet = set;
      state.djSet = set;
      await render(container);
      if (waitSpeech) {
        await speakIntroThenResume(set.intro_script);
      }
    } catch (e) {
      deps.showToast(String(e), 'warn');
    } finally {
      busy = false;
      const b = document.getElementById('btn-dj-curate');
      if (b) b.textContent = currentSet ? '✦ 换一组氛围选曲' : '✦ 开启私人 DJ';
    }
  }

  async function playCuratedWithOptionalSpeech(set, voiceOn) {
    const ids = set.tracks.map((c) => c.track.id);
    if (voiceOn && typeof window.speechSynthesis !== 'undefined') {
      await api.releaseAudioForSpeech();
      await api.playDjTracks(ids, 0, selectedVibe);
      await api.releaseAudioForSpeech();
      await speakIntroThenResume(set.intro_script);
    } else {
      await api.playDjTracks(ids, 0, selectedVibe);
    }
  }

  function onAutoSetUpdated(newSet) {
    if (!newSet) return;
    currentSet = newSet;
    state.djSet = newSet;
    if (state.nav === 'dj') {
      const canvas = document.getElementById('content-canvas');
      if (canvas) render(canvas);
    }
  }

  async function speakIntroThenResume(text) {
    try {
      await api.releaseAudioForSpeech();
      await new Promise((resolve) => {
        window.speechSynthesis.cancel();
        const utter = new SpeechSynthesisUtterance(text);
        utter.lang = 'zh-CN';
        utter.rate = 0.96;
        utter.pitch = 0.98;
        let finished = false;
        const done = () => {
          if (finished) return;
          finished = true;
          resolve();
        };
        utter.onend = done;
        utter.onerror = done;
        setTimeout(done, 16000);
        window.speechSynthesis.speak(utter);
      });
    } finally {
      await api.resume();
    }
  }

  return { render, onAutoSetUpdated };
}
