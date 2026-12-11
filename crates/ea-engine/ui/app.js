// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Routing UI for the engine's JSON API (SPEC 7). DOM via textContent only
// (SAP names and OS errors are untrusted); tables reconciled by id (polls
// never steal focus); polling pauses while hidden.

(function () {
'use strict';

const API = '/api/v1/';
const MAX_CH = 64;
const POLL_STATUS_MS = 1000;
const POLL_DISC_MS = 2000;
const POLL_METERS_MS = 250;
const REQ_TIMEOUT_MS = 4000;
const METER_FLOOR_DB = -60; // bottom of the bar scale
const PALETTE = 8; // number of stream colours defined in style.css

const $ = (id) => document.getElementById(id);

/** Mutable UI state. `status` and `discovered` mirror the last good poll. */
const state = {
  status: null,
  config: null,
  discovered: [],
  online: null,
  play: [], // per-channel cell records, see buildGrid()
  rec: [],
  coverKey: { play: '', rec: '' },
  coverage: { play: [], rec: [] }, // per-channel [{id,name,color}]
  rxTarget: null, // discovered stream in the receive dialog
};

// == helpers

/** Create an element. `props` are assigned as properties, except
 *  `class`, `text`, `attrs` and `on*` handlers. */
function el(tag, props, children) {
  const n = document.createElement(tag);
  if (props) {
    for (const k in props) {
      const v = props[k];
      if (v == null) continue;
      if (k === 'class') n.className = v;
      else if (k === 'text') n.textContent = v;
      else if (k === 'attrs') for (const a in v) n.setAttribute(a, v[a]);
      else if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
      else n[k] = v;
    }
  }
  if (children) for (const c of children) if (c) n.append(c);
  return n;
}

function setText(n, s) {
  s = String(s);
  if (n.textContent !== s) n.textContent = s;
}

function setAttr(n, a, v) {
  if (n.getAttribute(a) !== v) n.setAttribute(a, v);
}

function svgIcon(path) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  s.setAttribute('viewBox', '0 0 16 16');
  s.setAttribute('aria-hidden', 'true');
  s.setAttribute('focusable', 'false');
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', path);
  s.append(p);
  return s;
}
const ICON_TRASH = 'M6 2h4M3 4h10M4.5 4l.6 9h5.8l.6-9M6.8 6.5v4.5M9.2 6.5v4.5';

function fmtInt(n) {
  if (typeof n !== 'number' || !isFinite(n)) return '—';
  if (n >= 1e9) return (n / 1e9).toFixed(2) + ' G';
  if (n >= 1e7) return (n / 1e6).toFixed(1) + ' M';
  return Math.round(n).toLocaleString('en-US');
}

/** Signed time offset in ns, scaled to a readable unit. */
function fmtNs(ns) {
  if (typeof ns !== 'number' || !isFinite(ns)) return '—';
  const a = Math.abs(ns);
  const sign = ns < 0 ? '−' : '+';
  if (a < 1000) return sign + Math.round(a) + ' ns';
  if (a < 1e6) return sign + (a / 1e3).toFixed(1) + ' µs';
  return sign + (a / 1e6).toFixed(2) + ' ms';
}

function fmtAgo(s) {
  if (typeof s !== 'number' || !isFinite(s)) return '—';
  if (s < 2) return 'now';
  if (s < 120) return Math.round(s) + ' s';
  return Math.round(s / 60) + ' min';
}

function fmtDuration(s) {
  if (typeof s !== 'number' || !isFinite(s)) return '';
  s = Math.floor(s);
  const d = Math.floor(s / 86400), h = Math.floor(s / 3600) % 24, m = Math.floor(s / 60) % 60;
  if (d) return d + 'd ' + h + 'h';
  if (h) return h + 'h ' + m + 'm';
  return m + 'm ' + (s % 60) + 's';
}

function fmtPtime(ms) {
  if (typeof ms !== 'number' || !isFinite(ms)) return '—';
  if (ms < 1) return Math.round(ms * 1000) + ' µs';
  return (Math.round(ms * 100) / 100) + ' ms';
}

function fmtRange(first, count, prefix) {
  if (!count) return '—';
  const last = first + count - 1;
  return (prefix || '') + (count === 1 ? String(first) : first + '–' + last);
}

function fmtDest(dest, port) {
  if (!dest) return port ? 'auto:' + port : 'auto';
  return port ? dest + ':' + port : dest;
}

const IPV4 = /^(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(\.(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$/;

// == API

class ApiError extends Error {}

/** JSON request: parsed JSON (null for 204), or rejects with ApiError
 *  carrying the engine's `error`. */
async function api(method, path, body) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), REQ_TIMEOUT_MS);
  const opts = { method, signal: ctl.signal, cache: 'no-store', headers: {} };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  let res;
  try {
    res = await fetch(API + path, opts);
  } catch (e) {
    throw new ApiError(e && e.name === 'AbortError' ? 'Engine did not answer in time.' : 'Engine not reachable.');
  } finally {
    clearTimeout(timer);
  }
  if (res.status === 204) return null;
  let data = null;
  const text = await res.text();
  if (text) {
    try { data = JSON.parse(text); } catch (_) { data = null; }
  }
  if (!res.ok) {
    const msg = data && typeof data.error === 'string' ? data.error : 'HTTP ' + res.status + ' ' + res.statusText;
    throw new ApiError(msg);
  }
  return data;
}

// == inline messages

/** Show a dismissable, non-blocking message inside a section. */
function notify(where, msg, kind) {
  const box = $('msg-' + where);
  if (!box) return;
  for (const m of box.children) {
    if (m.dataset.msg === msg) { m.remove(); break; } // de-duplicate, move to end
  }
  const item = el('div', { class: 'msg ' + (kind || 'error'), attrs: { 'data-msg': msg } }, [
    el('span', { text: msg }),
    el('button', {
      class: 'x', type: 'button', text: '×', attrs: { 'aria-label': 'Dismiss message' },
      onclick: () => item.remove(),
    }),
  ]);
  if (kind === 'ok') for (const m of [...box.querySelectorAll('.msg.ok')]) m.remove(); // keep one
  box.append(item);
  while (box.children.length > 3) box.firstChild.remove();
  setTimeout(() => item.remove(), kind === 'ok' ? 4000 : 12000);
}

// == polling

/** Chained poller: never overlaps requests, pauses while hidden, now()
 *  runs it at once. */
function poller(fn, ms) {
  let timer = null, running = false, again = false;
  async function tick() {
    timer = null;
    if (document.hidden) return;
    running = true;
    try { await fn(); } catch (_) { /* fn reports its own errors */ }
    running = false;
    if (again) { again = false; tick(); return; }
    if (!document.hidden && timer === null) timer = setTimeout(tick, ms);
  }
  return {
    start() { if (timer === null && !running) tick(); },
    stop() { clearTimeout(timer); timer = null; },
    now() {
      if (running) { again = true; return; }
      clearTimeout(timer); timer = null; tick();
    },
  };
}

const pollStatus = poller(async () => {
  try {
    const st = await api('GET', 'status');
    setOnline(true);
    state.status = st;
    renderStatus(st);
    if (!state.config) loadConfig();
  } catch (e) {
    setOnline(false, e.message);
  }
}, POLL_STATUS_MS);

const pollDisc = poller(async () => {
  if (state.online === false) return;
  try {
    const d = await api('GET', 'discovered');
    state.discovered = Array.isArray(d) ? d : [];
    renderDiscovered();
  } catch (_) { /* reflected by the status poll */ }
}, POLL_DISC_MS);

const pollMeters = poller(async () => {
  if (state.online === false) { renderMeters(null); return; }
  try {
    renderMeters(await api('GET', 'meters'));
  } catch (_) { renderMeters(null); }
}, POLL_METERS_MS);

async function loadConfig() {
  try {
    state.config = await api('GET', 'config');
    renderIdentity();
  } catch (_) { /* optional: only provides the device name */ }
}

function refreshAll() {
  pollStatus.now();
  pollDisc.now();
}

document.addEventListener('visibilitychange', () => {
  const polls = [pollStatus, pollDisc, pollMeters];
  if (document.hidden) polls.forEach((p) => p.stop());
  else polls.forEach((p) => p.start());
});

function setOnline(on, why) {
  if (state.online === on) return;
  state.online = on;
  document.body.classList.toggle('offline', !on);
  $('offline').hidden = on;
  if (!on) {
    setText($('offline-msg'), (why ? why + ' ' : '') + 'Retrying every second; values below may be stale.');
    setPill($('p-driver'), 'idle', 'Unknown');
    setPill($('p-clock'), 'idle', 'Unknown');
    setText($('clock-detail'), '');
  } else {
    pollDisc.now();
  }
}

// == header/status

function setPill(pill, tone, label) {
  setAttr(pill, 'data-tone', tone);
  setText(pill.querySelector('.pill-v'), label);
}

function renderIdentity() {
  const st = state.status, cfg = state.config;
  const name = (cfg && cfg.device_name) || 'EtherAudio';
  setText($('dev-name'), name);
  document.title = name + (st && st.hostname ? ' · ' + st.hostname : '');
  if (st) setText($('foot-ver'), 'EtherAudio ' + (st.version || ''));
}

function renderStatus(st) {
  renderIdentity();
  setText($('f-host'), st.hostname || '—');
  setText($('f-ip'), (st.ip || '—') + (st.interface ? '  ' + st.interface : ''));
  const sr = st.sample_rate ? (st.sample_rate / 1000) + ' kHz' : '—';
  setText($('f-format'), sr + ' · ' + (st.channels_play || 0) + ' out / ' + (st.channels_rec || 0) + ' in');
  setText($('foot-up'), st.uptime_s != null ? 'Engine up ' + fmtDuration(st.uptime_s) : '');
  // SPEC 7: interface fallback/mismatch, null when fine.
  const ie = typeof st.interface_error === 'string' ? st.interface_error : '';
  $('if-warn').hidden = !ie;
  setText($('if-warn-msg'), ie);

  renderClock(st.clock || {});
  const drv = st.driver || {};
  // Never a warning: the driver heartbeats every second while loaded.
  setPill($('p-driver'), drv.io_running ? 'ok' : 'idle',
    drv.io_running ? 'Running' : drv.connected ? 'Idle' : 'Not loaded');
  setAttr($('p-driver'), 'title', drv.connected
    ? 'Core Audio driver connected; Running = an app is doing IO.'
    : 'The Core Audio driver is not loaded or not connected.');

  renderTx(Array.isArray(st.tx) ? st.tx : []);
  renderRx(Array.isArray(st.rx) ? st.rx : []);
  renderCoverage();
}

function renderClock(c) {
  const pill = $('p-clock');
  let tone, label;
  if (c.role === 'leader') { tone = 'lead'; label = 'Leader'; }
  else if (c.role === 'freerun') { tone = 'warn'; label = 'Free-run'; }
  else if (c.locked) { tone = 'ok'; label = 'Locked'; }
  else { tone = 'bad'; label = 'Unlocked'; }
  setPill(pill, tone, label);

  const gm = c.gm_identity ? 'GM ' + c.gm_identity : '';
  let detail;
  if (c.role === 'leader') detail = (gm || 'This Mac is grandmaster');
  else if (c.role === 'freerun') detail = 'No PTP leader, running on local clock';
  else detail = [gm || 'Searching for leader…', c.offset_ns != null ? 'offset ' + fmtNs(c.offset_ns) : ''].filter(Boolean).join('  ·  ');
  setText($('clock-detail'), detail);
  setAttr(pill, 'title', 'Mode ' + (c.mode || '?') + ', role ' + (c.role || '?') +
    (c.mean_path_delay_ns != null ? ', path delay ' + fmtNs(c.mean_path_delay_ns) : '') +
    (c.epoch != null ? ', epoch ' + c.epoch : ''));
}

// == shared row widgets

/** Inline-editable stream name. Commits on Enter/blur, Escape reverts. */
function nameInput(kind, id, label) {
  const inp = el('input', {
    class: 'name-in', type: 'text', maxLength: 64, spellcheck: false, autocomplete: 'off',
    attrs: { 'aria-label': label + ' name' },
  });
  inp.addEventListener('focus', () => { inp.dataset.orig = inp.value; });
  inp.addEventListener('input', () => fitName(inp));
  inp.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); inp.blur(); }
    else if (e.key === 'Escape') { inp.value = inp.dataset.orig || inp.value; fitName(inp); inp.blur(); }
  });
  inp.addEventListener('change', async () => {
    const name = inp.value.trim();
    if (!name) { inp.value = inp.dataset.orig || ''; notify(kind, 'A stream name cannot be empty.'); return; }
    if (name === inp.dataset.orig) return;
    inp.dataset.busy = '1';
    try {
      await api('PATCH', kind + '/' + encodeURIComponent(id), { name });
      inp.dataset.orig = name;
    } catch (e) {
      inp.value = inp.dataset.orig || '';
      fitName(inp);
      notify(kind, 'Rename failed: ' + e.message);
    } finally {
      delete inp.dataset.busy;
      refreshAll();
    }
  });
  return inp;
}

