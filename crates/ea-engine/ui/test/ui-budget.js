// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Static checks of the UI files (SPEC 12, 12.9, 13.8): size budget, no
// external URLs, no inline scripts or style attributes (the CSP forbids
// them), safe SVGs, brand assets identical to the icon package, MPL headers, and no
// em dash (U+2014) in the UI files, the CLI sources and the Swift sources.
// Pure Node, no browser.
//
// Usage: node crates/ea-engine/ui/test/ui-budget.js   (exit 1 on a failure)

'use strict';

const fs = require('fs');
const path = require('path');

const UI = path.resolve(__dirname, '..');
const ROOT = path.resolve(UI, '../../..');
const KIT = path.join(ROOT, 'EtherAudio-Icon-Package');

const CORE = ['index.html', 'app.js', 'matrix.js', 'style.css'];
const BRAND = ['brand/brand.css', 'brand/wordmark.svg', 'brand/symbol-32.png', 'brand/symbol-64.png', 'brand/symbol-128.png'];
const MPL = 'This Source Code Form is subject to the terms of the Mozilla Public';

let n = 0;
let failed = 0;
function ok(cond, what, detail) {
  n++;
  if (cond) console.log('ok ' + n + ' - budget: ' + what);
  else { failed++; console.log('not ok ' + n + ' - budget: ' + what + (detail ? '\n  # ' + detail : '')); }
}
const read = (f) => fs.readFileSync(path.join(UI, f));
const text = (f) => fs.readFileSync(path.join(UI, f), 'utf8');

/** Removes comments so URLs and words in them do not count. */
function stripComments(src, kind) {
  if (kind === 'html' || kind === 'svg') return src.replace(/<!--[\s\S]*?-->/g, '');
  if (kind === 'css') return src.replace(/\/\*[\s\S]*?\*\//g, '');
  // JS: drop /* */ and // comments outside strings and regex-free code. The
  // UI sources do not put "//" inside string literals except in URLs, which
  // is exactly what is checked, so strings are kept intact.
  let out = '';
  let i = 0;
  let q = null;
  while (i < src.length) {
    const c = src[i];
    const d = src[i + 1];
    if (q) {
      out += c;
      if (c === '\\') { out += d || ''; i += 2; continue; }
      if (c === q) q = null;
      i++;
      continue;
    }
    if (c === '"' || c === "'" || c === '`') { q = c; out += c; i++; continue; }
    if (c === '/' && d === '*') { const e = src.indexOf('*/', i + 2); i = e < 0 ? src.length : e + 2; continue; }
    if (c === '/' && d === '/') { const e = src.indexOf('\n', i); i = e < 0 ? src.length : e; continue; }
    out += c;
    i++;
  }
  return out;
}

function walk(dir, exts, out) {
  out = out || [];
  if (!fs.existsSync(dir)) return out;
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    if (e.name === 'node_modules' || e.name === '.build' || e.name === 'target' || e.name.startsWith('.')) continue;
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, exts, out);
    else if (exts.some((x) => e.name.endsWith(x))) out.push(p);
  }
  return out;
}

// 1. Size budgets.
const coreBytes = CORE.reduce((s, f) => s + read(f).length, 0);
// 200,000 before 0.0.2-alpha.5 (199,987 used before network protection).
// Raised to 205,000 in 0.0.2-alpha.5 for network protection (SPEC 12.5, 12.6): the network
// warning banner, the Network protection card in Settings and the Network
// check card on the Status tab add about 3,900 bytes, and trimming older
// text to fit would cost clarity.
const CORE_BUDGET = 205000;
ok(coreBytes <= CORE_BUDGET, 'index.html + app.js + matrix.js + style.css = ' + coreBytes + ' bytes (<= 205,000)');
const brandBytes = BRAND.reduce((s, f) => s + read(f).length, 0);
ok(brandBytes <= 100000, 'served brand files = ' + brandBytes + ' bytes (<= 100,000)');

