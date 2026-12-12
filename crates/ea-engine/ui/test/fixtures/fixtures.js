// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Fixture data for the mocked API (SPEC 13.8). Shapes follow SPEC 7.8:
// source objects, host objects, routes. Contents: this Mac's send, one
// EtherAudio Mac with 32 labelled channels, four Dante-style 8-channel AES67
// flows from one IP ("CL5 : 1" .. "CL5 : 4") with i= labels, one waiting
// remembered source, one out_of_time route from a "different clock" source.

'use strict';

const NODE = '3f9c2a1b7d4e6f80';
const STAGE = '9b0e4d2c1a7f3e65';
const LOFT = '77aa00bb11cc22dd';
const NOW = 1765500000000;

function channelInfo(n, labels, opts) {
  opts = opts || {};
  const out = [];
  for (let c = 1; c <= n; c++) {
    const user = opts.user && opts.user[c];
    const sender = labels ? labels[c - 1] || '' : '';
    out.push({
      channel: c,
      label: user || sender,
      label_source: user ? 'user' : sender ? 'sender' : null,
      unused: !!(opts.unused && opts.unused.includes(c)),
      available: opts.available ? opts.available(c) : true,
    });
  }
  return out;
}

function parts(name, n, dest, present, cps) {
  cps = cps || 8;
  const out = [];
  for (let k = 1; (k - 1) * cps < n; k++) {
    out.push({ part: k, name: name + ' ' + ((k - 1) * cps + 1) + '-' + k * cps, first: (k - 1) * cps + 1,
      channels: Math.min(cps, n - (k - 1) * cps), dest: dest + '.' + k, port: 5004, present, subscribed: false, state: 'available' });
  }
  return out;
}

function source(o) {
  return Object.assign({
    kind: 'etheraudio', label: null, local: false, present: true, remembered: false, manual: false,
    state: 'available', clock: 'same', warning: null, origin_ip: null, last_seen_unix_ms: NOW,
    packet_time_ms: 1.0, min_rx_latency_ms: 3.0,
  }, o, { display_name: o.label || o.name });
}

const bandLabels = ['Kick', 'Snare', 'Hat', 'Tom 1', 'Tom 2', 'OH L', 'OH R', 'Bass DI', 'Gtr 1', 'Gtr 2', 'Keys L', 'Keys R',
  'Vox 1', 'Vox 2', 'Vox 3', 'Vox 4', 'Pastor', 'Lectern', 'Choir L', 'Choir R', 'Ambient L', 'Ambient R', 'Click', 'Track L',
  'Track R', 'Video L', 'Video R', 'Spare 1', 'Spare 2', 'Spare 3', 'Talkback', 'Return'];

