// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// axe-core WCAG 2.1 A/AA audit of every tab and dialog against the mocked
// API (SPEC 12.7, 13.8), in light and dark, at 1440 x 900 and 1000 x 760,
// with brand/brand.css applied as served. Fails on any violation and on
// any console error.
//
// axe-core is a test-only tool and is not part of the UI. The script looks
// for axe.min.js in $AXE_CORE (a path to axe.min.js or to the axe-core
// package folder), then in require.resolve('axe-core'). Install it with
// `npm install --no-save axe-core` anywhere on NODE_PATH, or point
// AXE_CORE at a copy.
//
// Usage: AXE_CORE=/path/to/axe-core node crates/ea-engine/ui/test/ui-axe.js
//        SHOTS=dir also saves a screenshot of each audited view.

'use strict';
const fs = require('fs');
const path = require('path');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

function axeSource() {
  const tries = [];
  if (process.env.AXE_CORE) {
    const p = process.env.AXE_CORE;
    tries.push(p.endsWith('.js') ? p : path.join(p, 'axe.min.js'));
  }
  try { tries.push(require.resolve('axe-core/axe.min.js')); } catch (_) { /* not installed */ }
  for (const t of tries) if (fs.existsSync(t)) return fs.readFileSync(t, 'utf8');
  console.log('not ok 1 - axe: axe-core not found. Set AXE_CORE to axe.min.js or install axe-core (npm install --no-save axe-core).');
  process.exit(1);
}

const AXE = axeSource();
const step = H.stepper('axe');
const fx = FX.standard();
const VIDEO = fx.sources.find((s) => s.name === 'Video desk').key;
const SHOTS = process.env.SHOTS || '';

async function audit(page, what, scheme, width) {
  // The CSP of the UI forbids inline scripts, so axe is injected through
  // the DevTools protocol (page.evaluate) rather than a <script> tag.
  await page.evaluate(AXE);
  const res = await page.evaluate(async () => {
    const r = await window.axe.run(document, { runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] }, resultTypes: ['violations'] });
    return r.violations.map((v) => v.id + ' (' + v.impact + ', ' + v.nodes.length + '): ' + v.help + ' :: ' +
      v.nodes.slice(0, 4).map((n) => n.target.join(' ') + ' ' + ((n.any[0] && n.any[0].message) || (n.all[0] && n.all[0].message) || '')).join(' | '));
  });
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'axe-' + scheme + '-' + width + '-' + what.replace(/[^a-z0-9]+/gi, '-').toLowerCase() + '.png') });
  if (res.length) throw new Error(scheme + ' ' + width + ' px, ' + what + ': ' + res.length + ' axe violations\n  ' + res.join('\n  '));
}

async function closeDialogs(page) {
  // In a search field the first Escape clears the text (browser default);
  // the next one closes the dialog.
  for (let k = 0; k < 3; k++) {
    await page.keyboard.press('Escape');
    if (!(await page.evaluate(() => !!document.querySelector('dialog[open]')))) return;
    await page.waitForTimeout(50);
  }
  try {
    await page.waitForFunction(() => !document.querySelector('dialog[open]'), null, { timeout: 3000 });
  } catch (e) {
    const open = await page.evaluate(() => [...document.querySelectorAll('dialog[open]')].map((d) => d.id || d.className).join(', '));
    throw new Error('Escape did not close the dialog(s): ' + open);
  }
}

