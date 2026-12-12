// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Shared Playwright set-up for the mocked-API UI tests: serves the UI files
// from disk with the engine's content types and CSP (SPEC 7.8) and answers
// /api/v1/* from a MockEngine. Needs Node 18+ and Playwright with Chromium.

'use strict';

const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright');
const { MockEngine } = require('./mock-api');

const UI = path.resolve(__dirname, '..');
const BASE = 'http://ea-ui.test/';
const CSP = "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'";
const FILES = {
  '/': ['index.html', 'text/html; charset=utf-8'],
  '/index.html': ['index.html', 'text/html; charset=utf-8'],
  '/app.js': ['app.js', 'text/javascript; charset=utf-8'],
  '/matrix.js': ['matrix.js', 'text/javascript; charset=utf-8'],
  '/style.css': ['style.css', 'text/css; charset=utf-8'],
  '/brand/brand.css': ['brand/brand.css', 'text/css; charset=utf-8'],
  '/brand/wordmark.svg': ['brand/wordmark.svg', 'image/svg+xml; charset=utf-8'],
  '/brand/symbol-32.png': ['brand/symbol-32.png', 'image/png'],
  '/brand/symbol-64.png': ['brand/symbol-64.png', 'image/png'],
  '/brand/symbol-128.png': ['brand/symbol-128.png', 'image/png'],
};

const STATUS_TEXT = { 400: 'Bad Request', 404: 'Not Found', 409: 'Conflict', 423: 'Locked' };

let browser = null;
async function getBrowser() {
  if (!browser) browser = await chromium.launch();
  return browser;
}
async function closeBrowser() { if (browser) await browser.close(); browser = null; }

/** Opens the UI against a fresh MockEngine built from fixture `fx`. */
async function open(fx, opts) {
  opts = opts || {};
  const engine = new MockEngine(fx);
  const ctx = await (await getBrowser()).newContext({ viewport: opts.viewport || { width: 1440, height: 900 }, colorScheme: opts.colorScheme || 'light', reducedMotion: 'reduce' });
  const page = await ctx.newPage();
  const errs = [];
  // Chromium logs every HTTP error response of fetch() as a console error.
  // A test that provokes an expected status (409, 423, 400) lists it in
  // opts.allowStatus; anything else on the console fails the test.
  const allowed = (t) => (opts.allowStatus || []).some((st) => t === 'Failed to load resource: the server responded with a status of ' + st + ' (' + STATUS_TEXT[st] + ')');
  page.on('console', (m) => { if (m.type() === 'error' && !allowed(m.text())) errs.push(m.text()); });
  page.on('pageerror', (e) => errs.push('pageerror ' + e.message));
  page.on('dialog', (d) => { errs.push('native dialog ' + d.message()); d.dismiss(); });
  await page.route(BASE + '**', async (route) => {
    const req = route.request();
    const u = new URL(req.url());
    if (u.pathname.startsWith('/api/v1/')) {
      if (engine.offline) return route.abort('connectionrefused');
      let body = null;
      const raw = req.postData();
      if (raw) { try { body = JSON.parse(raw); } catch (_) { return route.fulfill({ status: 400, contentType: 'application/json', body: '{"error":"bad json"}' }); } }
      if (raw && !/application\/json/.test(req.headers()['content-type'] || '')) return route.fulfill({ status: 415, contentType: 'application/json', body: '{"error":"Content-Type must be application/json"}' });
      const [status, out] = engine.handle(req.method(), u.pathname.slice(8), body);
      return route.fulfill({ status, contentType: 'application/json', headers: { 'Cache-Control': 'no-store' }, body: out == null ? '' : JSON.stringify(out) });
    }
    const f = FILES[u.pathname];
    if (!f) return route.fulfill({ status: 404, body: '' });
    return route.fulfill({ status: 200, contentType: f[1], headers: { 'Content-Security-Policy': CSP }, body: fs.readFileSync(path.join(UI, f[0])) });
  });
  if (opts.init) await page.addInitScript(opts.init);
  await page.goto(BASE + (opts.hash || ''));
  return { page, ctx, engine, errs };
}

function stepper(name) {
  let n = 0;
  return (s) => { n++; console.log('ok ' + n + ' - ' + name + ': ' + s); };
}

/** Requests of `engine` since index `from` matching method and path. */
function reqs(engine, method, pathRe, from) {
  return engine.log.slice(from || 0).filter((r) => r.method === method && pathRe.test(r.path));
}

async function waitFor(fn, ms, what) {
  const end = Date.now() + (ms || 5000);
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() > end) throw new Error('timed out waiting for ' + (what || 'condition'));
    await new Promise((r) => setTimeout(r, 50));
  }
}

// axe-core (test-only, never part of the UI): $AXE_CORE (axe.min.js or the
// package folder), else require.resolve('axe-core').
let axeSrc = null;
function axeSource() {
  if (axeSrc) return axeSrc;
  const tries = [];
  if (process.env.AXE_CORE) {
    const p = process.env.AXE_CORE;
    tries.push(p.endsWith('.js') ? p : path.join(p, 'axe.min.js'));
  }
  try { tries.push(require.resolve('axe-core/axe.min.js')); } catch (_) { /* not installed */ }
  for (const t of tries) if (fs.existsSync(t)) return (axeSrc = fs.readFileSync(t, 'utf8'));
  throw new Error('axe-core not found. Set AXE_CORE to axe.min.js (or its package folder) or install axe-core (npm install --no-save axe-core).');
}

/** WCAG 2.1 A/AA violations on the page, as readable lines. The UI's CSP
 *  forbids inline scripts, so axe is injected with page.evaluate (DevTools
 *  protocol) rather than a <script> tag. */
async function axeViolations(page) {
  await page.evaluate(axeSource());
  return page.evaluate(async () => {
    const r = await window.axe.run(document, { runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] }, resultTypes: ['violations'] });
    return r.violations.map((v) => v.id + ' (' + v.impact + ', ' + v.nodes.length + '): ' + v.help + ' :: ' +
      v.nodes.slice(0, 4).map((n) => n.target.join(' ') + ' ' + ((n.any[0] && n.any[0].message) || (n.all[0] && n.all[0].message) || '')).join(' | '));
  });
}

module.exports = { axeSource, axeViolations, open, closeBrowser, getBrowser, stepper, reqs, waitFor, BASE, UI, FILES, CSP };