/** The standard fixture (SPEC 13.8). */
function standard() {
  const sources = [
    source({ key: 'ea-' + NODE + '-send-1', name: 'foh-mac', host: 'foh-mac', host_key: 'local', local: true,
      last_seen_unix_ms: null, channels: 8, channel_info: channelInfo(8, ['Main L', 'Main R', 'Stream L', 'Stream R']),
      streams: parts('foh-mac', 8, '239.69.20', true) }),
    source({ key: 'ea-' + STAGE + '-send-1', name: 'Band', host: 'stage-mac', host_key: 'ea-' + STAGE, remembered: true,
      origin_ip: '192.168.1.31', channels: 32, channel_info: channelInfo(32, bandLabels, { user: { 17: 'Pastor Mic' } }),
      streams: parts('Band', 32, '239.69.31', true) }),
  ];
  const cl5 = [];
  for (let k = 1; k <= 4; k++) {
    const labels = [];
    for (let c = 1; c <= 8; c++) labels.push('CH ' + ((k - 1) * 8 + c));
    cl5.push(source({ key: 'aes67-c15c15c15c15c1' + k + '0', kind: 'aes67', name: 'CL5 : ' + k, host: 'CL5', host_key: 'ip-192.168.1.40',
      origin_ip: '192.168.1.40', channels: 8, channel_info: channelInfo(8, labels),
      streams: [{ part: 1, name: 'CL5 : ' + k, first: 1, channels: 8, dest: '239.69.40.' + k, port: 5004, present: true, subscribed: false, state: 'available' }] }));
  }
  sources.push(...cl5);
  sources.push(source({ key: 'ea-' + LOFT + '-send-3', name: 'Choir mics', host: 'loft-mac', host_key: 'ea-' + LOFT, present: false,
    remembered: true, origin_ip: '192.168.1.50', last_seen_unix_ms: NOW - 180000, channels: 4,
    channel_info: channelInfo(4, ['Sop', 'Alto', 'Ten', 'Bass']), streams: parts('Choir mics', 4, '239.69.50', false) }));
  sources.push(source({ key: 'aes67-0a1b2c3d4e5f6071', kind: 'aes67', name: 'Video desk', host: 'Video desk', host_key: 'ip-192.168.1.60',
    origin_ip: '192.168.1.60', clock: 'different', channels: 2, channel_info: channelInfo(2, ['PGM L', 'PGM R']), remembered: true,
    manual: true, streams: [{ part: 1, name: 'Video desk', first: 1, channels: 2, dest: '239.69.60.1', port: 5004, present: true, subscribed: false, state: 'available' }] }));
  const hosts = [
    { key: 'local', label: 'This Mac (foh-mac)', auto_label: 'This Mac (foh-mac)', custom_label: false, local: true, clock: 'same', warning: null, sources: [sources[0].key] },
    { key: 'ip-192.168.1.40', label: 'CL5', auto_label: 'CL5', custom_label: false, local: false, clock: 'same', warning: null, sources: cl5.map((s) => s.key) },
    { key: 'ea-' + LOFT, label: 'loft-mac', auto_label: 'loft-mac', custom_label: false, local: false, clock: 'unknown', warning: null, sources: [sources[6].key] },
    { key: 'ea-' + STAGE, label: 'stage-mac', auto_label: 'stage-mac', custom_label: false, local: false, clock: 'same', warning: null, sources: [sources[1].key] },
    { key: 'ip-192.168.1.60', label: 'Video desk', auto_label: 'Video desk', custom_label: false, local: false, clock: 'different', warning: null, sources: [sources[7].key] },
  ];
  // Source order of the API: hosts' order, then their sources.
  const ordered = [];
  for (const h of hosts) for (const k of h.sources) ordered.push(sources.find((s) => s.key === k));
  const band = sources[1].key, choir = sources[6].key, video = sources[7].key;
  const routes = [
    { input: 3, source: band, channel: 3, state: 'receiving' },
    { input: 4, source: band, channel: 4, state: 'no_audio' },
    { input: 5, source: band, channel: 5, state: 'connecting' },
    { input: 20, source: choir, channel: 1, state: 'waiting' },
    { input: 21, source: video, channel: 1, state: 'out_of_time',
      error: 'This source follows a different clock leader. Put both devices on the same PTP clock (for Dante: AES67 mode on, same clock).' },
  ];
  return {
    device_name: 'foh-mac', node_id: NODE, outputs: 64, inputs: 64,
    hosts, sources: ordered, routes,
    names: { outputs: { 1: 'Main L', 2: 'Main R', 3: 'Stream L', 4: 'Stream R' }, inputs: { 1: 'FOH L', 2: 'FOH R', 9: 'Pulpit' } },
    sends: [{ id: 'send-1', name: 'foh-mac', enabled: true, channels_per_stream: 8, port: 5004, slots: [1, 2, 3, 4, 5, 6, 7, 8],
      streams: [{ part: 1, id: 'send-1.1', name: null, dest: '239.69.20.1', port: 5004 }] }],
    presets: [{ name: 'Sunday', saved_unix_ms: NOW - 86400000, routes: [{ input: 1, source: band, channel: 1 }, { input: 2, source: band, channel: 2 }, { input: 30, source: 'aes67-gone', channel: 1 }] }],
  };
}

/** Performance fixture (SPEC 13.8): 256 inputs, 20 hosts, 128 sources x 8 channels, no routes. */
function large() {
  const hosts = [{ key: 'local', label: 'This Mac (foh-mac)', auto_label: 'This Mac (foh-mac)', custom_label: false, local: true, clock: 'same', warning: null, sources: [] }];
  const sources = [];
  let n = 0;
  for (let h = 1; h <= 20; h++) {
    const key = 'ip-10.0.0.' + h;
    const label = 'Stagebox ' + String(h).padStart(2, '0') + ' Rack';
    const host = { key, label, auto_label: label, custom_label: false, local: false, clock: 'same', warning: null, sources: [] };
    const count = h <= 8 ? 7 : 6; // 8 x 7 + 12 x 6 = 128 sources
    for (let s = 1; s <= count; s++) {
      n++;
      const skey = 'aes67-' + String(n).padStart(16, '0');
      host.sources.push(skey);
      const labels = [];
      for (let c = 1; c <= 8; c++) labels.push('In ' + ((s - 1) * 8 + c));
      sources.push(source({ key: skey, kind: 'aes67', name: label + ' : ' + s, host: label, host_key: key, origin_ip: '10.0.0.' + h,
        channels: 8, channel_info: channelInfo(8, labels),
        streams: [{ part: 1, name: label + ' : ' + s, first: 1, channels: 8, dest: '239.69.' + h + '.' + s, port: 5004, present: true, subscribed: false, state: 'available' }] }));
    }
    hosts.push(host);
  }
  return { device_name: 'foh-mac', node_id: NODE, outputs: 64, inputs: 256, hosts, sources, routes: [], names: { outputs: {}, inputs: {} }, sends: [], presets: [] };
}

module.exports = { standard, large, NODE, STAGE, LOFT, NOW };
