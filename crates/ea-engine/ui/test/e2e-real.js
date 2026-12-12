// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// End-to-end test of the routing page against two real etheraudiod
// processes on the loopback interface (SPEC 13.8): engine A ("stage-mac")
// and engine B ("foh-mac"), each with its own temporary config, API port
// and shared memory name, PTP off. Through the browser:
//   1. on A, send outputs 1-32 as "Stage Mix" (4 network streams);
//   2. on B, see it discovered as one 32-channel source under stage-mac;
//   3. route it 1:1 to inputs 1-32 in one action (Shift+click) and see
//      "Receiving"; route a single channel; fan out one channel by dragging;
//      clear with the Clear dialog;
//   4. set the receive buffer to 1 ms and see "Out of time" with the buffer
//      message, then back to 5 ms and "Receiving";
//   5. stop A and see the routes "Waiting for source";
//   6. change B to 16 outputs x 40 inputs in Settings; B exits to restart
//      (run by hand, as SPEC 3.3 says), the test starts it again and the
//      page reports the new size.
// Review regressions (UI-1 .. UI-9): three Undo steps in a row after a
// rename; a collapsed device under "Only sources in use" routes only what it
// previews; a source added by SDP that receives is not "Waiting for source";
// the 640 x 372 window shows six or more rows; the grid is three Tab presses
// from the toolbar; a channel change made outside the page (straight through
// the API, as the menu bar app does) raises no red "not reachable" alert.
// Along the way: axe-core WCAG 2.1 AA audits of the real pages in light and
// dark at 1440 x 900 and 1000 x 760 (NO_AXE=1 skips them; see harness.js for
// where axe-core is found).
// Fails on any browser console error, except connection-refused messages
// while B is down for the restart in step 6 (Chromium logs every failed
// fetch; the page shows the restart banner then).
//
// Usage: node crates/ea-engine/ui/test/e2e-real.js [path/to/etheraudiod]
//        (default target/debug/etheraudiod; build it with cargo build first)
//        SHOTS=dir also saves screenshots there.

'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const assert = require('assert');
const { chromium } = require('playwright');
const H = require('./harness');

const ROOT = path.resolve(__dirname, '../../../..');
const BIN = path.resolve(process.argv[2] || path.join(ROOT, 'target/debug/etheraudiod'));
const PORT_A = 47800 + 200 + (process.pid % 40) * 2;
const PORT_B = PORT_A + 1;
const SHOTS = process.env.SHOTS || '';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const step = (() => { let n = 0; return (s) => console.log('ok ' + ++n + ' - e2e: ' + s); })();

function config(name, node) {
  return {
    version: 2, node_id: node, device_name: name, channels: { outputs: 64, inputs: 64 }, interface: 'lo',
    rx_latency_ms: 5.0, playout_latency_ms: 5.0, ptp: { mode: 'auto', domain: 0, priority1: 250, priority2: 250 },
    api: { bind: '127.0.0.1:47800' }, routing_locked: false, next_send_seq: 1,
    channel_names: { outputs: name === 'stage-mac' ? { 1: 'Kick', 2: 'Snare', 3: 'Hat' } : {}, inputs: {} },
    sends: [], retired_streams: [], sources: [], host_labels: {}, routes: [], presets: [],
  };
}

class Engine {
  constructor(label, port, dir, cfg) {
    this.label = label; this.port = port; this.dir = dir;
    this.base = `http://127.0.0.1:${port}/`;
    fs.mkdirSync(dir, { recursive: true });
    this.cfgPath = path.join(dir, 'config.json');
    fs.writeFileSync(this.cfgPath, JSON.stringify(cfg, null, 2));
    this.proc = null;
  }
  start() {
    const log = fs.openSync(path.join(this.dir, 'engine.log'), 'a');
    this.proc = spawn(BIN, ['--config', this.cfgPath, '--interface', 'lo', '--api-bind', `127.0.0.1:${this.port}`,
      '--no-ptp', '--shm-name', `/ea-ui-e2e-${this.label}-${process.pid}`], { stdio: ['ignore', log, log] });
    this.exited = new Promise((r) => this.proc.on('exit', (code) => r(code)));
    return this.ready();
  }
  async ready() {
    for (let i = 0; i < 150; i++) {
      if (this.proc.exitCode !== null) throw new Error(this.label + ' exited with ' + this.proc.exitCode + '; see ' + this.dir);
      try { if ((await fetch(this.base + 'api/v1/status')).ok) return; } catch (_) { /* not up yet */ }
      await sleep(100);
    }
    throw new Error(this.label + ' API did not come up');
  }
  async get(p) { return (await fetch(this.base + 'api/v1/' + p)).json(); }
  stop() { if (this.proc && this.proc.exitCode === null) this.proc.kill('SIGTERM'); return this.exited; }
}

