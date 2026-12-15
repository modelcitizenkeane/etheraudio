// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Header, banners and error text against the mocked API (SPEC 12.1,
// 12.6): status pills in plain words, the banners for interface warnings,
// Wi-Fi, node-id conflict, clock warnings, network check warnings and an
// unreachable engine; clock warnings in Settings; the Network protection
// settings (PUT network, also while routing is locked, 400 shown as text)
// and the Network check card on the Status tab (SPEC 7.9, 12.5, 12.6); a receive stream warning ("partly late") on the
// Status tab; per-stream send errors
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
    for (const id of ['b-offline', 'b-iface', 'b-wifi', 'b-conflict', 'b-restart', 'b-sync', 'b-clock', 'b-net']) assert.strictEqual(await page.isVisible('#' + id), false, id);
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

    // Clock warnings (SPEC 7.8 clock.warnings): amber pill, a banner with
    // the sentences as text, one "Warning" line each in Settings; PTP off
    // with its reason.
    const NO_DELAY = 'Following the network clock leader, but no delay measurement yet. The leader does not answer this Mac\'s delay requests, so the clock follows its rate but may run behind it by the network delay.';
    const base = engine.status().clock;
    engine.statusExtra = { clock: Object.assign({}, base, { delay_missing: true, mean_path_delay_ns: 0, warnings: [NO_DELAY] }) };
    await page.waitForSelector('#b-clock', { state: 'visible' });
    assert.strictEqual(await page.textContent('#b-clock'), NO_DELAY);
    assert.strictEqual(await page.textContent('#pill-clock'), 'Clock: locked to network leader');
    assert.strictEqual(await page.getAttribute('#pill-clock', 'data-tone'), 'warn');
    await page.click('#t-settings');
    await page.waitForFunction(() => /no delay measurement yet/.test(document.getElementById('set-clock').textContent));
    assert.match(await page.textContent('#set-clock'), /Leader address192\.168\.1\.31/);
    assert.match(await page.textContent('#set-clock'), /Warning.*no delay measurement yet/);
    const OFF = 'PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?). EtherAudio tries again every 5 seconds, and clock settings apply when it starts.';
    engine.statusExtra = { clock: Object.assign({}, base, { ptp_enabled: false, ptp_error: OFF.slice(12), role: 'freerun', locked: false, warnings: [OFF] }) };
    await page.waitForFunction((t) => document.getElementById('b-clock').textContent === t, OFF);
    assert.strictEqual(await page.textContent('#pill-clock'), 'Clock: PTP off, own clock');
    const TWO = 'Another clock leader is on the network. Set Clock role to Automatic.';
    engine.statusExtra = { clock: Object.assign({}, base, { mode: 'leader', role: 'leader', locked: true, master_ip: null, other_leader: base.foreign_masters[0], warnings: [TWO] }) };
    await page.waitForFunction((t) => document.getElementById('b-clock').textContent === t, TWO);
    assert.strictEqual(await page.getAttribute('#pill-clock', 'data-tone'), 'warn');
    engine.statusExtra = {};
    await page.waitForSelector('#b-clock', { state: 'hidden' });
    assert.strictEqual(await page.getAttribute('#pill-clock', 'data-tone'), 'ok');
    await page.click('#t-send');
    await page.waitForSelector('#send-list .scard');
    step('clock warnings: banner, amber pill and Settings lines; PTP off with its reason; two leaders; cleared');

    // Network check warnings (SPEC 7.8 status.network_check): a banner with
    // the sentences as text, the Network pill amber with them in its title.
    const SNOOP = 'Audio from "Band 1-8" stopped about 4 minutes after it started, and the source is still announced. This may be a switch dropping multicast. Turn on an IGMP querier on the switch <b>x</b>.';
    engine.statusExtra = { network_check: { state: 'checked', warnings: [SNOOP, 7], worst: 'bad', qos: 'aes67', querier: 'listening', refresh: 'listening', checked_s_ago: 0 } };
    await page.waitForSelector('#b-net', { state: 'visible' });
    assert.strictEqual(await page.textContent('#b-net'), SNOOP, 'strings only, as text');
    assert.strictEqual(await page.locator('#b-net b').count(), 0);
    assert.strictEqual(await page.getAttribute('#pill-net', 'data-tone'), 'warn');
    assert.strictEqual(await page.textContent('#pill-net'), 'Network: en0 192.168.1.20');
    assert.strictEqual(await page.getAttribute('#pill-net', 'title'), 'Network: en0 192.168.1.20. ' + SNOOP);
    engine.statusExtra = { network_check: { state: 'starting', warnings: [], worst: null } };
    await page.waitForSelector('#b-net', { state: 'hidden' });
    assert.strictEqual(await page.getAttribute('#pill-net', 'data-tone'), 'ok');
    engine.statusExtra = { network_check: undefined };
    await page.waitForFunction(() => document.getElementById('h-dev').textContent === 'foh-mac');
    assert.strictEqual(await page.isVisible('#b-net'), false, 'an older engine without network_check');
    engine.statusExtra = {};
    step('network check warnings: banner as text, amber Network pill with the warnings in its title; cleared');

    // Network protection settings: PUT network with the three values,
    // applied at once, also while routing is locked; a 400 shown as text.
    // The card shows the saved values, none of them the defaults.
    engine.net = { qos: 'dante_cs7', igmp_querier: 'off', igmp_refresh: false };
    await page.click('#t-settings');
    await page.waitForFunction(() => document.getElementById('set-qos').value === 'dante_cs7');
    assert.strictEqual(await page.inputValue('#set-igq'), 'off');
    assert.strictEqual(await page.isChecked('#set-igr'), false);
    assert.match(await page.textContent('#set-np'), /Leave this at AES67 unless your switch is set up for Dante\./);
    engine.locked = true;
    let from = engine.log.length;
    await page.selectOption('#set-qos', 'dante');
    await page.selectOption('#set-igq', 'on');
    await page.check('#set-igr');
    await page.click('#set-np button[type=submit]');
    await H.waitFor(() => H.reqs(engine, 'PUT', /^network$/, from).length, 3000, 'PUT network');
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^network$/, from)[0].body, { qos: 'dante', igmp_querier: 'on', igmp_refresh: true });
    assert.deepStrictEqual(engine.net, { qos: 'dante', igmp_querier: 'on', igmp_refresh: true });
    assert.strictEqual(H.reqs(engine, 'PUT', /^config$/, from).length, 0, 'not through PUT config');
    assert.strictEqual(await page.isVisible('#set-np .err'), false);
    engine.locked = false;
    engine.fail = { match: (m, p) => m === 'PUT' && p === 'network', status: 400, body: { error: 'qos must be aes67, dante or dante_cs7 (got "<i>x</i>")' } };
    await page.click('#set-np button[type=submit]');
    await page.waitForSelector('#set-np .err', { state: 'visible' });
    assert.strictEqual(await page.textContent('#set-np .err'), 'qos must be aes67, dante or dante_cs7 (got "<i>x</i>")');
    await page.click('#set-np button[type=submit]');
    await page.waitForSelector('#set-np .err', { state: 'hidden' });
    step('Network protection: PUT network with markings, querier and refresh, while locked too; 400 as text');

    // Network check card on the Status tab (GET network).
    await page.click('#t-status');
    await page.waitForFunction(() => /Adapter/.test(document.getElementById('st-net').textContent));
    const net = await page.textContent('#st-net');
    assert.match(net, /Adapteren7, USB Ethernet adapter, Realtek USB 10\/100\/1000 LAN USB 3 \(5 Gbit\/s\)/);
    assert.match(net, /Link1 Gbit\/s, full duplex, MTU 1500/);
    assert.match(net, /QuerierAnother IGMP querier is active: 192\.168\.1\.1 \(IGMPv2\)\./);
    assert.match(net, /RefreshNot needed: another IGMP querier is active/);
    assert.match(net, /MarkingsDante, audio DSCP 46, clock DSCP 46/);
    assert.match(net, /Firewallon, allows EtherAudio/);
    assert.match(await page.textContent('#st-find'), /^NoteUSB Ethernet adapter: Realtek.*If audio drops out, try a built-in.*OKPriority markings: Dante/);
    engine.netExtra = { firewall: { state: 'block_all', engine_allowed: null }, interface: Object.assign({}, engine.network().interface, { link_active: false }),
      findings: [{ id: 'rx_stopped_snooping', severity: 'bad', title: 'Audio stopped <b>x</b>.', fix: 'Turn on an IGMP querier.', surface: true }, { id: 'half_duplex', severity: 'warn', title: 'Half duplex.', fix: null, surface: true }] };
    await page.waitForFunction(() => /Problem/.test(document.getElementById('st-find').textContent), null, { timeout: 8000 });
    assert.strictEqual(await page.textContent('#st-find'), 'ProblemAudio stopped <b>x</b>. Turn on an IGMP querier.WarningHalf duplex.');
    assert.strictEqual(await page.locator('#st-find dt.st-bad').count(), 1);
    assert.strictEqual(await page.locator('#st-find dt.st-warn').count(), 1);
    assert.strictEqual(await page.locator('#st-find b').count(), 0);
    assert.match(await page.textContent('#st-net'), /Linkdown/);
    assert.match(await page.textContent('#st-net'), /Firewallblocks all incoming connections/);
    engine.netExtra = {};
    await page.click('#t-send');
    await page.waitForSelector('#send-list .scard');
    step('Network check card: adapter, link, querier, refresh, markings, firewall, findings worst first as text');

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
    const PARTLY = 'Some audio from this source arrives too late or too early to play (3% of packets). Raise the receive buffer, or check the network clock and the switch.';
    engine.statusExtra = { rx: engine.status().rx.map((r) => Object.assign({}, r, { warning: PARTLY })) };
    await page.waitForFunction(() => /Warning: Some audio from this source arrives too late/.test(document.getElementById('st-rx').textContent));
    assert.strictEqual(await page.locator('#st-rx td.st-warn').count(), 1);
    engine.statusExtra = {};
    await page.waitForFunction(() => /Receiving/.test(document.getElementById('st-rx').textContent));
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
