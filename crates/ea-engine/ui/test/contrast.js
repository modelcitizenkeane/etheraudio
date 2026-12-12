// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// WCAG 2.1 contrast check of the colour custom properties (SPEC 13.8):
// text pairs need 4.5:1, icon, cell border, meter and focus ring pairs 3:1,
// in light and dark, with style.css alone (neutral defaults) and with
// brand/brand.css applied on top (the brand values). The header band pair
// (Ether white on Midnight) is included. Pure Node, no browser.
//
// Usage: node crates/ea-engine/ui/test/contrast.js   (exit 1 on a failure)

'use strict';

const fs = require('fs');
const path = require('path');

const UI = path.resolve(__dirname, '..');

/** Splits a CSS file into its light `:root` block and the `:root` block
 *  inside `@media (prefers-color-scheme: dark)`, as maps name -> value. */
function readVars(file) {
  const css = fs.readFileSync(path.join(UI, file), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const light = {};
  const dark = {};
  const darkAt = css.search(/@media\s*\(prefers-color-scheme:\s*dark\)/);
  const grab = (text, into) => {
    const m = /:root\s*\{([^}]*)\}/.exec(text);
    if (!m) return;
    for (const d of m[1].split(';')) {
      const kv = /^\s*(--[a-z0-9-]+)\s*:\s*([\s\S]+?)\s*$/i.exec(d);
      if (kv) into[kv[1]] = kv[2];
    }
  };
  grab(darkAt >= 0 ? css.slice(0, darkAt) : css, light);
  if (darkAt >= 0) grab(css.slice(darkAt), dark);
  return { light, dark };
}