function updateNameInput(inp, name) {
  if (document.activeElement === inp || inp.dataset.busy) return;
  if (inp.value !== name) { inp.value = name; fitName(inp); }
}

/** Size the name field to its content so tables lay out naturally. */
function fitName(inp) {
  inp.size = Math.max(8, Math.min(30, inp.value.length + 1));
}

/** Enable/disable switch (a checkbox with role=switch). */
function enableSwitch(kind, id) {
  const cb = el('input', { type: 'checkbox', attrs: { role: 'switch' } });
  cb.addEventListener('change', async () => {
    const want = cb.checked;
    cb.dataset.busy = '1';
    cb.disabled = true;
    try {
      await api('PATCH', kind + '/' + encodeURIComponent(id), { enabled: want });
    } catch (e) {
      cb.checked = !want;
      notify(kind, (want ? 'Enable' : 'Disable') + ' failed: ' + e.message);
    } finally {
      delete cb.dataset.busy;
      cb.disabled = false;
      refreshAll();
    }
  });
  return el('label', { class: 'sw' }, [cb, el('span', { class: 'sw-track', attrs: { 'aria-hidden': 'true' } })]);
}

function updateSwitch(wrap, on, label) {
  const cb = wrap.firstChild;
  setAttr(cb, 'aria-label', label);
  if (!cb.dataset.busy && cb.checked !== !!on) cb.checked = !!on;
}