async function main() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ea-ui-e2e-'));
  const A = new Engine('a', PORT_A, path.join(dir, 'a'), config('stage-mac', 'a1a1a1a1a1a1a1a1'));
  const B = new Engine('b', PORT_B, path.join(dir, 'b'), config('foh-mac', 'b2b2b2b2b2b2b2b2'));
  let browser;
  let restarting = false;
  try {
    await A.start();
    await B.start();
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
    const errs = [];
    const watch = (p, who) => {
      p.on('console', (m) => {
        if (m.type() !== 'error') return;
        if (restarting && who === 'B' && /ERR_CONNECTION_REFUSED|Failed to fetch/.test(m.text())) return;
        errs.push(who + ': ' + m.text());
      });
      p.on('pageerror', (e) => errs.push(who + ': pageerror ' + e.message));
      p.on('dialog', (d) => { errs.push(who + ': native dialog'); d.dismiss(); });
    };
    const pa = await ctx.newPage(); watch(pa, 'A');
    const pb = await ctx.newPage(); watch(pb, 'B');
    const shot = async (p, name) => { if (SHOTS) await p.screenshot({ path: path.join(SHOTS, name + '.png') }); };
    const live = (p, re) => p.waitForFunction((src) => new RegExp(src).test(document.getElementById('live').textContent), re.source, { timeout: 10000 });

    // 1. Send outputs 1-32 from A as "Stage Mix".
    await pa.goto(A.base + '#send');
    await pa.waitForSelector('#send-empty', { state: 'visible' });
    await pa.click('#send-new');
    await pa.waitForSelector('#dlg-send[open]');
    await pa.fill('#dsn-name', 'Stage Mix');
    await pa.fill('#dsn-list', '1-32');
    assert.strictEqual(await pa.locator('#dsn-grid .og[aria-pressed="true"]').count(), 32);
    assert.match(await pa.textContent('#dsn-preview'), /^Sent as 4 network streams: Stage Mix 1-8, Stage Mix 9-16, Stage Mix 17-24, Stage Mix 25-32 \(about 38\.6 Mbit\/s\)\.$/);
    await shot(pa, 'e2e-new-send');
    await pa.click('#dsn-ok');
    await pa.waitForSelector('#dlg-send', { state: 'hidden' });
    await pa.waitForFunction(() => /4 network streams/.test(document.getElementById('send-list').textContent));
    const sends = await A.get('sends');
    assert.strictEqual(sends.sends.length, 1);
    const s = sends.sends[0];
    assert.strictEqual(s.name, 'Stage Mix');
    assert.deepStrictEqual(s.streams.map((x) => x.name), ['Stage Mix 1-8', 'Stage Mix 9-16', 'Stage Mix 17-24', 'Stage Mix 25-32']);
    assert(s.streams.every((x) => x.channels === 8));
    assert.match(await pa.textContent('#send-list'), /Outputs 1-32 · 32 channels · 4 network streams · about 38\.6 Mbit\/s/);
    await shot(pa, 'e2e-send-tab');
    step('A: "Stage Mix" from outputs 1-32 is sent as 4 streams of 8 (Stage Mix 1-8 ... 25-32)');

    // 2. B discovers it as one 32-channel source.
    await pb.goto(B.base + '#receive');
    await pb.waitForFunction(() => {
      const m = window.EA && window.EA.state.matrix;
      return m && m.sources.some((x) => x.display_name === 'Stage Mix' && x.channels === 32 && x.present);
    }, null, { timeout: 40000 });
    const m = await B.get('matrix');
    const src = m.sources.find((x) => x.display_name === 'Stage Mix');
    const host = m.hosts.find((h) => h.sources.includes(src.key));
    assert.strictEqual(host.label, 'stage-mac');
    assert.strictEqual(m.sources.filter((x) => x.host_key === host.key).length, 1, 'one source, not four');
    assert.strictEqual(src.channel_info[1].label, 'Snare', 'channel names travel with the send');
    await pb.waitForSelector(`#mx-head [data-src-menu="${src.key}"]`);
    assert.match(await pb.textContent('#mx-head'), /stage-mac/);
    assert.match(await pb.textContent('#mx-head'), /2 Snare/);
    step('B: discovered as one source "Stage Mix" (32 channels, channel names) under the device stage-mac');

    // 3. Route 1:1 to inputs 1-32 in one action.
    const cell = (i, c) => `#mx-body .c > button[data-i="${i}"][data-col="c|${src.key}|${c}"]`;
    await pb.click(cell(1, 1), { modifiers: ['Shift'] });
    await live(pb, /Stage Mix 1-32 now goes to inputs 1-32/);
    let routes = (await B.get('routes')).routes;
    assert.strictEqual(routes.length, 32);
    assert(routes.every((r) => r.source === src.key && r.channel === r.input));
    await pb.waitForFunction((sel) => document.querySelector(sel).getAttribute('data-st') === 'receiving', cell(3, 3), { timeout: 15000 });
    assert.match(await pb.getAttribute(cell(3, 3), 'aria-label'), /^Input 3, Stage Mix channel 3 Hat, routed, Receiving$/);
    await shot(pb, 'e2e-receiving');
    step('B: Shift+click routes Stage Mix 1-32 to inputs 1-32 in one action; cells show Receiving');

    // WCAG audit of the live pages, light (this context) and dark.
    if (!process.env.NO_AXE) {
      const audit = async (p, what) => {
        const v = await H.axeViolations(p);
        assert.deepStrictEqual(v, [], what + ': axe violations');
      };
      await audit(pb, 'B receive, light, 1440');
      await pb.setViewportSize({ width: 1000, height: 760 });
      await pb.waitForTimeout(300);
      await shot(pb, 'e2e-receiving-light-1000');
      await audit(pb, 'B receive, light, 1000');
      await pb.setViewportSize({ width: 1440, height: 900 });
      await pa.goto(A.base + '#send');
      await pa.waitForSelector('#send-list .scard');
      await audit(pa, 'A send, light');
      const dctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark', reducedMotion: 'reduce' });
      try {
        const pd = await dctx.newPage(); watch(pd, 'B dark');
        await pd.goto(B.base + '#receive');
        await pd.waitForFunction((sel) => { const b = document.querySelector(sel); return b && b.getAttribute('data-st') === 'receiving'; }, cell(3, 3), { timeout: 15000 });
        await pd.waitForTimeout(300);
        await shot(pd, 'e2e-receiving-dark-1440');
        await audit(pd, 'B receive, dark, 1440');
        await pd.setViewportSize({ width: 1000, height: 760 });
        await pd.waitForTimeout(300);
        await shot(pd, 'e2e-receiving-dark-1000');
        await audit(pd, 'B receive, dark, 1000');
        for (const t of ['send', 'presets', 'settings', 'status']) {
          await pd.click('#t-' + t);
          await pd.waitForTimeout(400);
          await shot(pd, 'e2e-dark-' + t);
          await audit(pd, 'B ' + t + ', dark');
        }
        await pd.close();
      } finally {
        await dctx.close();
      }
      step('axe-core: no WCAG 2.1 A/AA violations on the live Receive, Send, Presets, Settings and Status pages, light and dark, 1440 and 1000 px wide');
    }

    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 30 * 28; sc.dispatchEvent(new Event('scroll')); });
    await pb.waitForSelector(cell(40, 5));
    await pb.click(cell(40, 5));
    await live(pb, /Input 40 now receives Stage Mix channel 5/);
    const b1 = await pb.locator(cell(41, 5)).boundingBox();
    await pb.mouse.move(b1.x + 14, b1.y + 14);
    await pb.mouse.down();
    await pb.mouse.move(b1.x + 16, b1.y + 14 + 2 * 28, { steps: 6 });
    await pb.mouse.up();
    await live(pb, /Stage Mix 5 to inputs 41-43/);
    routes = (await B.get('routes')).routes;
    for (const i of [40, 41, 42, 43]) assert.deepStrictEqual([routes.find((r) => r.input === i).source, routes.find((r) => r.input === i).channel], [src.key, 5]);
    await pb.waitForFunction((sel) => document.querySelector(sel).getAttribute('data-st') === 'receiving', cell(42, 5), { timeout: 15000 });
    step('B: single-channel route (input 40) and fan-out by dragging (channel 5 to inputs 41-43), all Receiving');

    await pb.click('#mx-clear');
    await pb.fill('#dcl-from', '40');
    await pb.fill('#dcl-to', '43');
    assert.match(await pb.textContent('#dcl-preview'), /This removes 4 existing routes\./);
    await pb.click('#dcl-ok');
    await live(pb, /Removed 4 routes/);
    routes = (await B.get('routes')).routes;
    assert.strictEqual(routes.length, 32);
    assert(!routes.some((r) => r.input >= 40));
    step('B: Clear... inputs 40-43 removes exactly those routes');

    // ---- Review regressions on the real engines (UI-1 .. UI-9).
    // UI-2: three undo steps in a row, with a rename of this page in between.
    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 40 * 28; sc.dispatchEvent(new Event('scroll')); });
    for (const i of [50, 51, 52]) {
      await pb.waitForSelector(cell(i, i - 49));
      await pb.click(cell(i, i - 49));
      await live(pb, new RegExp('Input ' + i + ' now receives Stage Mix channel ' + (i - 49)));
    }
    await pb.dblclick('#mx-body .mr .iname >> nth=0');
    await pb.keyboard.type('Rename test');
    await pb.keyboard.press('Enter');
    await pb.waitForFunction(() => /Rename test/.test(document.getElementById('mx-body').textContent));
    for (const i of [52, 51, 50]) {
      await pb.click('#mx-undo');
      await live(pb, new RegExp('Undone: Input ' + i + ' now receives Stage Mix channel ' + (i - 49)));
    }
    routes = (await B.get('routes')).routes;
    assert(!routes.some((r) => r.input >= 50), 'all three undo steps applied');
    assert(!/changed somewhere else/.test(await pb.textContent('#toasts')));
    step('UI-2: three Undo steps in a row work on the real engine, after a rename on the page moved the revision');

    // UI-1: a second send on A; with "Only sources in use" the collapsed stage-mac holds Stage Mix only.
    const ap = await fetch(A.base + 'api/v1/sends', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: 'Click', outputs: [33, 34] }) });
    assert.strictEqual(ap.status, 201);
    await pb.waitForFunction((hk) => { const m = window.EA.state.matrix; return m && m.sources.some((x) => x.display_name === 'Click' && x.host_key === hk && x.present); }, host.key, { timeout: 40000 });
    await pb.check('#mx-only-used');
    await pb.click(`#mx-head [data-collapse="${host.key}"]`);
    await pb.waitForSelector(`#mx-head [data-collapse="${host.key}"][aria-expanded="false"]`);
    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 30 * 28; sc.scrollLeft = 0; sc.dispatchEvent(new Event('scroll')); });
    await pb.waitForSelector(`#mx-body .c > button[data-i="40"][data-col="h|${host.key}"]`);
    await pb.click(`#mx-body .c > button[data-i="40"][data-col="h|${host.key}"]`);
    await pb.waitForSelector('dialog.pop[open]');
    assert.strictEqual(await pb.textContent('dialog.pop[open] h2'), 'Route stage-mac sources in use');
    assert.deepStrictEqual(await pb.locator('dialog.pop[open] ul.plan li').allTextContents(), ['Stage Mix 1-25 of 32 to inputs 40-64']);
    await pb.click('dialog.pop[open] .btn.primary');
    await live(pb, /Stage Mix 1-25 now goes to inputs 40-64/);
    routes = (await B.get('routes')).routes;
    const clickKey = (await B.get('matrix')).sources.find((x) => x.display_name === 'Click').key;
    assert(!routes.some((r) => r.source === clickKey), 'the unlisted source Click is not routed');
    assert.strictEqual(routes.filter((r) => r.input >= 40).length, 25);
    await pb.click('#mx-undo');
    await live(pb, /Undone: route stage-mac/);
    assert.strictEqual((await B.get('routes')).routes.length, 32);
    await pb.click(`#mx-head [data-collapse="${host.key}"]`);
    await pb.uncheck('#mx-only-used');
    await pb.waitForSelector(`#mx-head [data-collapse="${host.key}"][aria-expanded="true"]`);
    step('UI-1: collapsed stage-mac under "Only sources in use" previews and routes Stage Mix only (Click untouched); Undo restores');

    // UI-4: a plain AES67 SDP (Stage Mix 17-24 without the EtherAudio lines) added by SDP, routed and receiving.
    const sdp = (await A.get('sends')).sends.find((x) => x.name === 'Stage Mix').streams[2].sdp
      .split(/\r?\n/).filter((l) => l && !/^a=x-etheraudio/.test(l))
      // A device of its own (its own SDP origin), as a Dante box that does not announce would be.
      .map((l) => (l.startsWith('o=') ? 'o=- 4242 1 IN IP4 127.0.0.1' : l.startsWith('s=') ? 's=Desk Out' : l)).join('\r\n') + '\r\n';
    await pb.click('#t-settings');
    await pb.click('#tab-settings [data-add-sdp]');
    await pb.waitForSelector('#dlg-sdp[open]');
    await pb.fill('#ds-text', sdp);
    await pb.fill('#ds-label', 'Desk');
    await pb.click('#ds-form button[type="submit"]');
    await pb.waitForFunction(() => !document.getElementById('dlg-sdp').open || !document.getElementById('ds-err').hidden);
    assert.strictEqual(await pb.evaluate(() => document.getElementById('dlg-sdp').open), false, 'SDP not added: ' + await pb.textContent('#ds-err') + '\n' + sdp);
    await pb.click('#t-receive');
    await pb.waitForFunction(() => window.EA.state.matrix.sources.some((x) => x.display_name === 'Desk'));
    const desk = (await B.get('matrix')).sources.find((x) => x.display_name === 'Desk');
    assert.strictEqual(desk.present, false, 'never announced');
    await pb.click('#mx-map');
    await pb.waitForSelector('#dlg-map[open]');
    await pb.check(`#dm-sources [data-src="${desk.key}"]`);
    await pb.fill('#dm-input', '41');
    await pb.click('#dm-ok');
    await live(pb, /Desk 1-8 now goes to inputs 41-48/);
    const dcell = `#mx-body .c > button[data-i="41"][data-col="c|${desk.key}|1"]`;
    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 30 * 28; sc.scrollLeft = sc.scrollWidth; sc.dispatchEvent(new Event('scroll')); });
    await pb.waitForFunction((sel) => { const b = document.querySelector(sel); return b && b.getAttribute('data-st') === 'receiving'; }, dcell, { timeout: 20000 });
    await pb.waitForFunction((k) => { const s = window.EA.state.matrix.sources.find((x) => x.key === k); return s && s.state === 'receiving'; }, desk.key);
    await pb.waitForTimeout(300);
    const dh = await pb.evaluate((k) => { const b = document.querySelector('#mx-head [data-src-menu="' + k + '"]'); const h = b.closest('[role="columnheader"]'); return h.title + ' | ' + h.textContent; }, desk.key);
    assert.match(dh, /Desk, 8 channels\. Added by SDP/);
    assert.doesNotMatch(dh, /Waiting/);
    await shot(pb, 'e2e-sdp-receiving');
    await pb.click('#t-settings');
    await pb.waitForFunction(() => /Desk/.test(document.getElementById('set-manual').textContent));
    assert.match(await pb.textContent('#set-manual'), /Desk \(127\.0\.0\.1\), receiving|Desk.*receiving/);
    assert.doesNotMatch(await pb.textContent('#set-manual'), /waiting/);
    await pb.click('#t-status');
    await pb.waitForFunction(() => /\(from a stored SDP\)/.test(document.querySelector('#st-rx tbody').textContent), null, { timeout: 10000 });
    assert.doesNotMatch(await pb.textContent('#st-rx tbody'), /stored, waiting/);
    await pb.click('#t-receive');
    await pb.click('#mx-clear');
    await pb.check('#dcl-form [value="source"]');
    await pb.selectOption('#dcl-source', desk.key);
    await pb.click('#dcl-ok');
    await live(pb, /Removed 8 routes/);
    step('UI-4: a source added by SDP that receives shows no "Waiting for source" (matrix header, Settings, Status)');

    // UI-3: the smallest routing window (640 x 400 frame, 372 px of web view).
    await pb.setViewportSize({ width: 640, height: 372 });
    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.scrollLeft = 0; sc.dispatchEvent(new Event('scroll')); });
    await pb.waitForTimeout(400);
    const small = await pb.evaluate(() => {
      const main = document.querySelector('main'), sc = document.getElementById('mx-scroll');
      const hb = document.getElementById('mx-head').getBoundingClientRect(), sb = sc.getBoundingClientRect();
      return { mainScroll: main.scrollHeight - main.clientHeight, rows: Math.floor((Math.min(sb.bottom, innerHeight) - hb.bottom) / 28) };
    });
    assert.strictEqual(small.mainScroll, 0);
    assert(small.rows >= 6, 'rows at 640 x 372: ' + small.rows);
    await shot(pb, 'e2e-640x372');
    if (!process.env.NO_AXE) assert.deepStrictEqual(await H.axeViolations(pb), [], '640 x 372: axe violations');
    await pb.setViewportSize({ width: 1440, height: 900 });
    step('UI-3: at 640 x 372 the real page shows ' + small.rows + ' grid rows with one scroll area');

    // UI-9: from the last toolbar control, the grid is at most 3 Tab presses away.
    await pb.waitForTimeout(300);
    await pb.focus('#mx-show-local');
    let tabs = 0;
    for (; tabs < 60; tabs++) { await pb.keyboard.press('Tab'); if (await pb.evaluate(() => !!document.activeElement.closest('#mx-body'))) break; }
    assert(tabs + 1 <= 3, 'Tab presses to the grid: ' + (tabs + 1));
    step('UI-9: the grid is ' + (tabs + 1) + ' Tab presses from the toolbar (header is one Tab stop)');

    // 4. Receive buffer 1 ms: out of time with the buffer message; back to 5 ms.
    await pb.click('#t-settings');
    await pb.waitForSelector('#set-lat-in');
    await pb.fill('#set-lat-in', '1');
    await pb.waitForSelector('#set-lat-warn', { state: 'visible' });
    await pb.click('#set-lat button[type="submit"]');
    await live(pb, /Receive buffer set to 1 ms\. Below 3 ms/);
    assert.strictEqual((await B.get('device')).rx_latency_ms, 1);
    await pb.click('#t-receive');
    await pb.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.dispatchEvent(new Event('scroll')); });
    await pb.waitForFunction((sel) => { const b = document.querySelector(sel); return b && b.getAttribute('data-st') === 'out_of_time'; }, cell(3, 3), { timeout: 20000 });
    assert.match(await pb.getAttribute(cell(3, 3), 'title'), /^Out of time: Receive buffer too small for this source \(needs at least 3 ms\)\./);
    await shot(pb, 'e2e-out-of-time');
    await pb.click('#t-settings');
    await pb.click('#set-lat-presets [data-v="5"]');
    await pb.click('#set-lat button[type="submit"]');
    await live(pb, /Receive buffer set to 5 ms\./);
    await pb.click('#t-receive');
    await pb.waitForFunction((sel) => { const b = document.querySelector(sel); return b && b.getAttribute('data-st') === 'receiving'; }, cell(3, 3), { timeout: 20000 });
    step('B: receive buffer 1 ms shows "Out of time" with the buffer message; 5 ms receives again');

    // 5. Stop A: routes wait for the source. (A's own page is closed first:
    // its polls would only log connection errors.)
    await pa.close();
    await A.stop();
    await pb.waitForFunction((sel) => { const b = document.querySelector(sel); return b && b.getAttribute('data-st') === 'waiting'; }, cell(3, 3), { timeout: 30000 });
    assert.match(await pb.getAttribute(cell(3, 3), 'title'), /^Waiting for source: Stage Mix on stage-mac/);
    await pb.waitForFunction(() => /Waiting for source/.test(document.getElementById('mx-head').textContent));
    assert.strictEqual((await B.get('routes')).routes.length, 32, 'routes are kept while the source is away');
    await shot(pb, 'e2e-waiting');
    if (!process.env.NO_AXE) assert.deepStrictEqual(await H.axeViolations(pb), [], 'waiting state: axe violations');
    step('A stopped: B keeps the 32 routes and shows them "Waiting for source"');

    // 6. Channel counts: 16 outputs x 40 inputs.
    await pb.click('#t-settings');
    await pb.fill('#set-ch-out', '16');
    await pb.fill('#set-ch-in', '40');
    restarting = true;
    await pb.click('#set-ch button[type="submit"]');
    await pb.waitForSelector('#dlg-confirm[open]');
    assert.match(await pb.textContent('#dc-body'), /Change EtherAudio to 16 outputs and 40 inputs\?/);
    await pb.click('#dc-ok');
    await pb.waitForSelector('#b-restart', { state: 'visible' });
    const code = await B.exited;
    assert.strictEqual(code, 1, 'run by hand, the engine exits with status 1 to restart');
    assert.match(fs.readFileSync(path.join(B.dir, 'engine.log'), 'utf8'), /channel counts changed; exiting so the engine restarts with 16 outputs and 40 inputs/);
    await B.start();
    await pb.waitForSelector('#b-done', { state: 'visible', timeout: 20000 });
    assert.strictEqual(await pb.textContent('#b-done-msg'), 'The audio device now has 16 outputs and 40 inputs.');
    restarting = false;
    const st = await B.get('status');
    assert.deepStrictEqual([st.channels_play, st.channels_rec], [16, 40]);
    assert.match(await pb.textContent('#pill-dev'), /Audio device: 16 out \/ 40 in/, 'the header pill agrees with the done banner');
    await pb.click('#t-receive');
    await pb.waitForFunction(() => document.getElementById('mx-grid').getAttribute('aria-rowcount') === String(3 + 40));
    await shot(pb, 'e2e-after-restart');
    step('B: 16 x 40 applied: engine restarted, page says "The audio device now has 16 outputs and 40 inputs."');

    // UI-7: a channel change made elsewhere (as the menu bar app or the CLI
    // would, straight through the API): no red "not reachable" alert while
    // B restarts, and the page ends up on the new size.
    await pb.click('#b-done-x');
    restarting = true;
    let sawAlert = false;
    const watchAlert = setInterval(() => { pb.isVisible('#b-offline').then((v) => { if (v) sawAlert = true; }, () => {}); }, 150);
    const put = await fetch(B.base + 'api/v1/device/channels', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ outputs: 16, inputs: 48 }) });
    assert.strictEqual(put.status, 200);
    assert.strictEqual(await B.exited, 1);
    await sleep(2500); // about what launchd's ThrottleInterval adds
    await B.start();
    await pb.waitForFunction(() => /Audio device: .*16 out \/ 48 in/.test(document.getElementById('pill-dev').textContent), null, { timeout: 20000 });
    await sleep(1500);
    clearInterval(watchAlert);
    restarting = false;
    assert.strictEqual(sawAlert, false, 'the red offline alert stayed hidden during the restart');
    assert.strictEqual(await pb.isVisible('#b-offline'), false);
    const doneShown = await pb.isVisible('#b-done');
    if (doneShown) assert.strictEqual(await pb.textContent('#b-done-msg'), 'The audio device now has 16 outputs and 48 inputs.');
    step('UI-7: a channel change from outside the page: no red alert during the restart' + (doneShown ? ', then "now has 16 outputs and 48 inputs"' : ' (the 500 ms restart window fell between polls; "Reconnecting" was shown)'));

    await sleep(1500);
    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    if (browser) await browser.close();
    await Promise.all([A.stop(), B.stop()].map((p) => Promise.race([p, sleep(3000)])));
    if (!process.env.KEEP) fs.rmSync(dir, { recursive: true, force: true });
    else console.log('kept', dir);
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
