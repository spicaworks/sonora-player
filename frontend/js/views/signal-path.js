import { api, escapeHtml } from '../api.js';
import { state } from '../state.js';

export function initSignalPathPopover(visualizer) {
  const pill = document.getElementById('signal-pill');
  const pillText = document.getElementById('signal-pill-text');
  const popover = document.getElementById('signal-popover');
  const popDot = document.getElementById('popover-quality-dot');
  const stagesList = document.getElementById('signal-stages-list');
  const deviceSelect = document.getElementById('device-select');
  const modeSeg = document.getElementById('mode-segmented');
  const deliveryRow = document.getElementById('delivery-row');
  const deliverySeg = document.getElementById('delivery-segmented');
  const popLockBtn = document.getElementById('btn-popover-lock');

  pill?.addEventListener('click', async (e) => {
    e.stopPropagation();
    state.popoverOpen = !state.popoverOpen;
    popover.classList.toggle('hidden', !state.popoverOpen);
    api.setMeterVisible(state.popoverOpen).catch(() => {});
    if (state.popoverOpen) {
      try {
        const [snap] = await Promise.all([api.getPlayerSnapshot(), refreshDevices()]);
        if (snap) state.player = snap;
      } catch {
        await refreshDevices();
      }
      render();
      visualizer.drawOnce();
    }
  });

  document.addEventListener('click', (e) => {
    if (!state.popoverOpen) return;
    if (!popover.contains(e.target) && !pill.contains(e.target)) {
      state.popoverOpen = false;
      popover.classList.add('hidden');
      api.setMeterVisible(false).catch(() => {});
    }
  });

  deviceSelect?.addEventListener('change', () => {
    api.setOutputDevice(deviceSelect.value || null);
  });

  modeSeg?.querySelectorAll('.seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      api.setOutputMode(btn.dataset.mode);
    });
  });

  deliverySeg?.querySelectorAll('.seg-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      api.setExclusiveDelivery(btn.dataset.delivery);
    });
  });

  popLockBtn?.addEventListener('click', () => {
    api.setBitPerfectLock(!state.player.bit_perfect_lock);
  });

  async function refreshDevices() {
    try {
      const devices = await api.getAudioDevices();
      const curId = state.player.output_device_id;
      deviceSelect.innerHTML = devices
        .map((d) => {
          const tag = d.is_default ? ' (系统默认)' : '';
          const sel = d.id === curId ? 'selected' : '';
          return `<option value="${escapeHtml(d.id)}" ${sel}>${escapeHtml(d.name)}${tag}</option>`;
        })
        .join('');
    } catch {
      deviceSelect.innerHTML = '<option value="">未检测到音频设备</option>';
    }
  }

  function render() {
    const sp = state.player.signal_path || { quality: 'idle', summary_badge: 'WASAPI 就绪', stages: [] };
    pill.className = `signal-pill quality-${sp.quality}`;
    pillText.textContent = sp.summary_badge || 'WASAPI 就绪';

    popDot.className = `signal-dot dot-${sp.quality}`;

    if (!sp.stages || !sp.stages.length) {
      stagesList.innerHTML = '<div style="font-size:12px;color:var(--text-muted);">等待音频流激活...</div>';
    } else {
      stagesList.innerHTML = sp.stages
        .map(
          (st) => `
          <div class="signal-stage-row">
            <span class="stage-dot dot-${escapeHtml(st.status)}"></span>
            <div class="stage-body">
              <div class="stage-title">${escapeHtml(st.title)}</div>
              <div class="stage-detail tabular-num">${escapeHtml(st.detail)}</div>
            </div>
          </div>
        `
        )
        .join('');
    }

    modeSeg?.querySelectorAll('.seg-btn').forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.mode === state.player.output_mode);
    });
    const isExclusive = state.player.output_mode === 'exclusive';
    deliveryRow?.classList.toggle('hidden', !isExclusive);
    const curDelivery = state.player.exclusive_delivery || 'push';
    deliverySeg?.querySelectorAll('.seg-btn').forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.delivery === curDelivery);
    });
    popLockBtn?.classList.toggle('active', state.player.bit_perfect_lock);
  }

  function close() {
    state.popoverOpen = false;
    popover.classList.add('hidden');
    api.setMeterVisible(false).catch(() => {});
  }

  return { render, close, refreshDevices };
}
