
// Design audit: DOM style census + contrast + overflow. Evaluated in the page.
export const domAudit = () => {
  const vis = (el) => {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return r.width > 0.5 && r.height > 0.5 && cs.visibility !== 'hidden' && cs.display !== 'none' && +cs.opacity > 0.05;
  };
  const parse = (c) => {
    const m = /rgba?\(([^)]+)\)/.exec(c || '');
    if (!m) return null;
    const p = m[1].split(/[ ,/]+/).filter(Boolean).map(Number);
    return { r: p[0], g: p[1], b: p[2], a: p.length > 3 ? p[3] : 1 };
  };
  const hex = (c) => '#' + [c.r, c.g, c.b].map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');
  const lum = (c) => {
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b);
  };
  const ratio = (a, b) => { const l1 = lum(a), l2 = lum(b); return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05); };
  const over = (top, under) => ({
    r: top.r * top.a + under.r * (1 - top.a), g: top.g * top.a + under.g * (1 - top.a), b: top.b * top.a + under.b * (1 - top.a), a: top.a + under.a * (1 - top.a),
  });
  const bgOf = (el) => {
    let acc = null;
    for (let cur = el; cur; cur = cur.parentElement) {
      const c = parse(getComputedStyle(cur).backgroundColor);
      if (c && c.a > 0) { acc = acc ? over(acc, c) : c; if (acc.a >= 0.999) return acc; }
    }
    return over(acc || { r: 255, g: 255, b: 255, a: 0 }, { r: 255, g: 255, b: 255, a: 1 });
  };
  const bump = (o, k) => { o[k] = (o[k] || 0) + 1; };
  const all = [...document.querySelectorAll('body *')].filter(vis);
  const sizes = {}, textColors = {}, bgs = {}, borders = {}, radii = {}, fonts = {}, weights = {};
  const fails = [];
  let textEls = 0;
  for (const el of all) {
    const cs = getComputedStyle(el);
    const hasText = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (hasText) {
      textEls++;
      const fs = Math.round(parseFloat(cs.fontSize) * 10) / 10;
      bump(sizes, fs); bump(textColors, hex(parse(cs.color))); bump(fonts, cs.fontFamily.split(',')[0].replace(/"/g, '')); bump(weights, cs.fontWeight);
      const fg = parse(cs.color), bg = bgOf(el);
      const cr = ratio(over(fg, bg), bg);
      const large = fs >= 24 || (fs >= 18.66 && +cs.fontWeight >= 700);
      const need = large ? 3 : 4.5;
      if (cr < need) fails.push({ t: el.textContent.trim().slice(0, 24), cls: (el.className || '').toString().slice(0, 40), fs, ratio: +cr.toFixed(2), need });
    }
    const bg = parse(cs.backgroundColor);
    if (bg && bg.a > 0) bump(bgs, hex(bg) + (bg.a < 1 ? '@' + bg.a.toFixed(2) : ''));
    for (const side of ['Top', 'Right', 'Bottom', 'Left']) {
      const w = parseFloat(cs['border' + side + 'Width']);
      if (w > 0) { const c = parse(cs['border' + side + 'Color']); if (c) bump(borders, hex(c) + (c.a < 1 ? '@' + c.a.toFixed(2) : '')); }
    }
    const br = cs.borderTopLeftRadius;
    if (br && br !== '0px') bump(radii, br);
  }
  // Clipped text without ellipsis, and horizontal page overflow.
  const clipped = [];
  for (const el of all) {
    const cs = getComputedStyle(el);
    if (el.scrollWidth > el.clientWidth + 1 && cs.overflow !== 'visible' && cs.textOverflow !== 'ellipsis' && !el.closest('svg')) {
      clipped.push({ t: el.textContent.trim().slice(0, 30), cls: (el.className || '').toString().slice(0, 40), sw: el.scrollWidth, cw: el.clientWidth });
    }
  }
  const vw = innerWidth, vh = innerHeight;
  const offscreen = all.filter((el) => { const r = el.getBoundingClientRect(); return r.right > vw + 1 || r.bottom > vh + 1 || r.left < -1 || r.top < -1; }).length;
  const controls = [...document.querySelectorAll('button, input, select, a, [role=button], [role=tab]')].filter(vis).length;
  const topControls = [...document.querySelectorAll('button, input, select, a, [role=button], [role=tab]')].filter((el) => vis(el) && el.getBoundingClientRect().top < 100).length;
  const sorted = (o) => Object.entries(o).sort((a, b) => b[1] - a[1]);
  return {
    viewport: vw + 'x' + vh,
    elements: all.length,
    textElements: textEls,
    fontSizes: sorted(sizes),
    fontFamilies: sorted(fonts),
    fontWeights: sorted(weights),
    textColors: sorted(textColors),
    backgrounds: sorted(bgs),
    borderColors: sorted(borders),
    radii: sorted(radii),
    contrast: { checked: textEls, failing: fails.length, worst: fails.sort((a, b) => a.ratio - b.ratio).slice(0, 12) },
    clipped: clipped.slice(0, 12),
    clippedCount: clipped.length,
    offscreen,
    controls,
    topControls,
  };
};

// Pixel census of a PNG screenshot (base64), evaluated in a blank page.
export const pixelAudit = async (b64) => {
  const img = new Image();
  img.src = 'data:image/png;base64,' + b64;
  await img.decode();
  const c = document.createElement('canvas');
  c.width = img.width; c.height = img.height;
  const g = c.getContext('2d', { willReadFrequently: true });
  g.drawImage(img, 0, 0);
  const d = g.getImageData(0, 0, c.width, c.height).data;
  const lumBuckets = [0, 0, 0, 0, 0];
  const hueBuckets = { neutral: 0, red: 0, orange: 0, yellow: 0, green: 0, cyan: 0, blue: 0, violet: 0, magenta: 0 };
  const q = new Set();
  const n = c.width * c.height;
  for (let i = 0; i < d.length; i += 4) {
    const r = d[i], gg = d[i + 1], b = d[i + 2];
    const mx = Math.max(r, gg, b), mn = Math.min(r, gg, b);
    const l = (0.2126 * r + 0.7152 * gg + 0.0722 * b) / 255;
    lumBuckets[l < 0.06 ? 0 : l < 0.15 ? 1 : l < 0.35 ? 2 : l < 0.7 ? 3 : 4]++;
    const sat = mx === 0 ? 0 : (mx - mn) / mx;
    q.add(((r >> 4) << 8) | ((gg >> 4) << 4) | (b >> 4));
    if (sat < 0.22 || mx < 40) { hueBuckets.neutral++; continue; }
    let h = 0;
    const dl = mx - mn;
    if (mx === r) h = ((gg - b) / dl) % 6; else if (mx === gg) h = (b - r) / dl + 2; else h = (r - gg) / dl + 4;
    h = (h * 60 + 360) % 360;
    const k = h < 15 || h >= 345 ? 'red' : h < 45 ? 'orange' : h < 70 ? 'yellow' : h < 165 ? 'green' : h < 200 ? 'cyan' : h < 255 ? 'blue' : h < 290 ? 'violet' : 'magenta';
    hueBuckets[k]++;
  }
  const pct = (v) => +(v / n * 100).toFixed(2);
  const out = { size: c.width + 'x' + c.height, luminance: { nearBlack: pct(lumBuckets[0]), dark: pct(lumBuckets[1]), mid: pct(lumBuckets[2]), light: pct(lumBuckets[3]), nearWhite: pct(lumBuckets[4]) }, hue: {}, distinctColors16: q.size };
  for (const k in hueBuckets) out.hue[k] = pct(hueBuckets[k]);
  return out;
};