function deleteButton(kind, id, getName) {
  const b = el('button', { class: 'icon-btn', type: 'button' }, [svgIcon(ICON_TRASH)]);
  b.addEventListener('click', async () => {
    const name = getName();
    const what = kind === 'tx' ? 'transmit stream' : 'receive stream';
    const body = kind === 'tx'
      ? 'Devices receiving “' + name + '” will lose this audio. The SAP announcement is withdrawn.'
      : 'Device inputs fed by “' + name + '” will go silent.';
    if (!(await confirmDialog('Delete ' + what + '?', body))) { b.focus(); return; }
    try {
      await api('DELETE', kind + '/' + encodeURIComponent(id));
      const tr = b.closest('tr');
      if (tr) tr.remove();
    } catch (e) {
      notify(kind, 'Delete failed: ' + e.message);
    }
    refreshAll();
  });
  return b;
}

/** Keyed tbody reconcile by data-id: rows updated in place, moved only
 *  when the order changed. */
function reconcile(tbody, items, create, update) {
  const existing = new Map();
  for (const tr of tbody.children) existing.set(tr.dataset.id, tr);
  let prev = null;
  items.forEach((it, i) => {
    const key = String(it.id);
    let tr = existing.get(key);
    if (tr) existing.delete(key);
    else { tr = create(it); tr.dataset.id = key; tr.classList.add('fresh'); setTimeout(() => tr.classList.remove('fresh'), 1600); }
    update(tr, it, i);
    const want = prev ? prev.nextSibling : tbody.firstChild;
    if (tr !== want) tbody.insertBefore(tr, want);
    prev = tr;
  });
  existing.forEach((tr) => tr.remove());
}

