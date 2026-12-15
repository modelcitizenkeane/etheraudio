// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// A small stateful stand-in for the engine's HTTP API (SPEC 7.8), used by
// the Playwright tests so they run without an engine. It implements the
// route operations of SPEC 7.5 (set, clear, map, map_host, clear_source,
// clear_all) with `before`, `mapped`, `notes` and `if_revision`, the send
// operations the UI uses, presets, lock (423), device size (409 conflicts)
// and latency, and the network settings and check of SPEC 7.9 (GET and
// PUT network, status network_check; `netExtra` overrides parts of GET
// network). Every request is recorded in `log`.

'use strict';

const crypto = require('crypto');

const LOCKED_MSG = 'Routing is locked. Unlock it in Settings or from the EtherAudio menu.';
const REV_MSG = 'Routing was changed somewhere else (another window, the menu bar or the command line). The screen has been refreshed; please check and try again.';

function clone(x) { return JSON.parse(JSON.stringify(x)); }
const r1 = (x) => Math.round(x * 10) / 10;
const mbps = (n) => ((54 + 144 * n) * 8000) / 1e6;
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

class MockEngine {
  constructor(fx) {
    this.fx = clone(fx);
    this.log = [];
    this.n = 0;
    this.instance = 'feedc0de12345678';
    this.locked = false;
    this.rx = 5.0;
    this.playout = 5.0;
    this.outputs = fx.outputs;
    this.inputs = fx.inputs;
    this.running = { outputs: fx.outputs, inputs: fx.inputs };
    this.restartPending = false;
    this.routes = new Map(fx.routes.map((r) => [r.input, Object.assign({ error: null, warning: null }, r)]));
    this.sends = clone(fx.sends);
    this.nextSeq = 2;
    this.presets = clone(fx.presets);
    this.names = clone(fx.names);
    this.fail = null; // { match: (method, path) => bool, status, body }
    this.statusExtra = {};
    this.wireless = false;
    this.net = { qos: 'aes67', igmp_querier: 'auto', igmp_refresh: true };
    this.netExtra = {};
  }
  get rev() { return this.instance + '-' + this.n; }
  bump() { this.n++; }
  src(key) { return this.fx.sources.find((s) => s.key === key); }

  stateFor(s) {
    if (!s) return { state: 'waiting', error: null };
    if (!s.present) return { state: 'waiting', error: null };
    if (s.clock === 'different') return { state: 'out_of_time', error: 'This source follows a different clock leader. Put both devices on the same PTP clock (for Dante: AES67 mode on, same clock).' };
    return { state: 'receiving', error: null };
  }

  routesJson() {
    const routes = [...this.routes.values()].sort((a, b) => a.input - b.input)
      .map((r) => ({ input: r.input, source: r.source, channel: r.channel, state: r.state, error: r.error || null, warning: r.warning || null }));
    return { inputs: this.inputs, config_revision: this.rev, routes };
  }

  sourcesJson() {
    const order = ['error', 'out_of_time', 'no_audio', 'waiting', 'connecting', 'receiving'];
    return this.fx.sources.map((s) => {
      const states = [...this.routes.values()].filter((r) => r.source === s.key).map((r) => r.state);
      let state = s.present ? 'available' : 'waiting';
      for (const o of order) if (states.includes(o)) { state = o; break; }
      const out = clone(s);
      out.state = state;
      if (s.local) {
        const send = this.sends.find((x) => 'ea-' + this.fx.node_id + '-' + x.id === s.key);
        if (send) { out.name = send.name; out.display_name = s.label || send.name; out.present = send.enabled; }
      }
      return out;
    });
  }

  matrix() {
    const inputs = [];
    for (let i = 1; i <= this.inputs; i++) {
      const r = this.routes.get(i);
      inputs.push({ input: i, name: this.names.inputs[i] || '', route: r ? { source: r.source, channel: r.channel, state: r.state, error: r.error || null, warning: r.warning || null } : null });
    }
    const body = { config_revision: this.rev, routing_locked: this.locked, device_name: this.fx.device_name, rx_latency_ms: this.rx,
      inputs, hosts: clone(this.fx.hosts), sources: this.sourcesJson() };
    const strip = JSON.stringify(body, (k, v) => (k === 'last_seen_unix_ms' ? undefined : v));
    const revision = crypto.createHash('sha1').update(strip).digest('hex').slice(0, 16);
    return Object.assign({ revision }, body);
  }

