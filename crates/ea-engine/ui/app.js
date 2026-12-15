// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// EtherAudio routing page (SPEC 12): shell, API client, header, Send,
// Presets, Settings and Status tabs. The Receive matrix is in matrix.js,
// which uses the helpers exported on window.EA. All text from the engine is
// inserted with textContent (SAP names are untrusted). Lists are shown in
// the order the API returns them.

(function () {
'use strict';

const EA = (window.EA = {});
const API = '/api/v1/';
const REQ_TIMEOUT_MS = 5000;
const $ = (id) => document.getElementById(id);
EA.$ = $;

// ------------------------------------------------------------ helpers

/** Create an element: props `class`, `text`, `attrs`, `on<event>`, else a property. */
function el(tag, props, kids) {
  const n = document.createElement(tag);
  if (props) {
    for (const k in props) {
      const v = props[k];
      if (v == null || v === false) continue;
      if (k === 'class') n.className = v;
      else if (k === 'text') n.textContent = v;
      else if (k === 'attrs') { for (const a in v) if (v[a] != null) n.setAttribute(a, v[a]); }
      else if (k.slice(0, 2) === 'on') n.addEventListener(k.slice(2), v);
      else n[k] = v;
    }
  }
  if (kids) for (const c of kids) if (c != null && c !== false) n.append(c);
  return n;
}
const SVGNS = 'http://www.w3.org/2000/svg';
/** An icon from the sprite in index.html. */
function icon(name, cls) {
  const s = document.createElementNS(SVGNS, 'svg');
  s.setAttribute('aria-hidden', 'true');
  s.setAttribute('focusable', 'false');
  if (cls) s.setAttribute('class', cls);
  const u = document.createElementNS(SVGNS, 'use');
  u.setAttribute('href', '#i-' + name);
  s.append(u);
  return s;
}
function setText(n, s) { s = s == null ? '' : String(s); if (n.textContent !== s) n.textContent = s; }
function setAttr(n, a, v) {
  if (v == null || v === false) { if (n.hasAttribute(a)) n.removeAttribute(a); }
  else if (n.getAttribute(a) !== String(v)) n.setAttribute(a, v);
}
function show(n, on) { if (n.hidden === !!on) n.hidden = !on; }
const num = (v, d) => (typeof v === 'number' && isFinite(v) ? v : d);
function plural(n, one, many) { return n + ' ' + (n === 1 ? one : (many || one + 's')); }
function fmtMs(x) { return String(Math.round(num(x, 0) * 100) / 100); }
function fmtInt(n) { return typeof n === 'number' && isFinite(n) ? Math.round(n).toLocaleString('en-US') : '-'; }
function fmtAgo(unixMs) {
  if (typeof unixMs !== 'number' || !unixMs) return '';
  const s = Math.max(0, (Date.now() - unixMs) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return Math.round(s / 60) + ' min ago';
  if (s < 86400 * 2) return Math.round(s / 3600) + ' h ago';
  return Math.round(s / 86400) + ' days ago';
}
function fmtDate(unixMs) {
  if (!unixMs) return '-';
  try { return new Date(unixMs).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }); }
  catch (_) { return new Date(unixMs).toISOString(); }
}
function fmtDuration(s) {
  s = Math.floor(num(s, 0));
  const d = Math.floor(s / 86400), h = Math.floor(s / 3600) % 24, m = Math.floor(s / 60) % 60;
  if (d) return d + ' d ' + h + ' h';
  if (h) return h + ' h ' + m + ' min';
  return m + ' min ' + (s % 60) + ' s';
}
/** Ascending runs of numbers as "1-8, 10, 12-16". */
function runs(list) {
  const a = list.filter((x) => typeof x === 'number');
  const out = [];
  for (let i = 0; i < a.length;) {
    let j = i;
    while (j + 1 < a.length && a[j + 1] === a[j] + 1) j++;
    out.push(j > i ? a[i] + '-' + a[j] : String(a[i]));
    i = j + 1;
  }
  return out.join(', ');
}
/** SPEC 7.3 channel list text: "1-32, 40". Returns {list} or {error}. */
function parseChannels(text, count) {
  const out = [];
  const seen = new Set();
  const items = String(text).split(',');
  for (const raw of items) {
    const item = raw.replace(/\s+/g, '');
    if (!item) { if (items.length === 1) return { list: [] }; continue; }
    const m = /^(\d+)(?:-(\d+))?$/.exec(item);
    if (!m) return { error: "'" + raw.trim() + "' is not a channel number or range" };
    const a = +m[1], b = m[2] == null ? a : +m[2];
    if (b < a) return { error: "'" + raw.trim() + "' is not a channel number or range" };
    for (const n of [a, b]) if (n < 1 || n > count) return { error: 'channel ' + n + ' is outside 1..' + count };
    for (let n = a; n <= b; n++) {
      if (seen.has(n)) continue;
      seen.add(n); out.push(n);
      if (out.length > 256) return { error: 'at most 256 channels' };
    }
  }
  return { list: out };
}
/** Bandwidth of one stream of n channels in Mbit/s (SPEC 7.3). */
const streamMbps = (n) => ((54 + 144 * n) * 8000) / 1e6;
const r1 = (x) => Math.round(x * 10) / 10;
function inText(t) { const a = document.activeElement; return !!a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA' || a.tagName === 'SELECT' || a.isContentEditable) && (!t || a === t); }

Object.assign(EA, { el, icon, setText, setAttr, show, plural, fmtMs, fmtAgo, runs, parseChannels, streamMbps, r1, inText });

// ------------------------------------------------------------ API

class ApiError extends Error {
  constructor(msg, status, data) { super(msg); this.status = status; this.data = data; }
}
EA.ApiError = ApiError;

/** JSON request. Resolves with the parsed body (null for 204); rejects with ApiError. */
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
    throw new ApiError(e && e.name === 'AbortError' ? 'EtherAudio did not answer in time.' : 'EtherAudio is not reachable.', 0, null);
  } finally {
    clearTimeout(timer);
  }
  let data = null;
  if (res.status !== 204) {
    const text = await res.text();
    if (text) { try { data = JSON.parse(text); } catch (_) { data = null; } }
  }
  if (!res.ok) {
    const msg = data && typeof data.error === 'string' ? data.error : 'The request failed (HTTP ' + res.status + ').';
    throw new ApiError(msg, res.status, data);
  }
  return data;
}
EA.api = api;

const S = (EA.state = {
  status: null, matrix: null, device: null, sends: null, presets: null, config: null,
  names: null, interfaces: null, online: null, rev: null, locked: false, tab: 'receive',
  restartWant: null, restartSince: 0, restartSeenAt: 0, offlineSince: 0, syncBadSince: 0,
});

/** A routing mutation (SPEC 12.1): sends `if_revision` when `rev` is set,
 *  handles 409 revision mismatch and 423 lock. Rethrows every error. */
async function mutate(method, path, body, opt) {
  opt = opt || {};
  const b = Object.assign({}, body || {});
  if (opt.rev !== false && S.rev && b.if_revision === undefined) b.if_revision = S.rev;
  try {
    const r = await api(method, path, method === 'DELETE' && !body && !b.if_revision ? undefined : b);
    if (r && typeof r.config_revision === 'string') S.rev = r.config_revision;
    return r;
  } catch (e) {
    if (e.status === 409 && e.data && e.data.config_revision && !e.data.confirm && !e.data.conflicts) {
      S.rev = e.data.config_revision;
      if (!opt.quiet) toast(e.message);
      e.handled = true;
      refreshMatrix();
    } else if (e.status === 423) {
      toast(e.message, 'bad');
      e.handled = true;
      pollStatus.now();
    }
    throw e;
  }
}
EA.mutate = mutate;

/** Request with the 409 `confirm` flow (bandwidth, wireless, SPEC 7.3). */
async function withConfirm(method, path, body) {
  try {
    return await mutate(method, path, body, { rev: false });
  } catch (e) {
    if (e.status === 409 && e.data && e.data.confirm) {
      const ok = await confirmDlg({ title: e.data.confirm === 'wireless' ? 'Sending over Wi-Fi' : 'A lot of network traffic', body: e.message, ok: 'Send anyway' });
      if (!ok) { const c = new ApiError('', 0, null); c.cancelled = true; throw c; }
      return mutate(method, path, Object.assign({}, body, { confirm: true }), { rev: false });
    }
    throw e;
  }
}

// ------------------------------------------------------------ toasts, live region

function toast(msg, kind) {
  if (!msg) return;
  const box = $('toasts');
  const t = el('div', { class: 'toast' + (kind ? ' ' + kind : ''), text: msg });
  box.append(t);
  while (box.children.length > 4) box.firstChild.remove();
  setTimeout(() => t.remove(), kind === 'bad' ? 9000 : 6000);
  announce(msg);
}
let liveTimer = null;
function announce(msg) {
  const live = $('live');
  clearTimeout(liveTimer);
  live.textContent = '';
  liveTimer = setTimeout(() => { live.textContent = msg; }, 60);
}
EA.toast = toast;
EA.announce = announce;

// ------------------------------------------------------------ dialogs

/** showModal with focus return on close. */
function openDlg(d, focus) {
  const back = document.activeElement;
  d.addEventListener('close', () => { if (back && back.isConnected && typeof back.focus === 'function') back.focus(); }, { once: true });
  d.showModal();
  if (focus) focus.focus();
}
EA.openDlg = openDlg;
EA.anyDialogOpen = () => !!document.querySelector('dialog[open]');

