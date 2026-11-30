/**
 * Magic Wand flood-fill repair:
 * Uses the clicked pixel's color in `orig` as the seed and floods 4-connected neighbors
 * whose original color is within `tol` Euclidean distance.
 * - `restore`: only modifies currently transparent pixels (`proc alpha < 128`), restoring them to `orig` RGBA.
 * - `erase`: only modifies currently opaque pixels (`proc alpha >= 128`), setting their alpha to `0`.
 */
export function applyWandFloodFix(
  orig: ImageData,
  proc: ImageData,
  w: number,
  h: number,
  sx: number,
  sy: number,
  tol: number,
  mode: 'restore' | 'erase'
): number {
  const o = orig.data;
  const p = proc.data;
  const wantTransparent = mode === 'restore';
  const okA = (i: number) => (wantTransparent ? (p[i + 3] ?? 0) < 128 : (p[i + 3] ?? 0) >= 128);
  const si = (sy * w + sx) * 4;
  if (!okA(si)) return 0;

  const sr = o[si] ?? 0;
  const sg = o[si + 1] ?? 0;
  const sb = o[si + 2] ?? 0;
  const T = tol * tol * 3;
  const match = (i: number) => {
    const dr = (o[i] ?? 0) - sr;
    const dg = (o[i + 1] ?? 0) - sg;
    const db = (o[i + 2] ?? 0) - sb;
    return dr * dr + dg * dg + db * db <= T;
  };

  const seen = new Uint8Array(w * h);
  const stack = new Int32Array(w * h);
  let sp = 0;
  let count = 0;
  const start = sy * w + sx;
  seen[start] = 1;
  stack[sp++] = start;

  while (sp > 0) {
    const q = stack[--sp]!;
    const i = q * 4;
    if (!okA(i) || !match(i)) continue;
    if (mode === 'restore') {
      p[i] = o[i] ?? 0;
      p[i + 1] = o[i + 1] ?? 0;
      p[i + 2] = o[i + 2] ?? 0;
      p[i + 3] = 255;
    } else {
      p[i + 3] = 0;
    }
    count++;
    const x = q % w;
    const y = (q / w) | 0;
    if (x > 0 && !seen[q - 1]) {
      seen[q - 1] = 1;
      stack[sp++] = q - 1;
    }
    if (x < w - 1 && !seen[q + 1]) {
      seen[q + 1] = 1;
      stack[sp++] = q + 1;
    }
    if (y > 0 && !seen[q - w]) {
      seen[q - w] = 1;
      stack[sp++] = q - w;
    }
    if (y < h - 1 && !seen[q + w]) {
      seen[q + w] = 1;
      stack[sp++] = q + w;
    }
  }
  return count;
}

/**
 * Solid-color & dual-tone checkerboard connected-component cutout + adaptive edge unmixing:
 * 1. Estimates dominant border color — and automatically detects alternating two-tone
 *    checkerboard backdrops (mint chroma-key, neutral gray, or AI-hallucinated grids).
 * 2. Removes connected components touching the border (plus verified interior holes).
 * 3. Preserves razor-sharp binary alpha on crisp pixel-art blocks, or unmixes the 3px
 *    anti-aliased transition ring on smooth illustrations.
 */
export function removeSolidBackground(
  sourceCanvas: HTMLCanvasElement,
  tol: number,
  removeHoles = true
): HTMLCanvasElement {
  const w = sourceCanvas.width;
  const h = sourceCanvas.height;
  const cv = document.createElement('canvas');
  cv.width = w;
  cv.height = h;
  const ctx = cv.getContext('2d', { willReadFrequently: true })!;
  ctx.drawImage(sourceCanvas, 0, 0);
  const id = ctx.getImageData(0, 0, w, h);
  removeBgCore(id.data, w, h, tol, removeHoles);
  ctx.putImageData(id, 0, 0);
  return cv;
}

