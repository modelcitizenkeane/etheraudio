// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Receive matrix against the mocked API (SPEC 12.2, 12.7, 13.8): render,
// ARIA, click/shift-click/drag routing with the right batch requests and
// if_revision, collapse and the collapsed popovers, Route 1:1, Clear, Undo,
// search and filters, deferred layout updates, the source picker, renames,
// the lock, state icons and tooltips, keyboard.
//
// Usage: node crates/ea-engine/ui/test/ui-matrix.js

'use strict';
const assert = require('assert');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

const fx = FX.standard();
const BAND = fx.sources.find((s) => s.name === 'Band').key;
const CHOIR = fx.sources.find((s) => s.name === 'Choir mics').key;
const VIDEO = fx.sources.find((s) => s.name === 'Video desk').key;
const CL5 = fx.sources.filter((s) => /^CL5/.test(s.name)).map((s) => s.key);
const CL5_HOST = 'ip-192.168.1.40';
const STAGE_HOST = 'ea-' + FX.STAGE;
const step = H.stepper('matrix');

const cellSel = (input, col) => `#mx-body .c > button[data-i="${input}"][data-col="${col}"]`;
const ch = (key, c) => 'c|' + key + '|' + c;

/** Scrolls the grid so (input, column id) is rendered and visible. */
async function reveal(page, input, col) {
  await page.evaluate(([input, col]) => {
    const M = window.EA.matrix._state;
    const sc = document.getElementById('mx-scroll');
    const ri = M.rowIdx.get(input), ci = M.colIdx.get(col);
    if (ri == null || ci == null) throw new Error('not in layout: ' + input + ' ' + col);
    const bodyH = sc.clientHeight - 184, bodyW = sc.clientWidth - 272;
    if (ri * 28 < sc.scrollTop || ri * 28 + 28 > sc.scrollTop + bodyH) sc.scrollTop = Math.max(0, ri * 28 - 56);
    if (ci * 28 < sc.scrollLeft || ci * 28 + 28 > sc.scrollLeft + bodyW) sc.scrollLeft = Math.max(0, ci * 28 - 56);
    sc.dispatchEvent(new Event('scroll'));
  }, [input, col]);
  await page.waitForSelector(cellSel(input, col));
  return page.locator(cellSel(input, col));
}
async function center(page, input, col) {
  const b = await (await reveal(page, input, col)).boundingBox();
  return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
}
const lastBatch = (engine, from) => { const r = H.reqs(engine, 'POST', /^routes\/batch$/, from); return r[r.length - 1]; };
async function live(page, re) { await page.waitForFunction((src) => new RegExp(src).test(document.getElementById('live').textContent), re.source); }
async function settle(page) { await page.waitForTimeout(150); }