function confirmDlg(o) {
  return new Promise((resolve) => {
    const d = $('dlg-confirm');
    setText($('dc-title'), o.title || 'Are you sure?');
    const body = $('dc-body');
    body.textContent = '';
    for (const part of [].concat(o.body || [])) body.append(typeof part === 'string' ? el('p', { text: part }) : part);
    const ok = $('dc-ok');
    setText(ok, o.ok || 'Continue');
    ok.className = 'btn ' + (o.danger ? 'danger' : 'primary');
    setText($('dc-cancel'), o.cancel || 'Cancel');
    d.returnValue = 'cancel';
    d.addEventListener('close', () => resolve(d.returnValue === 'ok'), { once: true });
    openDlg(d, o.danger ? $('dc-cancel') : ok);
  });
}
EA.confirmDlg = confirmDlg;

/** Text prompt. `submit(value)` may return an error string to keep the dialog open. */
function promptDlg(o) {
  return new Promise((resolve) => {
    const d = $('dlg-text'), inp = $('dt-in'), err = $('dt-err');
    setText($('dt-title'), o.title);
    setText($('dt-label'), o.label || 'Name');
    setText($('dt-hint'), o.hint || '');
    show($('dt-hint'), !!o.hint);
    setText($('dt-ok'), o.ok || 'Save');
    inp.value = o.value || '';
    inp.placeholder = o.placeholder || '';
    inp.maxLength = o.max || 128;
    show(err, false);
    let done = false;
    const finish = (v) => { if (done) return; done = true; cleanup(); d.close(); resolve(v); };
    const onSubmit = async (e) => {
      e.preventDefault();
      const v = inp.value.trim();
      if (!v && !o.allowEmpty) { setText(err, 'Please enter a name.'); show(err, true); inp.focus(); return; }
      if (o.submit) {
        const r = await o.submit(v);
        if (typeof r === 'string') { setText(err, r); show(err, true); inp.focus(); return; }
      }
      finish(v);
    };
    const onCancel = () => finish(null);
    const onClose = () => { if (!done) { done = true; cleanup(); resolve(null); } };
    function cleanup() {
      $('dt-form').removeEventListener('submit', onSubmit);
      $('dt-cancel').removeEventListener('click', onCancel);
      d.removeEventListener('close', onClose);
    }
    $('dt-form').addEventListener('submit', onSubmit);
    $('dt-cancel').addEventListener('click', onCancel);
    d.addEventListener('close', onClose);
    openDlg(d, inp);
    inp.select();
  });
}
EA.promptDlg = promptDlg;

function errText(form, msg) {
  const p = form.querySelector('.err');
  if (!p) return;
  setText(p, msg || '');
  show(p, !!msg);
}

// ------------------------------------------------------------ polling

/** Chained poller: never overlaps, pauses while the page is hidden. */
function poller(fn, ms) {
  let timer = null, running = false, again = false;
  async function tick() {
    timer = null;
    if (document.hidden) return;
    running = true;
    try { await fn(); } catch (_) { /* reported by fn */ }
    running = false;
    if (again) { again = false; tick(); return; }
    if (!document.hidden && timer === null) timer = setTimeout(tick, typeof ms === 'function' ? ms() : ms);
  }
  return {
    start() { if (timer === null && !running) tick(); },
    stop() { clearTimeout(timer); timer = null; },
    now() { if (running) { again = true; return; } clearTimeout(timer); timer = null; tick(); },
  };
}

const pollStatus = poller(async () => {
  try {
    const st = await api('GET', 'status');
    S.status = st;
    setOnline(true);
    renderHeader(st);
    if (S.tab === 'status') renderStatusTab();
  } catch (e) {
    setOnline(false, e.message);
  }
}, 1000);

let matrixRev = null;
const pollMatrix = poller(async () => {
  if (S.online === false) return;
  const m = await api('GET', 'matrix');
  S.matrix = m;
  if (typeof m.config_revision === 'string') S.rev = m.config_revision;
  setLocked(!!m.routing_locked);
  if (m.revision !== matrixRev) {
    matrixRev = m.revision;
    if (EA.matrix) EA.matrix.update(m);
  }
}, 1000);
function refreshMatrix() { matrixRev = null; pollMatrix.now(); }
EA.refreshMatrix = refreshMatrix;

const pollSends = poller(async () => {
  if (S.tab !== 'send' || S.online === false) return;
  S.sends = await api('GET', 'sends');
  renderSends();
}, 2000);

const pollDevice = poller(async () => {
  if (S.tab !== 'settings' || S.online === false) return;
  S.device = await api('GET', 'device');
  renderDevice();
}, 2000);

function metersWanted() {
  return (S.tab === 'receive' && EA.matrix && EA.matrix.hasRows()) || S.tab === 'status' || $('dlg-send').open;
}
const pollMeters = poller(async () => {
  if (S.online === false || !metersWanted()) return;
  const m = await api('GET', 'meters');
  const rec = Array.isArray(m && m.rec) ? m.rec : [];
  const play = Array.isArray(m && m.play) ? m.play : [];
  if (S.tab === 'receive' && EA.matrix) EA.matrix.meters(rec);
  if (S.tab === 'status') renderMapMeters(play, rec);
  if ($('dlg-send').open) sendMeters(play);
}, 200);
EA.metersNow = () => pollMeters.now();

const pollNet = poller(async () => {
  if (S.tab !== 'status' || S.online === false) return;
  S.net = await api('GET', 'network');
  renderNet();
}, 5000);
const ALL_POLLS = [pollStatus, pollMatrix, pollSends, pollDevice, pollMeters, pollNet];
document.addEventListener('visibilitychange', () => {
  for (const p of ALL_POLLS) (document.hidden ? p.stop : p.start)();
});

/** Peak dBFS to a 0..1 bar height and a level class. */
function meterLevel(db) {
  const v = num(db, -120);
  const h = v <= -60 ? 0 : Math.min(1, (v + 60) / 60);
  return { h, cls: v >= -0.1 ? 'clip' : v >= -18 ? 'hot' : '' };
}
EA.meterLevel = meterLevel;

// ------------------------------------------------------------ header and banners

// A restart (SPEC 3.3) takes a few seconds: say "Reconnecting" first and
// raise the red alert only after OFFLINE_ALERT_MS.
const OFFLINE_ALERT_MS = 10000;
function setOnline(on, why) {
  const now = Date.now();
  if (!on && S.online !== false) S.offlineSince = now;
  const restarting = (S.restartWant && now - S.restartSince < 45000) || (S.restartSeenAt && now - S.restartSeenAt < 45000);
  const long = !on && now - S.offlineSince >= OFFLINE_ALERT_MS;
  show($('b-offline'), !on && !restarting && long);
  show($('b-reconnect'), !on && !restarting && !long);
  if (!on) {
    // The heading already says "not reachable"; add only a different reason.
    const extra = why && why !== 'EtherAudio is not reachable.' ? why + ' ' : '';
    setText($('b-offline-msg'), extra + 'Retrying every second. Check that EtherAudio is installed and running.');
  }
  if (S.online === on) return;
  S.online = on;
  document.body.classList.toggle('offline', !on);
  if (on) { refreshMatrix(); pollSends.now(); pollDevice.now(); }
  else for (const id of ['pill-clock', 'pill-dev', 'pill-net']) setPill($(id), 'idle', $(id).dataset.k + ': unknown');
}

function setPill(p, tone, text, title) {
  setAttr(p, 'data-tone', tone);
  setText(p.querySelector('.pill-t'), text);
  setAttr(p, 'title', title || text);
}

function clockWarnings(c) {
  return (c && Array.isArray(c.warnings)) ? c.warnings.filter((w) => typeof w === 'string') : [];
}

function clockWords(c) {
  if (!c) return { tone: 'idle', text: 'unknown' };
  if (c.ptp_enabled === false) return { tone: 'idle', text: 'PTP off, own clock' };
  // A clock warning turns the pill amber (banner b-clock).
  const warn = clockWarnings(c).length > 0;
  if (c.role === 'leader') return { tone: warn ? 'warn' : 'lead', text: 'this Mac leads' };
  if (c.role === 'follower' && c.locked && c.lock_state === 'locked_without_delay') return { tone: 'warn', text: 'locked to network leader, no delay measurement' };
  if (c.role === 'follower' && c.locked) return { tone: warn ? 'warn' : 'ok', text: 'locked to network leader' };
  if (c.role === 'follower') return { tone: 'warn', text: 'locking to network leader' };
  return { tone: 'warn', text: 'no leader found, own clock' };
}

