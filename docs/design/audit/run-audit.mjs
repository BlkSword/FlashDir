
import { launch, sleep } from './shot.mjs';
import { domAudit, pixelAudit } from './audit.mjs';
import { layoutAudit } from './layout.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

// node run-audit.mjs <url> <outJson> [width] [height] [readyExpr]
const [url, outJson, w = '1440', h = '900', readyExpr = 'window.__FD_READY__ === true'] = process.argv.slice(2);
const page = await launch({ width: +w, height: +h, dpr: 1 });
const errors = [];
page.on('Runtime.exceptionThrown', (p) => errors.push(p.exceptionDetails?.exception?.description || p.exceptionDetails?.text));
try {
  await page.goto(url);
  const t0 = Date.now();
  while (Date.now() - t0 < 15000) {
    if (await page.eval('!!(' + readyExpr + ')')) break;
    await sleep(100);
  }
  await page.eval('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
  await sleep(300);
  const dom = await page.eval('(' + domAudit.toString() + ')()');
  const lay = await page.eval('(' + layoutAudit.toString() + ')()');
  const shot = await page.send('Page.captureScreenshot', { format: 'png' });
  const px = await page.eval('(' + pixelAudit.toString() + ')(' + JSON.stringify(shot.data) + ')');
  mkdirSync(outJson.replace(/[\\/][^\\/]+$/, ''), { recursive: true });
  writeFileSync(outJson, JSON.stringify({ url, dom, lay, px, errors }, null, 2));
  const d = dom;
  console.log('elements', d.elements, 'text', d.textElements, '| sizes', d.fontSizes.length, '| text colors', d.textColors.length, '| bgs', d.backgrounds.length, '| radii', d.radii.length);
  console.log('contrast failing', d.contrast.failing, '/', d.contrast.checked, '| clipped', lay.clippedCount, '| offscreen', lay.offscreen, '| overlaps', lay.overlaps.length, '| small targets', lay.targets.tooSmall.length, '/', lay.targets.count, '| js errors', errors.length);
  console.log('frame', JSON.stringify(lay.frame));
  console.log('rows', lay.visibleRows, 'heights', JSON.stringify(lay.rowHeights), '| tableAlign', JSON.stringify(lay.tableAlign), '| sparks', JSON.stringify(lay.sparks), lay.treemap ? '| treemap ' + JSON.stringify(lay.treemap) : '');
  console.log('px', JSON.stringify(px));
  console.log('icons', lay.icons.length, 'charts', lay.charts, 'stroke-icons', lay.icons.filter((i) => i.fill === 'none' && i.stroke !== 'none').length, 'problems', lay.iconProblems.length, lay.iconProblems.length ? JSON.stringify(lay.iconProblems.slice(0, 3)) : '');
  if (d.contrast.worst.length) console.log('worst contrast', d.contrast.worst.slice(0, 5).map((x) => (x.cls || x.t) + '(' + x.fs + 'px ' + x.ratio + ')').join('; '));
  if (lay.clipped.length) console.log('clipped', JSON.stringify(lay.clipped.slice(0, 5)));
  if (lay.targets.tooSmall.length) console.log('small', JSON.stringify(lay.targets.tooSmall.slice(0, 8)));
  if (lay.overlaps.length) console.log('overlaps', JSON.stringify(lay.overlaps.slice(0, 8)));
  if (errors.length) console.log('ERRORS', errors.join(' | '));
} finally {
  await page.close();
}