// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Receive tab: the routing matrix (SPEC 12.2, 12.7). Columns are network
// sources (device, source, channel), rows are this Mac's inputs. Rows and
// columns are virtualized: only the visible cells plus a margin of 8 are in
// the DOM. Cells are keyed by identity (input, column id), so updates and
// scrolling never move keyboard focus. Geometry matches style.css.

(function () {
'use strict';

const EA = window.EA;
const { $, el, icon, setText, setAttr, show, plural } = EA;
const CELL = 28, RH = 272, MARGIN = 8, DRAG_PX = 4, EDGE = 32, EDGE_SPEED = 24;
const STORE = 'ea.collapsed';
// Height of the three header rows: 184 px, 104 px in short windows (style.css,
// max-height 600px). Read from the layout on each render.
let HEAD = 184;

const M = {
  data: null, pending: null, src: new Map(), host: new Map(), cols: [], rows: [],
  colIdx: new Map(), rowIdx: new Map(), hostSpans: [], srcSpans: [], sig: '',
  collapsed: {}, filter: { q: '', host: 'all', onlyRouted: false, onlyUsed: false, showLocal: true },
  rowEls: new Map(), headEls: new Map(), active: null, undo: [], locked: false,
  rec: [], drag: null, over: false, idleSince: 0, W: 0, H: 0, raf: 0, nomatch: false,
};

// ------------------------------------------------------------ data helpers

function srcChannelLabel(s, c) {
  const ci = s && Array.isArray(s.channel_info) ? s.channel_info[c - 1] : null;
  return ci && ci.label ? ci.label : '';
}
function chText(s, c) {
  const ci = s && Array.isArray(s.channel_info) ? s.channel_info[c - 1] : null;
  if (ci && ci.unused) return c + ' (empty)';
  const l = srcChannelLabel(s, c);
  return l ? c + ' ' + l : String(c);
}
function inputName(i) {
  const r = M.data && M.data.inputs[i - 1];
  return r && r.name ? r.name : '';
}
function inWords(i) { const n = inputName(i); return 'Input ' + i + (n ? ' ' + n : ''); }
function routeOf(i) { const r = M.data && M.data.inputs[i - 1]; return r ? r.route : null; }
function routeWords(rt) {
  if (!rt) return 'nothing';
  const s = M.src.get(rt.source);
  return (s ? s.display_name : rt.source) + ' channel ' + (s ? chText(s, rt.channel) : rt.channel);
}
function hostOf(s) { return M.host.get(s.host_key); }
function inputsText(a, n) { return n === 1 ? 'input ' + a : 'inputs ' + a + '-' + (a + n - 1); }
function chRange(a, n) { return n === 1 ? String(a) : a + '-' + (a + n - 1); }
function lastSeen(s) {
  const ago = EA.fmtAgo(s.last_seen_unix_ms);
  return ago ? ' (last seen ' + ago + ')' : '';
}

function loadCollapsed() {
  try { const v = JSON.parse(localStorage.getItem(STORE) || '{}'); M.collapsed = v && typeof v === 'object' ? v : {}; }
  catch (_) { M.collapsed = {}; }
}
function saveCollapsed() { try { localStorage.setItem(STORE, JSON.stringify(M.collapsed)); } catch (_) { /* private mode */ } }

/** SPEC 12.2 collapse defaults: a device seen for the first time is expanded
 *  when all sources total at most 64 channels or it carries a route here. */
function applyCollapseDefaults(d) {
  let total = 0;
  for (const s of d.sources) total += s.channels || 0;
  const routedHosts = new Set();
  for (const i of d.inputs) if (i.route) { const s = M.src.get(i.route.source); if (s) routedHosts.add(s.host_key); }
  let changed = false;
  for (const h of d.hosts) {
    if (!(h.key in M.collapsed)) { M.collapsed[h.key] = total > 64 && !routedHosts.has(h.key); changed = true; }
  }
  if (changed) saveCollapsed();
}

function index(d) {
  M.src = new Map(d.sources.map((s) => [s.key, s]));
  M.host = new Map(d.hosts.map((h) => [h.key, h]));
}

/** Columns and rows for data `d` under the current filters. */
function layout(d) {
  const f = M.filter, q = f.q.trim().toLowerCase();
  const used = new Set();
  for (const i of d.inputs) if (i.route) used.add(i.route.source);
  const build = (q) => {
    const cols = [];
    for (const h of d.hosts) {
      if (f.host !== 'all' && h.key !== f.host) continue;
      if (h.local && !f.showLocal) continue;
      const hostHit = !q || h.label.toLowerCase().includes(q);
      const list = [];
      for (const k of h.sources) {
        const s = M.src.get(k);
        if (!s || (f.onlyUsed && !used.has(k))) continue;
        if (hostHit || s.display_name.toLowerCase().includes(q)) { list.push({ s, chans: null }); continue; }
        const chans = [];
        for (let c = 1; c <= s.channels; c++) {
          const l = srcChannelLabel(s, c).toLowerCase();
          if (l && l.includes(q)) chans.push(c);
        }
        if (chans.length) list.push({ s, chans });
      }
      if (!list.length) continue;
      const temp = q && !hostHit;
      if (!temp && M.collapsed[h.key]) { cols.push({ t: 'h', id: 'h|' + h.key, h, srcs: list.map((x) => x.s) }); continue; }
      for (const { s, chans } of list) {
        if (!chans && M.collapsed[s.key]) { cols.push({ t: 's', id: 's|' + s.key, h, s }); continue; }
        const cs = chans || Array.from({ length: s.channels }, (_, i) => i + 1);
        for (const c of cs) cols.push({ t: 'c', id: 'c|' + s.key + '|' + c, h, s, c });
      }
    }
    return cols;
  };
  const rowsFor = (q) => {
    const out = [];
    for (const i of d.inputs) {
      if (f.onlyRouted && !i.route) continue;
      if (q) {
        const n = String(i.input);
        if (!(q === n || q === 'in ' + n || q === 'input ' + n || (i.name && i.name.toLowerCase().includes(q)))) continue;
      }
      out.push(i.input);
    }
    return out;
  };
  let cols = build(''), rows = rowsFor('');
  let nomatch = false;
  if (q) {
    const fc = build(q), fr = rowsFor(q);
    if (fc.length) cols = fc;
    if (fr.length) rows = fr;
    nomatch = !fc.length && !fr.length;
  }
  return { cols, rows, nomatch };
}

function sigOf(L) { return L.cols.map((c) => c.id).join('\n') + '\u0001' + L.rows.join(',') + (L.nomatch ? '!' : ''); }

function setLayout(d, L) {
  M.data = d;
  index(d);
  M.cols = L.cols; M.rows = L.rows; M.nomatch = L.nomatch;
  M.sig = sigOf(L);
  M.colIdx = new Map(M.cols.map((c, i) => [c.id, i]));
  M.rowIdx = new Map(M.rows.map((r, i) => [r, i]));
  M.hostSpans = []; M.srcSpans = [];
  M.cols.forEach((c, i) => {
    const hl = M.hostSpans[M.hostSpans.length - 1];
    if (hl && hl.h.key === c.h.key && hl.t !== 'h' && c.t !== 'h') hl.end = i;
    else M.hostSpans.push({ t: c.t === 'h' ? 'h' : 'x', h: c.h, start: i, end: i, col: c });
    if (c.t === 'h') return;
    const sl = M.srcSpans[M.srcSpans.length - 1];
    if (sl && sl.s.key === c.s.key && c.t === 'c' && sl.t === 'c') sl.end = i;
    else M.srcSpans.push({ t: c.t, s: c.s, h: c.h, start: i, end: i });
  });
  for (const hs of M.hostSpans) M.cols[hs.end].hb = true;
  for (const ss of M.srcSpans) M.cols[ss.end].sb = true;
  M.pending = null;
  show($('mx-update'), false);
  renderChrome();
  render();
}

function relayout() {
  const d = M.pending || M.data;
  if (!d) return;
  index(d);
  setLayout(d, layout(d));
}

// ------------------------------------------------------------ incoming data

function busy() {
  return M.over || !!M.drag || EA.anyDialogOpen() || $('mx-grid').contains(document.activeElement);
}

function update(d) {
  if (!d || !Array.isArray(d.inputs) || !Array.isArray(d.sources) || !Array.isArray(d.hosts)) return;
  index(d);
  loadCollapsed();
  applyCollapseDefaults(d);
  const L = layout(d);
  if (!M.data || sigOf(L) === M.sig || !busy()) { setLayout(d, L); return; }
  // Structure changed while the user works on the grid: hold it back (12.2).
  M.pending = d;
  index(M.data);
  M.data = Object.assign({}, M.data, { inputs: d.inputs.length === M.data.inputs.length ? d.inputs : M.data.inputs, routing_locked: d.routing_locked, config_revision: d.config_revision });
  show($('mx-update'), true);
  render();
}

setInterval(() => {
  if (!M.pending) { M.idleSince = 0; return; }
  if (busy()) { M.idleSince = 0; return; }
  if (!M.idleSince) M.idleSince = Date.now();
  else if (Date.now() - M.idleSince >= 2000) { M.idleSince = 0; relayout(); }
}, 250);

/** Apply the routes of a mutation result at once (the poll follows). */
function applyRoutes(r) {
  if (!M.data || !r || !Array.isArray(r.routes)) return;
  const by = new Map(r.routes.map((x) => [x.input, x]));
  const inputs = M.data.inputs.map((i) => {
    const x = by.get(i.input);
    return Object.assign({}, i, { route: x ? { source: x.source, channel: x.channel, state: x.state || 'connecting', error: x.error || null, warning: x.warning || null } : null });
  });
  update(Object.assign({}, M.pending || M.data, { inputs }));
  EA.refreshMatrix();
}

// ------------------------------------------------------------ chrome (toolbar, chips, empty states)

function renderChrome() {
  const d = M.data;
  const chips = $('mx-chips');
  const want = [{ key: 'all', label: 'All' }].concat(d.hosts.map((h) => ({ key: h.key, label: h.local ? 'This Mac' : h.label })));
  if (M.filter.host !== 'all' && !d.hosts.some((h) => h.key === M.filter.host)) M.filter.host = 'all';
  const sig = want.map((w) => w.key + '\u0001' + w.label).join('\u0002');
  if (chips.dataset.sig !== sig) {
    chips.dataset.sig = sig;
    chips.replaceChildren(...want.map((w) => el('button', { class: 'chip', type: 'button', text: w.label, attrs: { role: 'radio', 'data-host': w.key } })));
  }
  for (const b of chips.children) {
    const on = b.dataset.host === M.filter.host;
    setAttr(b, 'aria-checked', on ? 'true' : 'false');
    b.tabIndex = on ? 0 : -1;
  }
  const none = d.sources.length === 0;
  show($('mx-empty'), none);
  show($('mx-nomatch'), !none && (M.nomatch || !M.cols.length || !M.rows.length));
  show($('mx-scroll'), !none && !M.nomatch && M.cols.length > 0 && M.rows.length > 0);
  setUndoState();
}

function setUndoState() {
  const b = $('mx-undo');
  b.disabled = M.locked || !M.undo.length;
  setAttr(b, 'title', M.undo.length ? 'Undo ' + M.undo[M.undo.length - 1].label : 'Nothing to undo');
  $('mx-map').disabled = M.locked;
  $('mx-clear').disabled = M.locked;
}

// ------------------------------------------------------------ rendering

function view() {
  const sc = $('mx-scroll');
  const w = sc.clientWidth, h = sc.clientHeight;
  const c0 = Math.max(0, Math.floor(sc.scrollLeft / CELL) - MARGIN);
  const c1 = Math.min(M.cols.length, Math.ceil((sc.scrollLeft + Math.max(0, w - RH)) / CELL) + MARGIN);
  const r0 = Math.max(0, Math.floor(sc.scrollTop / CELL) - MARGIN);
  const r1 = Math.min(M.rows.length, Math.ceil((sc.scrollTop + Math.max(0, h - HEAD)) / CELL) + MARGIN);
  return { c0, c1, r0, r1 };
}

function schedule() {
  if (M.raf) return;
  M.raf = requestAnimationFrame(() => { M.raf = 0; render(); });
}

function render() {
  if (!M.data || $('tab-receive').hidden) return;
  const grid = $('mx-grid');
  HEAD = $('mx-head').offsetHeight || HEAD;
  M.W = RH + M.cols.length * CELL;
  M.H = M.rows.length * CELL;
  grid.style.width = M.W + 'px';
  $('mx-head').style.width = M.W + 'px';
  $('mx-body').style.height = M.H + 'px';
  setAttr(grid, 'aria-rowcount', 3 + M.rows.length);
  setAttr(grid, 'aria-colcount', 1 + M.cols.length);
  const v = view();
  renderHead(v);
  renderBody(v);
}

function headRow(n) {
  let r = $('mx-hr' + n);
  if (!r) {
    r = el('div', { id: 'mx-hr' + n, class: 'hr' + n, attrs: { role: 'row', 'aria-rowindex': n } });
    if (n === 1) r.append(el('div', { class: 'corner', attrs: { role: 'columnheader', 'aria-colindex': 1, 'aria-label': 'Inputs' } }, [el('span', { class: 'ax-src', text: 'Sources' }), el('span', { class: 'ax-in', text: 'Inputs' })]));
    $('mx-head').append(r);
  }
  r.style.width = M.W + 'px';
  return r;
}

function headEl(key, make) {
  let e = M.headEls.get(key);
  if (!e) { e = make(); M.headEls.set(key, e); }
  e.dataset.keep = '1';
  return e;
}

function collapseBtn(key, name, expanded) {
  return el('button', { class: 'ibtn', type: 'button', attrs: { 'aria-expanded': expanded ? 'true' : 'false', 'aria-label': (expanded ? 'Collapse ' : 'Expand ') + name, title: (expanded ? 'Collapse ' : 'Expand ') + name, 'data-collapse': key } }, [icon('chev', 'chev')]);
}

function clockBadge(h) {
  if (h.clock === 'same') return el('span', { class: 'badge-t clk-same', attrs: { title: 'Same clock as this Mac', role: 'img', 'aria-label': 'Same clock' } }, [icon('same')]);
  if (h.clock === 'different') return el('span', { class: 'badge-t clk-diff', attrs: { title: 'Different clock: this device follows another clock leader. Put both on the same PTP clock.', role: 'img', 'aria-label': 'Different clock' } }, [icon('tri')]);
  return null;
}
function warnBadge(w) { return w ? el('span', { class: 'badge-t wicon', attrs: { title: w, role: 'img', 'aria-label': 'Warning: ' + w } }, [icon('tri')]) : null; }

function renderHead(v) {
  const r1 = headRow(1), r2 = headRow(2), r3 = headRow(3);
  for (const e of M.headEls.values()) e.dataset.keep = '';
  const vis = (a, b) => b >= v.c0 && a < v.c1;
  for (const hs of M.hostSpans) {
    if (!vis(hs.start, hs.end)) continue;
    const h = hs.h, full = hs.t === 'h';
    const key = (full ? 'H|' : 'h|') + h.key + '|' + hs.start;
    const e = headEl(key, () => el('div', { attrs: { role: 'columnheader' } }));
    e.className = 'hh' + (full ? ' full' : '') + ' hb';
    e.style.left = RH + hs.start * CELL + 'px';
    e.style.width = (hs.end - hs.start + 1) * CELL + 'px';
    setAttr(e, 'aria-colindex', hs.start + 2);
    setAttr(e, 'aria-colspan', hs.end - hs.start + 1);
    const label = h.label;
    const sig = [label, h.clock, h.warning, full, hs.end - hs.start].join('\u0001');
    if (e.dataset.sig !== sig) {
      e.dataset.sig = sig;
      setAttr(e, 'title', label + (full ? ': ' + plural(hs.col.srcs.reduce((n, s) => n + s.channels, 0), 'channel') + ' (collapsed)' : ''));
      // Collapsing a device of one or two columns saves nothing worth the room its name needs.
      const kids = [full || hs.end - hs.start >= 2 ? collapseBtn(h.key, label, !full) : null];
      if (full) kids.push(el('span', { class: 'vt', text: label }));
      else kids.push(el('span', { class: 'lbl', text: label }));
      kids.push(clockBadge(h), warnBadge(h.warning));
      // Narrow devices keep their room for the name; "Rename device" is also in the source menu.
      if (!h.local && (full || hs.end - hs.start >= 3)) kids.push(el('button', { class: 'ibtn', type: 'button', attrs: { 'aria-label': 'Rename ' + label, title: 'Rename this device', 'data-host-rename': h.key } }, [icon('pencil')]));
      e.textContent = '';
      if (full) { for (const k of kids) if (k) e.append(k); }
      else e.append(el('div', { class: 'stick' }, kids.filter(Boolean)));
    }
    if (e.parentNode !== r1) r1.append(e);
  }
  for (const ss of M.srcSpans) {
    if (!vis(ss.start, ss.end)) continue;
    const s = ss.s, full = ss.t === 's';
    const key = (full ? 'S|' : 's|') + s.key + '|' + ss.start;
    const e = headEl(key, () => el('div', { attrs: { role: 'columnheader' } }));
    e.className = 'sh' + (full ? ' full' : '') + (ss.h && M.cols[ss.end].hb ? ' hb' : ' sb');
    e.style.left = RH + ss.start * CELL + 'px';
    e.style.width = (ss.end - ss.start + 1) * CELL + 'px';
    setAttr(e, 'aria-colindex', ss.start + 2);
    setAttr(e, 'aria-colspan', ss.end - ss.start + 1);
    const wide = ss.end - ss.start >= 5;
    const waits = EA.srcWaiting(s);
    const sig = [s.display_name, waits, s.manual, s.warning, s.channels, full, s.last_seen_unix_ms, wide].join('\u0001');
    if (e.dataset.sig !== sig) {
      e.dataset.sig = sig;
      const name = s.display_name;
      setAttr(e, 'title', name + ', ' + plural(s.channels, 'channel') + (waits ? '. Waiting for source' + lastSeen(s) : '') + (s.manual ? '. Added by SDP' : ''));
      const span = ss.end - ss.start + 1;
      // A one-channel source gains nothing from collapsing; narrow headers keep room for the buttons.
      const kids = [s.channels > 1 || full ? collapseBtn(s.key, name, !full) : null, el('span', { class: full ? 'vt' : 'lbl', text: name })];
      if (waits && (full || span >= 3)) kids.push(wide ? el('span', { class: 'tag wait', text: 'Waiting for source' }) : el('span', { class: 'badge-t wait-i', attrs: { role: 'img', 'aria-label': 'Waiting for source', title: 'Waiting for source' + lastSeen(s) } }, [icon('clock')]));
      if (s.manual && wide) kids.push(el('span', { class: 'tag', text: 'Added by SDP' }));
      if (full || span >= 3) kids.push(warnBadge(s.warning));
      kids.push(el('button', { class: 'ibtn', type: 'button', attrs: { 'aria-label': 'Menu for ' + name, title: 'More for ' + name, 'aria-haspopup': 'dialog', 'data-src-menu': s.key } }, [icon('dots')]));
      e.textContent = '';
      if (full) { for (const k of kids) if (k) e.append(k); }
      else e.append(el('div', { class: 'stick' }, kids.filter(Boolean)));
    }
    if (e.parentNode !== r2) r2.append(e);
  }
  for (let i = v.c0; i < v.c1; i++) {
    const c = M.cols[i];
    if (c.t !== 'c') continue;
    const e = headEl('c|' + c.id, () => el('div', { attrs: { role: 'columnheader' } }));
    const ci = c.s.channel_info && c.s.channel_info[c.c - 1];
    e.className = 'chh' + (ci && ci.unused ? ' unused' : '') + (ci && ci.available === false ? ' na' : '') + (c.hb ? ' hb' : c.sb ? ' sb' : '');
    e.style.left = RH + i * CELL + 'px';
    e.style.width = CELL + 'px';
    setAttr(e, 'aria-colindex', i + 2);
    const text = chText(c.s, c.c);
    const sig = text + '\u0001' + c.s.display_name;
    if (e.dataset.sig !== sig) {
      e.dataset.sig = sig;
      const full = c.s.display_name + ' channel ' + text;
      setAttr(e, 'title', full);
      setAttr(e, 'aria-label', full);
      const lbl = srcChannelLabel(c.s, c.c);
      e.replaceChildren(
        el('span', { class: 'vt' }, [el('span', { class: 'n', text: String(c.c) }), ci && ci.unused ? ' (empty)' : lbl ? ' ' + lbl : '']),
        el('button', { class: 'ibtn', type: 'button', tabIndex: -1, attrs: { 'aria-label': 'Name ' + full, title: 'Name this channel', 'data-ch-rename': c.s.key + '|' + c.c } }, [icon('pencil')]),
      );
    }
    if (e.parentNode !== r3) r3.append(e);
  }
  for (const [k, e] of M.headEls) if (!e.dataset.keep) { e.remove(); M.headEls.delete(k); }
  headTabStop();
}

// ------------------------------------------------------------ header keyboard (one tab stop)
// The header buttons (collapse, rename, menu, channel names) are one Tab
// stop with a roving tabindex, like the grid body: arrows move between
// them, Down from a channel header goes into the grid below it.

function headKey(b) {
  const d = b.dataset;
  return d.collapse ? 'C|' + d.collapse : d.hostRename ? 'R|' + d.hostRename : d.srcMenu ? 'M|' + d.srcMenu : d.chRename ? 'N|' + d.chRename : '';
}

function headTabStop() {
  const bs = $('mx-head').querySelectorAll('button');
  let target = null;
  if (M.headActive) for (const b of bs) if (headKey(b) === M.headActive) { target = b; break; }
  if (!target) target = $('mx-hr1') && $('mx-hr1').querySelector('button') || bs[0] || null;
  for (const b of bs) { const t = b === target ? 0 : -1; if (b.tabIndex !== t) b.tabIndex = t; }
}

function headRowButtons(n) {
  const r = $('mx-hr' + n);
  if (!r) return [];
  return [...r.querySelectorAll('button')].map((b) => ({ b, x: b.getBoundingClientRect().left + b.offsetWidth / 2 })).sort((p, q) => p.x - q.x);
}

function focusHead(b) {
  M.headActive = headKey(b);
  headTabStop();
  b.focus();
}

function onHeadKey(e) {
  const b = e.target.closest && e.target.closest('#mx-head button');
  if (!b) return;
  const hr = b.closest('[role="row"]');
  const row = hr ? +hr.getAttribute('aria-rowindex') : 0;
  if (!row) return;
  const list = headRowButtons(row);
  const k = list.findIndex((p) => p.b === b);
  const x = list[k] ? list[k].x : 0;
  const nearest = (n) => {
    const l = headRowButtons(n);
    let best = null;
    for (const p of l) if (!best || Math.abs(p.x - x) < Math.abs(best.x - x)) best = p;
    return best && best.b;
  };
  let to = null;
  switch (e.key) {
    case 'ArrowRight': to = list[k + 1] && list[k + 1].b; break;
    case 'ArrowLeft': to = list[k - 1] && list[k - 1].b; break;
    case 'Home': to = list[0] && list[0].b; break;
    case 'End': to = list[list.length - 1] && list[list.length - 1].b; break;
    case 'ArrowUp': for (let n = row - 1; n >= 1 && !to; n--) to = nearest(n); break;
    case 'ArrowDown': {
      for (let n = row + 1; n <= 3 && !to; n++) to = nearest(n);
      if (!to) {
        // Into the grid, the column under this header.
        e.preventDefault();
        const h = b.closest('[role="columnheader"]');
        const ci = h ? +h.getAttribute('aria-colindex') - 2 : 0;
        focusGrid(Math.max(0, ci));
        return;
      }
      break;
    }
    default: return;
  }
  e.preventDefault();
  if (to) focusHead(to);
}

/** Moves keyboard focus into the grid: the cell that has the tab stop, or
 *  the first visible row in column `ci`. */
function focusGrid(ci) {
  if (!M.rows.length || !M.cols.length) return;
  const sc = $('mx-scroll');
  const ri = Math.min(M.rows.length - 1, Math.floor(sc.scrollTop / CELL));
  if (ci == null) {
    if (M.active && M.rowIdx.has(M.active.input) && (M.active.col === '#pick' || M.active.col === '#pen' || M.colIdx.has(M.active.col))) {
      focusCell(M.rowIdx.get(M.active.input), M.active.col);
      return;
    }
    ci = Math.min(M.cols.length - 1, Math.floor(sc.scrollLeft / CELL));
  }
  focusCell(ri, ci);
}

function rowEl(input) {
  let r = M.rowEls.get(input);
  if (r) return r;
  r = el('div', { class: 'mr', attrs: { role: 'row' } });
  r.cells = new Map();
  r.rh = el('div', { class: 'rh', attrs: { role: 'rowheader', 'aria-colindex': 1 } });
  r.num = el('span', { class: 'inum', text: 'In ' + input });
  r.name = el('span', { class: 'iname' });
  r.pen = el('button', { class: 'ibtn', type: 'button', tabIndex: -1, attrs: { 'aria-label': 'Rename input ' + input, title: 'Rename input ' + input, 'data-in-rename': input } }, [icon('pencil')]);
  r.meter = el('span', { class: 'rmeter', attrs: { 'aria-hidden': 'true' } }, [el('i')]);
  r.pick = el('button', { class: 'pick', type: 'button', tabIndex: -1, attrs: { 'data-pick': input, 'aria-haspopup': 'dialog' } });
  r.rh.append(r.num, r.name, r.pen, r.meter, r.pick);
  r.append(r.rh);
  r.input = input;
  M.rowEls.set(input, r);
  $('mx-body').append(r);
  return r;
}

function renderBody(v) {
  const keep = new Set();
  for (let ri = v.r0; ri < v.r1; ri++) {
    const input = M.rows[ri];
    keep.add(input);
    const r = rowEl(input);
    r.style.top = ri * CELL + 'px';
    r.style.width = M.W + 'px';
    setAttr(r, 'aria-rowindex', ri + 4);
    updateRowHead(r);
    const ck = new Set();
    for (let ci = v.c0; ci < v.c1; ci++) {
      const col = M.cols[ci];
      ck.add(col.id);
      let c = r.cells.get(col.id);
      if (!c) {
        c = el('div', { class: 'c', attrs: { role: 'gridcell' } }, [el('button', { type: 'button', tabIndex: -1 })]);
        r.cells.set(col.id, c);
        r.append(c);
      }
      c.style.left = RH + ci * CELL + 'px';
      setAttr(c, 'aria-colindex', ci + 2);
      updateCell(c, input, col, ri);
    }
    for (const [id, c] of r.cells) if (!ck.has(id) && !c.contains(document.activeElement)) { c.remove(); r.cells.delete(id); }
  }
  for (const [input, r] of M.rowEls) {
    if (!keep.has(input) && !(r.contains(document.activeElement))) { r.remove(); M.rowEls.delete(input); }
  }
  ensureTabStop();
  paintPreview();
}

function updateRowHead(r) {
  const i = r.input;
  const nm = inputName(i);
  setText(r.name, nm || '-');
  r.name.classList.toggle('none', !nm);
  setAttr(r.name, 'title', nm || null);
  const rt = routeOf(i);
  r.classList.toggle('taken', !!rt);
  let t;
  if (rt) {
    const s = M.src.get(rt.source);
    t = (s ? s.display_name + ' ' + chText(s, rt.channel) : rt.source + ' ' + rt.channel);
  } else t = 'Choose source';
  setText(r.pick, t);
  r.pick.classList.toggle('none', !rt);
  // The accessible name starts with the visible text (WCAG 2.5.3).
  setAttr(r.pick, 'aria-label', rt ? t + ', source of ' + inWords(i) + ', ' + EA.stateWord(rt.state).toLowerCase() + '. Choose another source' : t + ' for ' + inWords(i) + ', not routed');
  setAttr(r.pick, 'title', rt ? 'Receives ' + routeWords(rt) + '. Click to choose another source.' : 'Choose a source for ' + inWords(i));
  setAttr(r.rh, 'aria-label', inWords(i));
  meterRow(r);
}

function stateTip(rt, s) {
  let t;
  switch (rt.state) {
    case 'receiving': t = 'Receiving'; break;
    case 'connecting': t = 'Connecting'; break;
    case 'out_of_time': t = 'Out of time: ' + (rt.error || 'audio arrives too late or too early to play.'); break;
    case 'waiting': t = 'Waiting for source: ' + (s ? s.display_name + (s.host ? ' on ' + s.host : '') + lastSeen(s) : rt.source); break;
    case 'no_audio': t = 'Connected but no audio is arriving. Check the network.'; break;
    case 'error': t = 'Error: ' + (rt.error || 'unknown'); break;
    default: t = EA.stateWord(rt.state);
  }
  if (rt.warning) t += ' Warning: ' + rt.warning;
  return t;
}

function setMark(b, st, warn, agg) {
  const sig = (st || '') + '|' + (warn ? 1 : 0) + '|' + (agg ? 1 : 0);
  if (b.dataset.m === sig) return;
  b.dataset.m = sig;
  b.textContent = '';
  setAttr(b, 'data-st', st);
  setAttr(b, 'data-warn', warn ? '1' : null);
  if (!st) return;
  if (st === 'error') b.append(icon('cross', 'm'));
  else if (agg && st === 'receiving') b.append(icon('dot', 'm dot'));
  else b.append(icon('check', 'm'));
  const badge = { waiting: 'clock', no_audio: 'tri', out_of_time: 'excl' }[st];
  if (badge) b.append(icon(badge, 'badge b-' + badge));
}

function updateCell(c, input, col, ri) {
  const b = c.firstChild;
  const rt = routeOf(input);
  c.className = 'c' + (col.t !== 'c' ? ' agg' : '') + (col.hb ? ' hb' : col.sb ? ' sb' : '') + ((input % 8 === 0) ? ' r8' : '');
  let routed = false, st = null, label, tip;
  const iw = inWords(input);
  if (col.t === 'c') {
    routed = !!rt && rt.source === col.s.key && rt.channel === col.c;
    const what = col.s.display_name + ' channel ' + chText(col.s, col.c);
    if (routed) { st = rt.state || 'connecting'; tip = stateTip(rt, col.s); label = iw + ', ' + what + ', routed, ' + tip; }
    else { label = iw + ', ' + what + ', not routed'; tip = what + ' to ' + iw; }
  } else {
    const keys = col.t === 's' ? [col.s.key] : col.srcs.map((s) => s.key);
    const name = col.t === 's' ? col.s.display_name : (col.h.local ? 'This Mac' : col.h.label);
    const n = col.t === 's' ? col.s.channels : col.srcs.reduce((a, s) => a + s.channels, 0);
    routed = !!rt && keys.includes(rt.source);
    if (routed) {
      st = rt.state || 'connecting';
      tip = iw + ' receives ' + routeWords(rt) + '. ' + stateTip(rt, M.src.get(rt.source));
      label = iw + ', from ' + name + ' (' + plural(n, 'channel') + ', collapsed): ' + routeWords(rt) + ', ' + EA.stateWord(st).toLowerCase();
    } else {
      label = iw + ', ' + name + ' (' + plural(n, 'channel') + ', collapsed), not routed';
      tip = 'Route ' + name + ' from ' + iw;
    }
  }
  setMark(b, st, routed && rt && rt.warning, col.t !== 'c');
  setAttr(b, 'aria-pressed', routed ? 'true' : 'false');
  setAttr(b, 'aria-label', label);
  setAttr(b, 'title', tip);
  setAttr(b, 'aria-disabled', M.locked ? 'true' : null);
  b.dataset.r = ri;
  b.dataset.i = input;
  b.dataset.col = col.id;
}

function meterRow(r) {
  const lv = EA.meterLevel(M.rec[r.input - 1]);
  const bar = r.meter.firstChild;
  const h = Math.round(lv.h * 20) + 'px';
  if (bar.style.height !== h) bar.style.height = h;
  const cls = lv.cls;
  if (bar.className !== cls) bar.className = cls;
}

// ------------------------------------------------------------ focus (roving tabindex)

function cellButton(input, colId) {
  const r = M.rowEls.get(input);
  if (!r) return null;
  if (colId === '#pick') return r.pick;
  if (colId === '#pen') return r.pen;
  const c = r.cells.get(colId);
  return c ? c.firstChild : null;
}

function ensureTabStop() {
  let target = M.active ? cellButton(M.active.input, M.active.col) : null;
  if (!target) {
    const vr = view();
    const ri = Math.min(M.rows.length - 1, vr.r0 + (vr.r0 > 0 ? MARGIN : 0));
    const ci = Math.min(M.cols.length - 1, vr.c0 + (vr.c0 > 0 ? MARGIN : 0));
    if (ri >= 0 && ci >= 0) target = cellButton(M.rows[ri], M.cols[ci].id);
  }
  const cur = $('mx-body').querySelectorAll('[tabindex="0"]');
  for (const x of cur) if (x !== target) x.tabIndex = -1;
  if (target && target.tabIndex !== 0) target.tabIndex = 0;
}

/** Scroll so row index ri and column index ci (or -1 for the row header) are visible. */
function scrollTo(ri, ci) {
  const sc = $('mx-scroll');
  const bodyH = sc.clientHeight - HEAD, bodyW = sc.clientWidth - RH;
  const y = ri * CELL;
  if (y < sc.scrollTop) sc.scrollTop = y;
  else if (y + CELL > sc.scrollTop + bodyH) sc.scrollTop = y + CELL - bodyH;
  if (ci >= 0) {
    const x = ci * CELL;
    if (x < sc.scrollLeft) sc.scrollLeft = x;
    else if (x + CELL > sc.scrollLeft + bodyW) sc.scrollLeft = x + CELL - bodyW;
  }
}

function focusCell(ri, colKey) {
  ri = Math.max(0, Math.min(M.rows.length - 1, ri));
  let ci = -1;
  if (typeof colKey === 'number') { ci = Math.max(0, Math.min(M.cols.length - 1, colKey)); colKey = M.cols[ci] ? M.cols[ci].id : null; }
  else if (colKey !== '#pick' && colKey !== '#pen') ci = M.colIdx.get(colKey);
  if (colKey == null) return;
  M.active = { input: M.rows[ri], col: colKey };
  scrollTo(ri, ci == null ? -1 : ci);
  render();
  const b = cellButton(M.active.input, colKey);
  if (b) { b.tabIndex = 0; b.focus({ preventScroll: true }); }
}

function onKey(e) {
  const t = e.target;
  if (!t || t.tagName !== 'BUTTON') return;
  const isCell = t.parentNode.classList.contains('c');
  const isPick = t.classList.contains('pick'), isPen = t.hasAttribute('data-in-rename');
  if (!isCell && !isPick && !isPen) return;
  const input = +(isCell ? t.dataset.i : t.closest('.mr').input);
  const ri = M.rowIdx.get(input);
  if (ri == null) return;
  const ci = isCell ? M.colIdx.get(t.dataset.col) : isPick ? -1 : -2;
  const page = Math.max(1, Math.floor(($('mx-scroll').clientHeight - HEAD) / CELL) - 1);
  const ctrl = e.ctrlKey || e.metaKey;
  const go = (r, c) => { e.preventDefault(); focusCell(r, c === -1 ? '#pick' : c === -2 ? '#pen' : c); };
  switch (e.key) {
    case 'ArrowUp': return go(ri - 1, ci);
    case 'ArrowDown': return go(ri + 1, ci);
    case 'ArrowLeft': return go(ri, ci <= -1 ? -2 : ci - 1);
    case 'ArrowRight': return go(ri, ci === -2 ? -1 : ci + 1);
    case 'Home': return go(ctrl ? 0 : ri, ctrl ? 0 : 0);
    case 'End': return go(ctrl ? M.rows.length - 1 : ri, M.cols.length - 1);
    case 'PageUp': return go(ri - page, ci);
    case 'PageDown': return go(ri + page, ci);
    case 'Delete': case 'Backspace': e.preventDefault(); clearInput(input); return;
    case 'Escape': if (M.drag) { e.preventDefault(); cancelDrag(); } return;
  }
  if (!isCell) return;
  const col = M.cols[ci];
  if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); activate(input, col, e.shiftKey && e.key === 'Enter', t); return; }
  if ((e.key === '-' || e.key === '+' || e.key === '=') && !ctrl) {
    e.preventDefault();
    const key = col.t === 'h' ? col.h.key : col.s.key;
    setCollapsed(key, e.key === '-');
    // Keep focus on the same input and the column that now stands for it.
    const id = e.key === '-' ? (col.t === 'h' ? col.id : 's|' + col.s.key) : col.t === 's' ? 'c|' + col.s.key + '|1' : col.id;
    focusCell(M.rowIdx.get(input), M.colIdx.has(id) ? id : 0);
  }
}