function renderHeader(st) {
  const name = st.device_name || st.hostname || 'this Mac';
  setText($('h-dev'), name);
  document.title = 'EtherAudio on ' + name;
  setText($('h-ver'), st.version ? 'Version ' + st.version : '');
  const ck = clockWords(st.clock), c = st.clock || {}, cw = clockWarnings(c).join(' ');
  setPill($('pill-clock'), ck.tone, 'Clock: ' + ck.text, 'Clock: ' + ck.text + (c.gm_identity ? '. Leader ' + c.gm_identity : ''));
  setText($('b-clock'), cw);
  show($('b-clock'), !!cw);
  // Channel-count restart (SPEC 3.3), settled before the pill so both agree.
  // A restart started elsewhere (menu bar, CLI) is expected like our own.
  const cc = st.channels_configured;
  if (st.restart_pending) {
    S.restartSeenAt = Date.now();
    if (!S.restartWant && cc && (cc.outputs !== st.channels_play || cc.inputs !== st.channels_rec)) {
      S.restartWant = { outputs: cc.outputs, inputs: cc.inputs }; S.restartSince = Date.now(); show($('b-done'), false);
    }
  } else S.restartSeenAt = 0;
  const want = S.restartWant;
  if (want && !st.restart_pending && st.channels_play === want.outputs && st.channels_rec === want.inputs) {
    S.restartWant = null;
    setText($('b-done-msg'), 'The audio device now has ' + plural(want.outputs, 'output') + ' and ' + plural(want.inputs, 'input') + '.');
    show($('b-done'), true);
    announce($('b-done-msg').textContent);
    pollDevice.now();
  }
  const d = st.driver || {};
  const size = num(st.channels_play, 0) + ' out / ' + num(st.channels_rec, 0) + ' in';
  let tone = 'idle', words;
  if (st.restart_pending || S.restartWant) { tone = 'warn'; words = 'restarting'; }
  else if (d.connected && !d.in_sync) { tone = 'warn'; words = 'updating, ' + size; }
  else if (d.io_running) { tone = 'ok'; words = 'in use, ' + size; }
  else if (d.connected) { tone = 'ok'; words = 'ready, ' + size; }
  else words = size + ', not in use';
  setPill($('pill-dev'), tone, 'Audio device: ' + words);
  const net = [st.interface, st.ip].filter(Boolean).join(' ') + (st.interface_wireless ? ' (Wi-Fi)' : '');
  const nc0 = st.network_check, nw = (nc0 && Array.isArray(nc0.warnings) ? nc0.warnings.filter((w) => typeof w === 'string') : []).join(' ');
  setPill($('pill-net'), st.interface_error || nw ? 'warn' : 'ok', 'Network: ' + (net || 'none'), nw && 'Network: ' + net + '. ' + nw);
  setText($('b-net'), nw);
  show($('b-net'), !!nw);

  setText($('b-iface-msg'), st.interface_error || '');
  show($('b-iface'), !!st.interface_error);
  show($('b-wifi'), !!st.interface_wireless);
  const nc = st.node_id_conflict;
  show($('b-conflict'), !!nc);
  if (nc) setText($('b-conflict-msg'), [nc.other_name, nc.other_ip].filter(Boolean).join(', '));
  show($('b-restart'), !!(st.restart_pending || S.restartWant));
  // Device not in sync for 15 s.
  const bad = d.connected && !d.in_sync && !st.restart_pending;
  if (!bad) S.syncBadSince = 0; else if (!S.syncBadSince) S.syncBadSince = Date.now();
  show($('b-sync'), !!S.syncBadSince && Date.now() - S.syncBadSince > 15000);
  setLocked(!!st.routing_locked);
}

function setLocked(on) {
  if (S.locked === on && $('lock-btn').dataset.init) return;
  $('lock-btn').dataset.init = '1';
  S.locked = on;
  const b = $('lock-btn');
  setAttr(b, 'aria-pressed', on ? 'true' : 'false');
  b.textContent = '';
  b.append(icon(on ? 'lock' : 'unlock', 'ic'), el('span', { text: on ? 'Routing locked' : 'Routing unlocked' }));
  setAttr(b, 'title', on ? 'Routing is locked. Click to unlock.' : 'Click to lock routing during a service.');
  $('set-lock').checked = on;
  show($('mx-lockbar'), on);
  show($('send-lockbar'), on);
  if (EA.matrix) EA.matrix.setLocked(on);
  renderSendLock();
}
EA.isLocked = () => S.locked;

async function putLock(on) {
  try {
    const r = await api('PUT', 'lock', { locked: on });
    setLocked(!!(r && r.locked));
    announce(on ? 'Routing locked.' : 'Routing unlocked.');
    refreshMatrix();
  } catch (e) { toast(e.message, 'bad'); }
}

// ------------------------------------------------------------ tabs

const TABS = ['receive', 'send', 'presets', 'settings', 'status'];
function selectTab(name, focusTab) {
  if (!TABS.includes(name)) name = 'receive';
  S.tab = name;
  for (const t of TABS) {
    const b = $('t-' + t), on = t === name;
    setAttr(b, 'aria-selected', on ? 'true' : 'false');
    b.tabIndex = on ? 0 : -1;
    show($('tab-' + t), on);
  }
  if (focusTab) $('t-' + name).focus();
  if (location.hash !== '#' + name) history.replaceState(null, '', '#' + name);
  if (name === 'receive' && EA.matrix) EA.matrix.shown();
  if (name === 'send') pollSends.now();
  if (name === 'settings') { pollDevice.now(); loadSettings(); }
  if (name === 'presets') loadPresets();
  if (name === 'status') { renderStatusTab(); pollNet.now(); }
  pollMeters.now();
}
EA.selectTab = selectTab;

// ------------------------------------------------------------ Send tab

function partOutputsWords(st) {
  const outs = Array.isArray(st.outputs) ? st.outputs : [];
  const used = outs.filter((o) => o != null);
  const silent = [];
  outs.forEach((o, i) => { if (o == null) silent.push(num(st.first, 1) + i); });
  let s = used.length ? (used.length === 1 ? 'Output ' : 'Outputs ') + runs(used) : 'No outputs';
  if (silent.length) s += '; ' + (silent.length === 1 ? 'place ' : 'places ') + runs(silent) + ' silent';
  return s;
}

const sendCards = new Map();
function renderSends() {
  const data = S.sends;
  if (!data) return;
  const list = Array.isArray(data.sends) ? data.sends : [];
  setText($('send-total'), 'Total sent from this Mac: about ' + r1(num(data.total_bandwidth_mbps, 0)) + ' Mbit/s');
  show($('send-empty'), list.length === 0);
  const box = $('send-list');
  const seen = new Set();
  let prev = null;
  for (const s of list) {
    seen.add(s.id);
    let c = sendCards.get(s.id);
    if (!c) { c = buildSendCard(s.id); sendCards.set(s.id, c); }
    updateSendCard(c, s);
    const want = prev ? prev.nextSibling : box.firstChild;
    if (want !== c.root) box.insertBefore(c.root, want);
    prev = c.root;
  }
  for (const [id, c] of sendCards) if (!seen.has(id)) { c.root.remove(); sendCards.delete(id); }
  renderSendLock();
}

function buildSendCard(id) {
  const c = { id };
  c.name = el('input', { class: 'sname', maxLength: 100, spellcheck: false, autocomplete: 'off', attrs: { 'aria-label': 'Send name' } });
  c.name.addEventListener('focus', () => { c.name.dataset.orig = c.name.value; });
  c.name.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); c.name.blur(); }
    else if (e.key === 'Escape') { c.name.value = c.name.dataset.orig || ''; c.name.blur(); }
  });
  c.name.addEventListener('change', async () => {
    const v = c.name.value.trim();
    if (!v || v === c.name.dataset.orig) { c.name.value = c.name.dataset.orig || ''; return; }
    try { await mutate('PATCH', 'sends/' + encodeURIComponent(id), { name: v }, { rev: false }); announce('Send renamed to ' + v + '.'); }
    catch (e) { c.name.value = c.name.dataset.orig || ''; if (!e.handled) toast(e.message, 'bad'); }
    pollSends.now(); refreshMatrix();
  });
  c.sw = el('input', { type: 'checkbox', attrs: { role: 'switch' } });
  c.swText = el('span');
  c.sw.addEventListener('change', async () => {
    const want = c.sw.checked;
    c.sw.disabled = true;
    try { await withConfirm('PATCH', 'sends/' + encodeURIComponent(id), { enabled: want }); announce((want ? 'Sending ' : 'Stopped sending ') + c.data.name + '.'); }
    catch (e) { c.sw.checked = !want; if (!e.handled && !e.cancelled) toast(e.message, 'bad'); }
    c.sw.disabled = false;
    pollSends.now(); refreshMatrix();
  });
  c.edit = el('button', { class: 'btn', type: 'button', text: 'Edit channels', onclick: () => openSendDlg(c.data) });
  c.adv = el('button', { class: 'btn', type: 'button', text: 'Advanced', onclick: () => openAdvanced(c.data) });
  c.del = el('button', { class: 'btn danger', type: 'button', text: 'Delete', onclick: () => deleteSend(c.data) });
  c.sum = el('p', { class: 'sum' });
  c.tbody = el('tbody');
  c.root = el('article', { class: 'scard', attrs: { 'aria-label': 'Send' } }, [
    el('div', { class: 'scard-h' }, [
      c.name,
      el('label', { class: 'sw' }, [c.sw, el('span', { class: 'trk', attrs: { 'aria-hidden': 'true' } }), c.swText]),
      el('div', { class: 'acts' }, [c.edit, c.adv, c.del]),
    ]),
    c.sum,
    el('div', { class: 'table-wrap' }, [el('table', { class: 'tbl' }, [
      el('thead', null, [el('tr', null, ['Network stream', 'Carries', 'Address', 'Status'].map((h) => el('th', { attrs: { scope: 'col' }, text: h })))]),
      c.tbody,
    ])]),
  ]);
  return c;
}

function updateSendCard(c, s) {
  c.data = s;
  if (document.activeElement !== c.name) c.name.value = s.name;
  setAttr(c.root, 'aria-label', 'Send ' + s.name);
  c.root.classList.toggle('off', !s.enabled);
  if (!c.sw.disabled) c.sw.checked = !!s.enabled;
  setAttr(c.sw, 'aria-label', 'Sending ' + s.name);
  setText(c.swText, s.enabled ? 'Sending' : 'Off');
  const streams = Array.isArray(s.streams) ? s.streams : [];
  const nch = num(s.channel_count, 0);
  setText(c.sum, (s.outputs ? 'Outputs ' + s.outputs : 'No outputs') + ' · ' + plural(nch, 'channel') + ' · ' +
    plural(streams.length, 'network stream') + ' · about ' + r1(num(s.bandwidth_mbps, 0)) + ' Mbit/s' +
    (Array.isArray(s.empty_places) && s.empty_places.length ? ' · ' + plural(s.empty_places.length, 'empty place') : ''));
  const rows = streams.map((st) => {
    let status, cls;
    if (st.error) { status = 'Error: ' + st.error; cls = 'st-bad'; }
    else if (st.warning) { status = 'Warning: ' + st.warning; cls = 'st-warn'; }
    else if (!s.enabled) { status = 'Off'; cls = ''; }
    else { status = 'Sending'; cls = 'st-ok'; }
    return el('tr', null, [
      el('td', { text: st.name }),
      el('td', { text: partOutputsWords(st) }),
      el('td', { class: 'mono', text: (st.dest || 'automatic') + ':' + st.port }),
      el('td', { class: cls, text: status }),
    ]);
  });
  c.tbody.replaceChildren(...rows);
}

