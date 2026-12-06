/* ==========================================================================
   FlashDir — design proposal prototype (vanilla JS, no build step)
   Demo data only: window.FD_DATA is a synthetic workspace.
   State can be deep-linked for screenshots, e.g.
     index.html#view=growth&theme=light&range=7
   ========================================================================== */
(function () {
  'use strict';

  var D = window.FD_DATA;
  var GB = 1024 * 1024 * 1024, MB = 1024 * 1024, KB = 1024;
  var NOW = D.NOW;

  /* ── helpers ─────────────────────────────────────────────────────────── */
  function h() { return Array.prototype.join.call(arguments, ''); }
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }
  function ic(name, size) {
    var s = size || 16;
    return h('<svg class="ic" width="', s, '" height="', s, '" viewBox="0 0 16 16" aria-hidden="true"><use href="#i-', name, '"/></svg>');
  }
  function fmtSize(b) {
    if (b == null) return '—';
    if (b < KB) return b + ' B';
    if (b < MB) return (b / KB).toFixed(1) + ' KB';
    if (b < GB) return (b / MB).toFixed(1) + ' MB';
    if (b < GB * 1024) return (b / GB).toFixed(1) + ' GB';
    return (b / GB / 1024).toFixed(1) + ' TB';
  }
  function sizeParts(b) {
    var s = fmtSize(b), i = s.lastIndexOf(' ');
    return { v: s.slice(0, i), u: s.slice(i + 1) };
  }
  function fmtCompact(b) {
    if (b == null) return '—';
    if (b < KB) return b + 'B';
    if (b < MB) return (b / KB).toFixed(0) + 'K';
    if (b < GB) return (b / MB).toFixed(b < 10 * MB ? 1 : 0) + 'M';
    if (b < GB * 1024) return (b / GB).toFixed(b < 10 * GB ? 1 : 0) + 'G';
    return (b / GB / 1024).toFixed(1) + 'T';
  }
  function fmtSigned(b) { return (b > 0 ? '+' : b < 0 ? '−' : '') + fmtSize(Math.abs(b)); }
  function signedParts(b) {
    var s = fmtSigned(b), i = s.lastIndexOf(' ');
    return { v: s.slice(0, i), u: s.slice(i + 1) };
  }
  function pad(n) { return (n < 10 ? '0' : '') + n; }
  function fmtDate(ts) {
    if (!ts) return '—';
    var d = new Date(ts * 1000), now = new Date();
    var md = pad(d.getMonth() + 1) + '-' + pad(d.getDate());
    var hm = pad(d.getHours()) + ':' + pad(d.getMinutes());
    return d.getFullYear() !== now.getFullYear() ? d.getFullYear() + '-' + md : md + ' ' + hm;
  }
  function fmtDay(ts) { var d = new Date(ts * 1000); return (d.getMonth() + 1) + '月' + d.getDate() + '日'; }
  function fmtRel(ts) {
    if (!ts) return '—';
    var diff = NOW - ts;
    if (diff < 60) return '刚刚';
    if (diff < 3600) return Math.floor(diff / 60) + ' 分钟前';
    if (diff < 86400) return Math.floor(diff / 3600) + ' 小时前';
    if (diff < 86400 * 30) return Math.floor(diff / 86400) + ' 天前';
    return fmtDate(ts);
  }
  function pct(a, b) { return b > 0 ? Math.min(100, a / b * 100) : 0; }
  function heat(v, max) {
    if (!(max > 0)) return 1;
    var r = v / max;
    return r >= 0.5 ? 5 : r >= 0.2 ? 4 : r >= 0.08 ? 3 : r >= 0.02 ? 2 : 1;
  }
  function num(n) { return Number(n || 0).toLocaleString('en-US'); }
  function rel(p) { return p.indexOf(D.ROOT + '/') === 0 ? p.slice(D.ROOT.length + 1) : p; }
  function splitRel(s) { var i = s.lastIndexOf('/'); return i < 0 ? { head: '', tail: s } : { head: s.slice(0, i + 1), tail: s.slice(i + 1) }; }
  function relHtml(p) {
    var r = splitRel(rel(p));
    return h('<span class="rel" title="', esc(p), '"><span class="head">', esc(r.head), '</span><span class="tail">', esc(r.tail), '</span></span>');
  }
  function clamp(v, a, b) { return Math.max(a, Math.min(b, v)); }

  /* ── derived demo data ───────────────────────────────────────────────── */
  var deltaMap = {};
  D.dirDiff.grown.concat(D.dirDiff.shrunk, D.dirDiff.added, D.dirDiff.removed).forEach(function (d) { deltaMap[d.path] = d; });
  var dirs = D.items.filter(function (i) { return i.isDir; }).sort(function (a, b) { return b.size - a.size; });
  var maxItem = D.items.reduce(function (m, i) { return Math.max(m, i.size); }, 0);
  var maxDir = dirs.length ? dirs[0].size : 1;
  var CHILDREN = {};
  CHILDREN[D.ROOT + '/packages'] = [['web', 3.4], ['api', 1.35], ['ai-chat', 1.3], ['ui', 0.9], ['shared', 0.65]];
  CHILDREN[D.ROOT + '/apps'] = [['desktop', 1.38], ['mobile', 1.22], ['docs', 0.3]];
  CHILDREN[D.ROOT + '/assets'] = [['video', 6.1], ['images', 3.4], ['audio', 0.9], ['fonts', 0.8]];
  CHILDREN[D.ROOT + '/node_modules'] = [['.pnpm', 9.8], ['electron', 1.2], ['@types', 1.1], ['vite', 0.4], ['typescript', 0.3]];
  CHILDREN[D.ROOT + '/target'] = [['debug', 3.9], ['release', 1.2], ['tmp', 0.3]];
  var DEV_DIRS = ['node_modules', 'target', '__pycache__', '.venv', 'venv', 'env', '.gradle', '.m2', '.nuget', '.cargo', '.rustup', '.pnpm-store', '.yarn', '.next', '.nuxt', '.turbo', '.parcel-cache', '.svelte-kit', '.cache'];
  var TEMP_PATH = /(\\|\/)(temp|tmp|crashdumps|cache|caches|logs?)(\\|\/|$)/i;

  function hintOf(item) {
    if (item.isDir) return DEV_DIRS.indexOf(item.name.toLowerCase()) >= 0 ? { text: '可回收', cls: 'warn' } : null;
    if (TEMP_PATH.test(item.path)) return { text: '临时/缓存', cls: 'warn' };
    if (item.mtime && NOW - item.mtime > 86400 * 180) return { text: '冷数据', cls: 'neutral' };
    return null;
  }

  /* Directory-level diff for a range. The demo dataset spans 30 days, so 7 days
     slices the tail of the series and rescales the per-directory deltas. */
  function diffFor(days) {
    var cut = NOW - days * 86400;
    var snaps = D.dirSnapshots.filter(function (s) { return s.scanTime >= cut; });
    if (snaps.length < 2) snaps = D.dirSnapshots;
    var first = snaps[0], last = snaps[snaps.length - 1];
    var net = last.totalSize - first.totalSize;
    var k = D.dirDiff.netChange ? net / D.dirDiff.netChange : 1;
    function scale(list) {
      return list.map(function (d) {
        return { path: d.path, fromSize: d.fromSize, toSize: d.toSize, delta: Math.round(d.delta * k), fromFiles: d.fromFiles, toFiles: d.toFiles };
      });
    }
    var grown = scale(D.dirDiff.grown), shrunk = scale(D.dirDiff.shrunk);
    var rankMax = Math.max.apply(null, grown.concat(shrunk).map(function (d) { return Math.abs(d.delta); }).concat([1]));
    return { days: days, from: first, to: last, net: net, grown: grown, shrunk: shrunk, rankMax: rankMax, series: snaps.map(function (s) { return s.totalSize; }) };
  }

  /* ── state ───────────────────────────────────────────────────────────── */
  var params = new URLSearchParams(location.hash.replace(/^#/, ''));
  var state = {
    theme: params.get('theme') || 'dark',
    view: params.get('view') || 'files',
    mode: params.get('mode') || 'list',
    sort: { col: 'size', dir: 'desc' },
    sel: params.has('sel') ? D.items[+params.get('sel')].path : null,
    tab: params.get('tab') || 'item',
    tree: params.get('tree') !== '0',
    panel: params.get('panel') !== '0',
    range: +(params.get('range') || 30),
    q: params.get('filter') || '',
    searchQ: params.get('q') || '',
    palette: params.has('palette'),
    palQ: params.get('palette') && params.get('palette') !== '1' ? params.get('palette') : '',
    watch: params.get('watch') === '1',
    watchPending: params.get('watch') === '1' ? 6 : 0,
    openDirs: {},
    openCat: 'node_modules',
    openDup: 0,
    detail: params.get('detail') === '1',
    addedOpen: true,
    removedOpen: true
  };
  state.openDirs[D.ROOT + '/packages'] = true;
  if (state.mode === 'search' && !state.searchQ) state.searchQ = 'promo';
  document.documentElement.setAttribute('data-theme', state.theme);

  /* ── skeleton ────────────────────────────────────────────────────────── */
  var root = document.getElementById('app');
  root.innerHTML = h(
    '<header class="cmdbar" id="cmdbar"></header>',
    '<div class="body" id="body">',
      '<nav class="rail" id="rail" aria-label="主视图与功能入口"></nav>',
      '<aside class="tree" id="tree"></aside>',
      '<main class="main" id="main"></main>',
      '<aside class="panel" id="panel"></aside>',
    '</div>',
    '<footer class="statusbar" id="status"></footer>'
  );
  var palRoot = document.createElement('div');
  document.body.appendChild(palRoot);
  var toastRoot = document.createElement('div');
  toastRoot.className = 'toasts';
  document.body.appendChild(toastRoot);

  function $(sel) { return document.querySelector(sel); }

  /* ── command bar ─────────────────────────────────────────────────────── */
  function renderCmd() {
    var parts = D.ROOT.split('/');
    var crumbs = parts.map(function (seg, i) {
      var p = parts.slice(0, i + 1).join('/');
      var last = i === parts.length - 1;
      return h(i ? '<span class="sep">›</span>' : '', '<span class="crumb', last ? ' cur' : '', '" data-act="noop" title="', esc(p), '">', esc(seg), '</span>');
    }).join('');
    var searching = state.mode === 'search';
    var modeSeg = state.view === 'files' ? h(
      '<div class="seg icon" role="group" aria-label="显示方式">',
        '<button class="', state.mode === 'list' ? 'on' : '', '" data-act="mode" data-mode="list" title="列表">' + ic('list') + '</button>',
        '<button class="', state.mode === 'map' ? 'on' : '', '" data-act="mode" data-mode="map" title="热图">' + ic('grid') + '</button>',
      '</div>'
    ) : '';
    return h(
      '<div class="brand">', ic('mark', 18), '<span>FlashDir</span></div>',
      '<div class="nav">',
        '<button class="ibtn" data-act="noop" title="后退">', ic('left'), '</button>',
        '<button class="ibtn" data-act="noop" title="前进" disabled>', ic('right'), '</button>',
        '<button class="ibtn" data-act="noop" title="上一级（Backspace）">', ic('up'), '</button>',
      '</div>',
      '<div class="crumbs" title="双击可编辑路径">', crumbs, '<span class="sp"></span><button class="ibtn" data-act="noop" title="选择目录…">', ic('folder-open', 14), '</button></div>',
      '<label class="field omni">', ic(searching ? 'search' : 'filter', 14),
        '<input id="omni" value="', esc(searching ? state.searchQ : state.q), '" placeholder="过滤当前目录 · Enter 搜全盘" spellcheck="false" autocomplete="off">',
        '<span class="pill neutral">', searching ? '全盘' : '目录', '</span>',
        '<kbd>Ctrl K</kbd>',
      '</label>',
      '<span class="sp"></span>',
      '<div class="actions">', modeSeg,
        '<button class="btn primary" data-act="scan">', ic('scan', 14), '扫描</button>',
        '<button class="ibtn" data-act="refresh" title="增量刷新（F5）">', ic('refresh'), '</button>',
        '<button class="ibtn" data-act="noop" title="更多操作">', ic('dots'), '</button>',
      '</div>'
    );
  }

  /* ── rail ────────────────────────────────────────────────────────────── */
  var VIEWS = [
    { key: 'files', icon: 'folder', label: '文件', hint: '文件视图：列表 / 热图（Ctrl+1）' },
    { key: 'growth', icon: 'trend', label: '增长', hint: '增长视图：目录级历史对比（Ctrl+2）' },
    { key: 'reclaim', icon: 'recycle', label: '可回收', hint: '可回收视图：开发缓存与重复文件（Ctrl+3）' }
  ];
  function renderRail() {
    var views = VIEWS.map(function (v) {
      return h('<button class="rail-btn', state.view === v.key ? ' on' : '', '" data-act="view" data-view="', v.key, '" title="', v.hint, '" aria-label="', v.hint, '">', ic(v.icon, 20), '<span>', v.label, '</span></button>');
    }).join('');
    return h(
      '<div role="tablist" aria-orientation="vertical" style="display:contents">', views, '</div>',
      '<div class="rail-sep"></div>',
      '<button class="rail-btn', state.watch ? ' pressed' : '', '" data-act="watch" title="监听当前目录的变更（只提示，不自动重扫）">', ic('eye', 20), '<span>监听</span>',
        state.watch ? '<span class="dot live"></span>' : '',
        state.watch && state.watchPending ? h('<span class="badge">', state.watchPending, '</span>') : '',
      '</button>',
      '<button class="rail-btn', state.tree ? ' pressed' : '', '" data-act="tree" title="目录树（Ctrl+J）">', ic('tree', 20), '<span>目录树</span></button>',
      '<button class="rail-btn', state.panel ? ' pressed' : '', '" data-act="panel" title="检查器（Ctrl+B）">', ic('panel', 20), '<span>检查器</span></button>',
      '<span class="sp"></span>',
      '<button class="rail-btn" data-act="theme" title="切换深色 / 浅色">', ic(state.theme === 'dark' ? 'moon' : 'sun', 20), '<span>主题</span></button>',
      '<button class="rail-btn" data-act="noop" title="设置">', ic('settings', 20), '<span>设置</span></button>'
    );
  }

  /* ── tree ────────────────────────────────────────────────────────────── */
  function treeRows() {
    var out = [];
    function walk(item, depth, parentSize) {
      var kids = CHILDREN[item.path] || [];
      var open = !!state.openDirs[item.path];
      var share = parentSize > 0 ? Math.max(2, Math.round(item.size / parentSize * 100)) : 100;
      out.push(h(
        '<div class="tnode" data-act="tnode" data-path="', esc(item.path), '" style="padding-left:', 10 + depth * 14, 'px" title="', esc(item.path), '">',
          '<span class="tw" data-act="twist" data-path="', esc(item.path), '">', kids.length ? ic(open ? 'down' : 'right', 10) : '', '</span>',
          ic(open ? 'folder-open' : 'folder', 15),
          '<span class="lbl">', esc(item.name), '</span>',
          '<span class="sz">', fmtCompact(item.size), '</span>',
          '<span class="fill" style="width:', share, '%"></span>',
        '</div>'
      ));
      if (open) kids.forEach(function (k) { walk({ path: item.path + '/' + k[0], name: k[0], size: Math.round(k[1] * GB), isDir: true }, depth + 1, item.size); });
    }
    dirs.forEach(function (d) { walk(d, 0, maxDir); });
    return out.join('');
  }
  function renderTree() {
    var vols = D.volumes.map(function (v) {
      var used = v.totalBytes ? (v.totalBytes - v.freeBytes) / v.totalBytes : 0;
      var cls = used >= 0.9 ? 'bad' : used >= 0.75 ? 'warn' : 'ok';
      return h(
        '<button class="vol', v.letter === 'C' ? ' on' : '', '" data-act="noop" title="', v.letter, ': 已用 ', fmtSize(v.totalBytes - v.freeBytes), ' / ', fmtSize(v.totalBytes), '">',
          '<span class="nm">', v.letter, ':</span>',
          '<span class="track"><i class="', cls, '" style="width:', (used * 100).toFixed(1), '%"></i></span>',
          '<span class="free">', fmtCompact(v.freeBytes), ' 可用</span>',
        '</button>'
      );
    }).join('');
    var recent = D.history.slice(1, 5).map(function (r) {
      return h('<div class="tnode" data-act="tnode" data-path="', esc(r.path), '" style="padding-left:10px" title="', esc(r.path), '"><span class="tw"></span>', ic('clock', 15), '<span class="lbl">', esc(r.path.split('/').filter(Boolean).pop() || r.path), '</span><span class="sz">', fmtCompact(r.totalSize), '</span></div>');
    }).join('');
    return h(
      '<div class="tree-head"><span class="label">目录</span><span class="muted">按占用</span><span class="sp"></span><button class="ibtn" data-act="noop" title="刷新目录树">', ic('refresh', 14), '</button></div>',
      '<div class="vols">', vols, '</div>',
      '<div class="tree-scroll">', treeRows(), '<div class="tree-sec label">最近扫描</div>', recent, '</div>'
    );
  }

  /* ── files: list ─────────────────────────────────────────────────────── */
  function rows() {
    var q = state.q.trim().toLowerCase();
    var list = D.items.filter(function (i) { return !q || i.name.toLowerCase().indexOf(q) >= 0; });
    var col = state.sort.col, dir = state.sort.dir === 'asc' ? 1 : -1;
    list.sort(function (a, b) {
      if (col === 'name') return dir * a.name.localeCompare(b.name);
      if (col === 'mtime') return dir * (a.mtime - b.mtime);
      if (col === 'delta') {
        var da = deltaMap[a.path] ? deltaMap[a.path].delta : 0, db = deltaMap[b.path] ? deltaMap[b.path].delta : 0;
        return dir * (da - db) || (b.size - a.size);
      }
      return dir * (a.size - b.size);
    });
    return list;
  }
  function th(col, label, right) {
    var on = state.sort.col === col;
    return h('<div class="sortable', on ? ' on' : '', right ? ' r' : '', '" data-act="sort" data-col="', col, '">', label, on ? h('<span class="arrow ', state.sort.dir === 'desc' ? 'desc' : 'asc', '"></span>') : '', '</div>');
  }
  function renderList() {
    var list = rows();
    var body = list.map(function (it) {
      var hint = hintOf(it), d = deltaMap[it.path], lv = heat(it.size, maxItem);
      return h(
        '<div class="trow', state.sel === it.path ? ' sel' : '', '" data-act="select" data-path="', esc(it.path), '">',
          '<div class="nm">', ic(it.isDir ? 'folder' : 'file', 16), '<span class="n" title="', esc(it.name), '">', esc(it.name), '</span>',
            hint ? h('<span class="pill ', hint.cls, '">', hint.text, '</span>') : '',
          '</div>',
          '<div class="sz"><span class="track"><i class="', lv >= 4 ? 'hot' : 'calm', '" style="width:', pct(it.size, maxItem).toFixed(1), '%;', lv >= 4 ? 'background:var(--heat-' + lv + ')' : '', '"></i></span><span class="v">', fmtSize(it.size), '</span></div>',
          '<div class="dl r ', d && d.delta > 0 ? 'up' : d && d.delta < 0 ? 'down' : '', '">', d && d.delta ? fmtSigned(d.delta) : '', '</div>',
          '<div class="tm">', fmtDate(it.mtime), '</div>',
        '</div>'
      );
    }).join('');
    if (!list.length) {
      body = h('<div class="empty">', ic('search', 26), '<div class="t">没有匹配的条目</div><div class="h">查询：<span class="mono">', esc(state.q), '</span>。语法：ext:zip size:&gt;1GB dir:node_modules !tmp type:file mtime:&gt;7d</div></div>');
    }
    return h(
      '<div class="thead">', th('name', '名称'), th('size', '大小', true), th('delta', '30 天变化', true), th('mtime', '修改时间', true), '</div>',
      '<div class="tbody">', body, '</div>',
      '<div class="tfoot"><span>显示 <b>1–', list.length, '</b> / <b>', num(list.length), '</b> 项</span><span class="sp"></span>',
        '<div class="pager"><button disabled>«</button><button disabled>上一页</button><span class="cur">1 / 1</span><button disabled>下一页</button><button disabled>»</button></div>',
      '</div>'
    );
  }

  /* ── files: global search results ────────────────────────────────────── */
  function searchHits() {
    var q = state.searchQ.trim().toLowerCase();
    return D.indexPool.filter(function (e) { return !q || e.name.toLowerCase().indexOf(q) >= 0 || e.path.toLowerCase().indexOf(q) >= 0; })
      .sort(function (a, b) { return b.size - a.size; });
  }
  function renderSearch() {
    var hits = searchHits();
    var body = hits.map(function (e) {
      return h(
        '<div class="trow search" data-act="select" data-path="', esc(e.path), '">',
          '<div class="n">', ic(e.isDir ? 'folder' : 'file', 16), '<span class="truncate" title="', esc(e.name), '">', esc(e.name), '</span><span class="p">', esc(e.path), '</span></div>',
          '<div class="v r">', fmtSize(e.size), '</div>',
          '<div class="tm">', fmtDate(e.mtime), '</div>',
        '</div>'
      );
    }).join('');
    return h(
      '<div class="searchbar"><span class="pill accent">全盘搜索</span><span class="q">', esc(state.searchQ), '</span>',
        '<span class="meta">', num(hits.length), ' 项命中 · 20 ms · 索引 ', num(D.indexState.data.fileCount + D.indexState.data.dirCount), ' 项</span><span class="sp"></span>',
        '<button class="btn ghost sm" data-act="back">', ic('left', 14), '返回目录</button>',
        '<button class="btn sm" data-act="noop">', ic('tray', 14), '导出</button>',
      '</div>',
      '<div class="thead search"><div>名称</div><div class="r">大小</div><div class="r">修改时间</div></div>',
      '<div class="tbody">', body, '</div>'
    );
  }

  /* ── files: treemap ──────────────────────────────────────────────────── */
  function renderMap() {
    var ramp = [1, 2, 3, 4, 5].map(function (i) { return h('<i style="background:var(--heat-', i, ')"></i>'); }).join('');
    return h(
      '<div class="tmap" id="tmap"></div>',
      '<div class="tm-legend" style="position:absolute;left:28px;bottom:44px"><span>面积 ∝ 体积</span><span class="ramp">', ramp, '</span><span>小 → 大</span></div>'
    );
  }
  function squarify(list, x, y, w, hgt) {
    var out = [];
    var total = list.reduce(function (s, i) { return s + i.size; }, 0);
    if (!list.length || total <= 0) return out;
    var scale = (w * hgt) / total;
    var rest = list.slice(), row = [], rx = x, ry = y, rw = w, rh = hgt;
    function area(r) { return r.reduce(function (s, i) { return s + i.size; }, 0) * scale; }
    function worst(r, side) {
      var sum = area(r);
      if (sum <= 0 || side <= 0) return Infinity;
      var maxA = Math.max.apply(null, r.map(function (i) { return i.size * scale; }));
      var minA = Math.min.apply(null, r.map(function (i) { return i.size * scale; }));
      if (minA <= 0) return Infinity;
      return Math.max((side * side * maxA) / (sum * sum), (sum * sum) / (side * side * minA));
    }
    function place(r) {
      var sum = area(r);
      if (sum <= 0) return;
      if (rw >= rh) {
        var colW = sum / rh, oy = ry;
        r.forEach(function (it) { var ch = (it.size * scale) / colW; out.push({ it: it, x: rx, y: oy, w: colW, h: ch }); oy += ch; });
        rx += colW; rw -= colW;
      } else {
        var rowH = sum / rw, ox = rx;
        r.forEach(function (it) { var cw = (it.size * scale) / rowH; out.push({ it: it, x: ox, y: ry, w: cw, h: rowH }); ox += cw; });
        ry += rowH; rh -= rowH;
      }
    }
    while (rest.length) {
      var side = Math.min(rw, rh);
      var cand = row.concat(rest[0]);
      if (!row.length || worst(cand, side) <= worst(row, side)) row.push(rest.shift());
      else { place(row); row = []; }
    }
    if (row.length) place(row);
    return out;
  }
  function drawTreemap(el) {
    var w = el.clientWidth, hgt = el.clientHeight;
    if (!w || !hgt) return;
    var list = D.items.filter(function (i) { return i.size > 0; }).sort(function (a, b) { return b.size - a.size; });
    var top = list.slice(0, 14), restItems = list.slice(14);
    var entries = top.map(function (i) { return { name: i.name, size: i.size, path: i.path, rest: false }; });
    if (restItems.length) entries.push({ name: '其他 ' + restItems.length + ' 项', size: restItems.reduce(function (s, i) { return s + i.size; }, 0), path: '', rest: true });
    var maxCell = entries.reduce(function (m, e) { return Math.max(m, e.size); }, 0) || 1;
    var cells = squarify(entries, 0, 0, w, hgt);
    el.innerHTML = cells.map(function (c) {
      var lv = heat(c.it.size, maxCell);
      var mode = c.w >= 84 && c.h >= 42 ? 2 : c.w >= 50 && c.h >= 22 ? 1 : 0;
      return h(
        '<div class="cell" data-act="tnode" data-path="', esc(c.it.path), '" title="', esc(c.it.name), ' · ', fmtSize(c.it.size), '" ',
          'style="left:', c.x.toFixed(1), 'px;top:', c.y.toFixed(1), 'px;width:', c.w.toFixed(1), 'px;height:', c.h.toFixed(1), 'px;background:var(--heat-', lv, ');color:var(--heat-', lv, '-ink)">',
          mode === 2 ? h('<div class="n">', esc(c.it.name), '</div><div class="s">', fmtSize(c.it.size), '</div>') : '',
          mode === 1 ? h('<div class="s">', fmtCompact(c.it.size), '</div>') : '',
        '</div>'
      );
    }).join('');
  }

  /* ── sparkline ───────────────────────────────────────────────────────── */
  function sparkSeries(kind) {
    return kind === 'main' ? diffFor(state.range).series : D.dirSnapshots.map(function (s) { return s.totalSize; });
  }
  function drawSpark(el) {
    var kind = el.getAttribute('data-spark');
    var vals = sparkSeries(kind);
    var w = el.clientWidth, hgt = el.clientHeight;
    if (!w || !hgt || vals.length < 2) return;
    var padT = 18, padB = 8;
    var min = Math.min.apply(null, vals), max = Math.max.apply(null, vals);
    var span = (max - min) || 1, n = vals.length;
    var pts = vals.map(function (v, i) { return [i / (n - 1) * w, padT + (1 - (v - min) / span) * (hgt - padT - padB)]; });
    var line = pts.map(function (p, i) { return (i ? 'L' : 'M') + p[0].toFixed(1) + ' ' + p[1].toFixed(1); }).join('');
    var up = vals[n - 1] >= vals[0];
    var col = up ? 'var(--up)' : 'var(--down)';
    var area = line + 'L' + w + ' ' + hgt + 'L0 ' + hgt + 'Z';
    var gid = 'sg-' + kind;
    var bi = 1, bv = -Infinity;
    for (var i = 1; i < n; i++) { var d = vals[i] - vals[i - 1]; if (d > bv) { bv = d; bi = i; } }
    var sx = pts[bi][0], sy = pts[bi][1];
    el.innerHTML = h(
      '<svg viewBox="0 0 ', w, ' ', hgt, '" width="', w, '" height="', hgt, '">',
        '<defs><linearGradient id="', gid, '" x1="0" y1="0" x2="0" y2="1">',
          '<stop offset="0" style="stop-color:', col, '" stop-opacity=".32"/><stop offset="1" style="stop-color:', col, '" stop-opacity="0"/>',
        '</linearGradient></defs>',
        '<path d="', area, '" style="fill:url(#', gid, ')"/>',
        '<path d="', line, '" style="fill:none;stroke:', col, '" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>',
        '<line x1="', sx.toFixed(1), '" x2="', sx.toFixed(1), '" y1="', sy.toFixed(1), '" y2="', hgt, '" style="stroke:var(--tx-2)" stroke-width="1" stroke-dasharray="2 3" opacity=".7"/>',
        '<circle cx="', pts[0][0].toFixed(1), '" cy="', pts[0][1].toFixed(1), '" r="3.5" style="fill:var(--bg-2);stroke:', col, '" stroke-width="2"/>',
        '<circle cx="', pts[n - 1][0].toFixed(1), '" cy="', pts[n - 1][1].toFixed(1), '" r="4.5" style="fill:', col, '"/>',
      '</svg>',
      kind === 'main' ? h('<div class="mark" style="left:', clamp(sx, 78, w - 78), 'px">最大单日 ', fmtSigned(bv), '</div>') : ''
    );
  }

  /* ── growth ──────────────────────────────────────────────────────────── */
  function rankRow(d, cls) {
    var w = Math.abs(d.delta) / (state._rankMax || 1) * 50;
    return h(
      '<div class="rankrow" data-act="noop" title="', esc(d.path), '">', ic('folder', 14), relHtml(d.path),
        '<span class="dv"><i class="', cls, '" style="width:', w.toFixed(1), '%"></i></span>',
        '<span class="d ', d.delta > 0 ? 'up' : 'down', '">', fmtSigned(d.delta), '</span>',
        '<span class="sizes">', fmtCompact(d.fromSize), ' → ', fmtCompact(d.toSize), '</span>',
      '</div>'
    );
  }
  function coll(key, title, count, pillCls, body) {
    var open = state[key];
    return h(
      '<div class="card">',
        '<button class="coll-head" data-act="coll" data-k="', key, '">', ic(open ? 'down' : 'right', 12), '<span>', title, '</span><span class="sp"></span><span class="pill ', pillCls, '">', count, '</span></button>',
        open ? h('<div class="coll-body">', body, '</div>') : '',
      '</div>'
    );
  }
  function sideList(list, sign, cls) {
    if (!list.length) return '<div class="muted" style="font-size:var(--fs-sm);padding:4px 0">这段时间没有' + (sign > 0 ? '新出现' : '消失') + '的目录。</div>';
    return list.map(function (d) {
      return h('<div class="side-row" data-act="noop" title="', esc(d.path), '"><span class="k ', cls, '">', sign > 0 ? '+' : '−', fmtCompact(sign > 0 ? d.toSize : d.fromSize), '</span>', relHtml(d.path), '</div>');
    }).join('');
  }
  function renderGrowth() {
    var d = diffFor(state.range);
    state._rankMax = d.rankMax;
    var up = d.net >= 0, np = signedParts(d.net);
    var dirDelta = d.to.dirCount - d.from.dirCount;
    var segs = [7, 30, 90].map(function (n) {
      return h('<button class="', state.range === n ? 'on' : '', '" data-act="range" data-n="', n, '">', n, ' 天</button>');
    }).join('');
    var fileDetail = h(
      '<div class="note" style="margin-bottom:8px">与 14 天前的文件级快照相比：新增 2 项 · 删除 2 项 · 修改 3 项。</div>',
      '<div class="label" style="margin:6px 0 2px">新增</div>',
      '<div class="side-row"><span class="k up">+1.3G</span>' + relHtml(D.ROOT + '/packages/ai-chat') + '</div>',
      '<div class="side-row"><span class="k up">+0.35G</span>' + relHtml(D.ROOT + '/.cache/webpack') + '</div>',
      '<div class="label" style="margin:10px 0 2px">删除</div>',
      '<div class="side-row"><span class="k down">−1.9G</span>' + relHtml(D.ROOT + '/packages/legacy-admin') + '</div>',
      '<div class="side-row"><span class="k down">−0.6G</span>' + relHtml(D.ROOT + '/apps/old-landing') + '</div>',
      '<div class="label" style="margin:10px 0 2px">修改</div>',
      '<div class="side-row"><span class="k up">+3.1G</span>' + relHtml(D.ROOT + '/node_modules') + '</div>',
      '<div class="side-row"><span class="k up">+1.7G</span>' + relHtml(D.ROOT + '/target') + '</div>',
      '<div class="side-row"><span class="k down">−0.6G</span>' + relHtml(D.ROOT + '/dist') + '</div>'
    );
    return h(
      '<div class="scroll-view">',
        '<div class="view-head"><h2>增长</h2><span class="path">', esc(D.ROOT), '</span><span class="sp"></span>',
          '<div class="seg" role="group" aria-label="时间范围">', segs, '</div>',
          '<button class="btn ghost" data-act="capture">', ic('clock', 14), '记录快照</button>',
        '</div>',
        '<div class="hero-card ', up ? 'up' : 'down', '">',
          '<div>',
            '<div class="label">净变化 · ', d.days, ' 天</div>',
            '<div class="hero-num ', up ? 'up' : 'down', '" style="margin-top:8px"><b>', np.v, '</b><i>', np.u, '</i></div>',
            '<div class="sub">', fmtSize(d.from.totalSize), ' → ', fmtSize(d.to.totalSize), '</div>',
            '<div class="stats">',
              '<div class="stat"><div class="k">目录数</div><div class="v">', dirDelta > 0 ? '+' : '', num(dirDelta), '</div></div>',
              '<div class="stat"><div class="k">变大</div><div class="v up">', d.grown.length, '</div></div>',
              '<div class="stat"><div class="k">变小</div><div class="v down">', d.shrunk.length, '</div></div>',
            '</div>',
          '</div>',
          '<div><div class="spark" data-spark="main"></div><div class="spark-axis"><span>', fmtDay(d.from.scanTime), '</span><span>', fmtDay(d.to.scanTime), '</span></div></div>',
        '</div>',
        '<div class="gv-grid">',
          '<div class="card">',
            '<div class="rank-sec"><h4>', ic('trend', 14), '变大 <span class="pill up">', d.grown.length, '</span></h4>', d.grown.map(function (x) { return rankRow(x, 'grown'); }).join(''), '</div>',
            '<div class="rank-sec"><h4>', ic('recycle', 14), '变小 <span class="pill down">', d.shrunk.length, '</span></h4>', d.shrunk.map(function (x) { return rankRow(x, 'shrunk'); }).join(''), '</div>',
          '</div>',
          '<div class="gv-side">',
            coll('addedOpen', '新增目录', D.dirDiff.added.length, 'up', sideList(D.dirDiff.added, 1, 'up')),
            coll('removedOpen', '消失目录', D.dirDiff.removed.length, 'down', sideList(D.dirDiff.removed, -1, 'down')),
            coll('detail', '文件级明细', '次要', 'neutral', fileDetail),
          '</div>',
        '</div>',
      '</div>'
    );
  }

  /* ── reclaim ─────────────────────────────────────────────────────────── */
  function renderReclaim() {
    var dev = D.dev, dup = D.dup;
    var total = dev.devTotalSize + dup.totalWastedBytes;
    var tp = sizeParts(total);
    var maxCat = dev.categories.reduce(function (m, c) { return Math.max(m, c.totalSize); }, 0) || 1;
    var groups = dup.groups.slice().sort(function (a, b) { return b.wastedBytes - a.wastedBytes; });
    var maxWasted = groups.reduce(function (m, g) { return Math.max(m, g.wastedBytes); }, 0) || 1;
    var cats = dev.categories.map(function (c) {
      var open = state.openCat === c.category;
      var detail = c.topItems.map(function (t) {
        return h('<div class="drow" data-act="open" data-path="', esc(D.ROOT + '/' + t.name), '"><span class="k">', fmtCompact(t.size), '</span><span class="p">', esc(t.name), '</span><span class="muted">打开</span></div>');
      }).join('');
      return h(
        '<div class="cat">',
          '<button class="cat-row" data-act="cat" data-k="', c.category, '">',
            '<span class="lbl"><span class="tw">', ic(open ? 'down' : 'right', 10), '</span>', esc(c.label), '</span>',
            '<span class="cnt">', num(c.fileCount), ' 文件</span>',
            '<span class="track"><i style="width:', (c.totalSize / maxCat * 100).toFixed(1), '%"></i></span>',
            '<span class="sz">', fmtSize(c.totalSize), '</span>',
            '<span class="pct">', c.percentOfDev.toFixed(0), '%</span>',
          '</button>',
          open ? h('<div class="cat-detail"><div class="desc">', esc(c.description), '</div>', detail, '</div>') : '',
        '</div>'
      );
    }).join('');
    var dups = groups.map(function (g, i) {
      var open = state.openDup === i;
      var files = g.files.map(function (f) {
        return h('<div class="drow" data-act="open" data-path="', esc(f.path), '"><span class="k">', fmtDate(f.mtime), '</span><span class="p">', esc(f.path), '</span><span class="muted">打开</span></div>');
      }).join('');
      return h(
        '<div class="cat">',
          '<button class="cat-row dup-row" data-act="dup" data-i="', i, '">',
            '<span class="lbl"><span class="tw">', ic(open ? 'down' : 'right', 10), '</span>', esc(g.files[0].name), '</span>',
            '<span class="cnt">× ', g.fileCount, '</span>',
            '<span class="track"><i style="width:', (g.wastedBytes / maxWasted * 100).toFixed(1), '%"></i></span>',
            '<span class="sz">', fmtSize(g.wastedBytes), '</span>',
            '<span class="pct"></span>',
          '</button>',
          open ? h('<div class="cat-detail">', files, '</div>') : '',
        '</div>'
      );
    }).join('');
    return h(
      '<div class="scroll-view">',
        '<div class="view-head"><h2>可回收</h2><span class="path">', esc(D.ROOT), '</span><span class="sp"></span>',
          '<span class="trust">', ic('shield', 14), '统计只读，不会删除任何文件</span>',
          '<button class="btn primary" data-act="analyze">', ic('scan', 14), '一键分析</button>',
        '</div>',
        '<div class="hero-card">',
          '<div>',
            '<div class="label">可腾出</div>',
            '<div class="hero-num" style="margin-top:8px"><b>', tp.v, '</b><i>', tp.u, '</i></div>',
            '<div class="sub">占当前目录 ', pct(total, D.totalSize).toFixed(1), '%</div>',
          '</div>',
          '<div>',
            '<div class="comp"><i class="dev" style="width:', (dev.devTotalSize / total * 100).toFixed(1), '%"></i><i class="dup" style="width:', (dup.totalWastedBytes / total * 100).toFixed(1), '%"></i></div>',
            '<div class="legend">',
              '<div class="legend-row"><span class="sw" style="background:var(--dev)"></span><span>开发缓存</span><span class="sp"></span><b>', fmtSize(dev.devTotalSize), '</b><span class="muted">', dev.categories.length, ' 类</span></div>',
              '<div class="legend-row"><span class="sw" style="background:var(--warn)"></span><span>重复副本</span><span class="sp"></span><b>', fmtSize(dup.totalWastedBytes), '</b><span class="muted">', dup.totalGroups, ' 组 / ', dup.totalFiles, ' 个文件</span></div>',
            '</div>',
          '</div>',
        '</div>',
        '<div class="rc-grid">',
          '<div class="card"><div class="card-head"><h3>开发缓存</h3><span class="pill dev">', fmtSize(dev.devTotalSize), '</span><span class="sp"></span><span class="muted" style="font-size:var(--fs-sm)">删除后可由构建 / 安装重新生成</span></div>', cats, '</div>',
          '<div class="card"><div class="card-head"><h3>重复文件</h3><span class="pill warn">', fmtSize(dup.totalWastedBytes), '</span><span class="sp"></span><span class="muted" style="font-size:var(--fs-sm)">按内容逐字节确认</span></div>', dups, '</div>',
        '</div>',
      '</div>'
    );
  }

  /* ── main ────────────────────────────────────────────────────────────── */
  function renderWatch() {
    if (!state.watch || !state.watchPending) return '';
    return h(
      '<div class="watch-strip"><span class="dot warn"></span><b>目录有变更</b><span class="muted">新增 3 · 删除 1 · 修改 2</span><span class="sp"></span>',
        '<button class="btn sm" data-act="refresh">刷新</button><button class="btn ghost sm" data-act="dismiss">忽略</button>',
      '</div>'
    );
  }
  function renderMain() {
    var body;
    if (state.view === 'growth') body = renderGrowth();
    else if (state.view === 'reclaim') body = renderReclaim();
    else body = '<div class="view">' + (state.mode === 'search' ? renderSearch() : state.mode === 'map' ? renderMap() : renderList()) + '</div>';
    return renderWatch() + body;
  }

  /* ── inspector ───────────────────────────────────────────────────────── */
  function miniRow(f, max) {
    return h('<div class="mini"><span class="k">', fmtCompact(f.size), '</span><span class="p" title="', esc(f.path), '">', esc(f.name), '</span><span class="track"><i style="width:', (f.size / max * 100).toFixed(1), '%;background:var(--heat-', heat(f.size, max), ')"></i></span></div>');
  }
  function renderPanel() {
    var item = D.items.filter(function (i) { return i.path === state.sel; })[0] || null;
    var top = D.items.filter(function (i) { return !i.isDir; }).sort(function (a, b) { return b.size - a.size; }).slice(0, 5);
    var maxTop = top.length ? top[0].size : 1;
    var tab = state.tab;
    var content;
    if (tab === 'item') {
      if (item) {
        var sp = sizeParts(item.size), hint = hintOf(item);
        var typeText = item.isDir ? '目录' : (item.name.indexOf('.') >= 0 ? item.name.slice(item.name.lastIndexOf('.') + 1).toUpperCase() + ' 文件' : '文件');
        content = h(
          '<div class="insp-hero">', ic(item.isDir ? 'folder' : 'file', 20), '<div><div class="insp-name">', esc(item.name), '</div><div class="insp-type">', typeText, '</div></div></div>',
          '<div class="hero-num sm insp-size"><b>', sp.v, '</b><i>', sp.u, '</i><span class="share">占父目录 ', pct(item.size, D.totalSize).toFixed(1), '%</span></div>',
          '<dl class="kv">',
            '<dt>路径</dt><dd class="mono">', esc(item.path), '</dd>',
            '<dt>修改</dt><dd>', fmtDate(item.mtime), ' · ', fmtRel(item.mtime), '</dd>',
            '<dt>访问</dt><dd>该卷未启用访问时间更新</dd>',
            '<dt>来源</dt><dd>USN 增量（磁盘基底）</dd>',
            hint ? h('<dt>提示</dt><dd class="warn">', hint.text === '可回收' ? '开发者缓存目录，删除后可由构建 / 安装重新生成' : hint.text === '临时/缓存' ? '临时 / 缓存类路径，通常可安全清理' : '半年以上未修改，可能是冷数据', '</dd>') : '',
          '</dl>',
          '<div class="acts">',
            '<button class="btn" data-act="open" data-path="', esc(item.path), '">', ic('external', 14), '打开位置</button>',
            '<button class="btn" data-act="copy" data-path="', esc(item.path), '">', ic('copy', 14), '复制路径</button>',
            '<button class="btn" data-act="noop">', ic('search', 14), '在此搜索</button>',
            '<button class="btn" data-act="capture">', ic('clock', 14), '保存快照</button>',
          '</div>'
        );
      } else {
        content = h('<div class="empty" style="min-height:160px">', ic('info', 24), '<div class="t">未选中条目</div><div class="h">在文件表中点选一行查看详情；双击打开所在位置，右键有更多操作。</div></div>');
      }
      content += h('<div class="sec"><span class="label">同目录大文件</span>', top.map(function (f) { return miniRow(f, maxTop); }).join(''), '</div>');
    } else {
      var tp = sizeParts(D.totalSize), d30 = diffFor(30);
      content = h(
        '<div class="insp-hero">', ic('folder-open', 20), '<div><div class="insp-name">', esc(D.ROOT.split('/').pop()), '</div><div class="insp-type">', D.items.length, ' 项 · ', D.fileCount, ' 文件 / ', D.dirCount, ' 目录</div></div></div>',
        '<div class="hero-num sm insp-size"><b>', tp.v, '</b><i>', tp.u, '</i></div>',
        '<div class="sec"><span class="label">30 天走势</span><div class="spark mini-spark" data-spark="mini"></div><div class="note" style="margin-top:6px">净变化 <b class="', d30.net >= 0 ? 'up' : 'down', '">', fmtSigned(d30.net), '</b> · ', D.dirSnapshots.length, ' 份目录快照</div></div>',
        '<div class="sec"><span class="label">最大的文件</span>', top.map(function (f) { return miniRow(f, maxTop); }).join(''), '</div>',
        '<div class="sec"><span class="label">文件级快照</span>',
          D.snapshots.map(function (s) { return h('<div class="snap"><span>', fmtDate(s.scanTime), ' · ', fmtRel(s.scanTime), '</span><b>', fmtSize(s.totalSize), '</b></div>'); }).join(''),
          '<div class="acts"><button class="btn" data-act="capture">', ic('clock', 14), '保存快照</button><button class="btn" data-act="noop">', ic('diff', 14), '对比最近两次</button></div>',
        '</div>'
      );
    }
    return h(
      '<div class="panel-tabs" role="tablist">',
        '<button class="', tab === 'item' ? 'on' : '', '" data-act="tab" data-tab="item" role="tab">', ic('info', 14), '检查</button>',
        '<button class="', tab === 'dir' ? 'on' : '', '" data-act="tab" data-tab="dir" role="tab">', ic('folder', 14), '目录</button>',
        '<span class="sp"></span>',
        '<button class="ibtn" data-act="panel" title="收起检查器（Ctrl+B）">', ic('x', 14), '</button>',
      '</div>',
      '<div class="panel-body">', content, '</div>'
    );
  }

  /* ── status bar ──────────────────────────────────────────────────────── */
  function renderStatus() {
    var sel = D.items.filter(function (i) { return i.path === state.sel; })[0];
    return h(
      '<span class="st" title="本次结果走 NTFS MFT 直读（管理员）"><span class="dot ok"></span><b>MFT 直读</b></span>',
      '<span class="st" title="该目录的已校验 USN 已生效，刷新走增量快路径"><span class="dot ok"></span>USN 已校验</span>',
      '<span class="st">来源 <b>USN 增量</b> · 42 ms</span>',
      '<span class="st-div"></span>',
      '<span class="st click" data-act="noop" title="全局索引：点击重建 / 刷新">索引 <b>', num(D.indexState.data.fileCount + D.indexState.data.dirCount), '</b> 项</span>',
      '<span class="st click" data-act="noop" title="AI 客户端已通过 MCP 连接">MCP <b class="down">已连接</b> · ', esc(D.mcp.client), '</span>',
      '<span class="sp"></span>',
      sel ? h('<span class="st">选中 <b>', esc(sel.name), '</b> · ', fmtSize(sel.size), '</span><span class="st-div"></span>') : '',
      '<span class="st"><b>', num(D.items.length), '</b> 项 · <b>', fmtSize(D.totalSize), '</b> · ', D.fileCount, ' 文件 / ', D.dirCount, ' 目录</span>'
    );
  }

  /* ── command palette ─────────────────────────────────────────────────── */
  var COMMANDS = [
    { id: 'scan', label: '扫描当前目录', hint: 'Enter', icon: 'scan', kw: 'scan rescan' },
    { id: 'refresh', label: '增量刷新（USN 快路径）', hint: 'F5', icon: 'refresh', kw: 'refresh usn' },
    { id: 'force', label: '强制全量重扫', hint: 'Ctrl+Shift+R', icon: 'zap', kw: 'force full' },
    { id: 'growth', label: '主视图：增长', hint: 'Ctrl+2', icon: 'trend', kw: 'view growth' },
    { id: 'reclaim', label: '主视图：可回收', hint: 'Ctrl+3', icon: 'recycle', kw: 'view reclaim' },
    { id: 'watch', label: '开启 / 关闭目录监听', hint: '', icon: 'eye', kw: 'watch monitor' },
    { id: 'theme', label: '切换深色 / 浅色主题', hint: '', icon: 'sun', kw: 'theme dark light' },
    { id: 'diag', label: '运行诊断', hint: '', icon: 'info', kw: 'diagnostics' },
    { id: 'mcp', label: 'MCP：复制 AI 客户端配置', hint: '', icon: 'dev', kw: 'mcp ai claude cursor' }
  ];
  function renderPalette() {
    if (!state.palette) return '';
    var q = state.palQ.trim();
    var cmdMode = q.charAt(0) === '>';
    var term = (cmdMode ? q.slice(1) : q).trim().toLowerCase();
    var cmds = COMMANDS.filter(function (c) { return !term || c.label.toLowerCase().indexOf(term) >= 0 || c.kw.indexOf(term) >= 0; }).slice(0, cmdMode ? 9 : 4);
    var hits = cmdMode ? [] : D.indexPool.filter(function (e) { return !term || e.name.toLowerCase().indexOf(term) >= 0 || e.path.toLowerCase().indexOf(term) >= 0; })
      .sort(function (a, b) { return b.size - a.size; }).slice(0, 7);
    var items = [];
    if (cmds.length) items.push('<div class="label pal-group">命令</div>');
    cmds.forEach(function (c, i) {
      items.push(h('<div class="pal-item', i === 0 ? ' on' : '', '" data-act="pal-cmd" data-id="', c.id, '">', ic(c.icon, 16), '<span class="main">', esc(c.label), '</span><span class="right">', c.hint, '</span></div>'));
    });
    if (hits.length) items.push('<div class="label pal-group">文件 · 全盘索引</div>');
    hits.forEach(function (e) {
      items.push(h('<div class="pal-item" data-act="pal-file" data-path="', esc(e.path), '">', ic(e.isDir ? 'folder' : 'file', 16), '<span class="main">', esc(e.name), '<span class="p">', esc(e.path), '</span></span><span class="right">', fmtSize(e.size), '</span></div>'));
    });
    if (!items.length) items.push('<div class="pal-group muted">没有匹配项。语法：ext:zip size:&gt;1GB dir:node_modules !tmp type:file mtime:&gt;7d</div>');
    return h(
      '<div class="scrim" data-act="pal-close"></div>',
      '<div class="palette" role="dialog" aria-label="命令与搜索">',
        '<div class="pal-input">', ic(cmdMode ? 'zap' : 'search', 18),
          '<input id="pal-input" value="', esc(state.palQ), '" placeholder="搜索文件，或输入 &gt; 运行命令" spellcheck="false" autocomplete="off">',
          '<span class="pill neutral">', cmdMode ? '命令' : '全部索引 · ' + num(D.indexState.data.fileCount + D.indexState.data.dirCount) + ' 项', '</span>',
        '</div>',
        '<div class="pal-list">', items.join(''), '</div>',
        '<div class="pal-foot"><span><kbd>↑</kbd> <kbd>↓</kbd> 选择</span><span><kbd>Enter</kbd> 打开</span><span><kbd>Esc</kbd> 关闭</span><span class="sp"></span><span>输入 <kbd>&gt;</kbd> 切换命令模式</span></div>',
      '</div>'
    );
  }

  /* ── render ──────────────────────────────────────────────────────────── */
  function render(parts) {
    var all = !parts;
    function want(p) { return all || parts.indexOf(p) >= 0; }
    if (want('cmd')) {
      var omni = document.getElementById('omni');
      var focused = omni && document.activeElement === omni;
      var caret = focused ? omni.selectionStart : null;
      document.getElementById('cmdbar').innerHTML = renderCmd();
      if (focused) { var next = document.getElementById('omni'); next.focus(); if (caret != null) next.setSelectionRange(caret, caret); }
    }
    if (want('rail')) document.getElementById('rail').innerHTML = renderRail();
    if (want('tree')) document.getElementById('tree').innerHTML = renderTree();
    if (want('main')) document.getElementById('main').innerHTML = renderMain();
    if (want('panel')) document.getElementById('panel').innerHTML = renderPanel();
    if (want('status')) document.getElementById('status').innerHTML = renderStatus();
    if (want('palette')) palRoot.innerHTML = renderPalette();
    document.getElementById('body').className = 'body' + (state.tree ? '' : ' no-tree') + (state.panel ? '' : ' no-panel');
    hydrate();
  }
  function hydrate() {
    var sparks = document.querySelectorAll('[data-spark]');
    for (var i = 0; i < sparks.length; i++) drawSpark(sparks[i]);
    var tm = document.getElementById('tmap');
    if (tm) drawTreemap(tm);
  }
  function toast(msg, kind) {
    var el = document.createElement('div');
    el.className = 'toast';
    el.innerHTML = h('<span class="dot ', kind === 'ok' ? 'ok' : '', '"></span><span>', esc(msg), '</span>');
    toastRoot.appendChild(el);
    setTimeout(function () { el.remove(); }, 2600);
  }

  /* ── actions ─────────────────────────────────────────────────────────── */
  function setTheme(t) {
    state.theme = t;
    document.documentElement.setAttribute('data-theme', t);
  }
  function handle(act, el) {
    switch (act) {
      case 'view': state.view = el.getAttribute('data-view'); render(); break;
      case 'mode': state.mode = el.getAttribute('data-mode'); if (state.mode !== 'search') state.searchQ = ''; render(); break;
      case 'sort': {
        var col = el.getAttribute('data-col');
        if (state.sort.col === col) state.sort.dir = state.sort.dir === 'desc' ? 'asc' : 'desc';
        else state.sort = { col: col, dir: col === 'name' ? 'asc' : 'desc' };
        render(['main']);
        break;
      }
      case 'select': state.sel = el.getAttribute('data-path'); state.tab = 'item'; state.panel = true; render(['main', 'panel', 'status', 'rail']); break;
      case 'tab': state.tab = el.getAttribute('data-tab'); render(['panel']); break;
      case 'tree': state.tree = !state.tree; render(); break;
      case 'panel': state.panel = !state.panel; render(); break;
      case 'watch': state.watch = !state.watch; state.watchPending = state.watch ? 6 : 0; render(); break;
      case 'theme': setTheme(state.theme === 'dark' ? 'light' : 'dark'); render(); break;
      case 'range': state.range = +el.getAttribute('data-n'); render(['main']); break;
      case 'twist': {
        var p = el.getAttribute('data-path');
        if (state.openDirs[p]) delete state.openDirs[p]; else state.openDirs[p] = true;
        render(['tree']);
        break;
      }
      case 'tnode': if (el.getAttribute('data-path')) toast('跳转到 ' + el.getAttribute('data-path')); break;
      case 'coll': var k = el.getAttribute('data-k'); state[k] = !state[k]; render(['main']); break;
      case 'cat': var ck = el.getAttribute('data-k'); state.openCat = state.openCat === ck ? '' : ck; render(['main']); break;
      case 'dup': var di = +el.getAttribute('data-i'); state.openDup = state.openDup === di ? -1 : di; render(['main']); break;
      case 'back': state.mode = 'list'; state.searchQ = ''; render(); break;
      case 'scan': toast('扫描完成 · USN 增量 · 42 ms', 'ok'); break;
      case 'refresh': state.watchPending = 0; toast('已增量刷新', 'ok'); render(); break;
      case 'dismiss': state.watchPending = 0; render(['main', 'rail']); break;
      case 'capture': toast('已记录一份目录级快照', 'ok'); break;
      case 'analyze': toast('分析完成 · 统计只读', 'ok'); break;
      case 'copy': toast('已复制：' + el.getAttribute('data-path'), 'ok'); break;
      case 'open': toast('打开位置：' + el.getAttribute('data-path')); break;
      case 'palette': state.palette = true; state.palQ = ''; render(['palette']); focusPal(); break;
      case 'pal-close': state.palette = false; render(['palette']); break;
      case 'pal-cmd': {
        var id = el.getAttribute('data-id');
        state.palette = false;
        if (id === 'growth' || id === 'reclaim') state.view = id;
        else if (id === 'theme') setTheme(state.theme === 'dark' ? 'light' : 'dark');
        else if (id === 'watch') { state.watch = !state.watch; state.watchPending = state.watch ? 6 : 0; }
        render();
        break;
      }
      case 'pal-file': state.palette = false; toast('打开：' + el.getAttribute('data-path')); render(['palette']); break;
      case 'noop': break;
    }
  }
  function focusPal() {
    var input = document.getElementById('pal-input');
    if (input) { input.focus(); input.setSelectionRange(input.value.length, input.value.length); }
  }

  document.addEventListener('click', function (e) {
    var t = e.target.closest ? e.target.closest('[data-act]') : null;
    if (!t) return;
    handle(t.getAttribute('data-act'), t);
  });
  document.addEventListener('input', function (e) {
    if (e.target.id === 'omni') { state.q = e.target.value; if (state.mode === 'search') state.mode = 'list'; render(['main', 'status']); }
    else if (e.target.id === 'pal-input') { state.palQ = e.target.value; var pos = e.target.selectionStart; render(['palette']); var i = document.getElementById('pal-input'); if (i) { i.focus(); i.setSelectionRange(pos, pos); } }
  });
  document.addEventListener('keydown', function (e) {
    var mod = e.ctrlKey || e.metaKey;
    var inInput = ['INPUT', 'TEXTAREA', 'SELECT'].indexOf(document.activeElement && document.activeElement.tagName) >= 0;
    if (mod && (e.key === 'k' || e.key === 'K')) { e.preventDefault(); state.palette = !state.palette; state.palQ = ''; render(['palette']); if (state.palette) focusPal(); return; }
    if (e.key === 'Escape' && state.palette) { state.palette = false; render(['palette']); return; }
    if (inInput) {
      if (e.key === 'Enter' && e.target.id === 'omni') {
        e.preventDefault();
        var q = e.target.value.trim();
        if (q) { state.view = 'files'; state.mode = 'search'; state.searchQ = q; state.q = ''; render(); }
      }
      return;
    }
    if (mod && e.key === '1') { state.view = 'files'; render(); }
    else if (mod && e.key === '2') { state.view = 'growth'; render(); }
    else if (mod && e.key === '3') { state.view = 'reclaim'; render(); }
    else if (mod && (e.key === 'b' || e.key === 'B')) { state.panel = !state.panel; render(); }
    else if (mod && (e.key === 'j' || e.key === 'J')) { state.tree = !state.tree; render(); }
    else if (mod && (e.key === 'i' || e.key === 'I')) { state.panel = true; state.tab = 'item'; render(); }
    else if (e.key === 'F5') { e.preventDefault(); handle('refresh', document.body); }
    else if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && state.view === 'files' && state.mode === 'list') {
      e.preventDefault();
      var list = rows();
      if (!list.length) return;
      var idx = list.findIndex(function (i) { return i.path === state.sel; });
      idx = clamp(idx + (e.key === 'ArrowDown' ? 1 : -1), 0, list.length - 1);
      state.sel = list[idx].path; state.tab = 'item';
      render(['main', 'panel', 'status']);
      var row = document.querySelector('.trow.sel');
      if (row && row.scrollIntoView) row.scrollIntoView({ block: 'nearest' });
    }
  });
  window.addEventListener('resize', hydrate);

  render();
  window.__FD_READY__ = true;
})();
