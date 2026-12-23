const DEFAULT_PRIMARY = [180, 138, 72];
const DEFAULT_SECONDARY = [92, 120, 168];

let lastExtractedHash = null;

/**
 * 从当前专辑封面抽取柔和主副色并平滑写入 CSS 环境光变量
 */
export function updateAmbientFromCover(coverHash, imgUrl) {
  if (!coverHash || !imgUrl) {
    lastExtractedHash = null;
    applyAmbientColors(DEFAULT_PRIMARY, DEFAULT_SECONDARY);
    return;
  }
  if (lastExtractedHash === coverHash) return;
  lastExtractedHash = coverHash;

  const img = new Image();
  img.crossOrigin = 'anonymous';
  img.onload = () => {
    try {
      const canvas = document.createElement('canvas');
      canvas.width = 32;
      canvas.height = 32;
      const ctx = canvas.getContext('2d', { willReadFrequently: true });
      ctx.drawImage(img, 0, 0, 32, 32);
      const data = ctx.getImageData(0, 0, 32, 32).data;

      let r1 = 0, g1 = 0, b1 = 0, c1 = 0;
      let r2 = 0, g2 = 0, b2 = 0, c2 = 0;
      for (let i = 0; i < data.length; i += 4) {
        const r = data[i], g = data[i + 1], b = data[i + 2];
        const max = Math.max(r, g, b);
        const min = Math.min(r, g, b);
        const luma = 0.299 * r + 0.587 * g + 0.114 * b;
        // 过滤极黑极白点，保留唱片画廊质感色彩
        if (luma < 24 || luma > 235) continue;
        const sat = max === 0 ? 0 : (max - min) / max;
        if (i < data.length / 2) {
          const w = 1 + sat * 2;
          r1 += r * w; g1 += g * w; b1 += b * w; c1 += w;
        } else {
          const w = 1 + sat * 2;
          r2 += r * w; g2 += g * w; b2 += b * w; c2 += w;
        }
      }

      const p1 = c1 > 0 ? clampAmbient([r1 / c1, g1 / c1, b1 / c1]) : DEFAULT_PRIMARY;
      const p2 = c2 > 0 ? clampAmbient([r2 / c2, g2 / c2, b2 / c2]) : DEFAULT_SECONDARY;
      applyAmbientColors(p1, p2);
    } catch {
      applyAmbientColors(DEFAULT_PRIMARY, DEFAULT_SECONDARY);
    }
  };
  img.onerror = () => applyAmbientColors(DEFAULT_PRIMARY, DEFAULT_SECONDARY);
  img.src = imgUrl;
}

function clampAmbient([r, g, b]) {
  // 温和限制亮度范围，保证环境光不刺眼、不发灰
  const factor = Math.max(0.65, Math.min(1.25, 145 / Math.max(40, (r + g + b) / 3)));
  return [
    Math.round(Math.min(220, Math.max(36, r * factor))),
    Math.round(Math.min(220, Math.max(36, g * factor))),
    Math.round(Math.min(220, Math.max(36, b * factor))),
  ];
}

function applyAmbientColors(p1, p2) {
  const root = document.documentElement.style;
  root.setProperty('--ambient-r', p1[0]);
  root.setProperty('--ambient-g', p1[1]);
  root.setProperty('--ambient-b', p1[2]);
  root.setProperty('--ambient-2-r', p2[0]);
  root.setProperty('--ambient-2-g', p2[1]);
  root.setProperty('--ambient-2-b', p2[2]);
}