function renderSendLock() {
  for (const c of sendCards.values()) for (const b of [c.edit, c.adv, c.del, c.sw, c.name]) b.disabled = S.locked;
  $('send-new').disabled = S.locked;
}

function localRouteCount(key) {
  const m = S.matrix;
  if (!m || !Array.isArray(m.inputs)) return 0;
  return m.inputs.filter((i) => i.route && i.route.source === key).length;
}

async function deleteSend(s) {
  const n = localRouteCount(s.local_source_key);
  const body = ['Delete ' + s.name + '? Receivers lose these ' + plural(num(s.channel_count, 0), 'channel') + '.'];
  if (n) body.push(plural(n, 'route') + ' on this Mac ' + (n === 1 ? 'uses' : 'use') + ' it and ' + (n === 1 ? 'is' : 'are') + ' removed.');
  if (!(await confirmDlg({ title: 'Delete ' + s.name + '?', body, ok: 'Delete', danger: true }))) return;
  try {
    const r = await mutate('DELETE', 'sends/' + encodeURIComponent(s.id), undefined, { rev: false });
    // A deleted send cannot be undone; drop undo steps that route from it.
    if (EA.matrix) EA.matrix.dropUndoFor(s.local_source_key);
    announce('Deleted ' + s.name + '.' + (r && r.removed_routes ? ' ' + plural(r.removed_routes, 'route') + ' on this Mac ' + (r.removed_routes === 1 ? 'was' : 'were') + ' removed.' : ''));
  } catch (e) { if (!e.handled) toast(e.message, 'bad'); }
  pollSends.now(); refreshMatrix();
}

// --- New send / Edit channels dialog

const SD = { mode: 'new', send: null, sel: [], anchor: null, cells: [], outputs: 64 };

function outputNames() { return (S.names && S.names.outputs) || {}; }

function openSendDlg(send) {
  SD.mode = send ? 'edit' : 'new';
  SD.send = send || null;
  SD.outputs = num(S.status && S.status.channels_configured && S.status.channels_configured.outputs, num(S.status && S.status.channels_play, 64));
  SD.sel = send ? send.slots.filter((x) => x != null) : [];
  SD.anchor = null;
  setText($('dsn-title'), send ? 'Edit channels of ' + send.name : 'New send');
  setText($('dsn-ok'), send ? 'Save' : 'Create');
  show($('dsn-name-wrap'), !send);
  if (!send) $('dsn-name').value = defaultSendName();
  errText($('dsn-form'), '');
  loadNames().then(() => { buildOutGrid(); syncSendDlg(true); });
  buildOutGrid();
  syncSendDlg(true);
  openDlg($('dlg-send'), send ? $('dsn-list') : $('dsn-name'));
  pollMeters.now();
}

function defaultSendName() {
  const list = (S.sends && S.sends.sends) || [];
  if (!list.length) return (S.status && S.status.device_name) || 'Send 1';
  const used = new Set(list.map((s) => s.name.trim().toLowerCase()));
  for (let n = 1; ; n++) if (!used.has('send ' + n)) return 'Send ' + n;
}

function buildOutGrid() {
  const grid = $('dsn-grid');
  const names = outputNames();
  SD.cells = [];
  const kids = [];
  for (let o = 1; o <= SD.outputs; o++) {
    const nm = names[String(o)] || '';
    const b = el('button', {
      class: 'og', type: 'button', tabIndex: -1,
      attrs: { 'aria-pressed': 'false', 'aria-label': 'Output ' + o + (nm ? ' ' + nm : ''), 'data-o': o },
    }, [el('span', { class: 'n', text: String(o) }), ' ', el('span', { class: 'l', text: nm }), el('i', { class: 'om' })]);
    const pen = el('button', { class: 'ibtn', type: 'button', tabIndex: -1, attrs: { 'aria-label': 'Name output ' + o, title: 'Name output ' + o } }, [icon('pencil')]);
    pen.addEventListener('click', () => renameOutput(o));
    SD.cells.push(b);
    kids.push(el('div', { class: 'og-wrap' }, [b, pen]));
  }
  grid.replaceChildren(...kids);
  if (SD.cells[0]) SD.cells[0].tabIndex = 0;
}

async function renameOutput(o) {
  const cur = outputNames()[String(o)] || '';
  const v = await promptDlg({
    title: 'Name output ' + o, label: 'Name', value: cur, max: 32, allowEmpty: true,
    hint: 'Shown on receivers as the channel name. Leave empty to remove the name.',
    submit: async (val) => {
      try { S.names = await api('PUT', 'channel-names', { outputs: { [o]: val } }); return null; }
      catch (e) { return e.message; }
    },
  });
  if (v != null) { buildOutGrid(); syncSendDlg(true); pollSends.now(); }
}

$('dsn-grid').addEventListener('click', (e) => {
  const b = e.target.closest('.og');
  if (!b) return;
  const o = +b.dataset.o;
  if (e.shiftKey && SD.anchor) {
    const on = SD.sel.includes(SD.anchor);
    const [a, z] = SD.anchor < o ? [SD.anchor, o] : [o, SD.anchor];
    for (let i = a; i <= z; i++) toggleOut(i, on);
  } else {
    toggleOut(o, !SD.sel.includes(o));
    SD.anchor = o;
  }
  focusOut(o);
  syncSendDlg(true);
});
$('dsn-grid').addEventListener('keydown', (e) => {
  const b = e.target.closest('.og');
  if (!b) return;
  const o = +b.dataset.o;
  const cols = Math.max(1, Math.round($('dsn-grid').clientWidth / (b.parentNode.offsetWidth + 3)));
  const mv = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: cols, ArrowUp: -cols, Home: 1 - o, End: SD.outputs - o }[e.key];
  if (mv !== undefined) {
    e.preventDefault();
    const t = Math.min(SD.outputs, Math.max(1, o + mv));
    if (e.shiftKey && e.key.startsWith('Arrow')) toggleOut(t, SD.sel.includes(o));
    focusOut(t);
    if (e.shiftKey) syncSendDlg(true);
  } else if (e.key === ' ' || e.key === 'Enter') {
    e.preventDefault();
    toggleOut(o, !SD.sel.includes(o));
    SD.anchor = o;
    syncSendDlg(true);
  }
});
function focusOut(o) {
  for (const c of SD.cells) c.tabIndex = -1;
  const c = SD.cells[o - 1];
  if (c) { c.tabIndex = 0; c.focus(); }
}
function toggleOut(o, on) {
  const i = SD.sel.indexOf(o);
  if (on && i < 0) {
    // Keep the current places first; new outputs go at the end in ascending order.
    SD.sel.push(o);
  } else if (!on && i >= 0) SD.sel.splice(i, 1);
}
const quick = [['1-8', 8], ['1-16', 16], ['1-32', 32], ['1-64', 64], ['All', 0], ['None', -1]];
$('dsn-quick').replaceChildren(...quick.map(([t, n]) => el('button', {
  class: 'btn small', type: 'button', text: t,
  onclick: () => {
    const max = n === 0 ? SD.outputs : n;
    SD.sel = n < 0 ? [] : SD.sel.filter((o) => o <= max);
    for (let o = 1; n >= 0 && o <= Math.min(max, SD.outputs); o++) if (!SD.sel.includes(o)) SD.sel.push(o);
    syncSendDlg(true);
  },
})));
$('dsn-list').addEventListener('input', () => {
  const r = parseChannels($('dsn-list').value, SD.outputs);
  if (r.error) { setAttr($('dsn-list'), 'aria-invalid', 'true'); errText($('dsn-form'), r.error.charAt(0).toUpperCase() + r.error.slice(1) + '.'); return; }
  setAttr($('dsn-list'), 'aria-invalid', null);
  errText($('dsn-form'), '');
  SD.sel = r.list;
  syncSendDlg(false);
});
$('dsn-name').addEventListener('input', () => syncSendDlg(false));

/** The places after removing and adding (SPEC 7.3: remove, trim, append). */
function simulate(slots, sel) {
  const want = new Set(sel);
  const out = slots.map((x) => (x != null && !want.has(x) ? null : x));
  while (out.length && out[out.length - 1] == null) out.pop();
  const have = new Set(out.filter((x) => x != null));
  for (const o of sel) if (!have.has(o)) out.push(o);
  return out;
}
function partName(name, cps, part) { return name + ' ' + ((part - 1) * cps + 1) + '-' + part * cps; }