// ------------------------------------------------------------ actions

function deny() {
  if (!M.locked) return false;
  EA.toast('Routing is locked. Unlock it to make changes.');
  return true;
}

/** How many existing routes `plan` (input -> [key, ch] or null) replaces or removes. */
function replaced(plan) {
  let n = 0;
  for (const [i, want] of plan) {
    const rt = routeOf(i);
    if (!rt) continue;
    if (!want || rt.source !== want[0] || rt.channel !== want[1]) n++;
  }
  return n;
}

async function confirmReplace(plan, verb) {
  const n = replaced(plan);
  if (n <= 1) return true;
  return EA.confirmDlg({ title: verb === 'remove' ? 'Remove routes?' : 'Replace routes?', body: 'This ' + (verb === 'remove' ? 'removes ' : 'replaces ') + n + ' existing routes.', ok: 'Continue' });
}

/** POST /routes/batch with undo and announcement. */
async function runOps(ops, words, label) {
  try {
    const r = await EA.mutate('POST', 'routes/batch', { ops });
    if (r && Array.isArray(r.before) && r.before.length) pushUndo(r.before, label || words || 'routing change', r.routes);
    applyRoutes(r);
    const notes = r && Array.isArray(r.notes) ? r.notes : [];
    let msg = words || (r && r.changed != null ? plural(r.changed, 'route') + ' changed.' : 'Done.');
    if (r && Array.isArray(r.mapped) && r.mapped.length && !words) {
      msg = r.mapped.map((m) => { const s = M.src.get(m.source); return (s ? s.display_name : m.source) + ' ' + chRange(m.first_channel, m.count) + ' now goes to ' + inputsText(m.first_input, m.count) + '.'; }).join(' ');
    }
    if (notes.length) { EA.toast(notes.join(' ')); EA.announce(msg + ' ' + notes.join(' ')); }
    else EA.announce(msg);
    return r;
  } catch (e) {
    if (!e.handled) EA.toast(e.message, 'bad');
    return null;
  }
}