/** Hovering/focusing a row highlights its channels in the map. */
function linkHighlight(tr, mapKind) {
  const on = () => highlight(mapKind, tr.dataset.id);
  const off = () => highlight(mapKind, null);
  tr.addEventListener('mouseenter', on);
  tr.addEventListener('mouseleave', off);
  tr.addEventListener('focusin', on);
  tr.addEventListener('focusout', off);
}

function swatch() { return el('span', { class: 'sw-color', attrs: { 'aria-hidden': 'true' } }); }

// == transmit / receive tables

const streamColor = (kind, i) => (kind === 'tx' ? i : i + 3) % PALETTE;

/** Shared TX/RX table: `cells(f)` builds the kind-specific cells (refs on
 *  `f`), `fill(f, s)` updates them. */
function renderStreams(kind, list, cells, fill) {
  const word = kind === 'tx' ? 'Transmit' : 'Receive';
  setText($(kind + '-count'), list.length);
  $(kind + '-empty').hidden = list.length > 0;
  $('tbl-' + kind).hidden = list.length === 0;
  reconcile($('tbl-' + kind).tBodies[0], list, (s) => {
    const tr = el('tr');
    const f = tr._f = {
      name: nameInput(kind, s.id, word + ' stream'), sub: el('span', { class: 'mono sub2' }),
      err: el('span', { class: 'sub2 warn-t', hidden: true }),
      sw: enableSwitch(kind, s.id), del: deleteButton(kind, s.id, () => tr._name),
    };
    tr.append(
      el('td', null, [el('div', { class: 'name-cell' }, [swatch(), el('div', { class: 'stack' }, [f.name, f.sub, f.err])])]),
      ...cells(f),
      el('td', { class: 'c' }, [f.sw]),
      el('td', { class: 'act' }, [f.del]),
    );
    linkHighlight(tr, kind === 'tx' ? 'play' : 'rec');
    return tr;
  }, (tr, s, i) => {
    const f = tr._f;
    tr._name = s.name;
    tr.style.setProperty('--sc', 'var(--s' + streamColor(kind, i) + ')');
    tr.classList.toggle('off', !s.enabled);
    // SPEC 7: error (not running), else TX dest-clash warning.
    const e = [s.error, s.warning].find((x) => typeof x === 'string') || '';
    setText(f.err, e);
    f.err.hidden = !e;
    updateNameInput(f.name, s.name || '');
    updateSwitch(f.sw, s.enabled, word + ' ' + s.name);
    setAttr(f.del, 'aria-label', 'Delete ' + word.toLowerCase() + ' stream ' + s.name);
    fill(f, s);
  });
}

