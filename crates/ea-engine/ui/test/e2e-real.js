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