function activate(input, col, shift, btn) {
  if (deny()) return;
  if (col.t === 'c') {
    const rt = routeOf(input);
    if (shift) return mapFrom(col.s, col.c, input);
    if (rt && rt.source === col.s.key && rt.channel === col.c) return clearInput(input);
    return runOps([{ op: 'set', input, source: col.s.key, channel: col.c }], inWords(input) + ' now receives ' + col.s.display_name + ' channel ' + chText(col.s, col.c) + '.');
  }
  if (col.t === 's') return collapsedSource(input, col.s, btn);
  return collapsedHost(input, col.h, col.srcs, btn);
}

function clearInput(input) {
  if (deny()) return;
  const rt = routeOf(input);
  if (!rt) { EA.announce(inWords(input) + ' has no source.'); return; }
  return runOps([{ op: 'clear', input }], inWords(input) + ' no longer receives ' + routeWords(rt) + '.');
}

/** Plan of a 1:1 map: [inputs], count, truncated. */
function mapPlan(s, ch, input, count) {
  const R = M.data.inputs.length;
  const want = count == null ? s.channels - ch + 1 : count;
  const m = Math.max(0, Math.min(want, s.channels - ch + 1, R - input + 1));
  const plan = new Map();
  for (let j = 0; j < m; j++) plan.set(input + j, [s.key, ch + j]);
  return { plan, m, want };
}

