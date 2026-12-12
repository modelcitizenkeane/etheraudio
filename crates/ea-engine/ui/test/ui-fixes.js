// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Regression tests for the 0.0.2 UI review findings, against the mocked API:
//   UI-1 a collapsed device with "Only sources in use" routes what it shows;
//   UI-2 Undo works for several steps and across unrelated changes;
//   UI-3 the 640 x 400 routing window shows at least six rows, one scroll area;
//   UI-4 a source added by SDP that is receiving is not "Waiting for source";
//   UI-5 a diagonal drag over filtered rows routes the rows shown;
//   UI-6 the channel-count conflict dialog names sends when opened directly;
//   UI-7 offline banner: no repeated sentence, "Reconnecting" first, and a
//        restart started elsewhere does not raise the red alert;
//   UI-9 the matrix header is one Tab stop; G and a skip button reach the grid.
//
// Usage: node crates/ea-engine/ui/test/ui-fixes.js

'use strict';
const assert = require('assert');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

const step = H.stepper('fixes');
const BAND = 'ea-' + FX.STAGE + '-send-1';
const VIDEO = 'aes67-0a1b2c3d4e5f6071';
const CL5_HOST = 'ip-192.168.1.40';
const CL5 = [1, 2, 3, 4].map((k) => 'aes67-c15c15c15c15c1' + k + '0');
const cellSel = (input, col) => `#mx-body .c > button[data-i="${input}"][data-col="${col}"]`;
const ch = (key, c) => 'c|' + key + '|' + c;
const lastBatch = (engine, from) => { const r = H.reqs(engine, 'POST', /^routes\/batch$/, from); return r[r.length - 1]; };
const live = (page, re) => page.waitForFunction((src) => new RegExp(src).test(document.getElementById('live').textContent), re.source);
const toastHas = (page, re) => page.waitForFunction((src) => new RegExp(src).test(document.getElementById('toasts').textContent), re.source);

async function reveal(page, input, col) {
  await page.evaluate(([input, col]) => {
    const M = window.EA.matrix._state, sc = document.getElementById('mx-scroll');
    const head = document.getElementById('mx-head').offsetHeight;
    const ri = M.rowIdx.get(input), ci = M.colIdx.get(col);
    if (ri == null || ci == null) throw new Error('not in layout: ' + input + ' ' + col);
    if (ri * 28 < sc.scrollTop || ri * 28 + 28 > sc.scrollTop + sc.clientHeight - head) sc.scrollTop = Math.max(0, ri * 28 - 28);
    if (ci * 28 < sc.scrollLeft || ci * 28 + 28 > sc.scrollLeft + sc.clientWidth - 272) sc.scrollLeft = Math.max(0, ci * 28 - 28);
    sc.dispatchEvent(new Event('scroll'));
  }, [input, col]);
  await page.waitForSelector(cellSel(input, col));
  return page.locator(cellSel(input, col));
}
async function center(page, input, col) {
  const b = await (await reveal(page, input, col)).boundingBox();
  return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
}