  sendJson(s) {
    const cps = s.channels_per_stream;
    const streams = s.streams.map((st, i) => {
      const outs = s.slots.slice(i * cps, (i + 1) * cps);
      return { part: st.part, id: st.id, name: st.name || s.name + ' ' + (i * cps + 1) + '-' + (i + 1) * cps, custom_name: !!st.name,
        first: i * cps + 1, channels: outs.length, dest: st.dest, port: st.port, outputs: outs, outputs_text: runs(outs),
        bandwidth_mbps: r1(mbps(outs.length)), sdp: 'v=0\r\n', packets: 1000, underruns: 0, start_silence: 2, skipped: 0, send_errors: 0, late_sends: 0, error: null, warning: null };
    });
    const empty = [];
    s.slots.forEach((x, i) => { if (x == null) empty.push(i + 1); });
    return { id: s.id, name: s.name, enabled: s.enabled, channels_per_stream: cps, port: s.port, slots: s.slots,
      outputs: runs(s.slots.filter((x) => x != null)), channel_count: s.slots.filter((x) => x != null).length, empty_places: empty,
      bandwidth_mbps: r1(streams.reduce((a, x) => a + mbps(x.channels), 0)), local_source_key: 'ea-' + this.fx.node_id + '-' + s.id, streams };
  }

  total() { return r1(this.sends.filter((s) => s.enabled).reduce((a, s) => a + this.sendJson(s).streams.reduce((b, x) => b + mbps(x.channels), 0), 0)); }

  reconcile(s) {
    while (s.slots.length && s.slots[s.slots.length - 1] == null) s.slots.pop();
    const need = Math.ceil(s.slots.length / s.channels_per_stream);
    while (s.streams.length > need) s.streams.pop();
    while (s.streams.length < need) {
      const k = s.streams.length + 1;
      s.streams.push({ part: k, id: s.id + '.' + k, name: null, dest: '239.69.20.' + (10 + this.sends.indexOf(s) * 10 + k), port: s.port });
    }
    this.syncLocalSource(s);
  }

  syncLocalSource(s) {
    const key = 'ea-' + this.fx.node_id + '-' + s.id;
    let src = this.src(key);
    const info = s.slots.map((o, i) => ({ channel: i + 1, label: o != null ? this.names.outputs[o] || '' : '', label_source: o != null && this.names.outputs[o] ? 'sender' : null, unused: o == null, available: true }));
    if (!src) {
      src = { key, kind: 'etheraudio', name: s.name, label: null, display_name: s.name, host: this.fx.device_name, host_key: 'local', local: true,
        present: s.enabled, remembered: false, manual: false, state: 'available', clock: 'same', warning: null, origin_ip: null, last_seen_unix_ms: null,
        packet_time_ms: 1, min_rx_latency_ms: 3, channels: 0, channel_info: [], streams: [] };
      const host = this.fx.hosts.find((h) => h.local);
      host.sources.push(key);
      host.sources.sort((a, b) => (this.src(a) || src).name.localeCompare((this.src(b) || src).name));
      const at = this.fx.sources.findIndex((x) => !x.local);
      this.fx.sources.splice(at < 0 ? this.fx.sources.length : at, 0, src);
    }
    src.name = s.name; src.display_name = s.name; src.present = s.enabled;
    src.channels = s.slots.length; src.channel_info = info;
    src.streams = this.sendJson(s).streams.map((st) => ({ part: st.part, name: st.name, first: st.first, channels: st.channels, dest: st.dest, port: st.port, present: s.enabled, subscribed: false, state: 'available' }));
  }