function syncSendDlg(updateText) {
  const quickBtns = $('dsn-quick').children;
  quick.forEach(([, n], i) => { quickBtns[i].disabled = n > SD.outputs; });
  const selSet = new Set(SD.sel);
  for (const c of SD.cells) setAttr(c, 'aria-pressed', selSet.has(+c.dataset.o) ? 'true' : 'false');
  if (updateText) {
    const ordered = SD.mode === 'new' ? SD.sel.slice().sort((a, b) => a - b) : SD.sel;
    if (SD.mode === 'new') SD.sel = ordered;
    $('dsn-list').value = runsInOrder(ordered);
    setAttr($('dsn-list'), 'aria-invalid', null);
    errText($('dsn-form'), '');
  }
  const pv = $('dsn-preview');
  pv.textContent = '';
  if (SD.mode === 'new') {
    const name = $('dsn-name').value.trim() || 'Send';
    const n = SD.sel.length;
    if (!n) { pv.append('Choose at least one output.'); return; }
    const parts = Math.ceil(n / 8);
    const names = [];
    let mb = 0;
    for (let k = 1; k <= parts; k++) { names.push(partName(name, 8, k)); mb += streamMbps(Math.min(8, n - (k - 1) * 8)); }
    pv.append('Sent as ' + plural(parts, 'network stream') + ': ' + names.join(', ') + ' (about ' + r1(mb) + ' Mbit/s).');
    return;
  }
  const s = SD.send;
  const cps = num(s.channels_per_stream, 8);
  const before = s.slots;
  const after = simulate(before, SD.sel);
  const lines = [];
  const nParts = Math.ceil(before.length / cps);
  const where = (pos) => {
    const part = Math.ceil(pos / cps);
    const pn = part <= nParts && s.streams[part - 1] ? s.streams[part - 1].name : partName(s.name, cps, part);
    return part <= nParts ? pn + ' channel ' + (pos - (part - 1) * cps) : 'new stream ' + pn;
  };
  for (let i = 0; i < Math.max(before.length, after.length); i++) {
    const a = before[i], b = after[i];
    if (a === b || (a == null && b == null)) continue;
    const pos = i + 1;
    let what;
    if (b === undefined) what = 'Output ' + a + ' is removed';
    else if (b == null) what = 'Output ' + a + ' becomes silent';
    else if (a == null || a === undefined) what = 'Output ' + b;
    else what = 'Output ' + a + ' becomes Output ' + b;
    lines.push('Place ' + pos + ' (' + where(pos) + '): ' + what);
  }
  if (!SD.sel.length) pv.append('A send needs at least one channel. Delete the send instead.');
  else if (!lines.length) pv.append('No changes.');
  else {
    pv.append(el('p', { text: 'New channels are added at the end, so everything already being received stays where it is. Removed outputs become silent places, so the other channels do not move.' }));
    pv.append(el('ul', { class: 'chg' }, lines.map((l) => el('li', { text: l }))));
  }
  const empties = [];
  before.forEach((x, i) => { if (x == null) empties.push(i + 1); });
  if (empties.length) {
    const free = [];
    for (let o = 1; o <= SD.outputs; o++) if (!before.includes(o)) free.push(o);
    pv.append(el('p', { text: 'Empty places' }));
    pv.append(el('div', { class: 'fills' }, empties.map((pos) => {
      const selId = 'fill-' + pos;
      const sel = el('select', { id: selId, attrs: { 'aria-label': 'Output for empty place ' + pos } }, free.map((o) => el('option', { value: String(o), text: 'Output ' + o })));
      return el('div', { class: 'fill' }, [
        el('span', { text: 'Place ' + pos + ' (' + where(pos) + ')' }), sel,
        el('button', { class: 'btn small', type: 'button', text: 'Fill…', disabled: !free.length || S.locked, onclick: () => fillPlace(s, pos, +sel.value, where(pos)) }),
      ]);
    })));
  }
}
function runsInOrder(list) {
  const out = [];
  for (let i = 0; i < list.length;) {
    let j = i;
    while (j + 1 < list.length && list[j + 1] === list[j] + 1) j++;
    out.push(j > i ? list[i] + '-' + list[j] : String(list[i]));
    i = j + 1;
  }
  return out.join(', ');
}

async function fillPlace(s, pos, output, where) {
  const ok = await confirmDlg({ title: 'Fill an empty place', body: 'Put Output ' + output + ' in empty place ' + pos + '? Devices receiving ' + where + ' will hear it.', ok: 'Put it there' });
  if (!ok) return;
  try {
    const r = await withConfirm('PATCH', 'sends/' + encodeURIComponent(s.id), { place: [{ position: pos, output }] });
    SD.send = r;
    SD.sel = r.slots.filter((x) => x != null);
    syncSendDlg(true);
    announce('Place ' + pos + ' now carries Output ' + output + '.');
    pollSends.now();
  } catch (e) { if (!e.cancelled && !e.handled) errText($('dsn-form'), e.message); }
}

$('dsn-cancel').addEventListener('click', () => $('dlg-send').close());
$('dsn-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const form = $('dsn-form');
  const r = parseChannels($('dsn-list').value, SD.outputs);
  if (r.error) { errText(form, r.error); return; }
  SD.sel = r.list;
  try {
    if (SD.mode === 'new') {
      const name = $('dsn-name').value.trim();
      if (!name) { errText(form, 'Please give the send a name.'); $('dsn-name').focus(); return; }
      if (!SD.sel.length) { errText(form, 'Choose at least one output.'); return; }
      const s = await withConfirm('POST', 'sends', { name, outputs: SD.sel });
      announce('Created ' + (s && s.name ? s.name : name) + '.');
    } else {
      const s = SD.send;
      const cur = new Set(s.slots.filter((x) => x != null));
      const want = new Set(SD.sel);
      const body = {};
      const rem = [...cur].filter((o) => !want.has(o));
      const add = SD.sel.filter((o) => !cur.has(o));
      if (rem.length) body.remove_outputs = rem;
      if (add.length) body.add_outputs = add;
      if (!rem.length && !add.length) { $('dlg-send').close(); return; }
      await withConfirm('PATCH', 'sends/' + encodeURIComponent(s.id), body);
      announce('Saved the channels of ' + s.name + '.');
    }
    $('dlg-send').close();
  } catch (err) {
    if (!err.cancelled && !err.handled) errText(form, err.message);
  }
  pollSends.now(); refreshMatrix();
});

function sendMeters(play) {
  for (const c of SD.cells) {
    const lv = meterLevel(play[+c.dataset.o - 1]);
    const bar = c.lastChild;
    bar.style.width = Math.round(lv.h * 100) + '%';
    bar.className = 'om' + (lv.cls ? ' ' + lv.cls : '');
  }
}

// --- Advanced dialog

let advSend = null;
function openAdvanced(s) {
  advSend = s;
  setText($('da-title'), 'Advanced: ' + s.name);
  $('da-cps').value = s.channels_per_stream;
  errText($('da-form'), '');
  renderAdvStreams();
  openDlg($('dlg-adv'), $('da-cps'));
}
function renderAdvStreams() {
  const s = advSend;
  $('da-streams').tBodies[0].replaceChildren(...s.streams.map((st) => {
    const name = el('input', { value: st.custom_name ? st.name : '', placeholder: st.name, maxLength: 128, attrs: { 'aria-label': 'Name of stream ' + st.part } });
    const dest = el('input', { value: st.dest || '', placeholder: 'automatic', attrs: { 'aria-label': 'Address of stream ' + st.part, inputmode: 'decimal' } });
    const port = el('input', { type: 'number', min: 1, max: 65535, value: st.port, attrs: { 'aria-label': 'Port of stream ' + st.part } });
    const save = el('button', { class: 'btn small', type: 'button', text: 'Save', onclick: async () => {
      const body = { name: name.value.trim() ? name.value.trim() : null, port: +port.value };
      if (dest.value.trim() && dest.value.trim() !== st.dest) body.dest = dest.value.trim();
      try {
        advSend = await mutate('PATCH', 'sends/' + encodeURIComponent(s.id) + '/streams/' + st.part, body, { rev: false });
        errText($('da-form'), '');
        renderAdvStreams();
        announce('Saved stream ' + st.part + '.');
        pollSends.now();
      } catch (e) { if (!e.handled) errText($('da-form'), e.message); }
    } });
    return el('tr', null, [el('td', null, [name]), el('td', null, [dest]), el('td', null, [port]), el('td', null, [save])]);
  }));
}
$('da-cps-ok').addEventListener('click', async () => {
  const v = +$('da-cps').value;
  if (!(v >= 1 && v <= 8 && Math.floor(v) === v)) { errText($('da-form'), 'Channels per stream must be a whole number from 1 to 8.'); return; }
  if (v === advSend.channels_per_stream) return;
  if (!(await confirmDlg({ title: 'Change channels per stream?', body: 'Channels move to other network streams. Devices receiving ' + advSend.name + ' may need to be routed again.', ok: 'Change' }))) return;
  try { advSend = await withConfirm('PATCH', 'sends/' + encodeURIComponent(advSend.id), { channels_per_stream: v }); renderAdvStreams(); errText($('da-form'), ''); announce('Channels per stream changed to ' + v + '.'); }
  catch (e) { if (!e.cancelled && !e.handled) errText($('da-form'), e.message); }
  pollSends.now();
});
$('da-compact').addEventListener('click', async () => {
  if (!(await confirmDlg({ title: 'Tidy up ' + advSend.name + '?', body: 'Empty places are removed and the channels after them move up. Devices receiving ' + advSend.name + ' may need to be routed again.', ok: 'Tidy up' }))) return;
  try { advSend = await mutate('POST', 'sends/' + encodeURIComponent(advSend.id) + '/compact', {}, { rev: false }); renderAdvStreams(); announce('Tidied up ' + advSend.name + '.'); }
  catch (e) { if (!e.handled) errText($('da-form'), e.message); }
  pollSends.now();
});
$('da-close').addEventListener('click', () => $('dlg-adv').close());
$('da-form').addEventListener('submit', (e) => e.preventDefault());

// ------------------------------------------------------------ Presets tab