async function matrixTests() {
  const { page, engine, errs, ctx } = await H.open(FX.standard(), { allowStatus: [409] });
  try {
    await page.waitForSelector('#mx-body .mr');

    // ---- UI-1: "Only sources in use" + collapsed CL5 holding only CL5 : 2.
    engine.routes.set(10, { input: 10, source: CL5[1], channel: 1, state: 'receiving' });
    engine.routes.set(30, { input: 30, source: BAND, channel: 5, state: 'receiving' });
    engine.bump();
    await page.waitForFunction(() => window.EA.state.matrix.inputs[29].route !== null);
    await page.check('#mx-only-used');
    await page.waitForFunction((k) => window.EA.matrix._state.cols.some((c) => c.id === 'h|' + k && c.srcs.length === 1), CL5_HOST);
    let mark = engine.log.length;
    await (await reveal(page, 20, 'h|' + CL5_HOST)).click();
    await page.waitForSelector('dialog.pop[open]');
    assert.strictEqual(await page.textContent('dialog.pop[open] h2'), 'Route CL5 sources in use');
    assert.deepStrictEqual(await page.locator('dialog.pop[open] ul.plan li').allTextContents(), ['CL5 : 2 to inputs 20-27']);
    // Inputs 20 and 21 hold routes in the fixture; input 30 (outside the preview) is not counted.
    assert.match(await page.textContent('dialog.pop[open]'), /This replaces 2 existing routes\./);
    await page.click('dialog.pop[open] .btn.primary');
    await live(page, /CL5 : 2 1-8 now goes to inputs 20-27/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map_host', host: CL5_HOST, first_input: 20, sources: [CL5[1]] }]);
    assert.deepStrictEqual([engine.routes.get(30).source, engine.routes.get(30).channel], [BAND, 5], 'input 30 is not touched');
    assert(!engine.routes.has(28), 'nothing beyond the previewed inputs');
    await page.uncheck('#mx-only-used');
    step('UI-1: collapsed device under "Only sources in use": preview, replace count and map_host `sources` are the same list');

    // ---- UI-2: several undo steps, across an unrelated change (a rename).
    for (const i of [40, 41, 42]) {
      await (await reveal(page, i, ch(BAND, i - 39))).click();
      await live(page, new RegExp('Input ' + i + ' now receives Band channel ' + (i - 39)));
    }
    mark = engine.log.length;
    await page.dblclick('#mx-body .mr .iname >> nth=0');
    await page.keyboard.type('X');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => window.EA.state.matrix && window.EA.state.matrix.inputs.some((i) => /X/.test(i.name)));
    assert.strictEqual(H.reqs(engine, 'PUT', /^channel-names$/, mark).length, 1, 'the rename moved the revision');
    for (const i of [42, 41, 40]) {
      await page.click('#mx-undo');
      await live(page, new RegExp('Undone: Input ' + i + ' now receives Band channel ' + (i - 39)));
      assert(!engine.routes.has(i), 'input ' + i + ' cleared by undo');
    }
    assert(!/changed somewhere else/.test(await page.textContent('#toasts')));
    assert(H.reqs(engine, 'POST', /^routes\/batch$/, mark).every((r) => typeof r.body.if_revision === 'string'));
    step('UI-2: three undo steps in a row all work, after a rename moved the revision; no "changed somewhere else"');

    // UI-2: a 409 race (something changed between the check and the send) is retried, not dropped.
    await (await reveal(page, 43, ch(BAND, 4))).click();
    await live(page, /Input 43 now receives Band channel 4/);
    let raced = false;
    engine.fail = { match: (m, p) => { if (p === 'routes/batch' && !raced) { raced = true; engine.bump(); return true; } return false; }, status: 409, body: { error: 'changed', config_revision: 'x' } };
    mark = engine.log.length;
    await page.click('#mx-undo');
    await live(page, /Undone: Input 43/);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 2, 'retried once after the 409');
    assert(!engine.routes.has(43));
    step('UI-2: a 409 between the check and the send is checked again and retried');

    // ---- UI-4: a manual (SDP) source that does not announce but is receiving.
    const vd = engine.fx.sources.find((s) => s.key === VIDEO);
    vd.present = false; vd.clock = 'same';
    engine.routes.set(21, { input: 21, source: VIDEO, channel: 1, state: 'receiving' });
    engine.statusExtra = { rx: [{ id: 'v#1', source: VIDEO, part: 1, name: 'Video desk', enabled: true, error: null, warning: null, stale: true, channels: 2, inputs: [21], dest: '239.69.60.1', port: 5004, origin_ip: '192.168.1.60', state: 'receiving', packets: 900, bytes: 0, written: 900, lost: 0, late: 0, early: 0, malformed: 0, foreign: 0, relocks: 0, receiving: true }] };
    engine.bump();
    await page.waitForFunction((k) => { const s = window.EA.state.matrix.sources.find((x) => x.key === k); return s && !s.present && s.state === 'receiving'; }, VIDEO);
    await reveal(page, 21, ch(VIDEO, 1));
    const vh = page.locator(`#mx-head [data-src-menu="${VIDEO}"]`).locator('xpath=ancestor::div[@role="columnheader"]');
    await page.waitForFunction((k) => { const b = document.querySelector('#mx-head [data-src-menu="' + k + '"]'); return b && /Added by SDP/.test(b.closest('[role="columnheader"]').title); }, VIDEO);
    assert.doesNotMatch(await vh.getAttribute('title'), /Waiting/);
    assert.doesNotMatch(await vh.textContent(), /Waiting/);
    await page.click(`#mx-head [data-src-menu="${VIDEO}"]`);
    await page.waitForSelector('dialog.pop[open]');
    assert.match(await page.textContent('dialog.pop[open] .hint'), /^Video desk, 2 channels, added by SDP$/);
    await page.click('dialog.pop[open] >> text=Show details');
    await page.waitForSelector('#dlg-info[open]');
    assert.match(await page.textContent('#di-body'), /StateReceiving \(from the stored SDP/);
    await page.click('#dlg-info button');
    await page.click('#t-settings');
    await page.waitForFunction(() => /Video desk/.test(document.getElementById('set-manual').textContent));
    assert.match(await page.textContent('#set-manual'), /Video desk \(Video desk\), receiving/);
    assert.doesNotMatch(await page.textContent('#set-manual'), /waiting/);
    await page.click('#t-status');
    await page.waitForFunction(() => /Video desk/.test(document.querySelector('#st-rx tbody').textContent));
    assert.match(await page.textContent('#st-rx tbody'), /Video desk \(from a stored SDP\)/);
    assert.doesNotMatch(await page.textContent('#st-rx tbody'), /stored, waiting/);
    // ... and a manual source that is not receiving still says it is waiting.
    engine.routes.set(21, { input: 21, source: VIDEO, channel: 1, state: 'waiting' });
    engine.statusExtra.rx[0].state = 'connecting';
    engine.bump();
    await page.waitForFunction(() => /stored, waiting/.test(document.querySelector('#st-rx tbody').textContent));
    await page.click('#t-settings');
    await page.waitForFunction(() => /Video desk \(Video desk\), waiting for source/.test(document.getElementById('set-manual').textContent));
    await page.click('#t-receive');
    await page.waitForFunction((k) => { const b = document.querySelector('#mx-head [data-src-menu="' + k + '"]'); return b && /Waiting for source/.test(b.closest('[role="columnheader"]').title); }, VIDEO);
    engine.statusExtra = {};
    step('UI-4: an SDP source that is receiving shows no "Waiting for source" (header, menu, details, Settings, Status); one that is not still does');

    // ---- UI-5: diagonal drag with "Only routed inputs" on.
    engine.routes.clear();
    for (const [i, c] of [[1, 1], [2, 2], [20, 9], [21, 10], [22, 11]]) engine.routes.set(i, { input: i, source: BAND, channel: c, state: 'receiving' });
    engine.bump();
    await page.waitForFunction(() => window.EA.state.matrix.inputs[21].route !== null && window.EA.state.matrix.inputs[2].route === null);
    await page.check('#mx-only-routed');
    await page.waitForFunction(() => window.EA.matrix._state.rows.join() === '1,2,20,21,22');
    await page.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.scrollLeft = 0; });
    const p0 = await center(page, 2, ch(BAND, 2));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 14, p0.y + 14, { steps: 3 });
    await page.mouse.move(p0.x + 2 * 28, p0.y + 2 * 28, { steps: 6 });
    assert.strictEqual(await page.textContent('#mx-drag'), 'Band 2-4 to inputs 2, 20-21 (the rows shown)');
    assert.strictEqual(await page.locator('#mx-body .c.pv').count(), 3, 'every planned cell is previewed');
    await page.mouse.up();
    await page.waitForSelector('#dlg-confirm[open]');
    assert.match(await page.textContent('#dc-body'), /This replaces 2 existing routes\./);
    await page.click('#dc-ok');
    await live(page, /Band 2-4 to inputs 2, 20-21 \(the rows shown\)\./);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [[2, 2], [20, 3], [21, 4]].map(([i, c]) => ({ op: 'set', input: i, source: BAND, channel: c })));
    assert(!engine.routes.has(3) && !engine.routes.has(4), 'hidden inputs 3 and 4 are not routed');
    step('UI-5: a diagonal drag over filtered rows routes the rows shown (set ops), previews all of them, never hidden inputs');

    mark = engine.log.length;
    await (await reveal(page, 20, ch(BAND, 1))).click({ modifiers: ['Shift'] });
    await page.waitForSelector('#dlg-confirm[open]');
    assert.strictEqual(await page.textContent('#dc-title'), 'Route to inputs that are hidden?');
    assert.match(await page.textContent('#dc-body'), /^Band 1-32 goes to inputs 20-51\. The filter hides inputs 23-51\. This replaces 3 existing routes\.$/);
    await page.click('#dc-cancel');
    await page.waitForTimeout(150);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0);
    await page.uncheck('#mx-only-routed');
    step('UI-5: Shift+click 1:1 in a filtered view says which inputs the filter hides before routing');

    // ---- UI-9: header is one Tab stop; G and the skip button reach the grid.
    await page.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.scrollLeft = 0; });
    await page.waitForTimeout(100);
    assert.strictEqual(await page.locator('#mx-head button[tabindex="0"]').count(), 1, 'one tab stop in the header');
    await page.focus('#mx-show-local');
    let tabs = 0;
    for (; tabs < 10; tabs++) {
      await page.keyboard.press('Tab');
      if (await page.evaluate(() => document.activeElement.closest('#mx-body') !== null)) break;
    }
    assert(tabs + 1 <= 3, 'reached the grid in ' + (tabs + 1) + ' Tab presses');
    await page.focus('#mx-show-local');
    await page.keyboard.press('Tab');
    assert.strictEqual(await page.evaluate(() => document.activeElement.id), 'mx-skip');
    assert(await page.isVisible('#mx-skip'), 'the skip button shows when focused');
    await page.keyboard.press('Enter');
    assert(await page.evaluate(() => !!document.activeElement.closest('#mx-body')), 'skip button focuses the grid');
    await page.keyboard.press('Shift+Tab');
    const head0 = await page.evaluate(() => document.activeElement.closest('#mx-head') && document.activeElement.getAttribute('aria-label'));
    assert(head0, 'Shift+Tab from the grid lands on the header tab stop');
    await page.keyboard.press('Home');
    const headHome = await page.evaluate(() => document.activeElement.getAttribute('aria-label'));
    await page.keyboard.press('ArrowRight');
    const head1 = await page.evaluate(() => document.activeElement.getAttribute('aria-label'));
    assert.notStrictEqual(head1, headHome, 'ArrowRight moves to the next header button');
    assert(await page.evaluate(() => !!document.activeElement.closest('#mx-head')));
    assert.strictEqual(await page.locator('#mx-head button[tabindex="0"]').count(), 1);
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    assert(await page.evaluate(() => !!document.activeElement.closest('#mx-body')), 'ArrowDown from the last header row enters the grid');
    await page.focus('#mx-search');
    await page.keyboard.press('Escape');
    await page.evaluate(() => document.activeElement.blur());
    await page.keyboard.press('g');
    assert(await page.evaluate(() => !!document.activeElement.closest('#mx-body')), 'G jumps into the grid');
    step('UI-9: header buttons are one Tab stop with arrow keys; skip button and G reach the grid; grid in <= 3 Tabs from the toolbar');

    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('matrix: no console errors');
  } finally {
    await ctx.close();
  }
}