function removeBgCore(
  d: Uint8ClampedArray,
  w: number,
  h: number,
  tol: number,
  removeHoles: boolean
): void {
  const n = w * h;
  if (n === 0) return;
  const buckets = new Map<number, { n: number; r: number; g: number; bl: number }>();
  const borderIndices: number[] = [];

  const feed = (x: number, y: number) => {
    const p = y * w + x;
    const i = p * 4;
    if ((d[i + 3] ?? 0) < 180) return;
    borderIndices.push(p);
    const r = d[i] ?? 0;
    const g = d[i + 1] ?? 0;
    const bl = d[i + 2] ?? 0;
    const key = ((r >> 4) << 8) | ((g >> 4) << 4) | (bl >> 4);
    let b = buckets.get(key);
    if (!b) {
      b = { n: 0, r: 0, g: 0, bl: 0 };
      buckets.set(key, b);
    }
    b.n++;
    b.r += r;
    b.g += g;
    b.bl += bl;
  };

  for (let x = 0; x < w; x++) feed(x, 0);
  for (let y = 1; y < h - 1; y++) feed(w - 1, y);
  if (h > 1) {
    for (let x = w - 1; x >= 0; x--) feed(x, h - 1);
  }
  if (w > 1) {
    for (let y = h - 2; y >= 1; y--) feed(0, y);
  }

  // If the entire outer perimeter is already transparent, background is already cut out —
  // never fall back to synthetic #FFFFFF which would erase interior white highlights.
  if (borderIndices.length === 0) return;

  let best = { n: 1, r: 255, g: 255, bl: 255 };
  for (const b of buckets.values()) {
    if (b.n > best.n) best = b;
  }
  let bR = best.r / best.n;
  let bG = best.g / best.n;
  let bB = best.bl / best.n;

  // Refine primary centroid and check for a secondary alternating checkerboard tile color
  let sum1R = 0,
    sum1G = 0,
    sum1B = 0,
    cnt1 = 0;
  const secBuckets = new Map<number, { n: number; r: number; g: number; bl: number }>();
  for (const p of borderIndices) {
    const i = p * 4;
    const r = d[i] ?? 0;
    const g = d[i + 1] ?? 0;
    const bl = d[i + 2] ?? 0;
    const d1 = (r - bR) * (r - bR) + (g - bG) * (g - bG) + (bl - bB) * (bl - bB);
    if (d1 <= 100) {
      sum1R += r;
      sum1G += g;
      sum1B += bl;
      cnt1++;
    } else {
      const key = ((r >> 4) << 8) | ((g >> 4) << 4) | (bl >> 4);
      let sb = secBuckets.get(key);
      if (!sb) {
        sb = { n: 0, r: 0, g: 0, bl: 0 };
        secBuckets.set(key, sb);
      }
      sb.n++;
      sb.r += r;
      sb.g += g;
      sb.bl += bl;
    }
  }
  if (cnt1 >= 4) {
    bR = sum1R / cnt1;
    bG = sum1G / cnt1;
    bB = sum1B / cnt1;
  }

  let secBest = { n: 0, r: bR, g: bG, bl: bB };
  for (const sb of secBuckets.values()) {
    if (sb.n > secBest.n) secBest = sb;
  }

  let hasDualChecker = false;
  let b2R = bR,
    b2G = bG,
    b2B = bB;
  if (secBest.n >= 8 && borderIndices.length >= 24) {
    const cand2R = secBest.r / secBest.n;
    const cand2G = secBest.g / secBest.n;
    const cand2B = secBest.bl / secBest.n;
    let sum2R = 0,
      sum2G = 0,
      sum2B = 0,
      cnt2 = 0;
    for (const p of borderIndices) {
      const i = p * 4;
      const r = d[i] ?? 0;
      const g = d[i + 1] ?? 0;
      const bl = d[i + 2] ?? 0;
      const d2 =
        (r - cand2R) * (r - cand2R) + (g - cand2G) * (g - cand2G) + (bl - cand2B) * (bl - cand2B);
      if (d2 <= 120) {
        sum2R += r;
        sum2G += g;
        sum2B += bl;
        cnt2++;
      }
    }
    if (cnt2 >= Math.max(8, Math.floor(cnt1 * 0.18)) && cnt1 + cnt2 >= borderIndices.length * 0.45) {
      const c2R = sum2R / cnt2;
      const c2G = sum2G / cnt2;
      const c2B = sum2B / cnt2;
      const pairDist = Math.hypot(c2R - bR, c2G - bG, c2B - bB);
      if (pairDist >= 9 && pairDist <= 120) {
        let switches = 0;
        let lastWhich = 0;
        const matchThresh2 = Math.max(196, tol * tol * 2.2);
        for (const p of borderIndices) {
          const i = p * 4;
          const r = d[i] ?? 0;
          const g = d[i + 1] ?? 0;
          const bl = d[i + 2] ?? 0;
          const da = (r - bR) * (r - bR) + (g - bG) * (g - bG) + (bl - bB) * (bl - bB);
          const db = (r - c2R) * (r - c2R) + (g - c2G) * (g - c2G) + (bl - c2B) * (bl - c2B);
          const which = da <= db && da <= matchThresh2 ? 1 : db < da && db <= matchThresh2 ? 2 : 0;
          if (which !== 0) {
            if (lastWhich !== 0 && which !== lastWhich) switches++;
            lastWhich = which;
          }
        }
        if (switches >= 6) {
          hasDualChecker = true;
          b2R = c2R;
          b2G = c2G;
          b2B = c2B;
        }
      }
    }
  }

  const isMintChromaChecker =
    hasDualChecker &&
    bG > Math.max(bR, bB) + 8 &&
    b2G > Math.max(b2R, b2B) + 8 &&
    bG >= 165 &&
    b2G >= 165;

  const tol2 = tol * tol * 3;
  const dist2A = (i: number) => {
    const dr = (d[i] ?? 0) - bR;
    const dg = (d[i + 1] ?? 0) - bG;
    const db = (d[i + 2] ?? 0) - bB;
    return dr * dr + dg * dg + db * db;
  };
  const dist2B = (i: number) => {
    const dr = (d[i] ?? 0) - b2R;
    const dg = (d[i + 1] ?? 0) - b2G;
    const db = (d[i + 2] ?? 0) - b2B;
    return dr * dr + dg * dg + db * db;
  };
  const dist2 = (i: number) => (hasDualChecker ? Math.min(dist2A(i), dist2B(i)) : dist2A(i));

  const label = new Int32Array(n);
  const stack = new Int32Array(n);
  const compArea: number[] = [];
  const compBorder: boolean[] = [];
  const compDualBoth: boolean[] = [];

  for (let p = 0; p < n; p++) {
    if (label[p] || (d[p * 4 + 3] ?? 0) < 16 || dist2(p * 4) > tol2) continue;
    const cid = compArea.length + 1;
    let area = 0;
    let border = false;
    let seenA = false;
    let seenB = false;
    let sp = 0;
    label[p] = cid;
    stack[sp++] = p;
    while (sp > 0) {
      const q = stack[--sp]!;
      area++;
      if (hasDualChecker) {
        if (dist2A(q * 4) <= dist2B(q * 4)) seenA = true;
        else seenB = true;
      }
      const x = q % w;
      const y = (q / w) | 0;
      if (x === 0 || y === 0 || x === w - 1 || y === h - 1) border = true;
      if (x > 0 && !label[q - 1] && (d[(q - 1) * 4 + 3] ?? 0) >= 16 && dist2((q - 1) * 4) <= tol2) {
        label[q - 1] = cid;
        stack[sp++] = q - 1;
      }
      if (
        x < w - 1 &&
        !label[q + 1] &&
        (d[(q + 1) * 4 + 3] ?? 0) >= 16 &&
        dist2((q + 1) * 4) <= tol2
      ) {
        label[q + 1] = cid;
        stack[sp++] = q + 1;
      }
      if (y > 0 && !label[q - w] && (d[(q - w) * 4 + 3] ?? 0) >= 16 && dist2((q - w) * 4) <= tol2) {
        label[q - w] = cid;
        stack[sp++] = q - w;
      }
      if (
        y < h - 1 &&
        !label[q + w] &&
        (d[(q + w) * 4 + 3] ?? 0) >= 16 &&
        dist2((q + w) * 4) <= tol2
      ) {
        label[q + w] = cid;
        stack[sp++] = q + w;
      }
    }
    compArea.push(area);
    compBorder.push(border);
    compDualBoth.push(seenA && seenB);
  }

  const minArea = Math.max(12, Math.round(n * 0.00003));
  const removed = new Uint8Array(n);
  for (let p = 0; p < n; p++) {
    const L = label[p] ?? 0;
    if (L <= 0) continue;
    const isBorder = compBorder[L - 1] ?? false;
    const holeOk =
      removeHoles &&
      (compArea[L - 1] ?? 0) >= minArea &&
      (!hasDualChecker || isMintChromaChecker || (compDualBoth[L - 1] ?? false));
    if (isBorder || holeOk) {
      removed[p] = 1;
      d[p * 4 + 3] = 0;
    }
  }

  const orig = new Uint8ClampedArray(d);
  const odist2 = (i: number) => {
    const dr1 = (orig[i] ?? 0) - bR;
    const dg1 = (orig[i + 1] ?? 0) - bG;
    const db1 = (orig[i + 2] ?? 0) - bB;
    const d1 = dr1 * dr1 + dg1 * dg1 + db1 * db1;
    if (!hasDualChecker) return d1;
    const dr2 = (orig[i] ?? 0) - b2R;
    const dg2 = (orig[i + 1] ?? 0) - b2G;
    const db2 = (orig[i + 2] ?? 0) - b2B;
    return Math.min(d1, dr2 * dr2 + dg2 * dg2 + db2 * db2);
  };

  const unmix = (p: number) => {
    const i = p * 4;
    const x = p % w;
    const y = (p / w) | 0;
    const dr1 = (orig[i] ?? 0) - bR;
    const dg1 = (orig[i + 1] ?? 0) - bG;
    const db1 = (orig[i + 2] ?? 0) - bB;
    const dr2 = (orig[i] ?? 0) - b2R;
    const dg2 = (orig[i + 1] ?? 0) - b2G;
    const db2 = (orig[i + 2] ?? 0) - b2B;
    const useSecond =
      hasDualChecker && dr2 * dr2 + dg2 * dg2 + db2 * db2 < dr1 * dr1 + dg1 * dg1 + db1 * db1;
    const refR = useSecond ? b2R : bR;
    const refG = useSecond ? b2G : bG;
    const refB = useSecond ? b2B : bB;

    let fi = i;
    let fd = odist2(i);
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        const nx = x + dx;
        const ny = y + dy;
        if (nx < 0 || ny < 0 || nx >= w || ny >= h) continue;
        const np = ny * w + nx;
        if (removed[np]) continue;
        const D = odist2(np * 4);
        if (D > fd) {
          fd = D;
          fi = np * 4;
        }
      }
    }
    const fr = (orig[fi] ?? 0) - refR;
    const fg = (orig[fi + 1] ?? 0) - refG;
    const fb = (orig[fi + 2] ?? 0) - refB;
    const den = fr * fr + fg * fg + fb * fb;
    let a: number;
    if (den < 1e-6) {
      a = odist2(i) > tol2 ? 1 : 0;
    } else {
      a =
        (((orig[i] ?? 0) - refR) * fr +
          ((orig[i + 1] ?? 0) - refG) * fg +
          ((orig[i + 2] ?? 0) - refB) * fb) /
        den;
    }
    if (a <= 0.06) {
      d[i + 3] = 0;
      return;
    }
    if (a >= 0.94) return;
    d[i] = ((orig[i] ?? 0) - (1 - a) * refR) / a;
    d[i + 1] = ((orig[i + 1] ?? 0) - (1 - a) * refG) / a;
    d[i + 2] = ((orig[i + 2] ?? 0) - (1 - a) * refB) / a;
    d[i + 3] = a * 255;
  };

  const ring = new Uint8Array(n);
  let frontier: number[] = [];
  for (let p = 0; p < n; p++) {
    if (!removed[p]) continue;
    const x = p % w;
    const y = (p / w) | 0;
    if (
      (x > 0 && !removed[p - 1]) ||
      (x < w - 1 && !removed[p + 1]) ||
      (y > 0 && !removed[p - w]) ||
      (y < h - 1 && !removed[p + w])
    ) {
      frontier.push(p);
    }
  }

  // Detect crisp nearest-neighbor pixel-art blocks along the foreground boundary:
  // if >= 78% of boundary foreground pixels belong to flat >=2px blocks, skip 3px soft unmixing
  // so hard pixel-art contours stay 100% binary alpha (0 or 255) without ghosting.
  let fgChecked = 0;
  let fgFlatBlock = 0;
  const fgSeen = new Uint8Array(n);
  for (const q of frontier) {
    const x = q % w;
    const y = (q / w) | 0;
    const nbs = [
      x > 0 ? q - 1 : -1,
      x < w - 1 ? q + 1 : -1,
      y > 0 ? q - w : -1,
      y < h - 1 ? q + w : -1
    ];
    for (const nb of nbs) {
      if (nb < 0 || removed[nb] || fgSeen[nb]) continue;
      fgSeen[nb] = 1;
      fgChecked++;
      const ni = nb * 4;
      const r0 = orig[ni] ?? 0;
      const g0 = orig[ni + 1] ?? 0;
      const b0 = orig[ni + 2] ?? 0;
      const nx = nb % w;
      const ny = (nb / w) | 0;
      const inbs = [
        nx > 0 ? nb - 1 : -1,
        nx < w - 1 ? nb + 1 : -1,
        ny > 0 ? nb - w : -1,
        ny < h - 1 ? nb + w : -1
      ];
      let hasIdentical = false;
      for (const inb of inbs) {
        if (inb < 0 || removed[inb]) continue;
        const ii = inb * 4;
        if (orig[ii] === r0 && orig[ii + 1] === g0 && orig[ii + 2] === b0) {
          hasIdentical = true;
          break;
        }
      }
      if (hasIdentical) fgFlatBlock++;
    }
  }
  const isCrispPixelEdge = fgChecked >= 16 && fgFlatBlock >= fgChecked * 0.78;
  if (isCrispPixelEdge) return;

  for (let dist = 1; dist <= 3 && frontier.length > 0; dist++) {
    const next: number[] = [];
    for (const q of frontier) {
      const x = q % w;
      const y = (q / w) | 0;
      const nbs = [
        x > 0 ? q - 1 : -1,
        x < w - 1 ? q + 1 : -1,
        y > 0 ? q - w : -1,
        y < h - 1 ? q + w : -1
      ];
      for (const nb of nbs) {
        if (nb < 0 || removed[nb] || ring[nb]) continue;
        ring[nb] = dist;
        unmix(nb);
        next.push(nb);
      }
    }
    frontier = next;
  }
}

export function computeAlphaBounds(
  d: Uint8ClampedArray,
  w: number,
  h: number,
  threshold = 8
): [number, number, number, number] | null {
  let x0 = w;
  let y0 = h;
  let x1 = -1;
  let y1 = -1;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      if ((d[(y * w + x) * 4 + 3] ?? 0) > threshold) {
        if (x < x0) x0 = x;
        if (x > x1) x1 = x;
        if (y < y0) y0 = y;
        if (y > y1) y1 = y;
      }
    }
  }
  return x1 < 0 ? null : [x0, y0, x1 - x0 + 1, y1 - y0 + 1];
}