async function mapFrom(s, ch, input, count) {
  const { plan, m, want } = mapPlan(s, ch, input, count);
  if (!m) return;
  // With "Only routed inputs" or a search on, some of the inputs this maps
  // to are not on screen: say so before routing them.
  const hidden = [...plan.keys()].filter((i) => !M.rowIdx.has(i));
  if (hidden.length) {
    const n = replaced(plan);
    const ok = await EA.confirmDlg({ title: 'Route to inputs that are hidden?', body: s.display_name + ' ' + chRange(ch, m) + ' goes to ' + inputsText(input, m) + '. The filter hides ' + (hidden.length === 1 ? 'input ' : 'inputs ') + EA.runs(hidden) + '.' + (n ? ' This replaces ' + plural(n, 'existing route') + '.' : ''), ok: 'Route' });
    if (!ok) return;
  } else if (!(await confirmReplace(plan, 'replace'))) return;
  const op = { op: 'map', source: s.key, first_channel: ch, first_input: input };
  if (count != null) op.count = count;
  return runOps([op], null, 'route ' + s.display_name + ' ' + chRange(ch, m) + (m < want ? '' : ''));
}

// --- popovers for collapsed columns, source menu

function popover(anchor, title, body, actions) {
  return new Promise((resolve) => {
    const d = el('dialog', { class: 'pop', attrs: { 'aria-label': title } });
    const box = el('form', { class: 'dlg', method: 'dialog' }, [el('h2', { text: title })].concat(body || []));
    const acts = el('div', { class: 'dlg-actions' });
    let result = null;
    for (const a of actions) {
      acts.append(el('button', { class: 'btn' + (a.primary ? ' primary' : '') + (a.danger ? ' danger' : ''), type: 'button', text: a.text, disabled: a.disabled, onclick: () => { result = a.value; d.close(); } }));
    }
    box.append(acts);
    d.append(box);
    document.body.append(d);
    d.addEventListener('close', () => { d.remove(); resolve(result); }, { once: true });
    EA.openDlg(d, acts.querySelector('.primary') || acts.firstChild);
    if (anchor) {
      const r = anchor.getBoundingClientRect();
      const w = d.offsetWidth, h = d.offsetHeight;
      d.style.left = Math.max(8, Math.min(window.innerWidth - w - 8, r.left)) + 'px';
      d.style.top = Math.max(8, r.bottom + h + 8 > window.innerHeight ? r.top - h - 6 : r.bottom + 6) + 'px';
    }
  });
}