async function smallWindow(colorScheme) {
  const { page, engine, errs, ctx } = await H.open(FX.standard(), { viewport: { width: 640, height: 372 }, colorScheme });
  try {
    await page.waitForSelector('#mx-body .mr');
    await page.waitForTimeout(200);
    const m = await page.evaluate(() => {
      const main = document.querySelector('main'), sc = document.getElementById('mx-scroll');
      const hb = document.getElementById('mx-head').getBoundingClientRect(), sb = sc.getBoundingClientRect();
      return { mainScroll: main.scrollHeight - main.clientHeight, rows: Math.floor((Math.min(sb.bottom, innerHeight) - hb.bottom) / 28), head: hb.height };
    });
    assert.strictEqual(m.mainScroll, 0, 'no second scroll area around the grid');
    assert(m.rows >= 6, 'at least 6 full rows visible at 640 x 372, got ' + m.rows);
    assert.strictEqual(m.head, 104);
    assert.strictEqual(await page.isVisible('#mx-only-routed'), false, 'filters are behind View');
    await page.click('#mx-view');
    assert.strictEqual(await page.getAttribute('#mx-view', 'aria-expanded'), 'true');
    assert.strictEqual(await page.isVisible('#mx-only-routed'), true);
    if (process.env.SHOTS) await page.screenshot({ path: require('path').join(process.env.SHOTS, 'fixes-640x372-view-' + colorScheme + '.png') });
    if (!process.env.NO_AXE) assert.deepStrictEqual(await H.axeViolations(page), [], 'axe at 640 x 372 ' + colorScheme);
    await page.click('#mx-view');
    assert.strictEqual(await page.isVisible('#mx-only-routed'), false);
    // Pointer geometry follows the shorter header: a click and a drag hit the right cells.
    let mark = engine.log.length;
    await (await reveal(page, 6, ch(BAND, 2))).click();
    await live(page, /Input 6 now receives Band channel 2/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'set', input: 6, source: BAND, channel: 2 }]);
    await page.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.dispatchEvent(new Event('scroll')); });
    const p0 = await center(page, 1, ch(BAND, 1));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 14, p0.y + 14, { steps: 3 });
    await page.mouse.move(p0.x + 28, p0.y + 28, { steps: 4 });
    assert.strictEqual(await page.textContent('#mx-drag'), 'Band 1-2 to inputs 1-2');
    await page.mouse.up();
    await live(page, /Band 1-2 now goes to inputs 1-2/);
    if (process.env.SHOTS) await page.screenshot({ path: require('path').join(process.env.SHOTS, 'fixes-640x372-' + colorScheme + '.png') });
    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('UI-3 (' + colorScheme + '): 640 x 372 shows ' + m.rows + ' rows with one scroll area, filters behind View, clicks and drags hit the right cells, axe clean');
  } finally {
    await ctx.close();
  }
}