  /** SPEC 7.5 route operations on a copy; throws [status, msg]. */
  applyOps(ops) {
    const routes = new Map([...this.routes].map(([k, v]) => [k, Object.assign({}, v)]));
    const mapped = [], notes = [];
    const chk = (i, idx) => { if (!(Number.isInteger(i) && i >= 1 && i <= this.inputs)) throw [400, 'ops[' + idx + ']: Input ' + i + ' does not exist. This Mac has ' + this.inputs + ' inputs.']; };
    const src = (k, idx) => { const s = this.src(k); if (!s) throw [400, 'ops[' + idx + ']: no source "' + k + '"']; return s; };
    const put = (i, s, c) => { const st = this.stateFor(s); routes.set(i, { input: i, source: s.key, channel: c, state: st.state, error: st.error, warning: null }); };
    ops.forEach((op, idx) => {
      switch (op.op) {
        case 'set': {
          chk(op.input, idx);
          const s = src(op.source, idx);
          if (!(op.channel >= 1 && op.channel <= s.channels)) throw [400, 'ops[' + idx + ']: ' + s.display_name + ' has ' + s.channels + ' channels; channel ' + op.channel + ' does not exist.'];
          put(op.input, s, op.channel);
          break;
        }
        case 'clear': {
          chk(op.input, idx);
          const n = op.count == null ? 1 : op.count;
          for (let i = op.input; i < op.input + n; i++) routes.delete(i);
          break;
        }
        case 'map': {
          const s = src(op.source, idx);
          const c = op.first_channel == null ? 1 : op.first_channel;
          chk(op.first_input, idx);
          const avail = Math.min(s.channels - c + 1, this.inputs - op.first_input + 1);
          const want = op.count == null ? s.channels - c + 1 : op.count;
          const m = Math.min(want, avail);
          for (let j = 0; j < m; j++) put(op.first_input + j, s, c + j);
          mapped.push({ source: s.key, first_channel: c, first_input: op.first_input, count: m });
          if (m < want) notes.push('Routed ' + m + ' of ' + want + ' channels: this Mac has only ' + this.inputs + ' inputs.');
          break;
        }
        case 'map_host': {
          const h = this.fx.hosts.find((x) => x.key === op.host);
          if (!h) throw [400, 'ops[' + idx + ']: no device "' + op.host + '"'];
          chk(op.first_input, idx);
          let keys = op.sources || h.sources;
          let at = op.first_input, total = 0, done = 0;
          for (const k of keys) {
            const s = src(k, idx);
            if (h.local && !s.present) continue;
            total += s.channels;
            if (at > this.inputs) continue;
            const m = Math.min(s.channels, this.inputs - at + 1);
            for (let j = 0; j < m; j++) put(at + j, s, j + 1);
            mapped.push({ source: s.key, first_channel: 1, first_input: at, count: m });
            at += m; done += m;
          }
          if (done < total) notes.push('Routed ' + done + ' of ' + total + ' channels: this Mac has only ' + this.inputs + ' inputs.');
          break;
        }
        case 'clear_source':
          for (const [i, r] of routes) if (r.source === op.source) routes.delete(i);
          break;
        case 'clear_all':
          routes.clear();
          break;
        default: throw [400, 'ops[' + idx + ']: unknown op'];
      }
    });
    return { routes, mapped, notes };
  }

  commitRoutes(next) {
    const before = [];
    let changed = 0;
    for (let i = 1; i <= this.inputs; i++) {
      const a = this.routes.get(i), b = next.get(i);
      if ((a && !b) || (!a && b) || (a && b && (a.source !== b.source || a.channel !== b.channel))) {
        before.push({ input: i, source: a ? a.source : null, channel: a ? a.channel : null });
        changed++;
      }
    }
    this.routes = next;
    if (changed) this.bump();
    return { before, changed };
  }

