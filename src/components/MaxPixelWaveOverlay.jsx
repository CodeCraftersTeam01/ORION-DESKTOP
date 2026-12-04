import React, { useEffect, useRef } from 'react';

const COSMIC_COLORS = [
  'rgb(45, 212, 191)',   // 0: teal
  'rgb(56, 189, 248)',   // 1: cyan
  'rgb(59, 130, 246)',   // 2: cobalt blue
  'rgb(96, 165, 250)',   // 3: sky blue
  'rgb(186, 230, 253)',  // 4: pale ice
  'rgb(30, 64, 125)',    // 5: deep cosmic blue
  'rgb(224, 242, 254)',  // 6: leading crest highlight
];

const ALPHA_LEVELS = [0.16, 0.34, 0.56, 0.80];
const NUM_COLORS = COSMIC_COLORS.length;
const NUM_ALPHAS = ALPHA_LEVELS.length;
const NUM_BUCKETS = NUM_COLORS * NUM_ALPHAS;

function hashCell(col, row) {
  let h = (col * 374761393 + row * 668265263) ^ 0x5bf03635;
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967295;
}

function lowerBound(arr, target) {
  let lo = 0;
  let hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] < target) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

const MaxPixelWaveOverlay = React.memo(function MaxPixelWaveOverlay({
  triggerNonce = 0,
  isCentered = false,
}) {
  const canvasRef = useRef(null);

  // Keep .max-wave-ambient synced with actual .chat-input-box position when switching idle <-> active chat
  useEffect(() => {
    const canvas = canvasRef.current;
    const parent = canvas?.parentElement;
    if (!parent) return undefined;

    const syncOrigin = () => {
      const rect = parent.getBoundingClientRect();
      const inputEl =
        parent.parentElement?.querySelector('.chat-input-box') ||
        document.querySelector('.chat-input-box');
      if (inputEl && rect.width > 0 && rect.height > 0) {
        const inputRect = inputEl.getBoundingClientRect();
        if (inputRect.width > 0 && inputRect.height > 0) {
          const ox = inputRect.left + inputRect.width * 0.5 - rect.left;
          const oy = inputRect.top + inputRect.height * 0.5 - rect.top;
          parent.style.setProperty('--max-wave-ox', `${ox.toFixed(1)}px`);
          parent.style.setProperty('--max-wave-oy', `${oy.toFixed(1)}px`);
          return;
        }
      }
      parent.style.setProperty('--max-wave-ox', '50%');
      parent.style.setProperty('--max-wave-oy', isCentered ? '50%' : `${Math.max(0, rect.height - 72)}px`);
    };

    const rafId = window.requestAnimationFrame(syncOrigin);
    const settleTimer = setTimeout(syncOrigin, 380);
    window.addEventListener('resize', syncOrigin, { passive: true });
    return () => {
      window.cancelAnimationFrame(rafId);
      clearTimeout(settleTimer);
      window.removeEventListener('resize', syncOrigin);
    };
  }, [isCentered]);

  useEffect(() => {
    if (!triggerNonce) return;
    if (typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) {
      return;
    }
    const canvas = canvasRef.current;
    if (!canvas) return;
    const parent = canvas.parentElement;
    if (!parent) return;

    const ctx = canvas.getContext('2d', { alpha: true, desynchronized: true });
    if (!ctx) return;

    // Pixel art renders identically crisp at 1x while cutting GPU fill-rate by 4x on Retina displays
    const rect = parent.getBoundingClientRect();
    const width = Math.max(1, Math.floor(rect.width));
    const height = Math.max(1, Math.floor(rect.height));
    canvas.width = width;
    canvas.height = height;

    // Dynamically anchor sonic beam & wave impact to the EXACT center of .chat-input-box
    // (centered in idle mode, docked at bottom in active chat mode)
    const inputEl =
      parent.parentElement?.querySelector('.chat-input-box') ||
      document.querySelector('.chat-input-box');
    let ox = width * 0.5;
    let oy = height - 46;
    if (inputEl) {
      const inputRect = inputEl.getBoundingClientRect();
      if (inputRect.width > 0 && inputRect.height > 0) {
        ox = inputRect.left + inputRect.width * 0.5 - rect.left;
        oy = inputRect.top + inputRect.height * 0.5 - rect.top;
      }
    }
    parent.style.setProperty('--max-wave-ox', `${ox.toFixed(1)}px`);
    parent.style.setProperty('--max-wave-oy', `${oy.toFixed(1)}px`);

    const cell = 14;
    const tile = 12;
    const cols = Math.ceil(width / cell);
    const rows = Math.ceil(height / cell);
    const maxDist =
      Math.hypot(Math.max(ox, width - ox), Math.max(oy, height - oy)) + 120;
    const bandWidth = 170;
    const invBand = 1 / bandWidth;
    const durationMs = 1120;

    // Precompute only active cells once and sort by distance from (ox, oy)
    const rawCells = [];
    for (let r = 0; r < rows; r++) {
      const py = r * cell;
      const dy = py + 7 - oy;
      const dy2 = dy * dy;
      for (let c = 0; c < cols; c++) {
        const n = hashCell(c, r);
        if (n < 0.30) continue; // skip cells that never draw
        const px = c * cell;
        const dx = px + 7 - ox;
        const dist = Math.sqrt(dx * dx + dy2);
        const colorIdx = Math.floor(hashCell(c + 31, r + 17) * 6) % 6;
        rawCells.push({ dist, px, py, n, colorIdx });
      }
    }
    rawCells.sort((a, b) => a.dist - b.dist);

    const count = rawCells.length;
    const dists = new Float32Array(count);
    const xs = new Int16Array(count);
    const ys = new Int16Array(count);
    const ns = new Float32Array(count);
    const colors = new Uint8Array(count);
    for (let i = 0; i < count; i++) {
      const it = rawCells[i];
      dists[i] = it.dist;
      xs[i] = it.px;
      ys[i] = it.py;
      ns[i] = it.n;
      colors[i] = it.colorIdx;
    }

    // Reusable bucket buffers (zero allocations during animation frames)
    const bucketCoords = Array.from({ length: NUM_BUCKETS }, () => []);

    const start = performance.now();
    let rafId = 0;

    const draw = (now) => {
      const rawT = (now - start) / durationMs;
      if (rawT >= 1) {
        ctx.clearRect(0, 0, width, height);
        return;
      }

      ctx.clearRect(0, 0, width, height);

      // Smooth easeOutCubic
      const invT = 1 - rawT;
      const eased = 1 - invT * invT * invT;
      const radius = eased * (maxDist + bandWidth);
      const innerR = radius > bandWidth ? radius - bandWidth : 0;
      const globalFade = rawT > 0.76 ? Math.max(0, 1 - (rawT - 0.76) / 0.24) : 1;

      if (globalFade <= 0.01) {
        rafId = requestAnimationFrame(draw);
        return;
      }

      // 1. Binary-search ONLY the cells inside [innerR, radius]
      const startIdx = lowerBound(dists, innerR);
      const endIdx = lowerBound(dists, radius);

      for (let b = 0; b < NUM_BUCKETS; b++) bucketCoords[b].length = 0;

      for (let i = startIdx; i < endIdx; i++) {
        const p = (dists[i] - innerR) * invBand;
        const n = ns[i];
        const threshold = 0.30 + (1 - p) * 0.42;
        if (n < threshold) continue;

        // Parabolic bell envelope (faster than Math.sin, identical smooth fade)
        const bell = 4 * p * (1 - p);
        const leading = p > 0.82 ? (p - 0.82) * 5.55 : 0;
        const alpha = (bell * 0.56 + leading * 0.44) * (0.55 + n * 0.52) * globalFade;
        if (alpha < 0.06) continue;

        const cIdx = leading > 0.45 && n > 0.68 ? 6 : colors[i];
        const aIdx = alpha > 0.66 ? 3 : alpha > 0.44 ? 2 : alpha > 0.24 ? 1 : 0;
        const bucket = bucketCoords[cIdx * NUM_ALPHAS + aIdx];
        bucket.push(xs[i], ys[i]);
      }

      // 2. Flush batched rectangles (at most 28 fill() calls total, zero string GC)
      for (let c = 0; c < NUM_COLORS; c++) {
        ctx.fillStyle = COSMIC_COLORS[c];
        for (let a = 0; a < NUM_ALPHAS; a++) {
          const pts = bucketCoords[c * NUM_ALPHAS + a];
          const len = pts.length;
          if (len === 0) continue;
          ctx.globalAlpha = ALPHA_LEVELS[a] * globalFade;
          ctx.beginPath();
          for (let k = 0; k < len; k += 2) {
            ctx.rect(pts[k], pts[k + 1], tile, tile);
          }
          ctx.fill();
        }
      }

      // 3. Lightweight synchronized circular shockwave impact ring at EXACT leading edge
      if (radius > 6) {
        const ringFade = (rawT < 0.10 ? rawT * 10 : 1) * globalFade;

        ctx.beginPath();
        ctx.arc(ox, oy, radius, 0, Math.PI * 2);
        ctx.globalAlpha = 0.28 * ringFade;
        ctx.strokeStyle = 'rgb(56, 189, 248)';
        ctx.lineWidth = 8;
        ctx.stroke();

        ctx.beginPath();
        ctx.arc(ox, oy, radius, 0, Math.PI * 2);
        ctx.globalAlpha = 0.82 * ringFade;
        ctx.strokeStyle = 'rgb(186, 230, 253)';
        ctx.lineWidth = 2;
        ctx.stroke();

        if (radius > 22) {
          ctx.beginPath();
          ctx.arc(ox, oy, radius - 14, 0, Math.PI * 2);
          ctx.globalAlpha = 0.30 * ringFade;
          ctx.strokeStyle = 'rgb(45, 212, 191)';
          ctx.lineWidth = 1.3;
          ctx.stroke();
        }
      }

      ctx.globalAlpha = 1;
      rafId = requestAnimationFrame(draw);
    };

    rafId = requestAnimationFrame(draw);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      ctx.clearRect(0, 0, width, height);
    };
  }, [triggerNonce]);

  return <canvas ref={canvasRef} className="max-pixel-wave-canvas" aria-hidden="true" />;
});

export default MaxPixelWaveOverlay;
