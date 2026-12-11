// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Routing UI test against a mocked API (no engine needed): the per-stream
// `error` of /api/v1/status (socket could not be created, SPEC 7) and the
// top-level `interface_error` (loopback fallback, configured interface
// missing) must be visible, and must disappear again when the engine
// reports null. Also checks that error text is inserted as text, not HTML.
//
// Needs Node 18+ and Playwright with Chromium (require('playwright')).
// Usage: node crates/ea-engine/ui/test/ui-status-errors.js

'use strict';
const fs = require('fs');
const path = require('path');
const assert = require('assert');
const { chromium } = require('playwright');

const UI = path.resolve(__dirname, '..');
const BASE = 'http://ea-ui.test/';
const TYPES = { 'index.html': 'text/html', 'app.js': 'text/javascript', 'style.css': 'text/css' };

function status(broken) {
  const err = (m) => (broken ? m : null);
  return {
    version: '0.0.1', hostname: 'foh-mac', interface: 'lo0', ip: '127.0.0.1',
    interface_error: err('network interface "en7" not found; using loopback lo0'),
    engine_state: 1, sample_rate: 48000, channels_play: 64, channels_rec: 64, uptime_s: 12,
    clock: { role: 'freerun' }, driver: { connected: false, io_running: false },
    tx: [
      { id: 'tx1', name: 'Mains', enabled: true, error: err('bind 0.0.0.0:5004: Address in use <b>x</b>'),
        warning: null, dest: '239.69.1.1', port: 5004, channels: 2, first_channel: 1,
        packets: 0, bytes: 0, underruns: 0, skipped: 0, send_errors: 0 },
      { id: 'tx2', name: 'Fine', enabled: true, error: null,
        warning: err('10.0.0.9 also sends "Desk" to 239.69.1.2:5004; receivers may get both streams: set another dest'),
        dest: '239.69.1.2',
        port: 5004, channels: 2, first_channel: 3, packets: 10, bytes: 0, underruns: 0, skipped: 0, send_errors: 0 },
    ],
    rx: [
      { id: 'rx1', name: 'Stage', enabled: true, error: err('join 239.1.2.3 on lo0: No such device'),
        first_channel: 1, channels: 2, source: '10.0.0.5 -> 239.1.2.3:5004', packets: 0, bytes: 0,
        lost: 0, late: 0, early: 0, malformed: 0, receiving: false },
    ],
  };
}

async function main() {
  let broken = true;
  const browser = await chromium.launch();
  try {
    const p = await browser.newPage();
    const errs = [];
    p.on('console', (m) => { if (m.type() === 'error') errs.push(m.text()); });
    p.on('pageerror', (e) => errs.push('pageerror ' + e.message));
    await p.route(BASE + '**', (route) => {
      const u = new URL(route.request().url());
      const api = u.pathname.replace(/^\/api\/v1\//, '');
      const json = (v) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(v) });
      if (api === 'status') return json(status(broken));
      if (api === 'config') return json({ device_name: 'EtherAudio' });
      if (api === 'discovered') return json([]);
      if (api === 'meters') return json({});
      const f = u.pathname === '/' ? 'index.html' : u.pathname.slice(1);
      if (!TYPES[f]) return route.fulfill({ status: 404, body: '' });
      return route.fulfill({ status: 200, contentType: TYPES[f], body: fs.readFileSync(path.join(UI, f)) });
    });
    const step = (s) => console.log('ok -', s);

    await p.goto(BASE);
    await p.waitForSelector('#tbl-rx tbody tr');
    await p.waitForSelector('#if-warn', { state: 'visible' });
    assert.match(await p.textContent('#if-warn-msg'), /not found; using loopback lo0/);
    step('interface_error shown as a banner');

    const txErr = p.locator('#tbl-tx tbody tr').nth(0).locator('.warn-t.sub2');
    assert(await txErr.isVisible());
    assert.strictEqual(await txErr.textContent(), 'bind 0.0.0.0:5004: Address in use <b>x</b>');
    assert.strictEqual(await txErr.locator('b').count(), 0, 'error text must not be parsed as HTML');
    step('tx error shown on its row, as text');

    const txWarn = p.locator('#tbl-tx tbody tr').nth(1).locator('.warn-t.sub2');
    assert(await txWarn.isVisible());
    assert.match(await txWarn.textContent(), /^10\.0\.0\.9 also sends "Desk" to 239\.69\.1\.2:5004/);
    step('tx dest warning shown on its row');

    const rxRow = p.locator('#tbl-rx tbody tr').nth(0);
    assert.strictEqual(await rxRow.locator('.warn-t.sub2').textContent(), 'join 239.1.2.3 on lo0: No such device');
    assert.strictEqual(await rxRow.locator('.sig').textContent(), 'Error');
    step('rx error shown, signal reads Error');

    broken = false;
    await p.waitForSelector('#if-warn', { state: 'hidden' });
    await p.waitForFunction(() => document.querySelector('#tbl-rx .sig').textContent === 'No packets');
    assert(!(await txErr.isVisible()));
    assert(!(await txWarn.isVisible()));
    assert(!(await rxRow.locator('.warn-t.sub2').isVisible()));
    step('errors cleared when the engine reports null');

    // R1-UI-1 regression: the logo's waveform stroke must resolve to a
    // colour (an undefined custom property computes to none), in both
    // colour schemes, and must differ from the logo's accent fill.
    for (const scheme of ['light', 'dark']) {
      await p.emulateMedia({ colorScheme: scheme });
      const logo = await p.evaluate(() => {
        const svg = document.querySelector('svg.logo');
        return {
          stroke: getComputedStyle(svg.querySelector('path')).stroke,
          fill: getComputedStyle(svg.querySelector('rect')).fill,
        };
      });
      assert.match(logo.stroke, /^rgb\(/, `logo stroke (${scheme}) is ${logo.stroke}`);
      assert.notStrictEqual(logo.stroke, logo.fill, `logo stroke equals its fill (${scheme})`);
    }
    step('logo waveform visible in light and dark');

    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    await browser.close();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