function renderTx(list) {
  renderStreams('tx', list, (f) => [
    f.range = el('td', { class: 'mono' }),
    f.packets = el('td', { class: 'num mono' }),
    f.under = el('td', { class: 'num mono' }),
  ], (f, s) => {
    setText(f.sub, fmtDest(s.dest, s.port));
    setText(f.range, fmtRange(s.first_channel, s.channels, 'Out '));
    setText(f.packets, fmtInt(s.packets));
    setText(f.under, fmtInt(s.underruns));
    f.under.classList.toggle('warn-t', s.underruns > 0);
  });
  updateTxDefaults();
}

/** Suggest the next free output range in the add form. */
function updateTxDefaults() {
  const st = state.status;
  const firstEl = $('tx-first');
  const tx = (st && st.tx) || [];
  const end = tx.reduce((m, s) => Math.max(m, (s.first_channel || 1) + (s.channels || 0) - 1), 0);
  const suggested = end >= MAX_CH ? 1 : end + 1;
  if (document.activeElement !== firstEl && !firstEl.dataset.touched) firstEl.value = String(suggested);
  updateTxPreview();
}

function txFormValues() {
  const first = parseInt($('tx-first').value, 10);
  const chans = parseInt($('tx-chans').value, 10);
  return { first, chans, last: first + chans - 1 };
}

function updateTxPreview() {
  const { first, chans, last } = txFormValues();
  const host = (state.status && state.status.hostname) || 'EtherAudio';
  const ok = first >= 1 && last <= MAX_CH;
  $('tx-name').placeholder = ok ? host + ' ' + (chans === 1 ? first : first + '-' + last) : 'Stream name';
  const dest = $('tx-dest').value.trim();
  setText($('tx-preview'), ok
    ? 'Sends outputs ' + fmtRange(first, chans) + ' to ' + (dest || 'an automatic multicast address') + ' port ' + ($('tx-port').value || '5004') + '.'
    : '');
}

async function onAddTx(e) {
  e.preventDefault();
  const err = $('tx-err');
  err.hidden = true;
  const { first, chans, last } = txFormValues();
  const dest = $('tx-dest').value.trim();
  const portStr = $('tx-port').value.trim();
  const fail = (msg, field) => { err.textContent = msg; err.hidden = false; if (field) $(field).focus(); };
  if (!(first >= 1 && first <= MAX_CH)) return fail('First output must be between 1 and 64.', 'tx-first');
  if (!(chans >= 1 && chans <= 8)) return fail('A transmit stream carries 1 to 8 channels.', 'tx-chans');
  if (last > MAX_CH) return fail('Outputs ' + first + '–' + last + ' run past channel 64.', 'tx-first');
  if (dest && !IPV4.test(dest)) return fail('Destination must be an IPv4 address such as 239.69.1.10.', 'tx-dest');
  let port;
  if (portStr) {
    port = Number(portStr);
    if (!Number.isInteger(port) || port < 1 || port > 65535) return fail('Port must be between 1 and 65535.', 'tx-port');
  }
  const body = { name: $('tx-name').value.trim() || $('tx-name').placeholder, first_channel: first, channels: chans };
  if (dest) body.dest = dest;
  if (port) body.port = port;
  const btn = $('tx-add');
  btn.disabled = true;
  try {
    await api('POST', 'tx', body);
    $('form-tx').reset();
    delete $('tx-first').dataset.touched;
    notify('tx', 'Transmit stream “' + body.name + '” created.', 'ok');
  } catch (ex) {
    fail('Could not add stream: ' + ex.message);
  } finally {
    btn.disabled = false;
    refreshAll();
  }
}

// == receive

function renderRx(list) {
  renderStreams('rx', list, (f) => [
    f.range = el('td', { class: 'mono' }),
    el('td', null, [f.sig = el('span', { class: 'sig' })]),
    f.ll = el('td', { class: 'num mono' }, [f.lost = el('span'), el('span', { class: 'sep', text: ' / ' }), f.late = el('span')]),
  ], (f, s) => {
    setText(f.sub, s.source || '');
    setText(f.range, fmtRange(s.first_channel, s.channels, 'In '));
    const sig = !s.enabled ? 'off' : s.receiving && !s.error ? 'on' : 'none';
    setAttr(f.sig, 'data-s', sig);
    setText(f.sig, sig === 'on' ? 'Receiving' : sig === 'off' ? 'Off' : s.error ? 'Error' : 'No packets');
    setText(f.lost, fmtInt(s.lost));
    setText(f.late, fmtInt(s.late));
    f.lost.classList.toggle('warn-t', s.lost > 0);
    f.late.classList.toggle('warn-t', s.late > 0);
    setAttr(f.ll, 'title', 'early ' + fmtInt(s.early) + ', malformed ' + fmtInt(s.malformed) + ', packets ' + fmtInt(s.packets));
  });
}

