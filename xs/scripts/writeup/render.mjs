// Render holochart figures to PNG for the weekly writeups in docs/.
//
//   node scripts/writeup/render.mjs docs/2026.10.23/charts.json docs/2026.10.23
//
// charts.json is a list of {id, data, layout, width?, height?}: Plotly-shaped figures, which
// holochart draws with WebGL. Each one is screenshotted to <outDir>/<id>.png at 2x. Chrome draws
// with SwiftShader, as holochart's own visual tests do, so the output does not depend on the GPU.
// Playwright and holochart come from the holochart checkout (HOLOCHART, default ~/projects/holochart).
import { createRequire } from 'node:module';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const holochart = process.env.HOLOCHART || path.join(os.homedir(), 'projects/holochart');
const dist = path.join(holochart, 'packages/holochart/dist');
const { chromium } = createRequire(path.join(holochart, 'package.json'))('@playwright/test');

const [specFile, outDir] = process.argv.slice(2);
if (!specFile || !outDir) {
  console.error('usage: node render.mjs <charts.json> <outDir>');
  process.exit(2);
}
const specs = JSON.parse(fs.readFileSync(specFile, 'utf8'));
fs.mkdirSync(outDir, { recursive: true });

// Serve the page and holochart's dist (the bundle fetches its fonts relative to itself).
const here = path.dirname(fileURLToPath(import.meta.url));
const types = { '.html': 'text/html', '.js': 'text/javascript', '.otf': 'font/otf', '.woff2': 'font/woff2' };
const server = http.createServer((req, res) => {
  const url = decodeURIComponent(req.url.split('?')[0]);
  const file = url.startsWith('/holochart/') ? path.join(dist, url.slice('/holochart/'.length)) : path.join(here, 'page.html');
  fs.readFile(file, (err, body) => {
    if (err) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { 'content-type': types[path.extname(file)] || 'application/octet-stream' }).end(body);
  });
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));

const browser = await chromium.launch({
  channel: 'chrome',
  headless: true,
  args: ['--use-gl=angle', '--use-angle=swiftshader', '--enable-unsafe-swiftshader'],
});
const page = await browser.newPage({ viewport: { width: 1100, height: 900 }, deviceScaleFactor: 2 });
page.on('pageerror', (e) => console.error('pageerror:', e.message));
page.on('console', (m) => m.type() === 'error' && console.error('console:', m.text()));
await page.goto(`http://127.0.0.1:${server.address().port}/`);
await page.evaluate((s) => window.renderAll(s), specs);
for (const s of specs) {
  await page.locator(`[id="${s.id}"]`).screenshot({ path: path.join(outDir, s.id + '.png') });
  console.log('wrote', path.join(outDir, s.id + '.png'));
}
await browser.close();
server.close();
