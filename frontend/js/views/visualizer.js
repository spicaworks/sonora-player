import { state } from '../state.js';

export function initVisualizer() {
  const canvas = document.getElementById('viz-canvas');
  const clipLamp = document.getElementById('viz-clip-lamp');
  let latestFrame = {
    left_rms_db: -90,
    right_rms_db: -90,
    left_peak_db: -90,
    right_peak_db: -90,
    clipped: false,
    spectrum: new Array(48).fill(0),
  };
  let clipTimer = null;
  let rafId = null;

  document.querySelectorAll('.pop-tab').forEach((tab) => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('.pop-tab').forEach((t) => t.classList.remove('active'));
      tab.classList.add('active');
      state.vizMode = tab.dataset.viz;
      drawOnce();
    });
  });

  function pushFrame(frame) {
    latestFrame = frame;
    if (frame.clipped) {
      clipLamp.classList.add('clipped');
      clearTimeout(clipTimer);
      clipTimer = setTimeout(() => clipLamp.classList.remove('clipped'), 1200);
    }
    if (state.popoverOpen && !rafId) {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        drawOnce();
      });
    }
  }

  function drawOnce() {
    const rect = canvas.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    const dpr = window.devicePixelRatio || 1;
    const w = Math.round(rect.width * dpr);
    const h = Math.round(rect.height * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }

    const ctx = canvas.getContext('2d');
    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, rect.width, rect.height);

    if (state.vizMode === 'spectrum') {
      drawSpectrum(ctx, rect.width, rect.height, latestFrame.spectrum || []);
    } else {
      drawVuMeters(ctx, rect.width, rect.height, latestFrame);
    }
    ctx.restore();
  }

  function drawSpectrum(ctx, width, height, bands) {
    const count = bands.length || 48;
    const padX = 12;
    const padY = 12;
    const usableW = width - padX * 2;
    const usableH = height - padY * 2;
    const step = usableW / count;
    const barW = Math.max(2, step * 0.62);

    const isLight = state.theme === 'light';
    const grad = ctx.createLinearGradient(0, height - padY, 0, padY);
    grad.addColorStop(0, isLight ? 'rgba(184, 83, 24, 0.55)' : 'rgba(217, 119, 54, 0.55)');
    grad.addColorStop(0.62, isLight ? 'rgba(184, 83, 24, 0.92)' : 'rgba(217, 119, 54, 0.94)');
    grad.addColorStop(1, isLight ? 'rgba(13, 148, 136, 0.96)' : 'rgba(45, 212, 191, 0.98)');

    ctx.fillStyle = grad;
    for (let i = 0; i < count; i++) {
      const val = Math.max(0.02, Math.min(1, bands[i] || 0));
      const bh = val * usableH;
      const x = padX + i * step;
      const y = height - padY - bh;
      ctx.beginPath();
      ctx.roundRect(x, y, barW, bh, 2);
      ctx.fill();
    }
  }

  function drawVuMeters(ctx, width, height, frame) {
    const isLight = state.theme === 'light';
    const textColor = isLight ? '#52525b' : '#a1a1aa';
    const trackBg = isLight ? 'rgba(0,0,0,0.08)' : 'rgba(255,255,255,0.08)';
    const dbToNorm = (db) => Math.max(0, Math.min(1, (db + 60) / 60));

    const channels = [
      { label: 'L', rms: frame.left_rms_db, peak: frame.left_peak_db, y: 28 },
      { label: 'R', rms: frame.right_rms_db, peak: frame.right_peak_db, y: 70 },
    ];

    ctx.font = '600 12px "Segoe UI Variable Display", "Segoe UI", sans-serif';
    const barLeft = 34;
    const barRight = width - 64;
    const barW = Math.max(40, barRight - barLeft);

    for (const ch of channels) {
      ctx.fillStyle = textColor;
      ctx.fillText(ch.label, 14, ch.y + 13);

      ctx.fillStyle = trackBg;
      ctx.beginPath();
      ctx.roundRect(barLeft, ch.y, barW, 16, 4);
      ctx.fill();

      const rmsNorm = dbToNorm(ch.rms);
      const peakNorm = dbToNorm(ch.peak);
      const grad = ctx.createLinearGradient(barLeft, 0, barLeft + barW, 0);
      grad.addColorStop(0, '#38bdf8');
      grad.addColorStop(0.75, '#e5b869');
      grad.addColorStop(0.95, '#f59e0b');
      grad.addColorStop(1, '#ef4444');

      ctx.fillStyle = grad;
      ctx.beginPath();
      ctx.roundRect(barLeft, ch.y, barW * rmsNorm, 16, 4);
      ctx.fill();

      // Peak Hold 指针
      if (peakNorm > 0.01) {
        const px = barLeft + barW * peakNorm;
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(px - 1, ch.y - 1, 2, 18);
      }

      ctx.fillStyle = textColor;
      const dbLabel = ch.peak <= -89 ? '-∞ dB' : `${ch.peak.toFixed(1)} dB`;
      ctx.fillText(dbLabel, barLeft + barW + 10, ch.y + 13);
    }
  }

  return { pushFrame, drawOnce };
}