async function collapsedSource(input, s, btn) {
  const { plan, m, want } = mapPlan(s, 1, input);
  const rt = routeOf(input);
  const fed = rt && rt.source === s.key;
  const body = [el('p', { text: 'Route ' + s.display_name + ' ' + chRange(1, m) + ' to ' + inputsText(input, m) + '?' })];
  if (m < want) body.push(el('p', { text: 'Only ' + m + ' of ' + want + ' channels fit: this Mac has ' + M.data.inputs.length + ' inputs.' }));
  const n = replaced(plan);
  if (n) body.push(el('p', { text: 'This replaces ' + plural(n, 'existing route') + '.' }));
  const acts = [{ text: 'Cancel', value: null }];
  if (fed) acts.push({ text: 'Clear ' + inWords(input), value: 'clear' });
  acts.push({ text: 'Route', value: 'route', primary: true });
  const v = await popover(btn, 'Route ' + s.display_name, body, acts);
  if (v === 'clear') return clearInput(input);
  if (v !== 'route') return;
  return runOps([{ op: 'map', source: s.key, first_channel: 1, first_input: input }], null, 'route ' + s.display_name);
}

/** The map_host plan computed in the UI from the matrix data (API order). */
function hostPlan(h, srcs, input, only) {
  const R = M.data.inputs.length;
  const lines = [];
  const plan = new Map();
  let at = input, cut = false;
  for (const s of (only || srcs)) {
    if (h.local && !s.present) continue;
    if (at > R) { cut = true; break; }
    const m = Math.min(s.channels, R - at + 1);
    for (let j = 0; j < m; j++) plan.set(at + j, [s.key, j + 1]);
    lines.push(s.display_name + (m < s.channels ? ' 1-' + m + ' of ' + s.channels : '') + ' to ' + inputsText(at, m));
    if (m < s.channels) cut = true;
    at += m;
  }
  return { lines, plan, cut };
}

async function collapsedHost(input, h, colSrcs, btn) {
  // The preview, the replace count and the op all use this one list. With
  // "Only sources in use" on, the column holds only some of the device's
  // sources, and only those are routed (map_host with `sources`).
  const srcs = colSrcs.filter((s) => !(h.local && !s.present));
  const all = h.sources.map((k) => M.src.get(k)).filter((s) => s && !(h.local && !s.present));
  const subset = srcs.length !== all.length;
  const { lines, plan, cut } = hostPlan(h, srcs, input);
  const name = h.local ? 'This Mac' : h.label;
  const body = [el('ul', { class: 'plan' }, lines.map((l) => el('li', { text: l })))];
  if (cut) body.push(el('p', { text: 'Not everything fits: this Mac has ' + M.data.inputs.length + ' inputs.' }));
  const n = replaced(plan);
  if (n) body.push(el('p', { text: 'This replaces ' + plural(n, 'existing route') + '.' }));
  if (!lines.length) body.push(el('p', { text: 'Nothing to route.' }));
  const rt = routeOf(input);
  const acts = [{ text: 'Cancel', value: null }];
  if (rt && colSrcs.some((s) => s.key === rt.source)) acts.push({ text: 'Clear ' + inWords(input), value: 'clear' });
  acts.push({ text: 'Route', value: 'route', primary: true, disabled: !lines.length });
  const v = await popover(btn, subset ? 'Route ' + name + ' sources in use' : 'Route all of ' + name, body, acts);
  if (v === 'clear') return clearInput(input);
  if (v !== 'route') return;
  const op = { op: 'map_host', host: h.key, first_input: input };
  if (subset) op.sources = srcs.map((s) => s.key);
  return runOps([op], null, 'route ' + name);
}

async function sourceMenu(key, btn) {
  const s = M.src.get(key);
  if (!s) return;
  const acts = [
    { text: 'Route 1:1 from input…', value: 'map', disabled: M.locked },
    { text: 'Rename (label)', value: 'label' },
    { text: 'Name channels…', value: 'names' },
  ];
  if (!s.local) acts.push({ text: 'Rename device…', value: 'host' });
  if (s.remembered && !s.local) acts.push({ text: 'Forget source', value: 'forget', danger: true, disabled: M.locked });
  acts.push({ text: 'Show details', value: 'details' }, { text: 'Close', value: null, primary: true });
  const v = await popover(btn, s.display_name, [el('p', { class: 'hint', text: (hostOf(s) ? (s.local ? 'This Mac' : hostOf(s).label) + ', ' : '') + plural(s.channels, 'channel') + (EA.srcWaiting(s) ? ', waiting for source' + lastSeen(s) : '') + (s.manual ? ', added by SDP' : '') })], acts);
  if (v === 'map') openMapDlg([key]);
  else if (v === 'label') renameSource(s);
  else if (v === 'names') nameChannels(s);
  else if (v === 'host') renameHost(s.host_key);
  else if (v === 'forget') forget(key);
  else if (v === 'details') details(s);
}

async function renameSource(s) {
  await EA.promptDlg({ title: 'Rename ' + s.name, label: 'Name on this Mac', value: s.label || '', max: 128, allowEmpty: true,
    hint: 'Leave empty to use the name the source announces (' + s.name + ').',
    submit: async (v) => {
      try { await EA.api('PATCH', 'sources/' + encodeURIComponent(s.key), { label: v || null }); EA.announce(v ? 'Renamed to ' + v + '.' : 'Name reset to ' + s.name + '.'); EA.refreshMatrix(); return null; }
      catch (e) { return e.message; }
    } });
}

function nameChannels(s) {
  const grid = $('dn-grid');
  setText($('dn-title'), 'Name channels of ' + s.display_name);
  const kids = [];
  for (let c = 1; c <= s.channels; c++) {
    const ci = s.channel_info[c - 1] || {};
    const user = ci.label_source === 'user' ? ci.label : '';
    const sender = ci.label_source === 'sender' ? ci.label : '';
    kids.push(el('label', null, [el('span', { text: 'Ch ' + c }), el('input', { value: user, placeholder: sender, maxLength: 32, attrs: { 'aria-label': 'Channel ' + c + ' name', 'data-c': c, 'data-orig': user } })]));
  }
  grid.replaceChildren(...kids);
  const form = $('dn-form');
  const err = $('dn-err');
  show(err, false);
  const submit = async (e) => {
    e.preventDefault();
    const labels = {};
    for (const inp of grid.querySelectorAll('input')) if (inp.value.trim() !== inp.dataset.orig) labels[inp.dataset.c] = inp.value.trim();
    if (!Object.keys(labels).length) { $('dlg-names').close(); return; }
    try {
      await EA.api('PATCH', 'sources/' + encodeURIComponent(s.key), { channel_labels: labels });
      $('dlg-names').close();
      EA.announce('Saved channel names of ' + s.display_name + '.');
      EA.refreshMatrix();
    } catch (x) { setText(err, x.message); show(err, true); }
  };
  form.onsubmit = submit;
  $('dn-cancel').onclick = () => $('dlg-names').close();
  EA.openDlg($('dlg-names'), grid.querySelector('input'));
}

async function renameChannel(key, c) {
  const s = M.src.get(key);
  if (!s) return;
  const ci = s.channel_info[c - 1] || {};
  await EA.promptDlg({ title: 'Name ' + s.display_name + ' channel ' + c, label: 'Channel name', value: ci.label_source === 'user' ? ci.label : '', placeholder: ci.label_source === 'sender' ? ci.label : '', max: 32, allowEmpty: true,
    hint: 'Shown on this Mac only. Leave empty to use the name from the sender.',
    submit: async (v) => {
      try { await EA.api('PATCH', 'sources/' + encodeURIComponent(key), { channel_labels: { [c]: v } }); EA.refreshMatrix(); return null; }
      catch (e) { return e.message; }
    } });
}

async function renameHost(key) {
  const h = M.host.get(key);
  if (!h) return;
  await EA.promptDlg({ title: 'Rename ' + h.label, label: 'Device name on this Mac', value: h.custom_label ? h.label : '', placeholder: h.auto_label, max: 64, allowEmpty: true,
    hint: 'Leave empty to use the automatic name (' + h.auto_label + ').',
    submit: async (v) => {
      try { await EA.api('PATCH', 'hosts/' + encodeURIComponent(key), { label: v || null }); EA.announce(v ? 'Device renamed to ' + v + '.' : 'Device name reset.'); EA.refreshMatrix(); return null; }
      catch (e) { return e.message; }
    } });
}

async function renameInput(input) {
  const r = M.rowEls.get(input);
  if (!r || r.querySelector('.rename')) return;
  const inp = el('input', { class: 'rename', value: inputName(input), maxLength: 32, attrs: { 'aria-label': 'Name of input ' + input } });
  r.name.hidden = true;
  r.name.after(inp);
  inp.focus();
  inp.select();
  let done = false;
  const finish = async (save) => {
    if (done) return;
    done = true;
    const v = inp.value.trim();
    inp.remove();
    r.name.hidden = false;
    focusCell(M.rowIdx.get(input), '#pick');
    if (!save || v === inputName(input)) return;
    try { await EA.saveName('inputs', input, v); EA.announce('Input ' + input + (v ? ' named ' + v + '.' : ' name removed.')); EA.refreshMatrix(); }
    catch (e) { EA.toast(e.message, 'bad'); }
  };
  inp.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Enter') { e.preventDefault(); finish(true); }
    else if (e.key === 'Escape') { e.preventDefault(); finish(false); }
  });
  inp.addEventListener('blur', () => finish(true));
}

async function forget(key) {
  const s = M.src.get(key);
  if (!s) return;
  const n = M.data.inputs.filter((i) => i.route && i.route.source === key).length;
  const ok = await EA.confirmDlg({ title: 'Forget ' + s.display_name + '?', body: 'Forget ' + s.display_name + '? ' + (n ? 'Its ' + plural(n, 'route') + (n === 1 ? ' is' : ' are') + ' removed.' : 'It has no routes.'), ok: 'Forget', danger: true });
  if (!ok) return;
  try {
    const r = await EA.mutate('DELETE', 'sources/' + encodeURIComponent(key), {});
    if (r && Array.isArray(r.before) && r.before.length) pushUndo(r.before, 'forget ' + s.display_name, []);
    EA.announce('Forgot ' + s.display_name + '.');
  } catch (e) { if (!e.handled) EA.toast(e.message, 'bad'); }
  EA.refreshMatrix();
}

