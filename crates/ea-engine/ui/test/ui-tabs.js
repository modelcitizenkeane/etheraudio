// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Send, Presets and Settings tabs against the mocked API (SPEC 12.3 to
// 12.5, 13.8): new send with "1-32" and its preview, the output picker,
// the bandwidth confirmation, Edit channels previews (appended output,
// silent place), "Fill...", delete; presets save, dry run text, load with
// Undo; channel-count change with 409 conflicts and prune, the restart
// banners; receive buffer validation and the under-3-ms warning; playout
// delay; device name; lock switch.
//
// Usage: node crates/ea-engine/ui/test/ui-tabs.js

'use strict';
const assert = require('assert');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

const step = H.stepper('tabs');
const fx = FX.standard();

async function main() {
  const { page, engine, errs } = await H.open(fx, { hash: '#send', allowStatus: [409] });
  const live = (re) => page.waitForFunction((src) => new RegExp(src).test(document.getElementById('live').textContent), re.source);
  try {
    // ---------------- Send tab
    await page.waitForSelector('#send-list .scard');
    assert.match(await page.textContent('#send-list'), /Outputs 1-8 · 8 channels · 1 network stream · about 9\.6 Mbit\/s/);
    assert.match(await page.textContent('#send-total'), /Total sent from this Mac: about 9\.6 Mbit\/s/);
    assert.match(await page.textContent('#send-list'), /foh-mac 1-8.*Outputs 1-8.*239\.69\.20\.1:5004.*Sending/);
    step('send card: summary, streams table with outputs in words, address and status');

    await page.click('#send-new');
    await page.waitForSelector('#dlg-send[open]');
    assert.strictEqual(await page.inputValue('#dsn-name'), 'Send 1', 'default name for the second send');
    assert.strictEqual(await page.locator('#dsn-grid .og').count(), 64);
    assert.strictEqual(await page.getAttribute('#dsn-grid .og >> nth=0', 'aria-label'), 'Output 1 Main L');
    await page.click('#dsn-quick >> text=1-8');
    assert.strictEqual(await page.inputValue('#dsn-list'), '1-8');
    await page.click('#dsn-grid [data-o="10"]');
    await page.click('#dsn-grid [data-o="12"]', { modifiers: ['Shift'] });
    assert.strictEqual(await page.inputValue('#dsn-list'), '1-8, 10-12');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('Space');
    assert.strictEqual(await page.inputValue('#dsn-list'), '1-8, 10-13');
    await page.click('#dsn-quick >> text=None');
    assert.strictEqual(await page.locator('#dsn-grid .og[aria-pressed="true"]').count(), 0);
    await page.fill('#dsn-list', '1-300');
    assert.match(await page.textContent('#dsn-form .err'), /Channel 300 is outside 1\.\.64\./);
    await page.fill('#dsn-list', '1-32');
    assert.strictEqual(await page.locator('#dsn-grid .og[aria-pressed="true"]').count(), 32);
    await page.fill('#dsn-name', 'Stage Mix');
    assert.strictEqual(await page.textContent('#dsn-preview'), 'Sent as 4 network streams: Stage Mix 1-8, Stage Mix 9-16, Stage Mix 17-24, Stage Mix 25-32 (about 38.6 Mbit/s).');
    let mark = engine.log.length;
    await page.click('#dsn-ok');
    await page.waitForSelector('#dlg-send', { state: 'hidden' });
    const post = H.reqs(engine, 'POST', /^sends$/, mark)[0];
    assert.deepStrictEqual(post.body, { name: 'Stage Mix', outputs: Array.from({ length: 32 }, (_, i) => i + 1) });
    await page.waitForFunction(() => /Stage Mix/.test(document.getElementById('send-list').textContent));
    assert.match(await page.textContent('#send-list'), /Outputs 1-32 · 32 channels · 4 network streams · about 38\.6 Mbit\/s/);
    step('New send: picker (click, Shift+click range, arrows + Space, quick buttons, text field), "1-32" preview lists 4 streams, POST');

    await page.click('#send-new');
    await page.fill('#dsn-name', 'Overflow');
    await page.fill('#dsn-list', '1-64');
    mark = engine.log.length;
    await page.click('#dsn-ok');
    await page.waitForSelector('#dlg-confirm[open]');
    assert.match(await page.textContent('#dc-body'), /This sends about \d+(\.\d)? Mbit\/s of audio\. Without IGMP snooping/);
    assert.strictEqual(await page.textContent('#dc-ok'), 'Send anyway');
    await page.click('#dc-ok');
    await page.waitForSelector('#dlg-send', { state: 'hidden' });
    const posts = H.reqs(engine, 'POST', /^sends$/, mark);
    assert.strictEqual(posts.length, 2);
    assert.strictEqual(posts[0].body.confirm, undefined);
    assert.strictEqual(posts[1].body.confirm, true);
    step('bandwidth 409 shows the API message in a dialog; "Send anyway" resends with confirm: true');

    const card = page.locator('.scard', { has: page.locator('input.sname[value="Stage Mix"]') });
    await page.waitForFunction(() => [...document.querySelectorAll('input.sname')].some((i) => i.value === 'Stage Mix'));
    const stageCard = page.locator('.scard').nth(1);
    await stageCard.locator('text=Edit channels').click();
    await page.waitForSelector('#dlg-send[open]');
    assert.strictEqual(await page.textContent('#dsn-title'), 'Edit channels of Stage Mix');
    await page.click('#dsn-grid [data-o="3"]');
    await page.click('#dsn-grid [data-o="40"]');
    const lines = await page.locator('#dsn-preview .chg li').allTextContents();
    assert.deepStrictEqual(lines, ['Place 3 (Stage Mix 1-8 channel 3): Output 3 becomes silent', 'Place 33 (new stream Stage Mix 33-40): Output 40']);
    assert.match(await page.textContent('#dsn-preview'), /New channels are added at the end, so everything already being received stays where it is\./);
    mark = engine.log.length;
    await page.click('#dsn-ok');
    await page.waitForSelector('#dlg-send', { state: 'hidden' });
    assert.deepStrictEqual(H.reqs(engine, 'PATCH', /^sends\/send-2$/, mark)[0].body, { remove_outputs: [3], add_outputs: [40] });
    step('Edit channels: removed output becomes a silent place, added output is appended; preview lists both; PATCH');

    await page.waitForFunction(() => /1 empty place/.test(document.getElementById('send-list').textContent));
    assert.match(await page.textContent('#send-list'), /Outputs 1-2, 4-8; place 3 silent/);
    await stageCard.locator('text=Edit channels').click();
    await page.waitForSelector('#fill-3');
    await page.selectOption('#fill-3', '41');
    await page.click('#dsn-preview .fill button');
    await page.waitForSelector('#dlg-confirm[open]');
    assert.strictEqual(await page.textContent('#dc-body'), 'Put Output 41 in empty place 3? Devices receiving Stage Mix 1-8 channel 3 will hear it.');
    mark = engine.log.length;
    await page.click('#dc-ok');
    await live(/Place 3 now carries Output 41\./);
    assert.deepStrictEqual(H.reqs(engine, 'PATCH', /^sends\/send-2$/, mark)[0].body, { place: [{ position: 3, output: 41 }] });
    await page.click('#dsn-cancel');
    step('"Fill..." asks first and sends place');

    mark = engine.log.length;
    await stageCard.locator('input[role="switch"]').click({ force: true });
    await live(/Stopped sending Stage Mix\./);
    assert.deepStrictEqual(H.reqs(engine, 'PATCH', /^sends\/send-2$/, mark)[0].body, { enabled: false });
    await page.waitForFunction(() => /Off/.test(document.querySelectorAll('.scard')[1].textContent));
    step('on/off switch PATCHes enabled');

    engine.routes.set(9, { input: 9, source: 'ea-' + FX.NODE + '-send-2', channel: 1, state: 'receiving' });
    engine.bump();
    await page.waitForFunction(() => window.EA.state.matrix.inputs[8].route !== null);
    await stageCard.locator('text=Delete').click();
    await page.waitForSelector('#dlg-confirm[open]');
    assert.deepStrictEqual(await page.locator('#dc-body p').allTextContents(), ['Delete Stage Mix? Receivers lose these 33 channels.', '1 route on this Mac uses it and is removed.']);
    mark = engine.log.length;
    await page.click('#dc-ok');
    await live(/Deleted Stage Mix\./);
    assert.strictEqual(H.reqs(engine, 'DELETE', /^sends\/send-2$/, mark).length, 1);
    assert.doesNotMatch(await page.getAttribute('#mx-undo', 'title'), /delete/i, 'no undo step for a deleted send (UI-2)');
    step('Delete confirms with the channel and local route counts; no undo step that could not work');

    // ---------------- Presets tab
    await page.click('#t-presets');
    await page.waitForSelector('#pre-tbl tbody tr');
    assert.match(await page.textContent('#pre-tbl tbody'), /Sunday.*3/);
    await page.click('#pre-tbl >> text=Load…');
    await page.waitForSelector('#dlg-confirm[open]');
    assert.strictEqual(await page.textContent('#dc-body'), '2 routes change, 5 are removed, 1 source is missing: aes67-gone.');
    const rev = engine.rev;
    mark = engine.log.length;
    await page.click('#dc-ok');
    await live(/Loaded preset Sunday\./);
    const apply = H.reqs(engine, 'POST', /^presets\/Sunday\/apply$/, mark);
    assert.deepStrictEqual(apply.map((r) => r.body), [{ if_revision: rev }]);
    assert.strictEqual(await page.isDisabled('#mx-undo'), false);
    step('Load...: dry run text ("2 routes change, 5 are removed, 1 source is missing"), apply with if_revision, undoable');

    mark = engine.log.length;
    await page.click('#pre-save');
    await page.fill('#dt-in', 'Late service');
    await page.click('#dt-ok');
    await page.waitForFunction(() => /Late service/.test(document.querySelector('#pre-tbl tbody').textContent));
    await page.click('#pre-save');
    await page.fill('#dt-in', 'Sunday');
    await page.click('#dt-ok');
    await page.waitForSelector('#dlg-confirm[open]');
    assert.match(await page.textContent('#dc-title'), /Replace preset Sunday\?/);
    await page.click('#dc-ok');
    await page.waitForFunction(() => !document.getElementById('dlg-text').open);
    const saves = H.reqs(engine, 'POST', /^presets$/, mark).map((r) => r.body);
    assert.deepStrictEqual(saves, [{ name: 'Late service' }, { name: 'Sunday' }, { name: 'Sunday', replace: true }]);
    await page.click('#pre-tbl [aria-label="Delete Late service"]');
    await page.click('#dc-ok');
    await page.waitForFunction(() => !/Late service/.test(document.querySelector('#pre-tbl tbody').textContent));
    step('Save current routing as... (new, then 409 asks to replace), Delete');

    // ---------------- Settings tab
    await page.click('#t-settings');
    await page.waitForFunction(() => document.getElementById('set-ch-out').value === '64');
    assert.match(await page.textContent('#set-lat-apps'), /Apps see 6\.0 ms input and 6\.0 ms output delay, plus their own buffer\./);
    engine.routes.set(30, { input: 30, source: fx.sources[1].key, channel: 1, state: 'receiving' });
    engine.bump();
    await page.fill('#set-ch-out', '32');
    await page.fill('#set-ch-in', '16');
    mark = engine.log.length;
    await page.click('#set-ch button[type="submit"]');
    await page.waitForSelector('#dlg-confirm[open]');
    assert.strictEqual(await page.textContent('#dc-body'), 'Change EtherAudio to 32 outputs and 16 inputs? EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. Apps using EtherAudio may need to be restarted.');
    await page.click('#dc-ok');
    await page.waitForFunction(() => document.getElementById('dc-ok').textContent === 'Remove them and apply' && document.getElementById('dlg-confirm').open);
    assert.match(await page.textContent('#dc-body'), /Some routes and sends use channels that would no longer exist\./);
    assert.deepStrictEqual(await page.locator('#dc-body li').allTextContents(), ['1 route into input 30', 'Send Overflow: outputs 33-64']);
    engine.onRestart = () => setTimeout(() => engine.restart(), 1500);
    await page.click('#dc-ok');
    await page.waitForSelector('#b-restart', { state: 'visible' });
    await page.waitForFunction(() => /Audio device: restarting/.test(document.getElementById('pill-dev').textContent));
    const puts = H.reqs(engine, 'PUT', /^device\/channels$/, mark).map((r) => r.body);
    assert.deepStrictEqual(puts, [{ outputs: 32, inputs: 16, prune: false }, { outputs: 32, inputs: 16, prune: true }]);
    await page.waitForSelector('#b-done', { state: 'visible', timeout: 8000 });
    assert.strictEqual(await page.textContent('#b-done-msg'), 'The audio device now has 32 outputs and 16 inputs.');
    assert.match(await page.textContent('#pill-dev'), /Audio device: .*32 out \/ 16 in/, 'the header pill agrees with the done banner');
    assert.strictEqual(await page.isVisible('#b-restart'), false);
    step('channel change: confirmation text, 409 conflicts listed, "Remove them and apply" resends with prune, restart banner, done message');

    await page.fill('#set-lat-in', '0.1');
    mark = engine.log.length;
    await page.click('#set-lat button[type="submit"]');
    assert.strictEqual(await page.textContent('#set-lat .err'), 'The receive buffer must be between 0.25 and 100 ms.');
    assert.strictEqual(H.reqs(engine, 'PUT', /^device\/latency$/, mark).length, 0);
    await page.fill('#set-lat-in', '2');
    assert.strictEqual(await page.isVisible('#set-lat-warn'), true);
    assert.match(await page.textContent('#set-lat-warn'), /Below 3 ms, audio from EtherAudio Macs and Dante devices cannot arrive in time/);
    await page.click('#set-lat button[type="submit"]');
    await live(/Receive buffer set to 2 ms\./);
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^device\/latency$/, mark)[0].body, { rx_latency_ms: 2 });
    await page.waitForFunction(() => /Now 2 ms\. Apps see 3\.0 ms input/.test(document.getElementById('set-lat-apps').textContent));
    await page.click('#set-lat-presets [data-v="10"]');
    assert.strictEqual(await page.inputValue('#set-lat-in'), '10');
    assert.strictEqual(await page.isVisible('#set-lat-warn'), false);
    step('receive buffer: range message without a request, warning under 3 ms, PUT device/latency, presets, apps latency line');

    await page.fill('#set-play-in', '101');
    await page.click('#set-play button[type="submit"]');
    assert.strictEqual(await page.textContent('#set-play .err'), 'The delay at the receiving device must be between 0 and 100 ms.');
    await page.fill('#set-play-in', '7.5');
    mark = engine.log.length;
    await page.click('#set-play button[type="submit"]');
    await live(/Delay at the receiving device set to 7\.5 ms\./);
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^device\/latency$/, mark)[0].body, { playout_latency_ms: 7.5 });
    step('delay at the receiving device: validation and PUT');

    await page.fill('#set-name-in', 'Front of house');
    mark = engine.log.length;
    await page.click('#set-name button[type="submit"]');
    await live(/This Mac is now called Front of house on the network\./);
    assert.strictEqual(H.reqs(engine, 'PUT', /^config$/, mark)[0].body.device_name, 'Front of house');
    await page.waitForFunction(() => document.getElementById('h-dev').textContent === 'Front of house');
    step('name of this Mac on the network (PUT config), header follows');

    mark = engine.log.length;
    await page.check('#set-lock');
    await page.waitForFunction(() => document.getElementById('lock-btn').getAttribute('aria-pressed') === 'true');
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^lock$/, mark)[0].body, { locked: true });
    assert.strictEqual(await page.textContent('#lock-btn'), 'Routing locked');
    await page.click('#lock-btn');
    await page.waitForFunction(() => document.getElementById('lock-btn').getAttribute('aria-pressed') === 'false');
    assert.strictEqual(await page.isChecked('#set-lock'), false);
    step('lock switch and header padlock stay in step (PUT lock)');

    await page.click('#set-names-in summary');
    await page.fill('#set-names-in-grid input[data-i="3"]', 'Lectern');
    mark = engine.log.length;
    await page.press('#set-names-in-grid input[data-i="3"]', 'Tab');
    await live(/Input 3 named Lectern\./);
    assert.deepStrictEqual(H.reqs(engine, 'PUT', /^channel-names$/, mark)[0].body, { inputs: { 3: 'Lectern' } });
    step('channel names table saves one name (PUT channel-names)');

    // ---------------- tabs keyboard
    await page.focus('#t-settings');
    await page.keyboard.press('ArrowRight');
    assert.strictEqual(await page.evaluate(() => location.hash), '#status');
    assert.strictEqual(await page.evaluate(() => document.activeElement.id), 't-status');
    await page.keyboard.press('Home');
    assert.strictEqual(await page.evaluate(() => location.hash), '#receive');
    step('tabs: arrow keys and Home move between tabs and update the URL hash');

    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