async function loadPresets() {
  try { S.presets = await api('GET', 'presets'); renderPresets(); } catch (e) { toast(e.message, 'bad'); }
}
function renderPresets() {
  const list = (S.presets && S.presets.presets) || [];
  show($('pre-empty'), !list.length);
  $('pre-tbl').tBodies[0].replaceChildren(...list.map((p) => el('tr', null, [
    el('td', { text: p.name }),
    el('td', { text: fmtDate(p.saved_unix_ms) }),
    el('td', { class: 'num', text: String(p.routes) }),
    el('td', { class: 'acts' }, [
      el('button', { class: 'btn small', type: 'button', text: 'Load…', disabled: S.locked, attrs: { 'aria-label': 'Load ' + p.name }, onclick: () => loadPreset(p.name) }),
      ' ',
      el('button', { class: 'btn small', type: 'button', text: 'Replace with current routing', attrs: { 'aria-label': 'Replace with current routing: ' + p.name }, onclick: () => savePreset(p.name, true) }),
      ' ',
      el('button', { class: 'btn small danger', type: 'button', text: 'Delete', attrs: { 'aria-label': 'Delete ' + p.name }, onclick: () => deletePreset(p.name) }),
    ]),
  ])));
}
function sourceName(key) {
  const m = S.matrix;
  const s = m && Array.isArray(m.sources) ? m.sources.find((x) => x.key === key) : null;
  return s ? s.display_name + (s.host && !s.local ? ' (' + s.host + ')' : '') : key;
}
EA.sourceName = sourceName;
function presetSummary(r) {
  const changed = num(r.added, 0) + num(r.replaced, 0);
  const removed = num(r.removed, 0);
  const missing = Array.isArray(r.missing) ? r.missing : [];
  const miss = [...new Set(missing.map((x) => x.source))];
  const parts = [];
  if (changed) parts.push(plural(changed, 'route') + ' change');
  if (removed) parts.push(removed + (removed === 1 ? ' is' : ' are') + ' removed');
  if (miss.length) parts.push(plural(miss.length, 'source') + (miss.length === 1 ? ' is' : ' are') + ' missing: ' + miss.map(sourceName).join(', '));
  if (!parts.length) return 'Nothing changes: the routing already matches this preset.';
  return parts.join(', ') + '.';
}
async function loadPreset(name) {
  const path = 'presets/' + encodeURIComponent(name) + '/apply';
  let dry;
  try { dry = await api('POST', path, { dry_run: true }); } catch (e) { toast(e.message, 'bad'); return; }
  if (!(await confirmDlg({ title: 'Load preset ' + name + '?', body: presetSummary(dry), ok: 'Load' }))) return;
  try {
    const r = await mutate('POST', path, {});
    if (r && Array.isArray(r.before) && r.before.length && EA.matrix) {
      let after = null;
      try { after = (await api('GET', 'routes')).routes; } catch (_) { after = null; }
      EA.matrix.pushUndo(r.before, 'load ' + name, after);
    }
    announce('Loaded preset ' + name + '. ' + presetSummary(r));
  } catch (e) { if (!e.handled) toast(e.message, 'bad'); }
  refreshMatrix();
}
async function savePreset(name, replace) {
  if (!name) {
    name = await promptDlg({ title: 'Save current routing as a preset', label: 'Preset name', max: 64, ok: 'Save',
      submit: async (v) => {
        if (v.includes('/')) return 'A preset name cannot contain "/".';
        try { await api('POST', 'presets', { name: v }); return null; }
        catch (e) {
          if (e.status === 409) {
            const ok = await confirmDlg({ title: 'Replace preset ' + v + '?', body: 'A preset called ' + v + ' already exists.', ok: 'Replace' });
            if (!ok) return 'Choose another name.';
            try { await api('POST', 'presets', { name: v, replace: true }); return null; } catch (e2) { return e2.message; }
          }
          return e.message;
        }
      } });
    if (name) announce('Saved preset ' + name + '.');
  } else if (replace) {
    if (!(await confirmDlg({ title: 'Replace preset ' + name + '?', body: 'The preset is overwritten with the current routing.', ok: 'Replace' }))) return;
    try { await api('POST', 'presets', { name, replace: true }); announce('Replaced preset ' + name + '.'); } catch (e) { toast(e.message, 'bad'); }
  }
  loadPresets();
}
async function deletePreset(name) {
  if (!(await confirmDlg({ title: 'Delete preset ' + name + '?', body: 'The routes themselves do not change.', ok: 'Delete', danger: true }))) return;
  try { await api('DELETE', 'presets/' + encodeURIComponent(name)); announce('Deleted preset ' + name + '.'); } catch (e) { toast(e.message, 'bad'); }
  loadPresets();
}
$('pre-save').addEventListener('click', () => savePreset(null, false));

// ------------------------------------------------------------ Settings tab

async function loadNames() {
  try { S.names = await api('GET', 'channel-names'); } catch (_) { /* keep old */ }
  return S.names;
}
async function loadSettings() {
  const [cfg, ifs] = await Promise.all([
    api('GET', 'config').catch(() => null),
    api('GET', 'interfaces').catch(() => null),
    loadNames(),
  ]);
  if (cfg) S.config = cfg;
  if (Array.isArray(ifs)) S.interfaces = ifs;
  renderSettings();
}
const CH_PRESETS = [[2, 2], [8, 8], [16, 16], [32, 32], [64, 64], [128, 128], [256, 256]];
const LAT_PRESETS = [3, 5, 10, 20, 50];
$('set-ch-presets').replaceChildren(...CH_PRESETS.map(([o, i]) => el('button', {
  class: 'btn small', type: 'button', text: o + ' x ' + i + (o === 64 ? ' (default)' : ''),
  onclick: () => { $('set-ch-out').value = o; $('set-ch-in').value = i; },
})));
$('set-lat-presets').replaceChildren(...LAT_PRESETS.map((v) => el('button', {
  class: 'btn small', type: 'button', text: v + ' ms' + (v === 5 ? ' (default)' : ''), attrs: { 'aria-pressed': 'false', 'data-v': v },
  onclick: () => { $('set-lat-in').value = v; latWarn(); },
})));

function renderSettings() {
  const cfg = S.config, st = S.status;
  const nameIn = $('set-name-in');
  if (document.activeElement !== nameIn) nameIn.value = (cfg && cfg.device_name) || (st && st.device_name) || '';
  // Interfaces.
  const sel = $('set-if');
  if (document.activeElement !== sel) {
    const cur = cfg ? cfg.interface || '' : '';
    const opts = [el('option', { value: '', text: 'Automatic' + (st && st.interface ? ' (now ' + st.interface + ')' : '') })];
    for (const i of S.interfaces || []) opts.push(el('option', { value: i.name, text: i.name + (i.ip ? ' ' + i.ip : '') + (i.wireless ? ' (Wi-Fi)' : '') + (i.loopback ? ' (this Mac only)' : '') }));
    if (cur && !(S.interfaces || []).some((i) => i.name === cur)) opts.push(el('option', { value: cur, text: cur + ' (not available)' }));
    sel.replaceChildren(...opts);
    sel.value = cur;
  }
  if (cfg && cfg.ptp && document.activeElement !== $('set-ptp')) $('set-ptp').value = cfg.ptp.mode || 'auto';
  const nw = (cfg && cfg.network) || {};
  if (!$('set-np').contains(document.activeElement)) {
    $('set-qos').value = nw.qos || 'aes67'; $('set-igq').value = nw.igmp_querier || 'auto'; $('set-igr').checked = nw.igmp_refresh !== false;
  }
  const c = (st && st.clock) || {};
  const facts = [['Clock', clockWords(c).text], ['Leader', c.gm_identity || '-'], ['This Mac', c.identity || '-']];
  if (c.role === 'follower') facts.push(['Offset', c.offset_ns != null ? Math.round(c.offset_ns / 100) / 10 + ' µs' : '-']);
  if (c.role === 'follower' && c.master_ip) facts.push(['Leader address', c.master_ip]);
  for (const w of clockWarnings(c)) facts.push(['Warning', w]);
  $('set-clock').replaceChildren(...facts.flatMap(([k, v]) => [el('dt', { text: k }), el('dd', { text: v })]));
  renderNames();
  // Sources added by SDP.
  const man = ((S.matrix && S.matrix.sources) || []).filter((s) => s.manual && !s.local);
  show($('set-manual-empty'), !man.length);
  $('set-manual').replaceChildren(...man.map((s) => el('li', null, [
    el('span', { text: s.display_name + (s.host ? ' (' + s.host + ')' : '') + (srcWaiting(s) ? ', waiting for source' : s.present ? '' : ', receiving') }),
    el('button', { class: 'btn small danger', type: 'button', text: 'Forget', disabled: S.locked, onclick: () => EA.matrix && EA.matrix.forget(s.key) }),
  ])));
  setText($('set-node'), (st && st.node_id) || '-');
  $('set-ident-adv').open = $('set-ident-adv').open || !!(st && st.node_id_conflict);
  renderDevice();
}

function renderDevice() {
  const d = S.device;
  if (!d) return;
  const outIn = $('set-ch-out'), inIn = $('set-ch-in');
  const form = $('set-ch');
  if (!form.contains(document.activeElement) && !form.dataset.dirty) { outIn.value = d.outputs; inIn.value = d.inputs; }
  const ca = d.core_audio || {};
  let now = 'Configured: ' + d.outputs + ' outputs, ' + d.inputs + ' inputs.';
  if (d.running && (d.running.outputs !== d.outputs || d.running.inputs !== d.inputs)) now += ' Running: ' + d.running.outputs + ' x ' + d.running.inputs + '.';
  now += ca.connected ? ' Audio device: ' + ca.outputs + ' outputs, ' + ca.inputs + ' inputs' + (ca.in_sync ? '.' : ', updating.') : ' The audio device is not connected right now.';
  setText($('set-ch-now'), now);
  const lat = $('set-lat');
  if (!lat.contains(document.activeElement) && !lat.dataset.dirty) $('set-lat-in').value = d.rx_latency_ms;
  for (const b of $('set-lat-presets').children) setAttr(b, 'aria-pressed', +b.dataset.v === d.rx_latency_ms ? 'true' : 'false');
  const L = d.latency || {};
  setText($('set-lat-apps'), 'Now ' + fmtMs(d.rx_latency_ms) + ' ms. Apps see ' + num(L.input_ms, 0).toFixed(1) + ' ms input and ' + num(L.output_ms, 0).toFixed(1) + ' ms output delay, plus their own buffer.');
  latWarn();
  const play = $('set-play');
  if (!play.contains(document.activeElement) && !play.dataset.dirty) $('set-play-in').value = d.playout_latency_ms;
}
function latWarn() {
  const v = parseFloat($('set-lat-in').value);
  const w = $('set-lat-warn');
  const low = isFinite(v) && v < 3 && v >= 0.25;
  setText(w, low ? 'Below 3 ms, audio from EtherAudio Macs and Dante devices cannot arrive in time and those inputs stay silent.' : '');
  show(w, low);
}
for (const f of ['set-ch', 'set-lat', 'set-play']) $(f).addEventListener('input', () => { $(f).dataset.dirty = '1'; if (f === 'set-lat') latWarn(); });