// == network streams

function renderDiscovered() {
  const list = state.discovered.slice().sort((a, b) =>
    (a.local === b.local ? 0 : a.local ? 1 : -1) || String(a.name).localeCompare(String(b.name)));
  const tbody = $('tbl-disc').tBodies[0];
  setText($('disc-count'), list.length);
  $('disc-empty').hidden = list.length > 0;
  $('tbl-disc').hidden = list.length === 0;
  reconcile(tbody, list, (d) => {
    const tr = el('tr');
    const btn = el('button', { class: 'btn small', type: 'button', text: 'Receive…' });
    btn.addEventListener('click', () => openRxDialog(tr._d));
    tr._f = {
      name: el('span', { class: 'dname' }), badge: el('span', { class: 'badge', text: 'This Mac' }),
      origin: el('td', { class: 'mono' }), ch: el('td', { class: 'num mono' }),
      enc: el('td', { class: 'mono' }), pt: el('td', { class: 'num mono' }),
      dest: el('td', { class: 'mono' }), seen: el('td', { class: 'num mono' }), btn,
    };
    tr.append(
      el('td', null, [el('div', { class: 'name-cell' }, [tr._f.name, tr._f.badge])]),
      tr._f.origin, tr._f.ch, tr._f.enc, tr._f.pt, tr._f.dest, tr._f.seen,
      el('td', { class: 'act' }, [btn]),
    );
    return tr;
  }, (tr, d) => {
    const f = tr._f;
    tr._d = d;
    setText(f.name, d.name || '(unnamed)');
    f.badge.hidden = !d.local;
    setText(f.origin, d.origin_ip || '—');
    setText(f.ch, d.channels != null ? d.channels : '—');
    setText(f.enc, (d.encoding || '?') + ' / ' + (d.sample_rate ? d.sample_rate / 1000 + 'k' : '?'));
    setText(f.pt, fmtPtime(d.ptime_ms));
    setText(f.dest, fmtDest(d.dest, d.port));
    setText(f.seen, fmtAgo(d.last_seen_s));
    tr.classList.toggle('stale', d.last_seen_s > 65);
    setAttr(f.btn, 'aria-label', 'Receive ' + (d.name || 'stream') + ' from ' + (d.origin_ip || 'unknown'));
  });
}

// == dialogs

/** Promise-based confirm using <dialog>; resolves true on "ok". */
function confirmDialog(title, body) {
  const dlg = $('dlg-confirm');
  setText($('dc-title'), title);
  setText($('dc-body'), body);
  return new Promise((resolve) => {
    dlg.addEventListener('close', () => resolve(dlg.returnValue === 'ok'), { once: true });
    dlg.returnValue = '';
    dlg.showModal();
  });
}

/** First free block of `n` device inputs not used by any RX stream. */
function suggestRxFirst(n) {
  const used = new Array(MAX_CH + 1).fill(false);
  for (const s of (state.status && state.status.rx) || []) {
    for (let c = s.first_channel; c < s.first_channel + (s.channels || 0) && c <= MAX_CH; c++) used[c] = true;
  }
  for (let f = 1; f + n - 1 <= MAX_CH; f++) {
    let free = true;
    for (let c = f; c < f + n; c++) if (used[c]) { free = false; break; }
    if (free) return f;
  }
  return 1;
}

/** Open the receive dialog for a discovered stream. */
function openRxDialog(d) {
  state.rxTarget = d;
  $('dr-err').hidden = true;
  setText($('dr-title'), 'Receive “' + (d.name || 'stream') + '”');
  setText($('dr-meta'), [d.channels + ' ch', d.encoding, fmtPtime(d.ptime_ms), 'from ' + d.origin_ip,
    'to ' + fmtDest(d.dest, d.port)].join('  ·  '));
  $('dr-name').value = d.name || '';
  $('dr-first').value = String(suggestRxFirst(d.channels || 1));
  updateRxPreview();
  $('dlg-rx').showModal();
  $('dr-first').focus();
  $('dr-first').select();
}

function updateRxPreview() {
  const first = parseInt($('dr-first').value, 10);
  const n = (state.rxTarget && state.rxTarget.channels) || 0;
  const out = $('dr-preview');
  out.classList.remove('warn-t');
  $('dr-ok').disabled = false;
  if (!n || !(first >= 1 && first <= MAX_CH)) { setText(out, ''); return; }
  const last = first + n - 1;
  if (last > MAX_CH) {
    setText(out, n + ' channels from input ' + first + ' would run past input 64. Choose ' + (MAX_CH - n + 1) + ' or lower.');
    out.classList.add('warn-t');
    $('dr-ok').disabled = true;
    return;
  }
  const clash = ((state.status && state.status.rx) || []).filter((s) =>
    s.first_channel <= last && s.first_channel + (s.channels || 0) - 1 >= first);
  if (clash.length) {
    setText(out, 'Writes inputs ' + fmtRange(first, n) + ', overlapping “' + clash.map((s) => s.name).join('”, “') + '”. Overlapping streams overwrite each other.');
    out.classList.add('warn-t');
  } else {
    setText(out, 'Writes to device inputs ' + fmtRange(first, n) + '.');
  }
}