async function settingsDirect() {
  const fx = FX.standard();
  fx.sends.push({ id: 'send-2', name: 'Rec', enabled: true, channels_per_stream: 8, port: 5004, slots: Array.from({ length: 16 }, (_, i) => i + 1), streams: [] });
  const { page, engine, errs, ctx } = await H.open(fx, { hash: '#settings', allowStatus: [409] });
  try {
    engine.reconcile(engine.sends[1]);
    await page.waitForFunction(() => document.getElementById('set-ch-out').value === '64');
    assert.strictEqual(await page.evaluate(() => window.EA.state.sends), null, 'the Send tab was never opened');
    await page.fill('#set-ch-out', '4');
    await page.fill('#set-ch-in', '64');
    await page.click('#set-ch button[type="submit"]');
    await page.waitForSelector('#dlg-confirm[open]');
    await page.click('#dc-ok');
    await page.waitForFunction(() => document.getElementById('dc-ok').textContent === 'Remove them and apply' && document.getElementById('dlg-confirm').open);
    const items = await page.locator('#dc-body li').allTextContents();
    assert.deepStrictEqual(items, ['Send foh-mac: outputs 5-8', 'Send Rec: outputs 5-16']);
    await page.click('#dc-cancel');
    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('UI-6: opened straight on Settings, the conflict dialog names the sends ("Send Rec: outputs 5-16"), not their ids');
  } finally {
    await ctx.close();
  }
}