function renderNames() {
  const st = S.status;
  if (!st || !S.names) return;
  const fill = (grid, kind, count) => {
    if (grid.contains(document.activeElement)) return;
    const names = S.names[kind] || {};
    if (grid.dataset.n === String(count) && grid.dataset.v === JSON.stringify(names)) return;
    grid.dataset.n = String(count);
    grid.dataset.v = JSON.stringify(names);
    const word = kind === 'outputs' ? 'Output' : 'Input';
    const kids = [];
    for (let i = 1; i <= count; i++) {
      const inp = el('input', { value: names[String(i)] || '', maxLength: 32, attrs: { 'aria-label': word + ' ' + i + ' name', 'data-i': i } });
      inp.addEventListener('change', () => saveName(kind, i, inp));
      kids.push(el('label', null, [el('span', { text: (kind === 'outputs' ? 'Out ' : 'In ') + i }), inp]));
    }
    grid.replaceChildren(...kids);
  };
  fill($('set-names-out-grid'), 'outputs', num(st.channels_play, 64));
  fill($('set-names-in-grid'), 'inputs', num(st.channels_rec, 64));
}
async function saveName(kind, i, inp) {
  const v = inp.value.trim();
  try {
    S.names = await api('PUT', 'channel-names', { [kind]: { [i]: v } });
    announce((kind === 'outputs' ? 'Output ' : 'Input ') + i + (v ? ' named ' + v + '.' : ' name removed.'));
    if (kind === 'inputs') refreshMatrix();
  } catch (e) { toast(e.message, 'bad'); }
}
EA.saveName = async (kind, i, v) => { S.names = await api('PUT', 'channel-names', { [kind]: { [i]: v } }); };

$('set-name').addEventListener('submit', async (e) => {
  e.preventDefault();
  const v = $('set-name-in').value.trim();
  if (!v) { errText($('set-name'), 'Please enter a name.'); return; }
  try {
    const cfg = await api('GET', 'config');
    cfg.device_name = v;
    S.config = await mutate('PUT', 'config', stripCfg(cfg), { rev: false });
    errText($('set-name'), '');
    announce('This Mac is now called ' + v + ' on the network.');
    pollStatus.now(); refreshMatrix();
  } catch (err) { if (!err.handled) errText($('set-name'), err.message); }
});
/** PUT /api/v1/config takes the config as GET returns it. */
function stripCfg(cfg) { const c = Object.assign({}, cfg); delete c.if_revision; return c; }

$('set-ch').addEventListener('submit', async (e) => {
  e.preventDefault();
  const form = $('set-ch');
  const o = +$('set-ch-out').value, i = +$('set-ch-in').value;
  for (const [v, w, inp] of [[o, 'Outputs', $('set-ch-out')], [i, 'Inputs', $('set-ch-in')]]) {
    if (!(v >= 1 && v <= 256 && Math.floor(v) === v)) { errText(form, w + ' must be a whole number from 1 to 256.'); setAttr(inp, 'aria-invalid', 'true'); inp.focus(); return; }
    setAttr(inp, 'aria-invalid', null);
  }
  errText(form, '');
  const d = S.device || {};
  if (o === d.outputs && i === d.inputs) { delete form.dataset.dirty; announce('The device already has ' + o + ' outputs and ' + i + ' inputs.'); return; }
  const ok = await confirmDlg({ title: 'Change the device size?', body: 'Change EtherAudio to ' + plural(o, 'output') + ' and ' + plural(i, 'input') + '? EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. Apps using EtherAudio may need to be restarted.', ok: 'Change' });
  if (!ok) return;
  await putChannels(o, i, false);
});
async function putChannels(o, i, prune) {
  const form = $('set-ch');
  try {
    const r = await mutate('PUT', 'device/channels', { outputs: o, inputs: i, prune }, { rev: false });
    delete form.dataset.dirty;
    S.device = r;
    if (r && r.restart_pending) { S.restartWant = { outputs: o, inputs: i }; S.restartSince = Date.now(); show($('b-restart'), true); show($('b-done'), false); announce('EtherAudio is restarting to change the channel count.'); }
    renderDevice();
  } catch (e) {
    if (e.status === 409 && e.data && e.data.conflicts) {
      const c = e.data.conflicts;
      const items = [];
      if (c.routes && c.routes.length) items.push(plural(c.routes.length, 'route') + ' into ' + (c.routes.length === 1 ? 'input ' : 'inputs ') + runs(c.routes));
      // Send names: the list is only polled on the Send tab.
      if ((c.send_outputs || []).length) { try { S.sends = await api('GET', 'sends'); } catch (_) { /* ids are shown */ } }
      const sendName = (id) => { const x = ((S.sends && S.sends.sends) || []).find((y) => y.id === id); return x ? x.name : id; };
      for (const so of c.send_outputs || []) items.push('Send ' + sendName(so.send) + ': ' + (so.outputs.length === 1 ? 'output ' : 'outputs ') + runs(so.outputs));
      if (c.names && (c.names.outputs || c.names.inputs)) items.push(plural(num(c.names.outputs, 0) + num(c.names.inputs, 0), 'channel name'));
      const ok = await confirmDlg({ title: 'Some channels would no longer exist', body: [e.message, el('ul', { class: 'plan' }, items.map((t) => el('li', { text: t })))], ok: 'Remove them and apply', danger: true });
      if (ok) return putChannels(o, i, true);
    } else if (!e.handled) errText(form, e.message);
  }
}

$('set-lat').addEventListener('submit', async (e) => {
  e.preventDefault();
  const v = parseFloat($('set-lat-in').value);
  if (!(isFinite(v) && v >= 0.25 && v <= 100)) { errText($('set-lat'), 'The receive buffer must be between 0.25 and 100 ms.'); setAttr($('set-lat-in'), 'aria-invalid', 'true'); return; }
  setAttr($('set-lat-in'), 'aria-invalid', null);
  await putLatency({ rx_latency_ms: v }, $('set-lat'), 'Receive buffer set to ' + fmtMs(v) + ' ms.');
});
$('set-play').addEventListener('submit', async (e) => {
  e.preventDefault();
  const v = parseFloat($('set-play-in').value);
  if (!(isFinite(v) && v >= 0 && v <= 100)) { errText($('set-play'), 'The delay at the receiving device must be between 0 and 100 ms.'); setAttr($('set-play-in'), 'aria-invalid', 'true'); return; }
  setAttr($('set-play-in'), 'aria-invalid', null);
  await putLatency({ playout_latency_ms: v }, $('set-play'), 'Delay at the receiving device set to ' + fmtMs(v) + ' ms.');
});
async function putLatency(body, form, msg) {
  try {
    S.device = await mutate('PUT', 'device/latency', body, { rev: false });
    delete form.dataset.dirty;
    errText(form, '');
    renderDevice();
    announce(msg + (S.device.warning ? ' ' + S.device.warning : ''));
    pollStatus.now(); refreshMatrix();
  } catch (e) { if (!e.handled) errText(form, e.message); }
}
$('set-lock').addEventListener('change', () => putLock($('set-lock').checked));
$('set-net').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const cfg = await api('GET', 'config');
    const iface = $('set-if').value, mode = $('set-ptp').value;
    if (cfg.interface === iface && cfg.ptp && cfg.ptp.mode === mode) return;
    cfg.interface = iface;
    cfg.ptp = Object.assign({}, cfg.ptp, { mode });
    S.config = await mutate('PUT', 'config', stripCfg(cfg), { rev: false });
    errText($('set-net'), '');
    announce('Saved. EtherAudio restarts if the network interface changes.');
  } catch (err) { if (!err.handled) errText($('set-net'), err.message); }
});
$('set-np').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const r = await api('PUT', 'network', { qos: $('set-qos').value, igmp_querier: $('set-igq').value, igmp_refresh: $('set-igr').checked });
    if (S.config && r && r.settings) S.config.network = r.settings;
    errText($('set-np'), '');
    announce('Saved. Applied at once, no restart.');
    pollStatus.now();
  } catch (err) { errText($('set-np'), err.message); }
});
$('set-node-new').addEventListener('click', async () => {
  const ok = await confirmDlg({ title: 'Make a new identity?', body: "Other Macs will see this Mac's sends as new sources and their routes to this Mac must be set up again. Do this only on a Mac that was copied from another one.", ok: 'Make a new identity', danger: true });
  if (!ok) return;
  try { const r = await mutate('POST', 'node-id/regenerate', { confirm: true }, { rev: false }); announce('New identity ' + (r && r.node_id ? r.node_id : '') + '.'); pollStatus.now(); refreshMatrix(); }
  catch (e) { if (!e.handled) toast(e.message, 'bad'); }
});
$('b-conflict-go').addEventListener('click', () => { setTimeout(() => { $('set-ident-adv').open = true; $('set-node-new').focus(); }, 50); });