  /** Handles one request: returns [status, body]. */
  handle(method, path, body) {
    this.log.push({ method, path, body });
    if (this.fail && this.fail.match(method, path, body)) { const f = this.fail; if (!f.sticky) this.fail = null; return [f.status, f.body]; }
    if (body && body.if_revision !== undefined && body.if_revision !== this.rev) return [409, { error: REV_MSG, config_revision: this.rev }];
    const p = path.split('/').map(decodeURIComponent);
    const locked = () => this.locked;
    const key = p.join('/');
    try {
      if (method === 'GET' && key === 'status') return [200, this.status()];
      if (method === 'GET' && key === 'matrix') return [200, this.matrix()];
      if (method === 'GET' && key === 'routes') return [200, this.routesJson()];
      if (method === 'GET' && key === 'meters') return [200, { play: Array.from({ length: this.running.outputs }, (_, i) => (i < 2 ? -12 : -120)), rec: Array.from({ length: this.running.inputs }, (_, i) => (i === 2 ? -6 : -120)) }];
      if (method === 'GET' && key === 'sends') return [200, { sends: this.sends.map((s) => this.sendJson(s)), total_bandwidth_mbps: this.total() }];
      if (method === 'GET' && key === 'presets') return [200, { presets: this.presets.map((x) => ({ name: x.name, saved_unix_ms: x.saved_unix_ms, routes: x.routes.length })) }];
      if (method === 'GET' && key === 'lock') return [200, { locked: this.locked }];
      if (method === 'GET' && key === 'device') return [200, this.device()];
      if (method === 'GET' && key === 'channel-names') return [200, this.names];
      if (method === 'GET' && key === 'interfaces') return [200, [{ name: 'lo', ip: '127.0.0.1', up: true, loopback: true, multicast: true, wireless: false, selected: false }, { name: 'en0', ip: '192.168.1.20', up: true, loopback: false, multicast: true, wireless: false, selected: true }]];
      if (method === 'GET' && key === 'config') return [200, { version: 2, node_id: this.fx.node_id, device_name: this.fx.device_name, channels: { outputs: this.outputs, inputs: this.inputs }, interface: '', rx_latency_ms: this.rx, playout_latency_ms: this.playout, ptp: { mode: 'auto', domain: 0, priority1: 250, priority2: 250 }, network: clone(this.net), api: { bind: '127.0.0.1:47800' }, routing_locked: this.locked }];
      if (method === 'GET' && key === 'network') return [200, this.network()];
      if (method === 'PUT' && key === 'network') {
        // As the engine: any subset, 400 on an unknown key, a bad value or
        // an empty body; works while routing is locked (not lockable).
        const keys = Object.keys(body || {}).filter((k) => k !== 'if_revision');
        if (!keys.length) return [400, { error: 'Give qos, igmp_querier or igmp_refresh.' }];
        for (const k of keys) {
          if (!(k in this.net)) return [400, { error: 'unknown field ' + k }];
          const v = body[k];
          if (k === 'qos' && !['aes67', 'dante', 'dante_cs7'].includes(v)) return [400, { error: 'qos must be aes67, dante or dante_cs7 (got "' + v + '")' }];
          if (k === 'igmp_querier' && !['auto', 'on', 'off'].includes(v)) return [400, { error: 'igmp_querier must be auto, off or on (got "' + v + '")' }];
          if (k === 'igmp_refresh' && typeof v !== 'boolean') return [400, { error: 'network.igmp_refresh must be true or false' }];
        }
        for (const k of keys) this.net[k] = body[k];
        return [200, this.network()];
      }
      if (method === 'GET' && key === 'discovered') return [200, this.fx.sources.filter((s) => !s.local && s.present).map((s) => ({ id: s.origin_ip + '-1', name: s.name, origin_ip: s.origin_ip, dest: s.streams[0].dest, port: 5004, channels: s.channels, encoding: 'L24', sample_rate: 48000, ptime_ms: 1, local: false, last_seen_s: 3, sdp: 'v=0\r\no=- 1 1 IN IP4 ' + s.origin_ip + '\r\ns=' + s.name + '\r\n', ea: null, source_key: s.key, refclk_gm: '00-1D-C1-FF-FE-12-34-56', channel_labels: [] }))];
      if (method === 'PUT' && key === 'lock') { this.locked = !!body.locked; this.bump(); return [200, { locked: this.locked }]; }
      if (key.startsWith('tx') || key.startsWith('rx')) return [410, { error: 'This endpoint was removed in 0.0.2. Use /api/v1/sends and /api/v1/routes.' }];

      const mutatesAudio = (method === 'PUT' && (key === 'config' || key === 'device/channels' || key === 'device/latency' || key === 'routes')) ||
        (p[0] === 'sends' && method !== 'GET') || (key === 'sources' && method === 'POST') || (p[0] === 'sources' && method === 'DELETE') ||
        (key === 'routes/batch') || (p[0] === 'presets' && p[2] === 'apply' && !(body && body.dry_run)) || key === 'node-id/regenerate';
      if (mutatesAudio && locked()) return [423, { error: LOCKED_MSG }];

      if (method === 'POST' && key === 'routes/batch') {
        const { routes, mapped, notes } = this.applyOps(body.ops || []);
        const { before, changed } = this.commitRoutes(routes);
        return [200, Object.assign(this.routesJson(), { changed, before, mapped, notes })];
      }
      if (method === 'PUT' && key === 'channel-names') {
        for (const k of ['outputs', 'inputs']) for (const [n, v] of Object.entries((body && body[k]) || {})) { if (v) this.names[k][n] = v; else delete this.names[k][n]; }
        this.bump();
        for (const s of this.sends) this.syncLocalSource(s);
        return [200, this.names];
      }
      if (method === 'PATCH' && p[0] === 'hosts') {
        const h = this.fx.hosts.find((x) => x.key === p[1]);
        if (!h) return [404, { error: 'No such device.' }];
        if (h.local) return [400, { error: "Change this Mac's name in Settings." }];
        h.label = body.label || h.auto_label; h.custom_label = !!body.label;
        for (const s of this.fx.sources) if (s.host_key === h.key) s.host = h.label;
        this.bump();
        return [200, h];
      }
      if (method === 'PATCH' && p[0] === 'sources') {
        const s = this.src(p[1]);
        if (!s) return [404, { error: 'No such source.' }];
        if ('label' in body) { s.label = body.label; s.display_name = body.label || s.name; }
        for (const [c, v] of Object.entries(body.channel_labels || {})) {
          const ci = s.channel_info[c - 1];
          if (v) { ci.label = v; ci.label_source = 'user'; } else { ci.label = ''; ci.label_source = null; }
        }
        s.remembered = true;
        this.bump();
        return [200, s];
      }
      if (method === 'DELETE' && p[0] === 'sources') {
        const s = this.src(p[1]);
        if (!s) return [404, { error: 'No such source.' }];
        const next = new Map([...this.routes].filter(([, r]) => r.source !== s.key));
        const { before } = this.commitRoutes(next);
        this.fx.sources = this.fx.sources.filter((x) => x !== s);
        for (const h of this.fx.hosts) h.sources = h.sources.filter((k) => k !== s.key);
        this.fx.hosts = this.fx.hosts.filter((h) => h.sources.length || h.local);
        this.bump();
        return [200, { before, config_revision: this.rev }];
      }
      if (method === 'POST' && key === 'sources') {
        if (!/^v=0/.test(body.sdp || '')) return [400, { error: 'The SDP text could not be read: missing v=0.' }];
        const s = { key: 'aes67-ffff000011112222', kind: 'aes67', name: 'Pasted', label: body.label || null, display_name: body.label || 'Pasted', host: '10.9.9.9', host_key: 'ip-10.9.9.9', local: false,
          present: false, remembered: true, manual: true, state: 'waiting', clock: 'unknown', warning: null, origin_ip: '10.9.9.9', last_seen_unix_ms: null,
          packet_time_ms: 1, min_rx_latency_ms: 3, channels: 2, channel_info: [{ channel: 1, label: '', label_source: null, unused: false, available: true }, { channel: 2, label: '', label_source: null, unused: false, available: true }], streams: [] };
        this.fx.sources.push(s);
        this.fx.hosts.push({ key: 'ip-10.9.9.9', label: '10.9.9.9', auto_label: '10.9.9.9', custom_label: false, local: false, clock: 'unknown', warning: null, sources: [s.key] });
        this.bump();
        return [201, s];
      }
      if (method === 'POST' && key === 'sends') {
        const outs = typeof body.outputs === 'string' ? [] : body.outputs;
        if (this.sends.some((s) => s.name.toLowerCase() === String(body.name).trim().toLowerCase())) return [400, { error: 'There is already a send called ' + body.name + '.' }];
        let add = 0;
        for (let k = 0; k < outs.length; k += 8) add += mbps(Math.min(8, outs.length - k));
        if (!body.confirm && this.total() + add > 100) return [409, { error: 'This sends about ' + r1(this.total() + add) + ' Mbit/s of audio. Without IGMP snooping on the network switches, this reaches every device on the network. Continue?', confirm: 'bandwidth', bandwidth_mbps: r1(this.total() + add) }];
        const s = { id: 'send-' + this.nextSeq++, name: body.name.trim(), enabled: body.enabled !== false, channels_per_stream: body.channels_per_stream || 8, port: 5004, slots: outs.slice(), streams: [] };
        this.sends.push(s);
        this.reconcile(s);
        this.bump();
        return [201, this.sendJson(s)];
      }
      if (p[0] === 'sends' && p[1]) {
        const s = this.sends.find((x) => x.id === p[1]);
        if (!s) return [404, { error: 'No such send.' }];
        if (method === 'GET') return [200, this.sendJson(s)];
        if (method === 'DELETE') {
          const k = 'ea-' + this.fx.node_id + '-' + s.id;
          const { before } = this.commitRoutes(new Map([...this.routes].filter(([, r]) => r.source !== k)));
          this.sends = this.sends.filter((x) => x !== s);
          this.fx.sources = this.fx.sources.filter((x) => x.key !== k);
          for (const h of this.fx.hosts) h.sources = h.sources.filter((x) => x !== k);
          this.bump();
          return [200, { removed_routes: before.length, before, config_revision: this.rev }];
        }
        if (method === 'POST' && p[2] === 'compact') { s.slots = s.slots.filter((x) => x != null); this.reconcile(s); this.bump(); return [200, this.sendJson(s)]; }
        if (method === 'PATCH' && p[2] === 'streams') {
          const st = s.streams[+p[3] - 1];
          if ('name' in body) st.name = body.name;
          if (body.dest) st.dest = body.dest;
          if (body.port) st.port = body.port;
          this.bump();
          return [200, this.sendJson(s)];
        }
        if (method === 'PATCH') {
          if (body.name) s.name = body.name;
          if ('enabled' in body) s.enabled = body.enabled;
          for (const o of body.remove_outputs || []) { const i = s.slots.indexOf(o); if (i >= 0) s.slots[i] = null; }
          while (s.slots.length && s.slots[s.slots.length - 1] == null) s.slots.pop();
          if (!s.slots.some((x) => x != null) && !(body.add_outputs || []).length) return [400, { error: 'A send needs at least one channel. Delete the send instead.' }];
          for (const o of body.add_outputs || []) if (!s.slots.includes(o)) s.slots.push(o);
          for (const pl of body.place || []) {
            if (s.slots[pl.position - 1] != null) return [400, { error: 'Place ' + pl.position + ' of ' + s.name + ' already carries output ' + s.slots[pl.position - 1] + '.' }];
            s.slots[pl.position - 1] = pl.output;
          }
          if (body.channels_per_stream) s.channels_per_stream = body.channels_per_stream;
          this.reconcile(s);
          this.bump();
          return [200, this.sendJson(s)];
        }
      }
      if (method === 'POST' && key === 'presets') {
        const i = this.presets.findIndex((x) => x.name.toLowerCase() === body.name.toLowerCase());
        if (i >= 0 && !body.replace) return [409, { error: 'There is already a preset called ' + body.name + '.' }];
        const pr = { name: body.name, saved_unix_ms: Date.now(), routes: [...this.routes.values()].map((r) => ({ input: r.input, source: r.source, channel: r.channel })) };
        if (i >= 0) this.presets[i] = pr; else this.presets.push(pr);
        this.bump();
        return [201, { name: pr.name, saved_unix_ms: pr.saved_unix_ms, routes: pr.routes.length }];
      }
      if (p[0] === 'presets' && p[1]) {
        const pr = this.presets.find((x) => x.name === p[1]);
        if (!pr) return [404, { error: 'No such preset.' }];
        if (method === 'DELETE') { this.presets = this.presets.filter((x) => x !== pr); this.bump(); return [204, null]; }
        if (method === 'POST' && p[2] === 'apply') {
          const next = new Map();
          const missing = [];
          for (const r of pr.routes) {
            const s = this.src(r.source);
            if (!s || r.input > this.inputs) { missing.push(r); continue; }
            const st = this.stateFor(s);
            next.set(r.input, { input: r.input, source: r.source, channel: r.channel, state: st.state, error: st.error, warning: null });
          }
          let added = 0, removed = 0, replaced = 0, unchanged = 0;
          for (let i = 1; i <= this.inputs; i++) {
            const a = this.routes.get(i), b = next.get(i);
            if (!a && b) added++; else if (a && !b) removed++; else if (a && b) { if (a.source === b.source && a.channel === b.channel) unchanged++; else replaced++; }
          }
          const res = { added, removed, replaced, unchanged, missing };
          if (body && body.dry_run) return [200, res];
          const { before } = this.commitRoutes(next);
          return [200, Object.assign(res, { before })];
        }
      }
      if (method === 'PUT' && key === 'device/latency') {
        if ('rx_latency_ms' in body) { if (!(body.rx_latency_ms >= 0.25 && body.rx_latency_ms <= 100)) return [400, { error: 'The receive buffer must be between 0.25 and 100 ms.' }]; this.rx = body.rx_latency_ms; }
        if ('playout_latency_ms' in body) { if (!(body.playout_latency_ms >= 0 && body.playout_latency_ms <= 100)) return [400, { error: 'The delay at the receiving device must be between 0 and 100 ms.' }]; this.playout = body.playout_latency_ms; }
        this.bump();
        return [200, this.device()];
      }
      if (method === 'PUT' && key === 'device/channels') {
        const o = body.outputs, i = body.inputs;
        if (!(o >= 1 && o <= 256 && i >= 1 && i <= 256)) return [400, { error: 'Channel counts must be between 1 and 256.' }];
        const routes = [...this.routes.keys()].filter((x) => x > i);
        const sendOuts = this.sends.map((s) => ({ send: s.id, outputs: s.slots.filter((x) => x != null && x > o) })).filter((x) => x.outputs.length);
        if ((routes.length || sendOuts.length) && !body.prune) return [409, { error: 'Some routes and sends use channels that would no longer exist.', conflicts: { routes, send_outputs: sendOuts, names: { outputs: 0, inputs: 0 } } }];
        if (body.prune) { for (const r of routes) this.routes.delete(r); for (const s of this.sends) { s.slots = s.slots.map((x) => (x != null && x > o ? null : x)); this.reconcile(s); } }
        if (o === this.outputs && i === this.inputs) return [200, this.device()];
        this.outputs = o; this.inputs = i; this.restartPending = true; this.bump();
        const res = this.device();
        if (this.onRestart) this.onRestart();
        return [200, res];
      }
      if (method === 'PUT' && key === 'config') { this.fx.device_name = body.device_name || this.fx.device_name; this.bump(); return [200, body]; }
      if (method === 'POST' && key === 'node-id/regenerate') return [200, { node_id: '0123456789abcdef' }];
      return [404, { error: 'not found: ' + method + ' ' + key }];
    } catch (e) {
      if (Array.isArray(e)) return [e[0], { error: e[1] }];
      throw e;
    }
  }