async function onRxSubmit(e) {
  e.preventDefault();
  const err = $('dr-err');
  err.hidden = true;
  const fail = (msg) => { err.textContent = msg; err.hidden = false; };
  const first = parseInt($('dr-first').value, 10);
  if (!(first >= 1 && first <= MAX_CH)) { fail('First device input must be between 1 and 64.'); $('dr-first').focus(); return; }
  const body = { first_channel: first, discovered_id: state.rxTarget.id };
  const name = $('dr-name').value.trim();
  if (name) body.name = name;
  const ok = $('dr-ok');
  ok.disabled = true;
  try {
    await api('POST', 'rx', body);
    $('dlg-rx').close();
    notify('rx', 'Receiving “' + (name || state.rxTarget.name || 'stream') + '”.', 'ok');
  } catch (ex) {
    fail('Could not receive: ' + ex.message);
  } finally {
    ok.disabled = false;
    refreshAll();
  }
}

// == channel map

/** Build the 64-cell grid once, cells placed explicitly so label bands
 *  can overlay rows (16 columns, gap after 8). */
function buildGrid(kind) {
  const grid = $('grid-' + kind);
  const cells = [];
  for (let ch = 1; ch <= MAX_CH; ch++) {
    const { row, col } = gridPos(ch);
    const bar = el('i');
    const cell = el('div', { class: 'cell' }, [
      el('span', { class: 'n', text: String(ch) }),
      el('span', { class: 'm' }, [bar]),
    ]);
    cell.style.gridRow = String(row);
    cell.style.gridColumn = String(col);
    cell.dataset.ch = String(ch);
    grid.append(cell);
    cells.push({ cell, bar, lv: -1, cls: -1, db: -120 });
  }
  // Hover: exact level and owner. Cells are aria-hidden (the legend
  // serves assistive tech).
  grid.addEventListener('mouseover', (e) => {
    const c = e.target.closest('.cell');
    if (!c) return;
    const ch = +c.dataset.ch, rec = state[kind][ch - 1];
    const owners = state.coverage[kind][ch - 1] || [];
    const db = rec.db <= -120 ? '−∞' : rec.db.toFixed(1);
    c.title = (kind === 'play' ? 'Output ' : 'Input ') + ch + '  ' + db + ' dBFS\n' +
      (owners.length ? owners.map((o) => o.name).join(', ') : 'not routed');
  });
  state[kind] = cells;
}

function gridPos(ch) {
  const i = ch - 1, row = Math.floor(i / 16) + 1, c = i % 16;
  return { row, col: c < 8 ? c + 1 : c + 2 }; // column 9 is the group spacer
}

const mapStream = (kind) => (s, i) =>
  ({ id: String(s.id), name: s.name, first: s.first_channel, n: s.channels, color: streamColor(kind, i), on: s.enabled });

/** Recompute channel coverage; rebuilds bands only if routing changed. */
function renderCoverage() {
  const st = state.status || {};
  const sets = {
    play: (st.tx || []).map(mapStream('tx')),
    rec: (st.rx || []).map(mapStream('rx')),
  };
  for (const kind of ['play', 'rec']) {
    const streams = sets[kind];
    const key = JSON.stringify(streams);
    if (key === state.coverKey[kind]) continue;
    state.coverKey[kind] = key;
    const cover = Array.from({ length: MAX_CH }, () => []);
    for (const s of streams) for (let c = s.first; c < s.first + (s.n || 0) && c <= MAX_CH; c++) if (c >= 1) cover[c - 1].push(s);
    state.coverage[kind] = cover;
    state[kind].forEach((rec, i) => {
      const owners = cover[i], o = owners[0];
      rec.cell.classList.toggle('routed', !!o);
      rec.cell.classList.toggle('multi', owners.length > 1);
      rec.cell.classList.toggle('muted', !!o && !o.on);
      rec.cell.dataset.sid = o ? owners.map((x) => x.id).join(' ') : '';
      if (o) rec.cell.style.setProperty('--sc', 'var(--s' + o.color + ')');
      else rec.cell.style.removeProperty('--sc');
    });
    buildBands(kind, streams);
    buildLegend(kind, streams, cover);
  }
}