async function details(s) {
  let disc = [];
  try { disc = await EA.api('GET', 'discovered'); } catch (_) { disc = []; }
  const mine = (Array.isArray(disc) ? disc : []).filter((x) => x.source_key === s.key);
  const h = hostOf(s);
  const rows = [
    ['Device', s.local ? 'This Mac' : h ? h.label : s.host],
    ['Kind', s.kind === 'etheraudio' ? 'EtherAudio send' : 'AES67 stream (Dante or other device)'],
    ['Channels', String(s.channels)],
    ['State', EA.srcWaiting(s) ? 'Waiting for source' + lastSeen(s) : EA.stateWord(s.state) + (s.present ? '' : ' (from the stored SDP; the source does not announce itself)')],
    ['Packet time', s.packet_time_ms + ' ms'],
    ['Minimum receive buffer', s.min_rx_latency_ms + ' ms'],
    ['Clock', s.clock === 'same' ? 'Same clock as this Mac' : s.clock === 'different' ? 'Different clock leader' : 'Unknown'],
    ['Sender address', s.origin_ip || '-'],
  ];
  const gm = mine.map((x) => x.refclk_gm).filter(Boolean);
  if (gm.length) rows.push(['Clock leader (PTP)', [...new Set(gm)].join(', ')]);
  rows.push(['Network streams', s.streams.map((p) => p.name + ': ' + p.dest + ':' + p.port + (p.present ? '' : ' (not announced)')).join('; ') || '-']);
  rows.push(['Key', s.key]);
  const body = $('di-body');
  setText($('di-title'), s.display_name);
  body.replaceChildren(el('dl', { class: 'facts' }, rows.flatMap(([k, v]) => [el('dt', { text: k }), el('dd', { text: v })])));
  for (const x of mine) body.append(el('details', null, [el('summary', { text: 'SDP of ' + x.name }), el('pre', { class: 'mono', text: x.sdp })]));
  EA.openDlg($('dlg-info'));
}

// ------------------------------------------------------------ source picker (row header)

let pickInput = 0, pickOpts = [], pickActive = -1;
function openPicker(input) {
  pickInput = input;
  setText($('dp-title'), 'Choose source for ' + inWords(input));
  $('dp-search').value = '';
  fillPicker();
  EA.openDlg($('dlg-picker'), $('dp-search'));
}
function fillPicker() {
  const q = $('dp-search').value.trim().toLowerCase();
  const list = $('dp-list');
  const rt = routeOf(pickInput);
  pickOpts = [];
  const kids = [];
  const opt = (id, text, val, n, side) => {
    const o = el('li', { id, attrs: { role: 'option', 'aria-selected': 'false', 'data-k': pickOpts.length } }, [n != null ? el('span', { class: 'n', text: n }) : null, el('span', { text }), side ? el('span', { class: 's', text: side }) : null]);
    pickOpts.push({ el: o, val });
    return o;
  };
  if (!q || 'no source'.includes(q)) kids.push(el('li', { attrs: { role: 'presentation' } }, [el('ul', { attrs: { role: 'group', 'aria-label': 'None' } }, [opt('dp-none', 'No source', null, null, rt ? 'clears ' + inWords(pickInput) : 'current')])]));
  for (const h of M.data.hosts) {
    const hl = h.local ? 'This Mac' : h.label;
    for (const k of h.sources) {
      const s = M.src.get(k);
      if (!s) continue;
      const items = [];
      for (let c = 1; c <= s.channels; c++) {
        const text = hl + ' / ' + s.display_name + ' / ' + chText(s, c);
        if (q && !text.toLowerCase().includes(q)) continue;
        const cur = rt && rt.source === k && rt.channel === c;
        items.push(opt('dp-' + pickOpts.length, s.display_name + ' ' + (srcChannelLabel(s, c) || ''), [k, c], String(c), cur ? 'current' : EA.srcWaiting(s) ? 'waiting' : ''));
      }
      if (items.length) kids.push(el('li', { attrs: { role: 'presentation' } }, [el('div', { class: 'grp', attrs: { 'aria-hidden': 'true' }, text: hl + ' / ' + s.display_name }), el('ul', { attrs: { role: 'group', 'aria-label': hl + ' / ' + s.display_name } }, items)]));
    }
  }
  if (!pickOpts.length) kids.push(el('li', { class: 'grp', attrs: { role: 'presentation' }, text: 'No matches' }));
  list.replaceChildren(...kids);
  let start = 0;
  if (!q && rt) { const k = pickOpts.findIndex((o) => o.val && o.val[0] === rt.source && o.val[1] === rt.channel); if (k >= 0) start = k; }
  setPick(pickOpts.length ? start : -1);
}
function setPick(k) {
  if (pickActive >= 0 && pickOpts[pickActive]) setAttr(pickOpts[pickActive].el, 'aria-selected', 'false');
  pickActive = k;
  const inp = $('dp-search');
  if (k >= 0 && pickOpts[k]) {
    setAttr(pickOpts[k].el, 'aria-selected', 'true');
    setAttr(inp, 'aria-activedescendant', pickOpts[k].el.id);
    pickOpts[k].el.scrollIntoView({ block: 'nearest' });
  } else setAttr(inp, 'aria-activedescendant', null);
}
async function choosePick(k) {
  const o = pickOpts[k];
  if (!o) return;
  $('dlg-picker').close();
  if (deny()) return;
  const input = pickInput;
  if (!o.val) return clearInput(input);
  const [key, c] = o.val;
  const s = M.src.get(key);
  await runOps([{ op: 'set', input, source: key, channel: c }], inWords(input) + ' now receives ' + (s ? s.display_name + ' channel ' + chText(s, c) : key) + '.');
  const ri = M.rowIdx.get(input);
  if (ri != null) focusCell(ri, '#pick');
}

// ------------------------------------------------------------ Route 1:1 and Clear dialogs

function lowestFree() {
  for (const i of M.data.inputs) if (!i.route) return i.input;
  return 1;
}
let mapSel = new Set();
function openMapDlg(preselect) {
  if (deny()) return;
  mapSel = new Set(preselect || []);
  const box = $('dm-sources');
  const kids = [];
  for (const h of M.data.hosts) {
    const srcs = h.sources.map((k) => M.src.get(k)).filter((s) => s && !(h.local && !s.present));
    if (!srcs.length) continue;
    const hl = h.local ? 'This Mac' : h.label;
    const hb = el('input', { type: 'checkbox', attrs: { 'data-host': h.key } });
    kids.push(el('label', { class: 'ck-host' }, [hb, hl]));
    for (const s of srcs) {
      kids.push(el('label', { class: 'ck-src' }, [el('input', { type: 'checkbox', checked: mapSel.has(s.key), attrs: { 'data-src': s.key, 'data-of': h.key } }), s.display_name + ' (' + plural(s.channels, 'channel') + (EA.srcWaiting(s) ? ', waiting' : '') + ')']));
    }
  }
  box.replaceChildren(...kids);
  syncHostChecks();
  $('dm-input').max = M.data.inputs.length;
  $('dm-input').value = lowestFree();
  $('dm-ch').value = 1;
  $('dm-count').value = '';
  show($('dm-err'), false);
  mapPreview();
  EA.openDlg($('dlg-map'), box.querySelector('input:checked') || box.querySelector('input'));
}
function syncHostChecks() {
  const box = $('dm-sources');
  for (const hb of box.querySelectorAll('[data-host]')) {
    const mine = [...box.querySelectorAll('[data-of="' + CSS.escape(hb.dataset.host) + '"]')];
    const n = mine.filter((x) => x.checked).length;
    hb.checked = n > 0 && n === mine.length;
    hb.indeterminate = n > 0 && n < mine.length;
  }
}
function mapSelection() {
  const out = [];
  for (const h of M.data.hosts) for (const k of h.sources) if (mapSel.has(k) && M.src.get(k)) out.push(M.src.get(k));
  return out;
}
/** Ops and preview text of the Route 1:1 dialog. */
function mapOps() {
  const srcs = mapSelection();
  const R = M.data.inputs.length;
  const first = Math.floor(+$('dm-input').value);
  if (!srcs.length) return { error: 'Tick at least one source.' };
  if (!(first >= 1 && first <= R)) return { error: 'The first input must be between 1 and ' + R + '.' };
  if (srcs.length === 1) {
    const s = srcs[0];
    const ch = Math.floor(+$('dm-ch').value || 1);
    const cnt = $('dm-count').value === '' ? null : Math.floor(+$('dm-count').value);
    if (!(ch >= 1 && ch <= s.channels)) return { error: s.display_name + ' has ' + plural(s.channels, 'channel') + '; the first channel must be between 1 and ' + s.channels + '.' };
    if (cnt != null && !(cnt >= 1)) return { error: 'The number of channels must be at least 1.' };
    const { plan, m, want } = mapPlan(s, ch, first, cnt);
    const op = { op: 'map', source: s.key, first_channel: ch, first_input: first };
    if (cnt != null) op.count = cnt;
    const lines = [s.display_name + ' ' + chRange(ch, m) + ' to ' + inputsText(first, m)];
    return { ops: [op], lines, plan, cut: m < want ? 'Only ' + m + ' of ' + want + ' channels fit: this Mac has ' + R + ' inputs.' : '' };
  }
  const hosts = new Set(srcs.map((s) => s.host_key));
  const plan = new Map(), lines = [], ops = [];
  let at = first, cut = '';
  for (const s of srcs) {
    if (at > R) { cut = 'Not everything fits: this Mac has ' + R + ' inputs.'; break; }
    const m = Math.min(s.channels, R - at + 1);
    for (let j = 0; j < m; j++) plan.set(at + j, [s.key, j + 1]);
    lines.push(s.display_name + ' ' + chRange(1, m) + ' to ' + inputsText(at, m));
    if (m < s.channels) cut = 'Not everything fits: this Mac has ' + R + ' inputs.';
    ops.push({ op: 'map', source: s.key, first_channel: 1, first_input: at });
    at += m;
  }
  if (hosts.size === 1) return { ops: [{ op: 'map_host', host: srcs[0].host_key, first_input: first, sources: srcs.map((s) => s.key) }], lines, plan, cut };
  return { ops, lines, plan, cut };
}
function mapPreview() {
  const one = mapSelection().length === 1;
  show($('dm-ch-wrap'), one);
  show($('dm-count-wrap'), one);
  const r = mapOps();
  const pv = $('dm-preview');
  if (r.error) { pv.textContent = r.error; $('dm-ok').disabled = true; return; }
  $('dm-ok').disabled = false;
  const n = replaced(r.plan);
  pv.replaceChildren(el('ul', null, r.lines.map((l) => el('li', { text: l }))), n ? el('p', { text: 'Replaces ' + plural(n, 'existing route') + '.' }) : '', r.cut ? el('p', { text: r.cut }) : '');
}
async function submitMap(e) {
  e.preventDefault();
  const r = mapOps();
  if (r.error) { setText($('dm-err'), r.error); show($('dm-err'), true); return; }
  $('dlg-map').close();
  if (!(await confirmReplace(r.plan, 'replace'))) return;
  await runOps(r.ops, null, 'route 1:1');
}

