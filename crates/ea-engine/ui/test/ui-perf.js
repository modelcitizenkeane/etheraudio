// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Matrix performance and virtualization (SPEC 12.2, 13.8): 256 inputs and
// 20 devices with 128 sources x 8 channels. The first screen renders in
// under 200 ms in headless Chromium, fewer than 3,000 cells are in the DOM,
// and with the collapse defaults every device header shows at least its
// first 12 characters inside the viewport (checked with bounding boxes).
// Expanded to 1,024 channels the DOM stays small and scrolling to the far
// corner renders the right cells.
//
// Usage: node crates/ea-engine/ui/test/ui-perf.js

'use strict';
const assert = require('assert');
const H = require('./harness');
const FX = require('./fixtures/fixtures');

const step = H.stepper('perf');

async function main() {
  const { page, errs } = await H.open(FX.large());
  try {
    await page.waitForSelector('#mx-body .mr');
    await page.waitForTimeout(300);
    // A cold render: throw away the rendered DOM and lay out the same data again.
    const ms = await page.evaluate(async () => {
      const M = window.EA.matrix._state;
      const d = M.data;
      for (const r of M.rowEls.values()) r.remove();
      M.rowEls.clear();
      for (const h of M.headEls.values()) h.remove();
      M.headEls.clear();
      M.data = null; M.sig = '';
      const t0 = performance.now();
      window.EA.matrix.update(d);
      void document.getElementById('mx-grid').offsetHeight; // force layout
      return performance.now() - t0;
    });
    const cells = await page.locator('#mx-body .c').count();
    console.log(`# first screen: ${ms.toFixed(1)} ms, ${cells} cells in the DOM`);
    assert(ms < 200, `first screen took ${ms} ms`);
    assert(cells < 3000, `${cells} cells in the DOM`);
    step(`first screen in ${ms.toFixed(0)} ms (< 200), ${cells} cells (< 3000)`);

    const headers = await page.evaluate(() => {
      const out = [];
      const vw = window.innerWidth, vh = window.innerHeight;
      for (const h of document.querySelectorAll('#mx-head .hh')) {
        const vt = h.querySelector('.vt, .lbl');
        const text = vt.firstChild;
        const r = document.createRange();
        r.setStart(text, 0);
        r.setEnd(text, Math.min(12, text.length));
        const b = r.getBoundingClientRect(), e = vt.getBoundingClientRect();
        const inEl = b.left >= e.left - 1 && b.right <= e.right + 1 && b.top >= e.top - 1 && b.bottom <= e.bottom + 1;
        const inView = b.left >= 0 && b.right <= vw && b.top >= 0 && b.bottom <= vh;
        out.push({ label: text.data, ok: inEl && inView });
      }
      return out;
    });
    assert.strictEqual(headers.length, 20, 'the 20 devices (This Mac sends nothing here)');
    for (const h of headers) assert(h.ok, 'first 12 characters of ' + h.label + ' visible');
    step('collapse defaults: all 20 device headers visible with their first 12 characters');

    // Expand everything: 1,024 source channels.
    await page.evaluate(() => {
      const M = window.EA.matrix._state;
      const all = {};
      for (const h of M.data.hosts) all[h.key] = false;
      localStorage.setItem('ea.collapsed', JSON.stringify(all));
    });
    await page.reload();
    await page.waitForSelector('#mx-body .mr');
    assert.strictEqual(await page.getAttribute('#mx-grid', 'aria-colcount'), String(1 + 1024));
    assert.strictEqual(await page.getAttribute('#mx-grid', 'aria-rowcount'), String(3 + 256));
    let n = await page.locator('#mx-body .c').count();
    assert(n < 3000, n + ' cells');
    const t = await page.evaluate(async () => {
      const sc = document.getElementById('mx-scroll');
      const t0 = performance.now();
      sc.scrollTop = sc.scrollHeight; sc.scrollLeft = sc.scrollWidth;
      sc.dispatchEvent(new Event('scroll'));
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      return performance.now() - t0;
    });
    await page.waitForSelector('#mx-body .c > button[data-i="256"]');
    const last = await page.evaluate(() => window.EA.matrix._state.cols[1023].id);
    assert.strictEqual(await page.locator(`#mx-body .c > button[data-i="256"][data-col="${last}"]`).count(), 1);
    n = await page.locator('#mx-body .c').count();
    assert(n < 3000, n + ' cells after scrolling');
    step(`1,024 x 256 expanded: ${n} cells in the DOM, far corner rendered after scrolling (${t.toFixed(0)} ms incl. 2 frames)`);

    assert.deepStrictEqual(errs, [], 'browser console errors');
    step('no console errors');
  } finally {
    await H.closeBrowser();
  }
}

main().catch((e) => { console.error('FAIL', e); process.exit(1); });