// --- Add a source from SDP
function openSdp() {
  $('ds-text').value = '';
  $('ds-label').value = '';
  $('ds-file').value = '';
  errText($('ds-form'), '');
  openDlg($('dlg-sdp'), $('ds-text'));
}
EA.openSdp = openSdp;
document.addEventListener('click', (e) => { if (e.target.closest('[data-add-sdp]')) openSdp(); if (e.target.closest('[data-unlock]')) putLock(false); });
$('ds-file').addEventListener('change', async () => {
  const f = $('ds-file').files[0];
  if (f) $('ds-text').value = (await f.text()).slice(0, 8192);
});
$('ds-cancel').addEventListener('click', () => $('dlg-sdp').close());
$('ds-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const sdp = $('ds-text').value.trim();
  if (!sdp) { errText($('ds-form'), 'Paste the SDP text first.'); return; }
  const body = { sdp: sdp + '\r\n' };
  if ($('ds-label').value.trim()) body.label = $('ds-label').value.trim();
  try {
    const s = await mutate('POST', 'sources', body, { rev: false });
    $('dlg-sdp').close();
    announce('Added source ' + (s && s.display_name ? s.display_name : '') + '.');
    refreshMatrix();
  } catch (err) { if (!err.handled) errText($('ds-form'), err.message); }
});

// ------------------------------------------------------------ Status tab

function renderStatusTab() {
  const st = S.status;
  if (!st) return;
  const P = num(st.channels_play, 0), R = num(st.channels_rec, 0);
  const sent = new Set();
  for (const t of st.tx || []) if (t.enabled) for (const o of t.outputs || []) if (o != null) sent.add(o);
  const recv = new Set();
  for (const i of (S.matrix && S.matrix.inputs) || []) if (i.route) recv.add(i.input);
  buildMap($('map-play'), P, sent, 'Out');
  buildMap($('map-rec'), R, recv, 'In');
  setText($('map-play-sum'), plural(sent.size, 'output') + ' of ' + P + ' sent.');
  setText($('map-rec-sum'), plural(recv.size, 'input') + ' of ' + R + ' receiving a route.');
  const txRows = (st.tx || []).map((t) => el('tr', null, [
    el('td', { text: t.name }),
    el('td', { class: 'mono', text: t.dest + ':' + t.port }),
    el('td', { class: 'num', text: fmtInt(t.packets) }),
    el('td', { class: 'num', text: fmtInt(t.underruns) }),
    el('td', { class: 'num', text: fmtInt(t.start_silence) }),
    el('td', { class: 'num', text: fmtInt(t.skipped) }),
    el('td', { class: 'num', text: fmtInt(t.send_errors) }),
    el('td', { class: 'num', text: String(r1(num(t.bandwidth_mbps, 0))) }),
    el('td', { class: t.error ? 'st-bad' : t.warning ? 'st-warn' : '', text: t.error ? 'Error: ' + t.error : t.warning ? 'Warning: ' + t.warning : t.enabled ? 'Sending' : 'Off' }),
  ]));
  $('st-tx').tBodies[0].replaceChildren(...txRows);
  const rx = st.rx || [];
  show($('st-rx-empty'), !rx.length);
  show($('st-rx-wrap'), rx.length > 0);
  $('st-rx').tBodies[0].replaceChildren(...rx.map((r) => el('tr', null, [
    el('td', { text: r.name + (!r.stale ? '' : r.state === 'receiving' || r.state === 'out_of_time' ? ' (from a stored SDP)' : ' (stored, waiting)') }),
    el('td', { text: runs(r.inputs || []) || '-' }),
    el('td', { class: r.error ? 'st-bad' : r.warning ? 'st-warn' : '', text: r.error ? 'Error: ' + r.error : r.warning ? 'Warning: ' + r.warning : stateWord(r.state) }),
    ...['packets', 'written', 'lost', 'late', 'early', 'malformed', 'foreign'].map((k) => el('td', { class: 'num', text: fmtInt(r[k]) })),
  ])));
  const facts = [
    ['Version', st.version], ['Uptime', fmtDuration(st.uptime_s)], ['Device', P + ' outputs, ' + R + ' inputs at ' + (num(st.sample_rate, 48000) / 1000) + ' kHz'],
    ['Receive buffer', fmtMs(st.rx_latency_ms) + ' ms'], ['Delay at the receiving device', fmtMs(st.playout_latency_ms) + ' ms'],
    ['Sent', 'about ' + r1(num(st.tx_bandwidth_mbps, 0)) + ' Mbit/s'],
    ['Routes', st.routes ? st.routes.total + ' (' + ['receiving', 'out_of_time', 'no_audio', 'waiting', 'connecting', 'error'].filter((k) => st.routes[k]).map((k) => st.routes[k] + ' ' + stateWord(k).toLowerCase()).join(', ') + ')' : '-'],
    ['Network', [st.interface, st.ip].filter(Boolean).join(' ')], ['Identity', st.node_id || '-'],
  ];
  $('st-facts').replaceChildren(...facts.flatMap(([k, v]) => [el('dt', { text: k }), el('dd', { text: v == null ? '-' : String(v) })]));
}
const SEV = { bad: ['Problem', 'st-bad'], warn: ['Warning', 'st-warn'], info: ['Note', ''], ok: ['OK', ''] };
function renderNet() {
  const n = S.net;
  if (!n || !n.interface) return;
  const i = n.interface, u = i.usb, g = n.igmp || {}, q = n.qos || {}, fw = n.firewall, sp = i.speed_mbps;
  const dl = (box, rows) => box.replaceChildren(...rows.flatMap(([k, v, c]) => [el('dt', { class: c, text: k }), el('dd', { text: v == null ? '-' : String(v) })]));
  dl($('st-net'), [
    ['Adapter', [i.name, i.kind_text, u && [u.vendor, u.product, u.speed_text].filter(Boolean).join(' ')].filter(Boolean).join(', ')],
    ['Link', i.link_active === false ? 'down' : [sp ? (sp >= 1000 ? sp / 1000 + ' Gbit/s' : sp + ' Mbit/s') : 'speed not reported', i.duplex && i.duplex + ' duplex', 'MTU ' + i.mtu].filter(Boolean).join(', ')],
    ['Querier', g.querier && g.querier.text], ['Refresh', g.refresh && g.refresh.text],
    ['Markings', q.label && q.label + ', audio DSCP ' + q.audio_dscp + ', clock DSCP ' + q.ptp_event_dscp + (q.ptp_general_dscp != null && q.ptp_general_dscp !== q.ptp_event_dscp ? ' (timing messages) and ' + q.ptp_general_dscp + ' (others)' : '')],
    ['Firewall', fw && ({ off: 'off', on: 'on', block_all: 'blocks all incoming connections' }[fw.state] || 'unknown') + (fw.state === 'on' && fw.engine_allowed != null ? (fw.engine_allowed ? ', allows' : ', blocks') + ' EtherAudio' : '')],
  ]);
  dl($('st-find'), (n.findings || []).map((f) => { const w = SEV[f.severity] || SEV.info; return [w[0], f.title + (f.fix ? ' ' + f.fix : ''), w[1]]; }));
}
/** "Waiting for source": not announced and no audio arriving (a source
 *  added by SDP is never announced but can be receiving). */
function srcWaiting(s) { return !!s && !s.present && s.state !== 'receiving' && s.state !== 'out_of_time'; }
EA.srcWaiting = srcWaiting;
const STATE_WORDS = { receiving: 'Receiving', connecting: 'Connecting', waiting: 'Waiting for source', no_audio: 'No audio arriving', out_of_time: 'Out of time', error: 'Error', available: 'Available' };
function stateWord(s) { return STATE_WORDS[s] || (s ? String(s) : '-'); }
EA.stateWord = stateWord;

function buildMap(box, n, on, word) {
  if (box.childElementCount !== n) {
    const kids = [];
    for (let i = 1; i <= n; i++) kids.push(el('div', { class: 'cm', title: word + ' ' + i }, [el('b', { text: String(i) }), el('i')]));
    box.replaceChildren(...kids);
  }
  for (let i = 0; i < n; i++) box.children[i].classList.toggle('on', on.has(i + 1));
}
function renderMapMeters(play, rec) {
  for (const [box, vals] of [[$('map-play'), play], [$('map-rec'), rec]]) {
    for (let i = 0; i < box.children.length; i++) {
      const lv = meterLevel(vals[i]);
      const bar = box.children[i].lastChild;
      bar.style.height = Math.round(lv.h * 26) + 'px';
      bar.className = lv.cls;
    }
  }
}

// ------------------------------------------------------------ init

function init() {
  const tablist = document.querySelector('.tabs');
  tablist.addEventListener('click', (e) => { const t = e.target.closest('[role="tab"]'); if (t) selectTab(t.dataset.tab); });
  tablist.addEventListener('keydown', (e) => {
    const i = TABS.indexOf(S.tab);
    const j = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: TABS.length - 1 }[e.key];
    if (j === undefined) return;
    e.preventDefault();
    selectTab(TABS[(j + TABS.length) % TABS.length], true);
  });
  window.addEventListener('hashchange', () => selectTab(location.hash.slice(1)));
  $('lock-btn').addEventListener('click', () => putLock(!S.locked));
  $('send-new').addEventListener('click', () => { loadNames(); openSendDlg(null); });
  $('b-done-x').addEventListener('click', () => show($('b-done'), false));
  // Below 720 px the wordmark is hidden; the symbol then carries the name.
  const mq = window.matchMedia('(max-width: 719px)');
  const alt = () => setAttr($('brand-symbol'), 'alt', mq.matches ? 'EtherAudio' : '');
  alt();
  if (mq.addEventListener) mq.addEventListener('change', alt);
  setLocked(false);
  if (EA.matrix) EA.matrix.init();
  selectTab(location.hash.slice(1) || 'receive');
  for (const p of ALL_POLLS) p.start();
  loadNames();
}
document.addEventListener('DOMContentLoaded', init);
EA.reloadStatus = () => pollStatus.now();
EA.reloadSends = () => pollSends.now();
})();