  /** GET /api/v1/network as an engine on a USB adapter sends it, with
   *  `netExtra` merged over the top level. */
  network() {
    const Q = { aes67: ['AES67 (default)', 34, 46, 46], dante: ['Dante', 46, 46, 46], dante_cs7: ['Dante, clock events CS7', 46, 56, 46] }[this.net.qos];
    return Object.assign({
      settings: clone(this.net),
      qos: { profile: this.net.qos, label: Q[0], audio_dscp: Q[1], ptp_event_dscp: Q[2], ptp_general_dscp: Q[3], socket_tos: { audio: [{ stream: 'send-1.1', tos: Q[1] << 2 }], ptp_event: Q[2] << 2, ptp_general: Q[3] << 2, ptp_event_unicast: null, ptp_general_unicast: null } },
      igmp: { raw_socket: 'ok', raw_socket_error: null, router_alert: true, queries_heard: 12, reports_heard: 40, multicast_audio: true, send_errors: 0, last_send_error: null,
        link: { active: true, speed_mbps: 1000, duplex: 'full', mtu: 1500 },
        querier: { mode: this.net.igmp_querier, state: 'other_querier', off_reason: null, text: 'Another IGMP querier is active: 192.168.1.1 (IGMPv2).', queries_sent: 0, interval_s: 60, cannot_confirm: false },
        refresh: { state: 'not_needed', text: 'Not needed: another IGMP querier is active and macOS answers it.', groups: ['239.69.31.1', '239.255.255.255'], reports_sent: 0, last_refresh_s_ago: null, interval_s: 60 } },
      checked_s_ago: 1,
      interface: { name: 'en7', ip: '192.168.1.20', kind: 'usb', kind_text: 'USB Ethernet adapter', usb: { vendor: 'Realtek', product: 'USB 10/100/1000 LAN', vendor_id: '0bda', product_id: '8153', speed_mbps: 5000, speed_text: 'USB 3 (5 Gbit/s)', slowest_mbps: 5000, hubs: 0 },
        driver: 'AppleUserECM', controller: null, link_active: true, speed_mbps: 1000, speed_source: 'media', duplex: 'full', flow_control: false, eee: null, mtu: 1500, wireless: false },
      traffic: { rx_mbps: 9.6, tx_mbps: 4.8 },
      firewall: { state: 'on', engine_allowed: true, allow_signed: true, engine_signed: false, checked_s_ago: 30 },
      ptp: { enabled: true, outliers_ignored: 2, steps: 0, window_min: 60, delay_missing: false, sync_lost: false, other_leader: false, leaders: [], sync_stops: [] },
      receive: { stops: [] },
      findings: [
        { id: 'usb_adapter', severity: 'info', title: 'USB Ethernet adapter: Realtek USB 10/100/1000 LAN (0bda:8153), USB 3 (5 Gbit/s).', fix: 'USB adapters work, but some send packets in bursts. If audio drops out, try a built-in or Thunderbolt Ethernet port, or another adapter.', surface: false },
        { id: 'qos_profile', severity: 'ok', title: 'Priority markings: ' + Q[0] + ', audio DSCP ' + Q[1] + ', clock DSCP ' + Q[2] + '.', fix: null, surface: false },
      ],
    }, this.netExtra);
  }

