
// Geometry / interaction audit for the design proposal.
export const layoutAudit = () => {
  const rect = (el) => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height, r: r.right, b: r.bottom }; };
  const vis = (el) => { const r = el.getBoundingClientRect(); const cs = getComputedStyle(el); return r.width > 0.5 && r.height > 0.5 && cs.visibility !== 'hidden' && cs.display !== 'none'; };
  const r1 = (v) => Math.round(v * 10) / 10;
  const out = { issues: [] };
  const de = document.documentElement;
  out.page = { sw: de.scrollWidth, sh: de.scrollHeight, iw: innerWidth, ih: innerHeight };
  if (de.scrollWidth > innerWidth + 1) out.issues.push('page overflows horizontally');

  // clipped text without ellipsis
  const clipped = [];
  for (const el of [...document.querySelectorAll('body *')].filter(vis)) {
    const cs = getComputedStyle(el);
    if (el.closest('svg')) continue;
    if (el.scrollWidth > el.clientWidth + 1 && cs.overflow !== 'visible' && cs.textOverflow !== 'ellipsis') {
      clipped.push({ t: el.textContent.trim().slice(0, 28), cls: String(el.className).slice(0, 36), sw: el.scrollWidth, cw: el.clientWidth });
    }
  }
  out.clipped = clipped.slice(0, 10);
  out.clippedCount = clipped.length;

  // interactive targets
  const targets = [...document.querySelectorAll('button, input, select, a, [role=button], [role=tab]')].filter(vis);
  const small = targets.filter((el) => { const r = el.getBoundingClientRect(); return r.height < 24 || r.width < 24; })
    .map((el) => ({ t: el.textContent.trim().slice(0, 16) || el.getAttribute('title') || el.id, cls: String(el.className).slice(0, 30), w: r1(el.getBoundingClientRect().width), h: r1(el.getBoundingClientRect().height) }));
  out.targets = { count: targets.length, tooSmall: small };

  // table header vs row column alignment
  const heads = [...document.querySelectorAll('.thead > *')].map(rect);
  const row = document.querySelector('.trow');
  if (heads.length && row) {
    const cells = [...row.children].map(rect);
    out.tableAlign = heads.map((hd, i) => (cells[i] ? r1(hd.x - cells[i].x) : null));
    out.tableWidths = heads.map((hd) => r1(hd.w));
  }

  // overlapping siblings in the main horizontal bars
  out.overlaps = [];
  for (const sel of ['.cmdbar', '.statusbar', '.rail', '.panel-tabs', '.view-head', '.searchbar', '.tfoot', '.crumbs', '.omni', '.thead']) {
    const el = document.querySelector(sel);
    if (!el) continue;
    const kids = [...el.children].filter(vis).map(rect);
    for (let i = 0; i < kids.length; i++) for (let j = i + 1; j < kids.length; j++) {
      const a = kids[i], b = kids[j];
      const ox = Math.min(a.r, b.r) - Math.max(a.x, b.x), oy = Math.min(a.b, b.b) - Math.max(a.y, b.y);
      if (ox > 1 && oy > 1) out.overlaps.push({ sel, i, j, ox: r1(ox), oy: r1(oy) });
    }
  }

  // elements outside the viewport
  const inScroller = (el) => { for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) { const o = getComputedStyle(p).overflowY + getComputedStyle(p).overflowX; if (/(auto|scroll|hidden)/.test(o)) return true; } return false; };
  out.offscreen = [...document.querySelectorAll('body *')].filter(vis).filter((el) => !inScroller(el)).filter((el) => { const r = el.getBoundingClientRect(); return r.right > innerWidth + 1 || r.bottom > innerHeight + 1 || r.left < -1 || r.top < -1; }).length;

  // rhythm
  out.rowHeights = [...new Set([...document.querySelectorAll('.trow')].map((el) => Math.round(el.getBoundingClientRect().height)))];
  out.visibleRows = [...document.querySelectorAll('.trow')].filter(vis).length;

  // sparklines and treemap
  out.sparks = [...document.querySelectorAll('.spark')].map((el) => {
    const svg = el.querySelector('svg'); const r = el.getBoundingClientRect();
    return { w: Math.round(r.width), h: Math.round(r.height), svg: !!svg, paths: svg ? svg.querySelectorAll('path').length : 0, mark: !!el.querySelector('.mark') };
  });
  const tm = document.querySelector('#tmap');
  if (tm) {
    const tr = rect(tm);
    const cells = [...tm.querySelectorAll('.cell')].map(rect);
    const area = cells.reduce((s, c) => s + c.w * c.h, 0);
    out.treemap = { cells: cells.length, coverage: +(area / (tr.w * tr.h)).toFixed(3), minSide: r1(Math.min(...cells.map((c) => Math.min(c.w, c.h)))) };
  }

  // frame geometry
  const g = (sel) => { const el = document.querySelector(sel); if (!el) return null; const r = rect(el); return { x: r1(r.x), y: r1(r.y), w: r1(r.w), h: r1(r.h) }; };
  out.frame = { cmdbar: g('.cmdbar'), rail: g('.rail'), tree: g('.tree'), main: g('.main'), panel: g('.panel'), status: g('.statusbar') };

  // spacing vocabulary actually used (gaps + container paddings)
  const gaps = {}, pads = {};
  for (const el of [...document.querySelectorAll('body *')].filter(vis)) {
    const cs = getComputedStyle(el);
    for (const p of ['gap', 'rowGap', 'columnGap']) { const v = parseFloat(cs[p]); if (v) gaps[v] = (gaps[v] || 0) + 1; }
    for (const p of ['paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft']) { const v = parseFloat(cs[p]); if (v) pads[v] = (pads[v] || 0) + 1; }
  }
  out.gaps = Object.entries(gaps).sort((a, b) => b[1] - a[1]);
  out.paddings = Object.entries(pads).sort((a, b) => b[1] - a[1]);

  // 图标必须是描边式：根 svg 的 fill 应为 none、stroke 不应为 none
  // 只审计「图标」：class=ic 的实例，或含 <use> 的 svg。图表（趋势线/热图）自带路径样式，另计。
  out.icons = [...document.querySelectorAll('svg')].filter(vis)
    .filter((el) => el.classList.contains('ic') || !!el.querySelector('use'))
    .map((el) => {
      const cs = getComputedStyle(el);
      return { cls: String(el.getAttribute('class') || ''), fill: cs.fill, stroke: cs.stroke, sw: cs.strokeWidth };
    });
  out.charts = [...document.querySelectorAll('svg')].filter(vis).filter((el) => !el.classList.contains('ic') && !el.querySelector('use')).length;
  out.iconProblems = out.icons.filter((i) => i.fill !== 'none' || i.stroke === 'none');

  // hierarchy: how many display-size numbers are on screen
  out.displayNumbers = [...document.querySelectorAll('.hero-num b')].filter(vis).map((el) => ({ v: el.textContent, fs: getComputedStyle(el).fontSize }));
  return out;
};