async function main() {
  const { page, engine, errs } = await H.open(fx, { allowStatus: [409, 423] });
  try {
    await page.waitForSelector('#mx-body .mr');
    // ---- render, collapse defaults, ARIA
    const grid = page.locator('#mx-grid');
    assert.strictEqual(await grid.getAttribute('role'), 'grid');
    assert.strictEqual(await grid.getAttribute('aria-rowcount'), String(3 + 64));
    const colcount = +(await grid.getAttribute('aria-colcount'));
    // local (collapsed, 1) + CL5 (collapsed, 1) + Choir 4 + Band 32 + Video 2 = 40 columns
    assert.strictEqual(colcount, 1 + 40);
    const exp = async (key) => page.getAttribute(`#mx-head [data-collapse="${key}"]`, 'aria-expanded');
    assert.strictEqual(await exp('local'), 'false');
    assert.strictEqual(await exp(CL5_HOST), 'false');
    assert.strictEqual(await exp(STAGE_HOST), 'true');
    step('renders; above 64 channels, devices without routes start collapsed');

    const roles = await page.evaluate(() => {
      const cells = [...document.querySelectorAll('#mx-body [role="gridcell"]')];
      return {
        cells: cells.length,
        pressedOnCell: cells.filter((c) => c.hasAttribute('aria-pressed') || c.hasAttribute('aria-selected')).length,
        buttons: cells.filter((c) => c.children.length === 1 && c.firstChild.tagName === 'BUTTON' && c.firstChild.hasAttribute('aria-pressed')).length,
        rowheaders: document.querySelectorAll('#mx-body [role="rowheader"]').length,
        colheaders: document.querySelectorAll('#mx-head [role="columnheader"]').length,
        rowidx: [...document.querySelectorAll('#mx-body [role="row"]')].every((r) => r.hasAttribute('aria-rowindex')),
        colidx: cells.every((c) => c.hasAttribute('aria-colindex')),
        tabstops: document.querySelectorAll('#mx-body [tabindex="0"]').length,
        pickIsButton: document.querySelector('#mx-body .rh .pick').tagName,
      };
    });
    assert(roles.cells > 100);
    assert.strictEqual(roles.pressedOnCell, 0, 'gridcells must not carry aria-pressed/aria-selected');
    assert.strictEqual(roles.buttons, roles.cells, 'each gridcell holds one button with aria-pressed');
    assert(roles.rowheaders > 10 && roles.colheaders > 10 && roles.rowidx && roles.colidx);
    assert.strictEqual(roles.tabstops, 1, 'roving tabindex: exactly one tab stop in the grid body');
    assert.strictEqual(roles.pickIsButton, 'BUTTON');
    const routed = page.locator(cellSel(3, ch(BAND, 3)));
    assert.strictEqual(await routed.getAttribute('aria-pressed'), 'true');
    assert.strictEqual(await routed.getAttribute('aria-label'), 'Input 3, Band channel 3 Hat, routed, Receiving');
    assert.strictEqual(await page.getAttribute(cellSel(3, ch(BAND, 4)), 'aria-pressed'), 'false');
    step('ARIA: grid roles, aria-pressed only on cell buttons, labels, one tab stop');

    // ---- state icons and tooltips
    const tip = async (i, col) => (await reveal(page, i, col)).getAttribute('title');
    assert.match(await tip(4, ch(BAND, 4)), /^Connected but no audio is arriving\. Check the network\.$/);
    assert.strictEqual(await page.getAttribute(cellSel(4, ch(BAND, 4)), 'data-st'), 'no_audio');
    assert.strictEqual(await page.locator(cellSel(4, ch(BAND, 4)) + ' svg.badge.b-tri').count(), 1);
    assert.strictEqual(await page.getAttribute(cellSel(5, ch(BAND, 5)), 'data-st'), 'connecting');
    assert.match(await tip(20, ch(CHOIR, 1)), /^Waiting for source: Choir mics on loft-mac \(last seen \d+ (min|h|days) ago\)$/);
    assert.strictEqual(await page.locator(cellSel(20, ch(CHOIR, 1)) + ' svg.badge.b-clock').count(), 1);
    assert.match(await tip(21, ch(VIDEO, 1)), /^Out of time: This source follows a different clock leader\./);
    assert.strictEqual(await page.locator(cellSel(21, ch(VIDEO, 1)) + ' svg.badge.b-excl').count(), 1);
    assert.match(await page.getAttribute(`#mx-head [aria-label="Different clock"]`, 'title'), /Different clock/);
    step('state icons (shape, not colour alone) and tooltips: no audio, connecting, waiting, out of time, different clock');

    // ---- click routes, click again clears (with if_revision)
    let mark = engine.log.length;
    let rev = engine.rev;
    await (await reveal(page, 1, ch(BAND, 1))).click();
    await live(page, /Input 1 FOH L now receives Band channel 1 Kick/);
    let b = lastBatch(engine, mark);
    assert.deepStrictEqual(b.body.ops, [{ op: 'set', input: 1, source: BAND, channel: 1 }]);
    assert.strictEqual(b.body.if_revision, rev);
    await page.waitForFunction((s) => document.querySelector(s).getAttribute('aria-pressed') === 'true', cellSel(1, ch(BAND, 1)));
    step('click routes a channel (batch set with if_revision), live region announces');

    mark = engine.log.length;
    await (await reveal(page, 1, ch(BAND, 1))).click();
    await live(page, /Input 1 FOH L no longer receives Band channel 1 Kick/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'clear', input: 1 }]);
    step('click on a routed cell clears the input');

    // ---- single replace never asks
    mark = engine.log.length;
    await (await reveal(page, 3, ch(BAND, 6))).click();
    await settle(page);
    assert.strictEqual(await page.locator('dialog[open]').count(), 0);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'set', input: 3, source: BAND, channel: 6 }]);
    step('replacing one route does not ask');

    // ---- shift+click maps 1:1 and announces truncation
    mark = engine.log.length;
    await (await reveal(page, 40, ch(BAND, 1))).click({ modifiers: ['Shift'] });
    await live(page, /Routed 25 of 32 channels: this Mac has only 64 inputs\./);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map', source: BAND, first_channel: 1, first_input: 40 }]);
    assert.match(await page.textContent('#toasts'), /Routed 25 of 32 channels/);
    assert.strictEqual(engine.routes.get(64).channel, 25);
    step('shift+click maps 1:1 to the end of the source; truncation note in live region and toast');

    // ---- confirmation only when replacing more than one route
    mark = engine.log.length;
    await (await reveal(page, 41, ch(BAND, 5))).click({ modifiers: ['Shift'] });
    await page.waitForSelector('#dlg-confirm[open]');
    assert.match(await page.textContent('#dc-body'), /This replaces 24 existing routes\./);
    await page.click('#dc-cancel');
    await settle(page);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0, 'cancel sends nothing');
    step('an action replacing more than one route asks first; cancel sends nothing');

    // ---- undo uses before + the mutation's revision; 409 drops the entry
    mark = engine.log.length;
    await page.click('#mx-undo');
    await live(page, /Undone/);
    b = lastBatch(engine, mark);
    assert.strictEqual(b.body.ops.length, 25);
    assert(b.body.ops.every((o) => o.op === 'clear'), 'inverse of a map into empty inputs is clear');
    assert(!engine.routes.has(40) && !engine.routes.has(64));
    step('Undo sends the inverse ops built from before');

    await (await reveal(page, 1, ch(BAND, 2))).click();
    await live(page, /Input 1 FOH L now receives Band channel 2 Snare/);
    engine.routes.set(1, { input: 1, source: BAND, channel: 7, state: 'receiving' }); // someone else changed input 1
    engine.bump();
    mark = engine.log.length;
    await page.click('#mx-undo');
    await page.waitForFunction(() => /Input 1 has changed since then, so this step cannot be undone\./.test(document.getElementById('toasts').textContent));
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0, 'nothing sent');
    assert.strictEqual(engine.routes.get(1).channel, 7, 'the other change stays');
    assert(!/changed somewhere else/.test(await page.textContent('#toasts')), 'no blame on another window');
    engine.routes.delete(1);
    engine.bump();
    await page.waitForFunction((rev) => window.EA.state.rev === rev, engine.rev);
    step('Undo after the same input changed elsewhere: nothing sent, the step is dropped, the toast names the input');

    // ---- Cmd/Ctrl+Z in the search box does not undo routes
    await (await reveal(page, 2, ch(BAND, 2))).click();
    await live(page, /Input 2 FOH R now receives/);
    await page.focus('#mx-search');
    mark = engine.log.length;
    await page.keyboard.press('Control+z');
    await settle(page);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0);
    await page.locator('#mx-body .c > button').first().focus();
    await page.keyboard.press('Control+z');
    await live(page, /Undone/);
    assert(!engine.routes.has(2));
    step('Ctrl+Z undoes only outside text fields');

    // ---- drags
    await page.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.scrollLeft = 0; });
    await settle(page);
    let p0 = await center(page, 10, ch(BAND, 1));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 14, p0.y + 14, { steps: 3 });
    await page.mouse.move(p0.x + 3 * 28, p0.y + 3 * 28, { steps: 6 });
    assert.strictEqual(await page.textContent('#mx-drag'), 'Band 1-4 to inputs 10-13');
    assert.strictEqual(await page.locator('#mx-body .c.pv').count(), 4);
    await page.mouse.up();
    await live(page, /Band 1-4 now goes to inputs 10-13/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map', source: BAND, first_channel: 1, first_input: 10, count: 4 }]);
    step('diagonal drag of 4 routes 1:1 (map with count 4), with preview text');

    p0 = await center(page, 30, ch(BAND, 5));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 2, p0.y + 3 * 28, { steps: 6 });
    assert.strictEqual(await page.textContent('#mx-drag'), 'Band 5 Tom 2 to inputs 30-33');
    await page.mouse.up();
    await live(page, /Band 5 Tom 2 to inputs 30-33/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [30, 31, 32, 33].map((i) => ({ op: 'set', input: i, source: BAND, channel: 5 })));
    step('vertical drag fans one channel out to 4 inputs');

    p0 = await center(page, 12, ch(BAND, 8));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 2, p0.y + 2, { steps: 2 });
    await page.mouse.up();
    await live(page, /Input 12 now receives Band channel 8/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'set', input: 12, source: BAND, channel: 8 }]);
    step('a 3 px move is a click');

    p0 = await center(page, 6, ch(BAND, 9));
    mark = engine.log.length;
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x - 40, p0.y + 40, { steps: 4 });
    assert.strictEqual(await page.textContent('#mx-drag'), 'Release to cancel');
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await settle(page);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0);
    step('drag left: "Release to cancel"; Escape cancels');

    const box = await page.locator('#mx-scroll').boundingBox();
    p0 = await center(page, 6, ch(BAND, 10));
    const before = await page.evaluate(() => document.getElementById('mx-scroll').scrollTop);
    await page.mouse.move(p0.x, p0.y);
    await page.mouse.down();
    await page.mouse.move(p0.x + 3, box.y + box.height - 4, { steps: 8 });
    await page.waitForTimeout(400);
    const after = await page.evaluate(() => document.getElementById('mx-scroll').scrollTop);
    assert(after > before + 40, `drag autoscroll moved the viewport (${before} -> ${after})`);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await page.evaluate(() => { document.getElementById('mx-scroll').scrollTop = 0; });
    step('dragging near the bottom edge scrolls the grid');

    // ---- collapse / expand, collapsed popovers
    await page.click(`#mx-head [data-collapse="${STAGE_HOST}"]`);
    await page.waitForSelector(`#mx-head [data-collapse="${STAGE_HOST}"][aria-expanded="false"]`);
    assert.strictEqual(await page.getAttribute('#mx-grid', 'aria-colcount'), String(1 + 40 - 32 + 1));
    await page.click(`#mx-head [data-collapse="${STAGE_HOST}"]`);
    await page.waitForSelector(`#mx-head [data-collapse="${STAGE_HOST}"][aria-expanded="true"]`);
    const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('ea.collapsed')));
    assert.strictEqual(stored[STAGE_HOST], false);
    step('collapse/expand a device (aria-expanded, stored in localStorage ea.collapsed)');

    await page.click(`#mx-head [data-collapse="${BAND}"]`);
    await page.waitForSelector(`#mx-head [data-collapse="${BAND}"][aria-expanded="false"]`);
    mark = engine.log.length;
    await (await reveal(page, 33, 's|' + BAND)).click();
    await page.waitForSelector('dialog.pop[open]');
    assert.match(await page.textContent('dialog.pop[open]'), /Route Band 1-32 to inputs 33-64\?/);
    await page.click('dialog.pop[open] .btn.primary');
    await live(page, /Band 1-32 now goes to inputs 33-64/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map', source: BAND, first_channel: 1, first_input: 33 }]);
    const agg = page.locator(cellSel(34, 's|' + BAND));
    assert.strictEqual(await agg.getAttribute('aria-pressed'), 'true');
    assert.match(await agg.getAttribute('aria-label'), /^Input 34, from Band \(32 channels, collapsed\): Band channel 2 Snare, receiving$/);
    await page.click(`#mx-head [data-collapse="${BAND}"]`);
    step('collapsed source: popover "Route Band 1-32 to inputs 33-64?" sends one map op');

    mark = engine.log.length;
    await (await reveal(page, 1, 'h|' + CL5_HOST)).click();
    await page.waitForSelector('dialog.pop[open]');
    const plan = await page.locator('dialog.pop[open] ul.plan li').allTextContents();
    assert.deepStrictEqual(plan, ['CL5 : 1 to inputs 1-8', 'CL5 : 2 to inputs 9-16', 'CL5 : 3 to inputs 17-24', 'CL5 : 4 to inputs 25-32']);
    await page.click('dialog.pop[open] .btn.primary');
    await live(page, /CL5 : 4 1-8 now goes to inputs 25-32/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map_host', host: CL5_HOST, first_input: 1 }]);
    for (let i = 1; i <= 32; i++) assert.strictEqual(engine.routes.get(i).source, CL5[Math.floor((i - 1) / 8)]);
    step('collapsed device: popover with the plan, one map_host op routes the four CL5 flows to inputs 1-32');

    // ---- keyboard
    await page.evaluate(() => { const sc = document.getElementById('mx-scroll'); sc.scrollTop = 0; sc.scrollLeft = 0; });
    await (await reveal(page, 2, ch(CHOIR, 1))).focus();
    await page.keyboard.press('ArrowRight');
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.col), ch(CHOIR, 2));
    await page.keyboard.press('ArrowDown');
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.i), '3');
    await page.keyboard.press('Home');
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.col), 'h|local');
    await page.keyboard.press('ArrowLeft');
    assert(await page.evaluate(() => document.activeElement.classList.contains('pick')));
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('End');
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.col), ch(VIDEO, 2));
    await page.keyboard.press('Control+Home');
    assert.strictEqual(await page.evaluate(() => [document.activeElement.dataset.i, document.activeElement.dataset.col].join()), '1,h|local');
    await page.keyboard.press('PageDown');
    assert(+(await page.evaluate(() => document.activeElement.dataset.i)) > 5);
    await page.keyboard.press('Control+End');
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.i), '64');
    await (await reveal(page, 50, ch(VIDEO, 2))).focus();
    mark = engine.log.length;
    await page.keyboard.press('Enter');
    await live(page, /Input 50 now receives Video desk channel 2 PGM R/);
    await page.keyboard.press('Delete');
    await live(page, /Input 50 no longer receives/);
    await page.keyboard.press('Shift+Enter');
    await live(page, /Video desk 2 now goes to input 50/);
    const kops = H.reqs(engine, 'POST', /^routes\/batch$/, mark).map((r) => r.body.ops[0].op);
    assert.deepStrictEqual(kops, ['set', 'clear', 'map']);
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.col), ch(VIDEO, 2), 'focus kept by identity across updates');
    await page.keyboard.press('-');
    await page.waitForSelector(`#mx-head [data-collapse="${VIDEO}"][aria-expanded="false"]`);
    assert.strictEqual(await page.evaluate(() => document.activeElement.dataset.col), 's|' + VIDEO);
    await page.keyboard.press('+');
    await page.waitForSelector(`#mx-head [data-collapse="${VIDEO}"][aria-expanded="true"]`);
    step('keyboard: arrows, Home/End, Ctrl+Home/End, PageDown, Enter, Delete, Shift+Enter, -/+');

    // ---- source picker from the row header
    await page.evaluate(() => { document.getElementById('mx-scroll').scrollTop = 0; });
    await settle(page);
    mark = engine.log.length;
    await page.click('#mx-body .mr .pick[data-pick="7"]');
    await page.waitForSelector('#dlg-picker[open]');
    assert.strictEqual(await page.getAttribute('#dp-list', 'role'), 'listbox');
    await page.fill('#dp-search', 'snare');
    await page.waitForFunction(() => document.querySelectorAll('#dp-list [role="option"]').length === 1);
    await page.keyboard.press('Enter');
    await live(page, /Input 7 now receives Band channel 2 Snare/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'set', input: 7, source: BAND, channel: 2 }]);
    assert.strictEqual(await page.locator('#dlg-picker[open]').count(), 0);
    assert.match(await page.textContent('#mx-body .pick[data-pick="7"]'), /Band 2 Snare/);
    await page.click('#mx-body .mr .pick[data-pick="7"]');
    await page.click('#dp-none');
    await live(page, /Input 7 no longer receives/);
    step('source picker (row header button, listbox) routes and clears an input');

    // ---- Route 1:1 dialog with several sources
    mark = engine.log.length;
    await page.click('#mx-map');
    await page.waitForSelector('#dlg-map[open]');
    await page.check(`#dm-sources [data-src="${CL5[0]}"]`);
    await page.check(`#dm-sources [data-src="${CL5[1]}"]`);
    await page.fill('#dm-input', '33');
    assert.deepStrictEqual(await page.locator('#dm-preview li').allTextContents(), ['CL5 : 1 1-8 to inputs 33-40', 'CL5 : 2 1-8 to inputs 41-48']);
    await page.click('#dm-ok');
    await page.waitForSelector('#dlg-confirm[open]');
    await page.click('#dc-ok');
    await live(page, /CL5 : 2 1-8 now goes to inputs 41-48/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'map_host', host: CL5_HOST, first_input: 33, sources: [CL5[0], CL5[1]] }]);
    step('"Route 1:1..." with two sources of one device sends one map_host with sources');

    mark = engine.log.length;
    await page.click('#mx-map');
    await page.check(`#dm-sources [data-src="${VIDEO}"]`);
    await page.check(`#dm-sources [data-src="${CHOIR}"]`);
    await page.fill('#dm-input', '60');
    assert.deepStrictEqual(await page.locator('#dm-preview li').allTextContents(), ['Choir mics 1-4 to inputs 60-63', 'Video desk 1 to input 64']);
    assert.match(await page.textContent('#dm-preview'), /Not everything fits: this Mac has 64 inputs\./);
    assert.match(await page.textContent('#dm-preview'), /Replaces 5 existing routes\./);
    await page.click('#dm-ok');
    await page.waitForSelector('#dlg-confirm[open]');
    await page.click('#dc-ok');
    await live(page, /Video desk 1 now goes to input 64/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [
      { op: 'map', source: CHOIR, first_channel: 1, first_input: 60 }, { op: 'map', source: VIDEO, first_channel: 1, first_input: 64 }]);
    step('"Route 1:1..." across devices sends consecutive map ops; truncation stated in the preview');

    // ---- Clear dialog
    mark = engine.log.length;
    await page.click('#mx-clear');
    await page.check('#dcl-form [value="source"]');
    await page.selectOption('#dcl-source', CHOIR);
    assert.match(await page.textContent('#dcl-preview'), /This removes 4 existing routes\./);
    await page.click('#dcl-ok');
    await live(page, /Removed 4 routes/);
    assert.deepStrictEqual(lastBatch(engine, mark).body.ops, [{ op: 'clear_source', source: CHOIR }]);
    step('Clear... "All inputs from a source" sends clear_source');

    // ---- search, chips, filters
    await page.fill('#mx-search', 'snare');
    await page.waitForFunction(() => document.getElementById('mx-grid').getAttribute('aria-colcount') === '2');
    assert.strictEqual(await page.getAttribute('#mx-grid', 'aria-rowcount'), String(3 + 64));
    await page.fill('#mx-search', 'pulpit');
    await page.waitForFunction(() => document.getElementById('mx-grid').getAttribute('aria-rowcount') === '4');
    assert.strictEqual(await page.textContent('#mx-body .mr .inum'), 'In 9');
    await page.fill('#mx-search', 'zzzz');
    await page.waitForSelector('#mx-nomatch', { state: 'visible' });
    assert.match(await page.textContent('#mx-nomatch'), /No matches/);
    await page.fill('#mx-search', 'CL5');
    await page.waitForFunction(() => document.getElementById('mx-grid').getAttribute('aria-colcount') === '2');
    await page.fill('#mx-search', '');
    await page.click('#mx-chips [data-host="ea-' + FX.STAGE + '"]');
    await page.waitForFunction(() => document.getElementById('mx-grid').getAttribute('aria-colcount') === '33');
    assert.strictEqual(await page.getAttribute('#mx-chips [data-host="ea-' + FX.STAGE + '"]', 'aria-checked'), 'true');
    await page.click('#mx-chips [data-host="all"]');
    await page.check('#mx-only-used');
    const usedCols = await page.evaluate(() => window.EA.matrix._state.cols.map((c) => c.s ? c.s.key : c.h.key));
    assert(!usedCols.includes(CHOIR), 'Choir has no routes any more');
    await page.uncheck('#mx-only-used');
    await page.check('#mx-only-routed');
    const rows = await page.evaluate(() => window.EA.matrix._state.rows);
    assert(rows.length > 0);
    assert.deepStrictEqual(rows, [...engine.routes.keys()].sort((a, b) => a - b));
    await page.uncheck('#mx-only-routed');
    step('search filters rows and columns and says "No matches"; device chips; "Only sources in use"; "Only routed inputs"');

    // ---- deferred layout updates while hovering the grid
    const p = await center(page, 4, ch(BAND, 2));
    await page.mouse.move(p.x, p.y);
    const cols0 = await page.getAttribute('#mx-grid', 'aria-colcount');
    engine.fx.sources.push(Object.assign({}, engine.fx.sources.find((s) => s.key === VIDEO), { key: 'aes67-new0000000000001', name: 'Late arrival', display_name: 'Late arrival', host_key: 'ip-192.168.1.60' }));
    engine.fx.hosts.find((h) => h.key === 'ip-192.168.1.60').sources.push('aes67-new0000000000001');
    engine.bump();
    await page.waitForSelector('#mx-update', { state: 'visible', timeout: 4000 });
    assert.strictEqual(await page.getAttribute('#mx-grid', 'aria-colcount'), cols0, 'columns unchanged while hovering');
    await page.click('#mx-update-btn');
    await page.waitForSelector('#mx-update', { state: 'hidden' });
    assert.strictEqual(+(await page.getAttribute('#mx-grid', 'aria-colcount')), +cols0 + 2);
    step('a new source while the pointer is over the grid shows "New sources available. Update"');

    // ---- renames
    mark = engine.log.length;
    await page.click(`#mx-head [data-host-rename="${STAGE_HOST}"]`);
    await page.fill('#dt-in', 'Stage Mac');
    await page.click('#dt-ok');
    await page.waitForFunction(() => !document.getElementById('dlg-text').open);
    assert.deepStrictEqual(H.reqs(engine, 'PATCH', /^hosts\//, mark).map((r) => [r.path, r.body]), [['hosts/' + STAGE_HOST, { label: 'Stage Mac' }]]);
    await page.waitForFunction(() => /Stage Mac/.test(document.getElementById('mx-head').textContent));
    mark = engine.log.length;
    await (await reveal(page, 1, ch(BAND, 3))).hover();
    await page.locator(`#mx-head [data-ch-rename="${BAND}|3"]`).click();
    await page.fill('#dt-in', 'Hi-hat');
    await page.click('#dt-ok');
    await page.waitForFunction(() => !document.getElementById('dlg-text').open);
    assert.deepStrictEqual(H.reqs(engine, 'PATCH', /^sources\//, mark).map((r) => [r.path, r.body]), [['sources/' + BAND, { channel_labels: { 3: 'Hi-hat' } }]]);
    await page.waitForFunction(() => /3 Hi-hat/.test(document.getElementById('mx-head').textContent));
    mark = engine.log.length;
    await page.dblclick('#mx-body .mr .iname >> nth=4');
    await page.keyboard.type('Lectern');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => /Lectern/.test(document.getElementById('mx-body').textContent));
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^channel-names$/, mark)[0].body, { inputs: { 5: 'Lectern' } });
    step('rename device (PATCH hosts), channel label (PATCH sources channel_labels), input (PUT channel-names)');

    // ---- source menu: name channels, details
    await page.click(`#mx-head [data-src-menu="${VIDEO}"]`);
    await page.waitForSelector('dialog.pop[open]');
    await page.click('dialog.pop[open] >> text=Show details');
    await page.waitForSelector('#dlg-info[open]');
    assert.match(await page.textContent('#di-body'), /Different clock leader/);
    await page.click('#dlg-info button');
    step('source menu: Show details');

    // ---- lock: read-only grid and 423
    engine.locked = true;
    engine.bump();
    await page.waitForSelector('#mx-lockbar', { state: 'visible' });
    assert.strictEqual(await page.getAttribute(cellSel(1, ch(BAND, 1)), 'aria-disabled'), 'true');
    assert(await page.isDisabled('#mx-map'));
    mark = engine.log.length;
    await (await reveal(page, 1, ch(BAND, 1))).click({ force: true }); // aria-disabled: Playwright would wait
    await settle(page);
    assert.strictEqual(H.reqs(engine, 'POST', /^routes\/batch$/, mark).length, 0);
    assert.match(await page.textContent('#toasts'), /Routing is locked/);
    await page.click('#mx-lockbar [data-unlock]');
    await page.waitForSelector('#mx-lockbar', { state: 'hidden' });
    assert.strictEqual(engine.locked, false);
    engine.fail = { match: (m, p) => p === 'routes/batch', status: 423, body: { error: 'Routing is locked. Unlock it in Settings or from the EtherAudio menu.' } };
    await (await reveal(page, 1, ch(BAND, 1))).click();
    await page.waitForFunction(() => /Unlock it in Settings or from the EtherAudio menu/.test(document.getElementById('toasts').textContent));
    step('lock makes the grid read-only (aria-disabled, lock bar, Unlock); a 423 shows the message');

    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
