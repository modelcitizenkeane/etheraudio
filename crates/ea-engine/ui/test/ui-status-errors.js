// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Header, banners and error text against the mocked API (SPEC 12.1,
// 12.6): status pills in plain words, the banners for interface warnings,
// Wi-Fi, node-id conflict and an unreachable engine; per-stream send errors
// and warnings shown as text (never parsed as HTML) on the Send and Status
// tabs, cleared again when the engine reports null; an idle Core Audio
// driver is not a warning; the wordmark is hidden below 720 px and the
// symbol then carries the name.
//
// Usage: node crates/ea-engine/ui/test/ui-status-errors.js

'use strict';
const assert = require('assert');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

const step = H.stepper('status');

async function main() {
  const { page, engine, errs } = await H.open(FX.standard(), { hash: '#send' });
  try {
    await page.waitForSelector('#send-list .scard');
    assert.strictEqual(await page.textContent('#pill-clock'), 'Clock: locked to network leader');
    assert.strictEqual(await page.getAttribute('#pill-clock', 'data-tone'), 'ok');
    assert.strictEqual(await page.textContent('#pill-dev'), 'Audio device: in use, 64 out / 64 in');
    assert.strictEqual(await page.textContent('#pill-net'), 'Network: en0 192.168.1.20');
    assert.strictEqual(await page.textContent('#h-dev'), 'foh-mac');
    for (const id of ['b-offline', 'b-iface', 'b-wifi', 'b-conflict', 'b-restart', 'b-sync']) assert.strictEqual(await page.isVisible('#' + id), false, id);
    step('pills in plain words; no banners when all is well');

    engine.statusExtra = {
      interface_error: 'network interface "en7" not found; using loopback lo0',
      interface_wireless: true,
      node_id_conflict: { other_ip: '192.168.1.77', other_name: 'old-mac' },
      clock: { mode: 'auto', role: 'freerun', locked: false, ptp_enabled: true },
      driver: { connected: false, io_running: false, in_sync: false },
    };
    await page.waitForSelector('#b-iface', { state: 'visible' });
    assert.match(await page.textContent('#b-iface-msg'), /not found; using loopback lo0/);
    assert.strictEqual(await page.isVisible('#b-wifi'), true);
    assert.match(await page.textContent('#b-wifi'), /over Wi-Fi\. Use a wired connection/);
    assert.match(await page.textContent('#b-conflict'), /old-mac, 192\.168\.1\.77/);
    assert.strictEqual(await page.textContent('#pill-clock'), 'Clock: no leader found, own clock');
    assert.strictEqual(await page.textContent('#pill-dev'), 'Audio device: 64 out / 64 in, not in use');
    assert.strictEqual(await page.getAttribute('#pill-dev', 'data-tone'), 'idle', 'an idle driver is not a warning');
    assert.strictEqual(await page.getAttribute('#pill-net', 'data-tone'), 'warn');
    step('interface warning, Wi-Fi and node-id conflict banners; clock and idle driver pills');

    // Send errors as text.
    const orig = engine.sendJson.bind(engine);
    engine.sendJson = (s) => { const j = orig(s); j.streams[0].error = 'bind 0.0.0.0:5004: Address in use <b>x</b>'; return j; };
    await page.waitForFunction(() => /Error: bind 0\.0\.0\.0:5004/.test(document.getElementById('send-list').textContent));
    const cell = page.locator('#send-list td.st-bad');
    assert.strictEqual(await cell.textContent(), 'Error: bind 0.0.0.0:5004: Address in use <b>x</b>');
    assert.strictEqual(await cell.locator('b').count(), 0, 'error text must not be parsed as HTML');
    await page.click('#t-status');
    await page.waitForFunction(() => /Address in use/.test(document.getElementById('st-tx').textContent));
    assert.strictEqual(await page.locator('#st-tx b').count(), 0);
    assert.match(await page.textContent('#st-tx thead'), /Start silence/);
    engine.sendJson = orig;
    await page.waitForFunction(() => !/Address in use/.test(document.getElementById('st-tx').textContent));
    await page.click('#t-send');
    await page.waitForFunction(() => !/Address in use/.test(document.getElementById('send-list').textContent));
    step('send stream error shown as text on the Send and Status tabs, cleared when null');

    engine.statusExtra = {};
    await page.waitForSelector('#b-iface', { state: 'hidden' });
    assert.strictEqual(await page.isVisible('#b-conflict'), false);
    engine.offline = true;
    await page.waitForSelector('#b-offline', { state: 'visible' });
    assert.match(await page.textContent('#b-offline'), /EtherAudio is not reachable\./);
    assert.match(await page.textContent('#pill-clock'), /Clock: unknown/);
    engine.offline = false;
    await page.waitForSelector('#b-offline', { state: 'hidden' });
    step('banners clear; "not reachable" banner while the engine is down');

    // Status tab counters.
    await page.click('#t-status');
    await page.waitForSelector('#st-rx tbody tr');
    assert.match(await page.textContent('#st-rx tbody'), /Band 1-8.*3-5.*Receiving/);
    assert.strictEqual(await page.locator('#map-play .cm').count(), 64);
    assert.strictEqual(await page.locator('#map-play .cm.on').count(), 8);
    step('Status tab: channel map sized to the counts, counter tables');

    // Small window: wordmark hidden, symbol named.
    await page.setViewportSize({ width: 680, height: 500 });
    await page.waitForFunction(() => document.getElementById('brand-symbol').alt === 'EtherAudio');
    assert.strictEqual(await page.isVisible('.brand-wordmark'), false);
    await page.setViewportSize({ width: 1200, height: 800 });
    await page.waitForFunction(() => document.getElementById('brand-symbol').alt === '');
    assert.strictEqual(await page.isVisible('.brand-wordmark'), true);
    const wm = await page.locator('.brand-wordmark').boundingBox();
    assert(wm.width >= 180 && Math.round(wm.height) === 40, 'wordmark 40 px tall and at least 180 px wide: ' + JSON.stringify(wm));
    step('below 720 px the wordmark is hidden and the symbol has alt "EtherAudio"; wordmark 40 px tall, >= 180 px wide');

    assert.deepStrictEqual(errs.filter((e) => !/ERR_CONNECTION_REFUSED|ERR_FAILED/.test(e)), [], 'browser console errors');
    step('no console errors (other than the deliberate offline period)');
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