function openClearDlg() {
  if (deny()) return;
  const R = M.data.inputs.length;
  $('dcl-from').max = R; $('dcl-to').max = R;
  const routed = M.data.inputs.filter((i) => i.route).map((i) => i.input);
  $('dcl-from').value = routed.length ? routed[0] : 1;
  $('dcl-to').value = routed.length ? routed[routed.length - 1] : R;
  const used = [];
  for (const s of M.data.sources) if (M.data.inputs.some((i) => i.route && i.route.source === s.key)) used.push(s);
  $('dcl-source').replaceChildren(...used.map((s) => el('option', { value: s.key, text: s.display_name + (s.local ? ' (This Mac)' : s.host ? ' (' + s.host + ')' : '') })));
  $('dcl-form').querySelector('[value="range"]').checked = true;
  clearPreview();
  EA.openDlg($('dlg-clear'), $('dcl-from'));
}
function clearOps() {
  const mode = $('dcl-form').querySelector('[name="dcl"]:checked').value;
  const R = M.data.inputs.length;
  if (mode === 'all') return { ops: [{ op: 'clear_all' }], n: M.data.inputs.filter((i) => i.route).length, mode };
  if (mode === 'source') {
    const k = $('dcl-source').value;
    if (!k) return { error: 'No source has routes.' };
    return { ops: [{ op: 'clear_source', source: k }], n: M.data.inputs.filter((i) => i.route && i.route.source === k).length, mode };
  }
  const a = Math.floor(+$('dcl-from').value), b = Math.floor(+$('dcl-to').value);
  if (!(a >= 1 && b >= a && b <= R)) return { error: 'Choose inputs between 1 and ' + R + ', the first not above the last.' };
  return { ops: [{ op: 'clear', input: a, count: b - a + 1 }], n: M.data.inputs.filter((i) => i.route && i.input >= a && i.input <= b).length, mode };
}
function clearPreview() {
  const r = clearOps();
  setText($('dcl-preview'), r.error || (r.n ? 'This removes ' + plural(r.n, 'existing route') + '.' : 'Nothing to clear.'));
  $('dcl-ok').disabled = !!r.error || !r.n;
}
async function submitClear(e) {
  e.preventDefault();
  const r = clearOps();
  if (r.error || !r.n) return;
  $('dlg-clear').close();
  if (r.mode === 'all' && !(await EA.confirmDlg({ title: 'Clear all routes?', body: 'Clear all ' + plural(r.n, 'route') + '?', ok: 'Clear all', danger: true }))) return;
  await runOps(r.ops, 'Removed ' + plural(r.n, 'route') + '.', 'clear ' + plural(r.n, 'route'));
}

// ------------------------------------------------------------ undo

/** Records an undo step. `before` is the mutation's list of changed inputs
 *  with their old routes; `after` (optional) is the full route list the
 *  mutation left (an array of {input, source, channel}), so Undo can check
 *  later that those inputs were not changed again since. Steps do not depend
 *  on the config revision: any other change (a rename, a send edit, another
 *  undo) leaves them usable as long as their own inputs are as they were. */
function pushUndo(before, label, after) {
  const ops = before.map((b) => (b.source != null ? { op: 'set', input: b.input, source: b.source, channel: b.channel } : { op: 'clear', input: b.input }));
  let want = null;
  if (Array.isArray(after)) {
    const by = new Map(after.map((x) => [x.input, x]));
    want = before.map((b) => { const x = by.get(b.input); return [b.input, x ? x.source + '\u0001' + x.channel : null]; });
  }
  M.undo.push({ ops, want, label: label || 'routing change' });
  while (M.undo.length > 20) M.undo.shift();
  setUndoState();
}

/** Drops the undo steps that would route from source `key` (a deleted send). */
function dropUndoFor(key) {
  if (!key) return;
  M.undo = M.undo.filter((u) => !u.ops.some((o) => o.source === key));
  setUndoState();
}

/** Inputs of undo step `u` whose route differs from what the step left. */
function movedSince(u, inputs) {
  if (!u.want) return [];
  const out = [];
  for (const [i, w] of u.want) {
    const r = inputs[i - 1] && inputs[i - 1].route;
    const now = r ? r.source + '\u0001' + r.channel : null;
    if (now !== w) out.push(i);
  }
  return out;
}

async function undo() {
  if (deny()) return;
  const u = M.undo.pop();
  setUndoState();
  if (!u) { EA.announce('Nothing to undo.'); return; }
  // Check against the engine's current routes, then send with that
  // revision. A 409 means something changed in between: check again.
  for (let tries = 0; tries < 3; tries++) {
    let m;
    try { m = await EA.api('GET', 'matrix'); } catch (e) { M.undo.push(u); setUndoState(); EA.toast(e.message, 'bad'); return; }
    const moved = movedSince(u, Array.isArray(m.inputs) ? m.inputs : []);
    if (moved.length) {
      EA.toast((moved.length === 1 ? 'Input ' : 'Inputs ') + EA.runs(moved) + (moved.length === 1 ? ' has' : ' have') + ' changed since then, so "' + u.label + '" cannot be undone.');
      setUndoState();
      return;
    }
    try {
      const r = await EA.mutate('POST', 'routes/batch', { ops: u.ops, if_revision: m.config_revision }, { quiet: true });
      applyRoutes(r);
      EA.announce('Undone: ' + u.label + '.');
      setUndoState();
      return;
    } catch (e) {
      if (e.status === 409 && !(e.data && (e.data.confirm || e.data.conflicts))) continue;
      if (e.status === 423) M.undo.push(u);
      else if (!e.handled) EA.toast(e.message, 'bad');
      setUndoState();
      return;
    }
  }
  M.undo.push(u);
  setUndoState();
  EA.toast('Routing is changing right now. Try Undo again in a moment.');
}

// ------------------------------------------------------------ pointer: clicks and drags

function cellAt(x, y) {
  const sc = $('mx-scroll');
  const r = sc.getBoundingClientRect();
  const cx = x - r.left + sc.scrollLeft - RH, cy = y - r.top + sc.scrollTop - HEAD;
  return { ci: Math.floor(cx / CELL), ri: Math.floor(cy / CELL) };
}

function onPointerDown(e) {
  if (e.button !== 0) return;
  const b = e.target.closest('.c > button');
  if (!b || M.locked) return;
  const col = M.cols[M.colIdx.get(b.dataset.col)];
  if (!col || col.t !== 'c') return;
  M.drag = { x: e.clientX, y: e.clientY, px: e.clientX, py: e.clientY, ri: +b.dataset.r, ci: M.colIdx.get(b.dataset.col), col, input: +b.dataset.i, on: false, plan: null };
  window.addEventListener('pointermove', onPointerMove);
  window.addEventListener('pointerup', onPointerUp, { once: true });
}

function dragPlan(d) {
  const { ri, ci } = cellAt(d.px, d.py);
  const dr = ri - d.ri, dc = ci - d.ci;
  const s = d.col.s, ch0 = d.col.c;
  if (dr >= 1 && dc >= 1) {
    // 1:1 along the diagonal of the rows and columns on screen. With a
    // filter on, those need not be consecutive inputs or channels: pair the
    // visible rows with the visible channels of this source, never a hidden
    // input or channel.
    const want = Math.max(dr, dc) + 1;
    const pairs = [];
    for (let j = 0; j < want; j++) {
      const input = M.rows[d.ri + j], col = M.cols[d.ci + j];
      if (input == null || !col || col.t !== 'c' || col.s.key !== s.key) break;
      pairs.push([input, col.c]);
    }
    const len = pairs.length;
    const cells = pairs.map(([i, c]) => [i, 'c|' + s.key + '|' + c]);
    const straight = pairs.every(([i, c], j) => i === d.input + j && c === ch0 + j);
    if (straight) return { kind: 'map', len, cells, pairs, text: s.display_name + ' ' + chRange(ch0, len) + ' to ' + inputsText(d.input, len) };
    return { kind: 'pairs', len, cells, pairs, text: s.display_name + ' ' + EA.runs(pairs.map((p) => p[1])) + ' to inputs ' + EA.runs(pairs.map((p) => p[0])) + ' (the rows shown)' };
  }
  if (dr >= 1 && dc === 0) {
    const inputs = M.rows.slice(d.ri, Math.min(M.rows.length, ri + 1));
    const cells = inputs.map((i) => [i, d.col.id]);
    const label = srcChannelLabel(s, ch0);
    return { kind: 'fan', inputs, cells, text: s.display_name + ' ' + ch0 + (label ? ' ' + label : '') + ' to inputs ' + EA.runs(inputs) };
  }
  return { kind: 'none', cells: [], text: 'Release to cancel' };
}

function onPointerMove(e) {
  const d = M.drag;
  if (!d) return;
  d.px = e.clientX; d.py = e.clientY;
  if (!d.on && Math.hypot(d.px - d.x, d.py - d.y) < DRAG_PX) return;
  if (!d.on) { d.on = true; document.body.classList.add('dragging'); autoScroll(); }
  updateDrag();
}

function updateDrag() {
  const d = M.drag;
  d.plan = dragPlan(d);
  const line = $('mx-drag');
  setText(line, d.plan.text);
  show(line, true);
  paintPreview();
}

function paintPreview() {
  for (const c of $('mx-body').querySelectorAll('.c.pv')) c.classList.remove('pv');
  const d = M.drag;
  if (!d || !d.on || !d.plan) return;
  for (const [i, id] of d.plan.cells) {
    const r = M.rowEls.get(i);
    const c = r && r.cells.get(id);
    if (c) c.classList.add('pv');
  }
}

function autoScroll() {
  const d = M.drag;
  if (!d || !d.on) return;
  const sc = $('mx-scroll');
  const r = sc.getBoundingClientRect();
  const speed = (dist) => (dist >= EDGE ? 0 : ((EDGE - Math.max(0, dist)) / EDGE) * EDGE_SPEED);
  const left = r.left + RH, top = r.top + HEAD;
  const vx = speed(r.right - d.px) - speed(d.px - left);
  const vy = speed(r.bottom - d.py) - speed(d.py - top);
  if (vx || vy) {
    sc.scrollLeft += vx;
    sc.scrollTop += vy;
    render();
    updateDrag();
  }
  d.raf = requestAnimationFrame(autoScroll);
}