function rgb(hex) {
  const h = hex.trim().replace('#', '');
  const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h;
  if (!/^[0-9a-f]{6}$/i.test(full)) throw new Error('not a #rrggbb colour: ' + hex);
  return [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16));
}
function lum(hex) {
  const [r, g, b] = rgb(hex).map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function ratio(a, b) {
  const la = lum(a);
  const lb = lum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

// [foreground, background, minimum, what]. The pairs follow how style.css
// uses the variables (`color:` on `background:`), so a pair that never
// appears together on screen is not listed.
const TEXT = 4.5;
const ICON = 3;
const PAIRS = [
  ['--fg', '--bg', TEXT, 'body text'],
  ['--fg', '--panel', TEXT, 'text on panels and cards'],
  ['--fg', '--panel-2', TEXT, 'text on secondary panels and sticky headers'],
  ['--fg', '--hover', TEXT, 'text on hovered rows and options'],
  ['--fg', '--accent-soft', TEXT, 'text on the selected chip and output buttons'],
  ['--fg-2', '--bg', TEXT, 'secondary text'],
  ['--fg-2', '--panel', TEXT, 'secondary text on panels'],
  ['--fg-2', '--panel-2', TEXT, 'secondary text on secondary panels'],
  ['--fg-2', '--hover', TEXT, 'secondary text on hover'],
  ['--accent', '--bg', TEXT, 'links and accent text'],
  ['--accent', '--panel', TEXT, 'links and accent text on panels'],
  ['--accent', '--panel-2', TEXT, 'accent text on secondary panels'],
  ['--accent-ink', '--accent', TEXT, 'primary button text'],
  ['--warn', '--bg', TEXT, 'warning text'],
  ['--warn', '--panel', TEXT, 'warning text on panels'],
  ['--warn', '--panel-2', TEXT, 'warning text on secondary panels'],
  ['--bad', '--bg', TEXT, 'error text'],
  ['--bad', '--panel', TEXT, 'error text on panels'],
  ['--bad', '--panel-2', TEXT, 'error text on secondary panels'],
  ['--bad-ink', '--bad', TEXT, 'danger button text'],
  ['--ok', '--panel', TEXT, 'OK text on panels'],
  ['--ok', '--bg', TEXT, 'OK text'],
  ['--lead', '--panel', TEXT, 'clock leader text'],
  ['--bg', '--fg', TEXT, 'toast text (inverted)'],
  ['--brand-band-fg', '--brand-band', TEXT, 'header band text (Ether white on Midnight)'],
  ['--brand-band-fg-2', '--brand-band', TEXT, 'header band secondary text'],
  ['--focus', '--bg', ICON, 'focus ring on the page'],
  ['--focus', '--panel', ICON, 'focus ring on panels'],
  ['--focus', '--panel-2', ICON, 'focus ring on secondary panels'],
  ['--grid', '--panel', ICON, 'matrix cell borders and dashes'],
  ['--grid', '--panel-2', ICON, 'matrix borders on headers'],
  ['--accent', '--accent-soft', ICON, 'routed cell check mark on its fill'],
  ['--fg-3', '--panel', ICON, 'input and control borders'],
  ['--fg-3', '--bg', ICON, 'control borders on the page'],
  ['--m-ok', '--m-track', ICON, 'meter level on its track'],
  ['--m-ok', '--panel', ICON, 'meter level on panels'],
  ['--m-hot', '--panel', ICON, 'meter hot segment'],
  ['--m-clip', '--panel', ICON, 'meter clip segment'],
  ['--ok', '--panel-2', ICON, 'state icons on headers'],
  ['--warn', '--accent-soft', ICON, 'warning icon on a routed cell'],
  ['--bad', '--accent-soft', ICON, 'error icon on a routed cell'],
];

function check() {
  const base = readVars('style.css');
  const brand = readVars('brand/brand.css');
  const sets = {
    'style.css light': Object.assign({}, base.light),
    'style.css dark': Object.assign({}, base.light, base.dark),
    'brand light': Object.assign({}, base.light, brand.light),
    'brand dark': Object.assign({}, base.light, base.dark, brand.light, brand.dark),
  };
  const fails = [];
  let n = 0;
  for (const [setName, vars] of Object.entries(sets)) {
    for (const [fg, bg, min, what] of PAIRS) {
      if (!(fg in vars) || !(bg in vars)) { fails.push(setName + ': ' + fg + ' or ' + bg + ' is not defined'); continue; }
      const r = ratio(vars[fg], vars[bg]);
      n++;
      if (r + 1e-9 < min) fails.push(setName + ': ' + fg + ' ' + vars[fg] + ' on ' + bg + ' ' + vars[bg] + ' is ' + r.toFixed(2) + ':1, needs ' + min + ':1 (' + what + ')');
    }
  }
  // The palette values the brand guide fixes (SPEC 12.9).
  const want = {
    light: { '--bg': '#F5F7FF', '--panel': '#FFFFFF', '--fg': '#080B1D', '--accent': '#0A62D0', '--accent-ink': '#FFFFFF', '--focus': '#5452E0', '--warn': '#9A5A00', '--brand-band': '#080B1D', '--brand-band-fg': '#F5F7FF' },
    dark: { '--bg': '#080B1D', '--panel': '#10152E', '--fg': '#F5F7FF', '--accent': '#36D8D2', '--accent-ink': '#080B1D', '--focus': '#36D8D2', '--warn': '#FFAB50' },
  };
  for (const scheme of ['light', 'dark']) {
    const vars = sets['brand ' + scheme];
    for (const [k, v] of Object.entries(want[scheme])) {
      if (String(vars[k]).toUpperCase() !== v) fails.push('brand ' + scheme + ': ' + k + ' is ' + vars[k] + ', the brand guide says ' + v);
    }
  }
  return { n, fails };
}

if (require.main === module) {
  const { n, fails } = check();
  if (fails.length) {
    for (const f of fails) console.log('not ok - contrast: ' + f);
    process.exit(1);
  }
  console.log('ok 1 - contrast: ' + n + ' colour pairs meet WCAG AA (text 4.5:1, icons and focus 3:1) in light and dark, with and without brand.css');
  console.log('ok 2 - contrast: brand values match the palette in SPEC 12.9');
}

module.exports = { readVars, ratio, check };
