// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// End-to-end test of the routing UI against a real etheraudiod (not part of
// the embedded UI). Starts the engine on the loopback interface with a
// temporary config and --no-ptp, then adds, renames and deletes a TX stream
// and an RX stream (received from the engine's own SAP announcement) and
// fails on any browser console error. Also checks that an idle driver (no
// app doing IO, so driver.connected is false) is not shown as a warning.
//
// Needs Node 18+ and Playwright with Chromium (require('playwright')).
// Usage: node crates/ea-engine/ui/test/e2e-real.js [path/to/etheraudiod]
//        (default: target/debug/etheraudiod; build it with cargo build first)

'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const assert = require('assert');
const { chromium } = require('playwright');

const ROOT = path.resolve(__dirname, '../../../..');
const BIN = path.resolve(process.argv[2] || path.join(ROOT, 'target/debug/etheraudiod'));
const PORT = 47800 + 100 + (process.pid % 50);
const BASE = `http://127.0.0.1:${PORT}/`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitForApi(engine) {
  for (let i = 0; i < 100; i++) {
    if (engine.exitCode !== null) throw new Error('etheraudiod exited with ' + engine.exitCode);
    try {
      const r = await fetch(BASE + 'api/v1/status');
      if (r.ok) return;
    } catch (_) { /* not up yet */ }
    await sleep(100);
  }
  throw new Error('etheraudiod API did not come up on ' + BASE);
}

async function main() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ea-ui-e2e-'));
  const engine = spawn(BIN, ['--config', path.join(dir, 'config.json'), '--interface', 'lo',
    '--api-bind', `127.0.0.1:${PORT}`, '--no-ptp', '--shm-name', `/ea-ui-e2e-${process.pid}`],
  { stdio: ['ignore', fs.openSync(path.join(dir, 'engine.log'), 'w'), 'inherit'] });
  let browser;
  try {
    await waitForApi(engine);
    browser = await chromium.launch();
    const p = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
    const errs = [];
    p.on('console', (m) => { if (m.type() === 'error') errs.push(m.text()); });
    p.on('pageerror', (e) => errs.push('pageerror ' + e.message));
    const cfg = async () => (await p.request.get(BASE + 'api/v1/config')).json();
    const rows = (t) => p.locator(`#tbl-${t} tbody tr`);
    const waitRows = (t, n) => p.waitForFunction(([t, n]) =>
      document.querySelectorAll(`#tbl-${t} tbody tr`).length === n, [t, n]);
    const step = (s) => console.log('ok -', s);

    await p.goto(BASE);
    await p.waitForSelector('#tbl-tx tbody tr');

    // No app does IO here, so the API reports driver.connected = false:
    // that is the normal idle state, not a warning.
    const st = await (await p.request.get(BASE + 'api/v1/status')).json();
    assert.strictEqual(st.driver.connected, false);
    assert.strictEqual(await p.textContent('#driver-state'), 'Not in use');
    assert.strictEqual(await p.getAttribute('#p-driver', 'data-tone'), 'idle');
    step('idle driver is not a warning');

    const tx0 = await rows('tx').count();
    const rx0 = await rows('rx').count();

    await p.fill('#tx-name', 'E2E feed');
    await p.fill('#tx-first', '33');
    await p.selectOption('#tx-chans', '2');
    await p.click('#tx-add');
    await waitRows('tx', tx0 + 1);
    const txRow = rows('tx').nth(tx0);
    assert.strictEqual(await txRow.locator('input.name-in').inputValue(), 'E2E feed');
    assert((await cfg()).tx_streams.some((s) => s.name === 'E2E feed'));
    step('tx add');

    const txName = txRow.locator('input.name-in');
    await txName.click(); await txName.fill('E2E renamed'); await txName.press('Enter');
    await sleep(1500);
    assert.strictEqual(await txName.inputValue(), 'E2E renamed');
    assert((await cfg()).tx_streams.some((s) => s.name === 'E2E renamed'));
    step('tx rename');

    await p.waitForFunction(() => [...document.querySelectorAll('#tbl-disc tbody tr')]
      .some((r) => r.textContent.includes('E2E renamed')), null, { timeout: 45000 });
    await p.locator('#tbl-disc tbody tr', { hasText: 'E2E renamed' }).locator('button').click();
    await p.waitForSelector('#dlg-rx[open]');
    await p.fill('#dr-first', '41');
    await p.fill('#dr-name', 'E2E rx');
    await p.click('#dr-ok');
    await waitRows('rx', rx0 + 1);
    const rxRow = rows('rx').nth(rx0);
    assert((await cfg()).rx_streams.some((s) => s.name === 'E2E rx' && s.first_channel === 41));
    step('rx add');

    const rxName = rxRow.locator('input.name-in');
    await rxName.click(); await rxName.fill('E2E rx renamed'); await rxName.press('Enter');
    await sleep(1500);
    assert.strictEqual(await rxName.inputValue(), 'E2E rx renamed');
    assert((await cfg()).rx_streams.some((s) => s.name === 'E2E rx renamed'));
    step('rx rename');

    await rxRow.locator('.icon-btn').click();
    await p.waitForSelector('#dlg-confirm[open]');
    await p.click('#dc-ok');
    await waitRows('rx', rx0);
    assert(!(await cfg()).rx_streams.some((s) => s.name === 'E2E rx renamed'));
    step('rx delete');

    await txRow.locator('.icon-btn').click();
    await p.waitForSelector('#dlg-confirm[open]');
    await p.click('#dc-ok');
    await waitRows('tx', tx0);
    assert(!(await cfg()).tx_streams.some((s) => s.name === 'E2E renamed'));
    step('tx delete');

    await sleep(1500);
    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    if (browser) await browser.close();
    engine.kill('SIGTERM');
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