async function offline() {
  const { page, engine, errs, ctx } = await H.open(FX.standard(), { hash: '#send' });
  // Chromium logs each refused fetch while the mock is "offline".
  const real = () => errs.filter((e) => !/ERR_CONNECTION_REFUSED|Failed to load resource|Failed to fetch/.test(e));
  try {
    await page.waitForSelector('#send-list .scard');
    // A channel change started elsewhere (CLI or menu bar): restart_pending is seen, then the engine goes away.
    engine.outputs = 16; engine.restartPending = true; engine.bump();
    await page.waitForSelector('#b-restart', { state: 'visible' });
    engine.offline = true;
    await page.waitForTimeout(3000);
    assert.strictEqual(await page.isVisible('#b-offline'), false, 'no red alert during an expected restart');
    assert.strictEqual(await page.isVisible('#b-reconnect'), false);
    assert.strictEqual(await page.isVisible('#b-restart'), true);
    engine.restart();
    engine.offline = false;
    await page.waitForSelector('#b-done', { state: 'visible', timeout: 8000 });
    assert.strictEqual(await page.textContent('#b-done-msg'), 'The audio device now has 16 outputs and 64 inputs.');
    step('UI-7: a restart started elsewhere shows "restarting", no red alert, then the new size');

    // Unexpected loss: "Reconnecting" (role=status) first, the alert after 10 s, the reason not repeated.
    engine.offline = true;
    await page.waitForSelector('#b-reconnect', { state: 'visible' });
    assert.strictEqual(await page.getAttribute('#b-reconnect', 'role'), 'status');
    assert.strictEqual(await page.isVisible('#b-offline'), false);
    await page.waitForSelector('#b-offline', { state: 'visible', timeout: 15000 });
    assert.strictEqual(await page.isVisible('#b-reconnect'), false);
    const t = await page.textContent('#b-offline');
    assert.strictEqual(t, 'EtherAudio is not reachable. Retrying every second. Check that EtherAudio is installed and running.');
    assert.strictEqual((t.match(/not reachable/g) || []).length, 1);
    engine.offline = false;
    await page.waitForSelector('#b-offline', { state: 'hidden' });
    assert.deepStrictEqual(real(), [], 'browser console errors');
    step('UI-7: unexpected loss says "Reconnecting" first, then one red alert without the repeated sentence');
  } finally {
    await ctx.close();
  }
}

async function main() {
  try {
    await matrixTests();
    await smallWindow('light');
    await smallWindow('dark');
    await settingsDirect();
    await offline();
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
