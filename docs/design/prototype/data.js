// Demo dataset shared by the "before" harness and the "after" prototype.
// Scenario: a monorepo workspace root, scanned as the current directory.
function buildData() {
  const NOW = Math.floor(Date.now() / 1000);
  const GB = 1024 ** 3, MB = 1024 ** 2, KB = 1024;
  const ago = (d) => NOW - Math.round(d * 86400);
  const ROOT = 'C:/Users/lin/code/nebula';

  const fmt = (b) => {
    if (b < 1024) return b + ' B';
    const kb = b / 1024; if (kb < 1024) return kb.toFixed(1) + ' KB';
    const mb = kb / 1024; if (mb < 1024) return mb.toFixed(1) + ' MB';
    const gb = mb / 1024; if (gb < 1024) return gb.toFixed(1) + ' GB';
    return (gb / 1024).toFixed(1) + ' TB';
  };

  // [name, size, mtimeDaysAgo, isDir]
  const rows = [
    ['node_modules', 14.2 * GB, 0.4, true],
    ['assets', 11.2 * GB, 2.2, true],
    ['packages', 7.6 * GB, 0.1, true],
    ['target', 5.4 * GB, 0.05, true],
    ['.git', 3.1 * GB, 0.02, true],
    ['apps', 2.9 * GB, 0.3, true],
    ['promo-4k.mp4', 2.8 * GB, 16.3, false],
    ['promo-4k-final.mp4', 2.8 * GB, 16.1, false],
    ['demo-recording.mov', 1.9 * GB, 9.4, false],
    ['demo-recording (1).mov', 1.9 * GB, 9.4, false],
    ['.venv', 1.8 * GB, 5.2, true],
    ['.turbo', 1.3 * GB, 0.06, true],
    ['nebula-2025-archive.tar.gz', 1.1 * GB, 262, false],
    ['.next', 0.9 * GB, 0.05, true],
    ['hero-banner.psd', 0.64 * GB, 41, false],
    ['hero-banner-v2.psd', 0.64 * GB, 40.6, false],
    ['hero-banner-copy.psd', 0.64 * GB, 40.9, false],
    ['dist', 0.6 * GB, 1.1, true],
    ['dump.rdb', 0.31 * GB, 0.8, false],
    ['dump (1).rdb', 0.31 * GB, 0.8, false],
    ['coverage', 0.3 * GB, 3.4, true],
    ['public', 0.22 * GB, 4.5, true],
    ['pnpm-lock.yaml', 2.1 * MB, 0.4, false],
    ['README.md', 18.4 * KB, 1.2, false],
    ['package.json', 6.2 * KB, 3.1, false],
    ['.env', 2.3 * KB, 22, false],
    ['tsconfig.json', 1.1 * KB, 60, false],
    ['.gitignore', 0.9 * KB, 120, false],
    ['LICENSE', 11.3 * KB, 400, false],
  ];
  // atime == mtime on purpose: Windows default disables access-time updates,
  // so the current UI shows the "(未启用)" state in the access-time column.
  const items = rows.map(([name, size, d, isDir]) => {
    const s = Math.round(size);
    return { path: ROOT + '/' + name, name, size: s, sizeFormatted: fmt(s), isDir, mtime: ago(d), atime: ago(d) };
  });
  const totalSize = items.reduce((s, i) => s + i.size, 0);
  const fileCount = items.filter((i) => !i.isDir).length;
  const dirCount = items.filter((i) => i.isDir).length;
  const topFiles = items.filter((i) => !i.isDir).sort((a, b) => b.size - a.size).slice(0, 5);

  const volumes = [
    { letter: 'C', label: '系统', fs: 'NTFS', totalBytes: 1024 ** 4, freeBytes: Math.round(214 * GB), driveType: 3, isNtfs: true, fsIsNtfs: true, isRemote: false, ready: true },
    { letter: 'D', label: '数据', fs: 'NTFS', totalBytes: 2 * 1024 ** 4, freeBytes: Math.round(812 * GB), driveType: 3, isNtfs: true, fsIsNtfs: true, isRemote: false, ready: true },
  ];

  const history = [
    { path: ROOT, scanTime: NOW - 300, totalSize, sizeFormat: fmt(totalSize), itemCount: items.length },
    { path: 'C:/Users/lin', scanTime: ago(1.1), totalSize: Math.round(412.6 * GB), sizeFormat: '412.6 GB', itemCount: 34 },
    { path: 'C:/', scanTime: ago(2.3), totalSize: Math.round(861.4 * GB), sizeFormat: '861.4 GB', itemCount: 1204331 },
    { path: 'D:/', scanTime: ago(5.0), totalSize: Math.round(1.31 * 1024 ** 4), sizeFormat: '1.3 TB', itemCount: 2310004 },
    { path: 'C:/Users/lin/Downloads', scanTime: ago(6.4), totalSize: Math.round(21.4 * GB), sizeFormat: '21.4 GB', itemCount: 418 },
  ];

  // ── Directory-level history (30 days) ──────────────────────────────
  const P = (rel) => ROOT + '/' + rel;
  const delta = (rel, from, to, fromFiles, toFiles) => ({
    path: P(rel), fromSize: Math.round(from * GB), toSize: Math.round(to * GB),
    delta: Math.round((to - from) * GB), fromFiles, toFiles,
  });
  const grown = [
    delta('node_modules', 11.1, 14.2, 141204, 168930),
    delta('target', 3.7, 5.4, 12480, 18215),
    delta('assets', 9.8, 11.2, 4812, 5304),
    delta('packages/web', 2.6, 3.4, 6120, 7904),
    delta('.next', 0.5, 0.9, 2104, 3488),
    delta('.turbo', 0.9, 1.3, 812, 1206),
    delta('packages/api', 1.1, 1.35, 3004, 3610),
    delta('.venv', 1.6, 1.8, 28110, 31402),
    delta('apps/desktop', 1.2, 1.38, 2880, 3215),
    delta('packages/api/logs', 0.1, 0.25, 410, 1204),
  ];
  const shrunk = [
    delta('dist', 1.2, 0.6, 4210, 2004),
    delta('coverage', 0.6, 0.3, 1908, 902),
    delta('.git', 3.3, 3.1, 18442, 18301),
    delta('apps/mobile', 1.4, 1.22, 3512, 3120),
  ];
  const added = [
    delta('packages/ai-chat', 0, 1.3, 0, 4120),
    delta('.cache/webpack', 0, 0.35, 0, 1880),
  ];
  const removed = [
    delta('packages/legacy-admin', 1.9, 0, 7204, 0),
    delta('apps/old-landing', 0.6, 0, 1440, 0),
  ];
  const netChange = [...grown, ...added, ...shrunk, ...removed].reduce((s, d) => s + d.delta, 0);
  const fromTotalSize = totalSize - netChange;

  // Daily series from -30d to now, with a few step events and small deterministic noise.
  const events = { 23: 3.1, 14: 2.2, 9: -0.9, 3: 1.7 };
  const dirSnapshots = [];
  let v = fromTotalSize / GB;
  const steps = 30;
  const eventSum = Object.values(events).reduce((s, x) => s + x, 0);
  const residual = netChange / GB - eventSum;
  for (let i = 0; i <= steps; i++) {
    const day = steps - i;
    if (i > 0) {
      v += (Math.sin(i * 12.9898) * 0.5 + Math.cos(i * 4.1414) * 0.5) * 0.035;
      if (events[day]) v += events[day];
      if (i % 5 === 0) v += residual / 6;
    }
    if (i === steps) v = totalSize / GB;
    dirSnapshots.push({
      id: 1000 + i, scanPath: ROOT, scanTime: ago(day) - 3600 * ((i * 7) % 9),
      totalSize: Math.round(v * GB),
      dirCount: Math.round(9214 + (i / steps) * 438),
      fileCount: Math.round(196400 + (i / steps) * 17900),
    });
  }
  const first = dirSnapshots[0];
  const last = dirSnapshots[dirSnapshots.length - 1];
  const dirDiff = {
    fromId: first.id, toId: last.id, fromTime: first.scanTime, toTime: last.scanTime,
    fromTotalSize, toTotalSize: totalSize, netChange,
    dirCountFrom: first.dirCount, dirCountTo: last.dirCount,
    grown, shrunk, added, removed,
  };

  // ── Reclaim: developer caches (direct children only, like the backend) ──
  const cat = (category, label, icon, description, gb, fileCount, dirCount, name) => {
    const total = Math.round(gb * GB);
    return { category, label, icon, description, itemCount: 1, fileCount, dirCount, totalSize: total, totalSizeFormatted: fmt(total), percentOfDev: 0, percentOfTotal: +(gb * GB / totalSize * 100).toFixed(1), topItems: [{ name, size: total, sizeFormatted: fmt(total) }] };
  };
  const categories = [
    cat('node_modules', 'Node.js 依赖', '📦', '项目内的 node_modules 依赖目录，可由 npm / pnpm 重新安装', 14.2, 168930, 14210, 'node_modules'),
    cat('rust_target', 'Rust 构建产物', '🦀', 'Cargo 的 target 目录，重新 cargo build 即可再生成', 5.4, 18215, 1204, 'target'),
    cat('git', 'Git 对象库', '🌿', '.git 目录：删除会丢失版本历史，清理前请确认已推送', 3.1, 18301, 512, '.git'),
    cat('python_venv', 'Python 虚拟环境', '🐍', '.venv / venv：可由 requirements 重新创建', 1.8, 31402, 2810, '.venv'),
    cat('turbo', 'Turborepo 缓存', '⚡', '.turbo 本地与远程缓存，可安全清理', 1.3, 1206, 84, '.turbo'),
    cat('next', 'Next.js 构建缓存', '▲', '.next：重新 next build 即可再生成', 0.9, 3488, 312, '.next'),
    cat('coverage', '测试覆盖率报告', '🧪', 'coverage 报告目录，通常可清理', 0.3, 902, 40, 'coverage'),
  ];
  const devTotalSize = categories.reduce((s, c) => s + c.totalSize, 0);
  for (const c of categories) c.percentOfDev = +(c.totalSize / devTotalSize * 100).toFixed(1);
  const dev = { totalItems: items.length, devItems: categories.length, devTotalSize, devPercent: +(devTotalSize / totalSize * 100).toFixed(1), categories };

  // ── Reclaim: duplicate groups ───────────────────────────────────────
  const dupGroup = (gb, names, mtimes) => {
    const size = Math.round(gb * GB);
    const files = names.map((n, i) => ({ path: P(n), name: n, mtime: ago(mtimes[i]), hardlink: false }));
    const wasted = size * (files.length - 1);
    return { size, sizeFormatted: fmt(size), fileCount: files.length, files, wastedBytes: wasted, wastedFormatted: fmt(wasted), hardlinkCount: 0 };
  };
  const groups = [
    dupGroup(2.8, ['promo-4k.mp4', 'promo-4k-final.mp4'], [16.3, 16.1]),
    dupGroup(1.9, ['demo-recording.mov', 'demo-recording (1).mov'], [9.4, 9.4]),
    dupGroup(0.64, ['hero-banner.psd', 'hero-banner-v2.psd', 'hero-banner-copy.psd'], [41, 40.6, 40.9]),
    dupGroup(0.31, ['dump.rdb', 'dump (1).rdb'], [0.8, 0.8]),
  ];
  const totalWastedBytes = groups.reduce((s, g) => s + g.wastedBytes, 0);
  const dup = {
    totalGroups: groups.length, totalFiles: groups.reduce((s, g) => s + g.fileCount, 0),
    totalWastedBytes, totalWastedFormatted: fmt(totalWastedBytes), groups, hardlinkFiles: 0,
  };

  // ── File-level snapshots ────────────────────────────────────────────
  const snapshots = [
    { id: 21, path: ROOT, scanTime: ago(14.2), totalSize: Math.round(58.2 * GB), totalSizeFormatted: '58.2 GB', itemCount: 26, fileCount: 14, dirCount: 12 },
    { id: 27, path: ROOT, scanTime: ago(6.1), totalSize: Math.round(60.9 * GB), totalSizeFormatted: '60.9 GB', itemCount: 28, fileCount: 16, dirCount: 12 },
    { id: 33, path: ROOT, scanTime: ago(1.3), totalSize: Math.round(62.1 * GB), totalSizeFormatted: '62.1 GB', itemCount: 29, fileCount: 17, dirCount: 12 },
  ];

  const indexState = {
    kind: 'ready',
    data: { fileCount: 2413506, dirCount: 263120, driveCount: 2, failedDrives: [], allDrives: ['C', 'D'], partial: false, usnLastSync: NOW - 140, usnStaleDrives: [] },
  };

  const mcp = { enabled: true, connected: true, client: 'Claude Desktop', calls: 128, lastTool: 'search_files', endpoint: { port: 47821, pid: 9372 } };

  // Extra paths so global search can show hits outside the scanned directory.
  const indexPool = [
    ...items.map((i) => ({ path: i.path, name: i.name, size: i.size, isDir: i.isDir, mtime: i.mtime })),
    { path: 'C:/Users/lin/Downloads/promo-4k.mp4', name: 'promo-4k.mp4', size: Math.round(2.8 * GB), isDir: false, mtime: ago(17.0) },
    { path: 'D:/media/promo-4k.mp4', name: 'promo-4k.mp4', size: Math.round(2.8 * GB), isDir: false, mtime: ago(120) },
    { path: ROOT + '/apps/desktop/promo-4k.mp4', name: 'promo-4k.mp4', size: Math.round(2.8 * GB), isDir: false, mtime: ago(15.2) },
    { path: 'D:/media/promo-4k.srt', name: 'promo-4k.srt', size: 48210, isDir: false, mtime: ago(118) },
    { path: 'C:/Users/lin/code/nebula-v2', name: 'nebula-v2', size: Math.round(1.2 * GB), isDir: true, mtime: ago(3) },
  ];

  return { NOW, ROOT, items, totalSize, fileCount, dirCount, topFiles, volumes, history, dirSnapshots, dirDiff, dev, dup, snapshots, indexState, indexPool, mcp, fmt };
}
window.FD_DATA = buildData();