  /** Finish a pending channel-count restart (as a new engine region would). */
  restart() { this.running = { outputs: this.outputs, inputs: this.inputs }; this.restartPending = false; this.instance = 'beefbeef00000001'; }

  device() {
    const lat = { input_frames: Math.max(12, Math.round(this.rx * 48)), output_frames: Math.round(this.playout * 48), safety_offset_frames: 48 };
    lat.input_ms = r1((lat.input_frames + 48) / 48); lat.output_ms = r1((lat.output_frames + 48) / 48);
    return { outputs: this.outputs, inputs: this.inputs, running: clone(this.running), restart_pending: this.restartPending, rx_latency_ms: this.rx, playout_latency_ms: this.playout,
      latency: lat, core_audio: { connected: true, outputs: this.running.outputs, inputs: this.running.inputs, input_latency_frames: lat.input_frames, output_latency_frames: lat.output_frames, updating: false, in_sync: !this.restartPending },
      warning: this.rx < 3 ? 'Below 3 ms, audio from EtherAudio Macs and Dante devices cannot arrive in time and those inputs stay silent.' : null,
      limits: { channels_min: 1, channels_max: 256, rx_latency_ms_min: 0.25, rx_latency_ms_recommended_min: 3, rx_latency_ms_max: 100, playout_latency_ms_min: 0, playout_latency_ms_max: 100 } };
  }