function endDrag() {
  const d = M.drag;
  M.drag = null;
  window.removeEventListener('pointermove', onPointerMove);
  if (d && d.raf) cancelAnimationFrame(d.raf);
  document.body.classList.remove('dragging');
  show($('mx-drag'), false);
  paintPreview();
  return d;
}
function cancelDrag() { const d = endDrag(); if (d && d.on) { M.cancelled = true; EA.announce('Drag cancelled.'); } }

async function onPointerUp() {
  const cancelled = M.cancelled;
  M.cancelled = false;
  const d = M.drag ? endDrag() : null;
  if (!cancelled && (!d || !d.on)) return;
  // The click that follows this pointerup belongs to the drag.
  M.suppress = true;
  setTimeout(() => { M.suppress = false; }, 0);
  if (cancelled) return;
  const p = d.plan;
  if (!p || p.kind === 'none') return;
  if (p.kind === 'map') {
    const { plan } = mapPlan(d.col.s, d.col.c, d.input, p.len);
    if (!(await confirmReplace(plan, 'replace'))) return;
    await runOps([{ op: 'map', source: d.col.s.key, first_channel: d.col.c, first_input: d.input, count: p.len }], null, 'route ' + p.text);
  } else if (p.kind === 'pairs') {
    const plan = new Map(p.pairs.map(([i, c]) => [i, [d.col.s.key, c]]));
    if (!(await confirmReplace(plan, 'replace'))) return;
    await runOps(p.pairs.map(([i, c]) => ({ op: 'set', input: i, source: d.col.s.key, channel: c })), p.text + '.', 'route ' + p.text);
  } else {
    const plan = new Map(p.inputs.map((i) => [i, [d.col.s.key, d.col.c]]));
    if (!(await confirmReplace(plan, 'replace'))) return;
    await runOps(p.inputs.map((i) => ({ op: 'set', input: i, source: d.col.s.key, channel: d.col.c })), p.text + '.', p.text);
  }
}

function onClick(e) {
  const t = e.target;
  const b = t.closest('button');
  if (!b) return;
  if (b.parentNode.classList.contains('c')) {
    if (M.suppress) { M.suppress = false; return; }
    if (e.detail === 0) return; // keyboard activation is handled in onKey
    const ci = M.colIdx.get(b.dataset.col);
    M.active = { input: +b.dataset.i, col: b.dataset.col };
    ensureTabStop();
    activate(+b.dataset.i, M.cols[ci], e.shiftKey, b);
    return;
  }
  if (b.dataset.pick) { M.active = { input: +b.dataset.pick, col: '#pick' }; ensureTabStop(); openPicker(+b.dataset.pick); return; }
  if (b.dataset.inRename) { renameInput(+b.dataset.inRename); }
}

function onHeadClick(e) {
  const b = e.target.closest('button');
  if (!b) return;
  if (b.dataset.collapse) { setCollapsed(b.dataset.collapse, b.getAttribute('aria-expanded') === 'true', b.dataset.collapse); return; }
  if (b.dataset.hostRename) { renameHost(b.dataset.hostRename); return; }
  if (b.dataset.srcMenu) { sourceMenu(b.dataset.srcMenu, b); return; }
  if (b.dataset.chRename) { const k = b.dataset.chRename.lastIndexOf('|'); renameChannel(b.dataset.chRename.slice(0, k), +b.dataset.chRename.slice(k + 1)); }
}

function setCollapsed(key, on, refocusKey) {
  loadCollapsed();
  M.collapsed[key] = !!on;
  saveCollapsed();
  relayout();
  EA.announce((on ? 'Collapsed ' : 'Expanded ') + ((M.host.get(key) || {}).label || (M.src.get(key) || {}).display_name || '') + '.');
  if (refocusKey) {
    const b = $('mx-head').querySelector('[data-collapse="' + CSS.escape(refocusKey) + '"]');
    if (b) b.focus();
  }
}

function onHover(e) {
  const hi = $('mx-colhi');
  if (M.drag && M.drag.on) return;
  const b = e.target.closest && e.target.closest('.c');
  if (!b) { hi.hidden = true; return; }
  const ci = M.colIdx.get(b.firstChild.dataset.col);
  hi.hidden = false;
  hi.style.left = RH + ci * CELL + 'px';
  hi.style.height = M.H + 'px';
}

// ------------------------------------------------------------ public

function init() {
  loadCollapsed();
  const body = $('mx-body');
  body.append(el('div', { id: 'mx-colhi', class: 'colhi', hidden: true, attrs: { 'aria-hidden': 'true' } }));
  body.addEventListener('keydown', onKey);
  body.addEventListener('click', onClick);
  body.addEventListener('dblclick', (e) => { const r = e.target.closest('.iname'); if (r) renameInput(r.closest('.mr').input); });
  body.addEventListener('pointerdown', onPointerDown);
  body.addEventListener('pointermove', onHover);
  body.addEventListener('focusin', (e) => {
    const b = e.target;
    if (b.dataset && b.dataset.col) M.active = { input: +b.dataset.i, col: b.dataset.col };
    else if (b.classList && b.classList.contains('pick')) M.active = { input: b.closest('.mr').input, col: '#pick' };
    else if (b.dataset && b.dataset.inRename) M.active = { input: +b.dataset.inRename, col: '#pen' };
    ensureTabStop();
  });
  $('mx-head').addEventListener('click', onHeadClick);
  $('mx-head').addEventListener('keydown', onHeadKey);
  $('mx-head').addEventListener('focusin', (e) => { const b = e.target.closest && e.target.closest('button'); if (b && headKey(b) !== M.headActive) { M.headActive = headKey(b); headTabStop(); } });
  $('mx-skip').addEventListener('click', () => focusGrid());
  $('mx-view').addEventListener('click', () => {
    const open = $('mx-bar').classList.toggle('view-open');
    setAttr($('mx-view'), 'aria-expanded', open ? 'true' : 'false');
  });
  const sc = $('mx-scroll');
  sc.addEventListener('scroll', schedule, { passive: true });
  sc.addEventListener('pointerenter', () => { M.over = true; });
  sc.addEventListener('pointerleave', () => { M.over = false; $('mx-colhi').hidden = true; });
  if (window.ResizeObserver) new ResizeObserver(schedule).observe(sc);
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && M.drag) { e.preventDefault(); cancelDrag(); return; }
    if (EA.inText() || EA.anyDialogOpen()) return;
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && (e.key === 'z' || e.key === 'Z')) {
      if (EA.state.tab !== 'receive') return;
      e.preventDefault(); undo(); return;
    }
    if (e.key === '/' && EA.state.tab === 'receive') { e.preventDefault(); $('mx-search').focus(); }
    if ((e.key === 'g' || e.key === 'G') && !e.ctrlKey && !e.metaKey && !e.altKey && EA.state.tab === 'receive' && !$('mx-scroll').hidden) { e.preventDefault(); focusGrid(); }
  });
  $('mx-search').addEventListener('input', () => { M.filter.q = $('mx-search').value; relayout(); });
  $('mx-search').addEventListener('keydown', (e) => { if (e.key === 'Escape' && $('mx-search').value) { e.preventDefault(); $('mx-search').value = ''; M.filter.q = ''; relayout(); } });
  const tog = (id, k) => $(id).addEventListener('change', () => { M.filter[k] = $(id).checked; relayout(); });
  tog('mx-only-routed', 'onlyRouted'); tog('mx-only-used', 'onlyUsed'); tog('mx-show-local', 'showLocal');
  const chips = $('mx-chips');
  chips.addEventListener('click', (e) => { const b = e.target.closest('.chip'); if (b) { M.filter.host = b.dataset.host; relayout(); b.focus(); } });
  chips.addEventListener('keydown', (e) => {
    const list = [...chips.children];
    const i = list.indexOf(document.activeElement);
    const j = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: list.length - 1 }[e.key];
    if (i < 0 || j === undefined) return;
    e.preventDefault();
    const b = list[(j + list.length) % list.length];
    M.filter.host = b.dataset.host; relayout();
    const nb = chips.querySelector('[data-host="' + CSS.escape(b.dataset.host) + '"]');
    if (nb) nb.focus();
  });
  $('mx-update-btn').addEventListener('click', relayout);
  $('mx-map').addEventListener('click', () => {
    const c = M.active && M.cols[M.colIdx.get(M.active.col)];
    openMapDlg(c && c.s ? [c.s.key] : []);
  });
  $('mx-clear').addEventListener('click', openClearDlg);
  $('mx-undo').addEventListener('click', undo);
  // Picker dialog.
  $('dp-search').addEventListener('input', fillPicker);
  $('dp-search').addEventListener('keydown', (e) => {
    const n = pickOpts.length;
    if (!n) return;
    const page = 10;
    const k = { ArrowDown: pickActive + 1, ArrowUp: pickActive - 1, PageDown: pickActive + page, PageUp: pickActive - page }[e.key];
    if (k !== undefined) { e.preventDefault(); setPick(Math.max(0, Math.min(n - 1, k))); }
    else if (e.key === 'Enter') { e.preventDefault(); choosePick(pickActive); }
  });
  $('dp-list').addEventListener('click', (e) => { const o = e.target.closest('[role="option"]'); if (o) choosePick(+o.dataset.k); });
  $('dp-cancel').addEventListener('click', () => $('dlg-picker').close());
  // Route 1:1 dialog.
  $('dm-sources').addEventListener('change', (e) => {
    const t = e.target;
    if (t.dataset.host) {
      for (const x of $('dm-sources').querySelectorAll('[data-of="' + CSS.escape(t.dataset.host) + '"]')) { x.checked = t.checked; if (t.checked) mapSel.add(x.dataset.src); else mapSel.delete(x.dataset.src); }
    } else if (t.dataset.src) { if (t.checked) mapSel.add(t.dataset.src); else mapSel.delete(t.dataset.src); }
    syncHostChecks();
    mapPreview();
  });
  for (const id of ['dm-input', 'dm-ch', 'dm-count']) $(id).addEventListener('input', mapPreview);
  $('dm-form').addEventListener('submit', submitMap);
  $('dm-cancel').addEventListener('click', () => $('dlg-map').close());
  $('dcl-form').addEventListener('input', clearPreview);
  $('dcl-form').addEventListener('change', clearPreview);
  $('dcl-form').addEventListener('submit', submitClear);
  $('dcl-cancel').addEventListener('click', () => $('dlg-clear').close());
}

EA.matrix = {
  init,
  update,
  shown() { render(); },
  hasRows() { return M.rowEls.size > 0; },
  meters(rec) { M.rec = rec; for (const r of M.rowEls.values()) meterRow(r); },
  setLocked(on) { if (M.locked === on) return; M.locked = on; setUndoState(); if (M.data) render(); },
  pushUndo,
  dropUndoFor,
  forget,
  _state: M,
};
})();