/** Label bands: one per stream per grid row it touches. */
function buildBands(kind, streams) {
  const grid = $('grid-' + kind);
  grid.querySelectorAll('.band').forEach((b) => b.remove());
  for (const s of streams) {
    let c = Math.max(1, s.first);
    const end = Math.min(MAX_CH, s.first + (s.n || 0) - 1);
    let firstBand = true;
    while (c <= end) {
      const rowEnd = Math.min(end, (Math.floor((c - 1) / 16) + 1) * 16);
      const a = gridPos(c), b = gridPos(rowEnd);
      const band = el('div', { class: 'band' + (s.on ? '' : ' muted') }, [
        el('span', { text: firstBand ? s.name : '… ' + s.name }),
      ]);
      band.style.gridRow = String(a.row);
      band.style.gridColumn = a.col + ' / ' + (b.col + 1);
      band.style.setProperty('--sc', 'var(--s' + s.color + ')');
      band.dataset.sid = s.id;
      grid.append(band);
      firstBand = false;
      c = rowEnd + 1;
    }
  }
}

function buildLegend(kind, streams, cover) {
  const ul = $('legend-' + kind);
  ul.textContent = '';
  const word = kind === 'play' ? 'Out ' : 'In ';
  for (const s of streams) {
    const shared = [];
    for (let c = s.first; c < s.first + s.n && c <= MAX_CH; c++) if (cover[c - 1].length > 1) shared.push(c);
    const li = el('li', { tabIndex: 0 }, [
      el('span', { class: 'sw-color', attrs: { 'aria-hidden': 'true' } }),
      el('span', { class: 'lg-name', text: s.name }),
      el('span', { class: 'mono lg-range', text: fmtRange(s.first, s.n, word) }),
      !s.on ? el('span', { class: 'lg-flag', text: 'off' }) : null,
      shared.length ? el('span', { class: 'lg-flag warn-t', text: 'shared ' + fmtRange(shared[0], shared.length) }) : null,
    ]);
    li.style.setProperty('--sc', 'var(--s' + s.color + ')');
    li.addEventListener('mouseenter', () => highlight(kind, s.id));
    li.addEventListener('mouseleave', () => highlight(kind, null));
    li.addEventListener('focus', () => highlight(kind, s.id));
    li.addEventListener('blur', () => highlight(kind, null));
    ul.append(li);
  }
  if (!streams.length) {
    ul.append(el('li', { class: 'lg-empty', text: kind === 'play' ? 'No outputs are transmitted.' : 'No inputs are fed from the network.' }));
  }
}

function highlight(kind, id) {
  const grid = $('grid-' + kind);
  grid.classList.toggle('hl', !!id);
  for (const n of grid.children) {
    n.classList.toggle('lit', !!id && (n.dataset.sid || '').split(' ').indexOf(id) >= 0);
  }
}

/** dBFS to bar fraction (−60..0 → 0..1) and colour class. Every 250 ms;
 *  touches the DOM only for changed cells. */
function renderMeters(m) {
  for (const kind of ['play', 'rec']) {
    const arr = m && Array.isArray(m[kind]) ? m[kind] : null;
    const cells = state[kind];
    for (let i = 0; i < cells.length; i++) {
      const r = cells[i];
      const db = arr && typeof arr[i] === 'number' ? arr[i] : -120;
      r.db = db;
      const lv = db <= METER_FLOOR_DB ? 0 : db >= 0 ? 1 : (db - METER_FLOOR_DB) / -METER_FLOOR_DB;
      if (Math.abs(lv - r.lv) > 0.003) { r.bar.style.transform = 'scaleX(' + lv.toFixed(3) + ')'; r.lv = lv; }
      const cls = db >= -3 ? 3 : db >= -18 ? 2 : db > METER_FLOOR_DB ? 1 : 0;
      if (cls !== r.cls) { r.bar.className = 'l' + cls; r.cell.classList.toggle('has-sig', cls > 0); r.cls = cls; }
    }
  }
}

// == init

function init() {
  buildGrid('play');
  buildGrid('rec');
  renderCoverage();
  renderMeters(null);

  $('form-tx').addEventListener('submit', onAddTx);
  for (const id of ['tx-first', 'tx-chans', 'tx-dest', 'tx-port']) {
    $(id).addEventListener('input', () => { if (id === 'tx-first') $('tx-first').dataset.touched = '1'; $('tx-err').hidden = true; updateTxPreview(); });
  }
  $('form-tx').addEventListener('reset', () => setTimeout(updateTxDefaults, 0));

  $('form-rx').addEventListener('submit', onRxSubmit);
  $('dr-first').addEventListener('input', updateRxPreview);
  $('dr-cancel').addEventListener('click', () => $('dlg-rx').close());

  pollStatus.start();
  pollDisc.start();
  pollMeters.start();
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
else init();
})();