// 2. No external URLs outside comments and the SVG xmlns.
{
  const bad = [];
  const kinds = { 'index.html': 'html', 'app.js': 'js', 'matrix.js': 'js', 'style.css': 'css', 'brand/brand.css': 'css', 'brand/wordmark.svg': 'svg' };
  for (const [f, kind] of Object.entries(kinds)) {
    let src = stripComments(text(f), kind);
    // The SVG namespace name is an identifier, never fetched (xmlns in
    // markup, createElementNS in scripts).
    src = src.replace(/http:\/\/www\.w3\.org\/(2000\/svg|1999\/xlink)\b/g, '');
    const m = src.match(/https?:\/\/[^\s"'`)<>]*/g);
    if (m) bad.push(f + ': ' + m.slice(0, 3).join(', '));
  }
  ok(bad.length === 0, 'no external URLs in the UI files', bad.join('; '));
}

// 3. CSP: no inline <script> content, no inline event handlers, no style=.
{
  const html = stripComments(text('index.html'), 'html');
  const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)];
  const inline = scripts.filter((m) => m[2].trim() !== '' || !/\bsrc=/.test(m[1]));
  ok(scripts.length >= 1 && inline.length === 0, 'index.html loads scripts by src only (' + scripts.length + ' script tags, none inline)');
  const styleAttr = /\sstyle\s*=/i;
  const handlers = /\son[a-z]+\s*=\s*["']/i;
  const bad = [];
  if (styleAttr.test(html)) bad.push('index.html has style=');
  if (handlers.test(html)) bad.push('index.html has an on...= handler');
  if (/<style\b/i.test(html)) bad.push('index.html has a <style> element');
  for (const f of ['app.js', 'matrix.js']) {
    const js = stripComments(text(f), 'js');
    // Markup built in strings must not carry style= or on...= either.
    if (/style\s*=\s*\\?["']/.test(js)) bad.push(f + ' builds markup with style=');
    if (/<[a-z][^<>]*\son[a-z]+\s*=\s*\\?["']/i.test(js)) bad.push(f + ' builds markup with an on...= handler');
    if (/\beval\s*\(|new\s+Function\s*\(/.test(js)) bad.push(f + ' uses eval');
    if (/setAttribute\(\s*['"]style['"]/.test(js)) bad.push(f + ' sets a style attribute');
  }
  ok(bad.length === 0, 'no style= attributes, inline handlers or eval (CSP)', bad.join('; '));
}

// 4. SVG safety.
{
  const svg = text('brand/wordmark.svg');
  ok(!/<script/i.test(svg) && !/\son[a-z]+\s*=/i.test(svg), 'wordmark.svg has no <script> and no on...= attributes');
  const inline = [...stripComments(text('index.html'), 'html').matchAll(/<svg[\s\S]*?<\/svg>/gi)].map((m) => m[0]).join('');
  ok(!/<script/i.test(inline) && !/\son[a-z]+\s*=/i.test(inline), 'inline SVG in index.html has no <script> and no on...= attributes');
}

// 5. Brand assets are the icon package's files (SPEC 12.9).
if (fs.existsSync(KIT)) {
  const pairs = [['brand/symbol-32.png', 'AppIcon.appiconset/icon_32x32.png'], ['brand/symbol-64.png', 'AppIcon.appiconset/icon_32x32@2x.png'], ['brand/symbol-128.png', 'AppIcon.appiconset/icon_128x128.png'], ['brand/wordmark.svg', 'wordmark.svg']];
  const diff = pairs.filter(([ui, kit]) => !read(ui).equals(fs.readFileSync(path.join(KIT, kit)))).map((p) => p[0]);
  ok(diff.length === 0, 'brand PNGs and wordmark.svg are byte-for-byte copies of the icon package', 'differ: ' + diff.join(', '));
} else {
  ok(true, 'icon package not present, copy check skipped');
}
// The symbol PNGs are full-bleed squares: brand.css rounds them like the app icon.
ok(/\.brand-symbol\s*\{[^}]*border-radius\s*:\s*[0-9.]+%/.test(stripComments(text('brand/brand.css'), 'css')), 'brand.css rounds the corners of .brand-symbol');
{
  const html = text('index.html');
  ok(/<link rel="icon" href="\/brand\/symbol-64\.png" type="image\/png">/.test(html), 'favicon is /brand/symbol-64.png');
  ok(/<link rel="stylesheet" href="\/style\.css">[\s\S]*<link rel="stylesheet" href="\/brand\/brand\.css">/.test(html), 'brand/brand.css is loaded after style.css');
  ok(/<a class="brand" href="#receive"><img class="brand-symbol"(?: id="[a-z-]+")? src="\/brand\/symbol-32\.png" srcset="\/brand\/symbol-64\.png 2x" alt="" width="32" height="32"><img class="brand-wordmark" src="\/brand\/wordmark\.svg" alt="EtherAudio" height="40"><\/a>/.test(html), 'header logo slot markup as in SPEC 12.1');
  // Every URL the page references is one the engine serves (SPEC 7.8).
  const served = new Set(['/', '/index.html', '/app.js', '/matrix.js', '/style.css'].concat(BRAND.map((b) => '/' + b)));
  const refs = [...html.matchAll(/\s(?:src|href)="(\/[^"#]*)"/g)].map((m) => m[1]);
  const srcset = [...html.matchAll(/srcset="([^"]*)"/g)].flatMap((m) => m[1].split(',').map((s) => s.trim().split(/\s+/)[0]));
  const unknown = refs.concat(srcset).filter((r) => !served.has(r));
  ok(unknown.length === 0, 'index.html references only files the engine serves', unknown.join(', '));
}

// 6. MPL-2.0 header on every source file we own.
{
  const files = CORE.concat(['brand/brand.css', 'brand/make-brand.py']).concat(fs.readdirSync(path.join(UI, 'test')).filter((f) => f.endsWith('.js')).map((f) => 'test/' + f)).concat(fs.readdirSync(path.join(UI, 'test/fixtures')).filter((f) => f.endsWith('.js')).map((f) => 'test/fixtures/' + f));
  const missing = files.filter((f) => !text(f).split('\n').slice(0, 6).join('\n').includes(MPL));
  ok(missing.length === 0, 'MPL-2.0 header in ' + files.length + ' UI and test files', 'missing: ' + missing.join(', '));
}

// 7. No em dash in the UI files, the CLI sources and the Swift sources.
{
  const files = CORE.map((f) => path.join(UI, f)).concat(BRAND.filter((f) => !f.endsWith('.png')).map((f) => path.join(UI, f)))
    .concat(walk(path.join(ROOT, 'crates/ea-cli'), ['.rs']))
    .concat(walk(path.join(ROOT, 'macos/app'), ['.swift']));
  const bad = files.filter((f) => fs.readFileSync(f, 'utf8').includes('—')).map((f) => path.relative(ROOT, f));
  ok(bad.length === 0, 'no U+2014 in ' + files.length + ' UI, CLI and Swift files', bad.join(', '));
}

// 8. No web fonts, frameworks or CDNs (dependency-free).
{
  const css = stripComments(text('style.css') + text('brand/brand.css'), 'css');
  ok(!/@font-face|@import/.test(css), 'no @font-face or @import in the CSS');
  const js = stripComments(text('app.js') + text('matrix.js'), 'js');
  ok(!/\bimport\s*\(|\brequire\s*\(/.test(js), 'no dynamic imports or require() in the page scripts');
}

if (failed) process.exit(1);