async function run(scheme, width, height) {
  const { page, ctx, errs } = await H.open(fx, { viewport: { width, height }, colorScheme: scheme });
  const tag = scheme + ' ' + width + 'x' + height;
  try {
    await page.waitForSelector('#mx-body .c > button');
    await page.waitForTimeout(300);
    await audit(page, 'receive tab', scheme, width);

    await page.click('#mx-body .mr .pick[data-pick="7"]');
    await page.waitForSelector('#dlg-picker[open]');
    await page.fill('#dp-search', 'band');
    await audit(page, 'source picker', scheme, width);
    await closeDialogs(page);

    await page.click('#mx-map');
    await page.waitForSelector('#dlg-map[open]');
    await audit(page, 'route 1:1 dialog', scheme, width);
    await closeDialogs(page);

    await page.click('#mx-clear');
    await page.waitForSelector('#dlg-clear[open]');
    await audit(page, 'clear dialog', scheme, width);
    await closeDialogs(page);

    await page.click(`#mx-head [data-src-menu="${VIDEO}"]`);
    await page.waitForSelector('dialog.pop[open]');
    await audit(page, 'source menu', scheme, width);
    await page.click('dialog.pop[open] >> text=Name channels');
    await page.waitForSelector('#dlg-names[open]');
    await audit(page, 'name channels dialog', scheme, width);
    await closeDialogs(page);
    await page.click(`#mx-head [data-src-menu="${VIDEO}"]`);
    await page.waitForSelector('dialog.pop[open]');
    await page.click('dialog.pop[open] >> text=Show details');
    await page.waitForSelector('#dlg-info[open]');
    await audit(page, 'source details', scheme, width);
    await closeDialogs(page);

    // A collapsed device popover (route the whole device 1:1).
    // CL5 carries no route and the fixture has more than 64 channels, so it
    // starts collapsed (SPEC 12.2); collapse it if a stored state expanded it.
    const cl5Head = '#mx-head [data-collapse="ip-192.168.1.40"]';
    await page.waitForSelector(cl5Head);
    const wasExpanded = (await page.getAttribute(cl5Head, 'aria-expanded')) === 'true';
    if (wasExpanded) await page.click(cl5Head);
    await page.waitForSelector(cl5Head + '[aria-expanded="false"]');
    await page.mouse.move(2, 2);
    await page.locator('#mx-body .c > button[data-i="1"]').first().waitFor();
    const col = await page.evaluate(() => {
      const b = [...document.querySelectorAll('#mx-body .c > button[data-i="1"]')].find((x) => /CL5/.test(x.getAttribute('aria-label') || ''));
      return b ? b.dataset.col : null;
    });
    if (col) {
      await page.click(`#mx-body .c > button[data-i="1"][data-col="${col}"]`);
      await page.waitForSelector('dialog.pop[open]');
      await audit(page, 'collapsed device popover', scheme, width);
      await closeDialogs(page);
    }
    if (wasExpanded) await page.click(cl5Head);
    step(tag + ': Receive tab, source picker, Route 1:1, Clear, source menu, Name channels, details, device popover');

    await page.click('#t-send');
    await page.waitForSelector('#send-list .scard');
    await audit(page, 'send tab', scheme, width);
    await page.click('#send-new');
    await page.waitForSelector('#dlg-send[open]');
    await page.fill('#dsn-list', '1-32');
    await audit(page, 'new send dialog', scheme, width);
    await closeDialogs(page);
    await page.click('#send-list .scard >> text=Advanced');
    await page.waitForSelector('#dlg-adv[open]');
    await audit(page, 'advanced send dialog', scheme, width);
    await closeDialogs(page);
    await page.click('#send-list .scard >> text=Delete');
    await page.waitForSelector('#dlg-confirm[open]');
    await audit(page, 'confirm dialog', scheme, width);
    await closeDialogs(page);
    step(tag + ': Send tab, New send, Advanced, confirmation');

    await page.click('#t-presets');
    await page.waitForTimeout(200);
    await audit(page, 'presets tab', scheme, width);
    await page.click('#t-settings');
    await page.waitForTimeout(200);
    await audit(page, 'settings tab', scheme, width);
    await page.click('#tab-settings [data-add-sdp]');
    await page.waitForSelector('#dlg-sdp[open]');
    await audit(page, 'SDP dialog', scheme, width);
    await closeDialogs(page);
    await page.click('#t-status');
    await page.waitForTimeout(300);
    await audit(page, 'status tab', scheme, width);
    step(tag + ': Presets, Settings, SDP dialog, Status');

    // Locked state: the lock bar and disabled controls.
    await page.click('#t-receive');
    await page.click('#lock-btn');
    await page.waitForFunction(() => /locked/i.test(document.getElementById('lock-btn').textContent) && !/unlocked/i.test(document.getElementById('lock-btn').textContent));
    await page.waitForTimeout(200);
    await audit(page, 'receive tab locked', scheme, width);
    await page.click('#lock-btn');
    step(tag + ': locked Receive tab');

    if (errs.length) throw new Error('console errors: ' + errs.join(' | '));
  } finally {
    await ctx.close();
  }
}

async function main() {
  try {
    for (const scheme of ['light', 'dark']) {
      await run(scheme, 1440, 900);
      await run(scheme, 1000, 760);
    }
    step('no WCAG 2.1 A/AA violations and no console errors');
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.log('not ok - axe: ' + e.message); process.exit(1); });