  status() {
    const counts = { total: this.routes.size, receiving: 0, out_of_time: 0, connecting: 0, no_audio: 0, waiting: 0, error: 0 };
    for (const r of this.routes.values()) counts[r.state] = (counts[r.state] || 0) + 1;
    const tx = [];
    for (const s of this.sends) for (const st of this.sendJson(s).streams) tx.push(Object.assign({ send: s.id, enabled: s.enabled, bytes: 0 }, st));
    return Object.assign({
      version: '0.0.2-alpha.5', hostname: 'foh-mac', device_name: this.fx.device_name, node_id: this.fx.node_id, node_id_conflict: null,
      interface: 'en0', ip: '192.168.1.20', interface_error: null, interface_wireless: this.wireless, engine_state: 2, sample_rate: 48000,
      channels_play: this.running.outputs, channels_rec: this.running.inputs, channels_configured: { outputs: this.outputs, inputs: this.inputs },
      restart_pending: this.restartPending, rx_latency_ms: this.rx, playout_latency_ms: this.playout,
      latency: { input_frames: Math.round(this.rx * 48), output_frames: Math.round(this.playout * 48), safety_offset_frames: 48 },
      routing_locked: this.locked, config_revision: this.rev, uptime_s: 754, discovered_dropped: 0,
      clock: { mode: 'auto', role: 'follower', locked: true, ptp_enabled: true, ptp_error: null, identity: '00-11-22-FF-FE-33-44-55', gm_identity: '00-1D-C1-FF-FE-12-34-56',
        master_ip: '192.168.1.31', offset_ns: 120, mean_path_delay_ns: 4100, freq_ppm: 8.2, epoch: 0, media_steps: 0,
        ptp: { rx_announce: 754, rx_sync: 6032, rx_follow_up: 6032, tx_delay_req: 754, rx_delay_resp: 754, delay_samples: 754, delay_rejected: 0, unmatched_delay_resp: 0, sync_samples: 6032, steps: 0, master_changes: 1, tx_sync: 0, rx_delay_req: 0 },
        delay_missing: false, sync_lost: false, foreign_masters: [{ port_identity: '00-1D-C1-FF-FE-12-34-56:1', gm_identity: '00-1D-C1-FF-FE-12-34-56', priority1: 100, clock_class: 6, priority2: 128, ip: '192.168.1.31', qualified: true }],
        other_leader: null, warnings: [] },
      driver: { connected: true, io_running: true, channels_play: this.running.outputs, channels_rec: this.running.inputs, rec_latency_frames: 240, play_latency_frames: 240, updating: false, in_sync: !this.restartPending },
      tx_bandwidth_mbps: this.total(), tx,
      rx: [{ id: 'x#1', source: 'x', part: 1, name: 'Band 1-8', enabled: true, error: null, warning: null, stale: false, channels: 8, inputs: [3, 4, 5], dest: '239.69.31.1', port: 5004, origin_ip: '192.168.1.31', state: 'receiving', packets: 5000, bytes: 0, written: 5000, lost: 0, late: 0, early: 0, malformed: 0, foreign: 0, relocks: 0, receiving: true }],
      routes: counts,
      network_check: { state: 'checked', warnings: [], worst: 'info', qos: this.net.qos, querier: 'other_querier', refresh: 'not_needed', checked_s_ago: 1 },
    }, this.statusExtra);
  }
}

module.exports = { MockEngine, LOCKED_MSG, REV_MSG };
