<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# Network setup for church audio

Most audio dropouts on a network come from the network setup, not from
the audio software. Set the network up this way before you blame
EtherAudio, Dante or the console.

Read the "Symptoms" table at the end first if something already sounds
wrong.

## 1. The Mac's network connection

- **Use a wired connection for audio.** Never Wi-Fi. EtherAudio shows a
  warning when it runs on Wi-Fi.
- **Keep audio on its own port where you can.** A Mac mini can use its
  built-in Ethernet port (tested). A MacBook needs a USB-C or Thunderbolt
  Ethernet adapter. If the Mac also needs the internet, use Wi-Fi or a
  second port for that, so web traffic and audio never share a cable.
- **Not every adapter is equal.** Cheap USB adapters can add latency
  spikes. If you see late packets that come and go, try a different
  adapter before changing anything else, and keep the one that runs a
  whole service with 0 late packets.
- **Pin the port in EtherAudio** (Settings > Network interface in the
  routing page, or `etheraudio interface set en7`, using
  your adapter's name) so it never falls back to Wi-Fi.
- **Stop the Mac from sleeping during services.** System Settings >
  Energy (or Battery): turn on "Prevent automatic sleeping when the
  display is off", and keep laptops on power. Turn off Low Power Mode.

macOS does not let you change most adapter power-saving settings, so the
switch settings below do that job instead.

### USB Ethernet adapters

EtherAudio sends good packets with any adapter, but the adapter decides
when they actually leave the Mac. Some USB adapters collect packets and
send them in bursts, which a Dante device with a low latency hears as
clicks. What helps:

- **Built-in Ethernet or Thunderbolt first**, then a USB 3 adapter
  (USB-C). Avoid USB 2 adapters and old "100 Mbit" adapters.
- **Pick a USB adapter that uses the NCM driver.** USB adapters talk to
  macOS in one of two ways. With ECM, every packet goes through the
  macOS kernel twice and through a user-space driver, which adds delay
  and makes it uneven. With NCM, it goes through the kernel once. Most
  1 Gbit/s adapters use the Realtek RTL8153 chip, which is ECM only;
  2.5 Gbit/s adapters with the Realtek RTL8156 chip
  use NCM. Audinate gives the same advice for Dante Virtual Soundcard
  ("DVS: USB Ethernet Adaptor Choice for macOS Systems") and names the
  StarTech 2.5GbE USB-C NBASE-T adapter as one that worked well for its
  customers. To check yours: System Information > Ethernet, the
  **Driver** line. `AppleUserECM` (or `cdc.ecm`) is ECM;
  `com.apple.driver.usb.cdc.ncm` (or a name with NCM) is NCM. The network
  check shows the same (`usb_ecm` warning, `usb_ncm` ok). Audinate also
  reports that Apple's NCM driver can count packet errors that are not
  real; EtherAudio's network check does not warn on error counters, it
  looks at late clock messages and late audio instead.
- **Plug the adapter straight into the Mac.** A hub or dock in between
  can slow it to USB 2 speed or add delay. `etheraudio network` (or the
  Status tab's Network check in the routing page) shows the adapter's
  maker and model, the USB speed it actually runs at, and how many hubs
  are in between, and warns when it runs at USB 2 speed.
- **Gigabit, full duplex.** The network check warns below 1 Gbit/s or at
  half duplex (usually a bad cable or a port forced to a fixed speed).
- If one adapter gives late packets and another does not, keep the good
  one and label it for the audio Mac.

### The macOS firewall

The macOS application firewall (System Settings, Network, Firewall) can
block the audio EtherAudio receives. The firewall lets software through
by itself only when it is signed with a developer certificate. Alpha
builds of EtherAudio are not signed that way, so with the firewall on
you must allow it yourself. Check:

- Firewall off: nothing to do.
- Firewall on: in Options, add `etheraudiod` (in
  /Library/Application Support/EtherAudio) if it is not listed, and set
  it to **Allow incoming connections**. If it is set to block, change
  it.
- **"Block all incoming connections" must be off** on an audio Mac. With
  it on, EtherAudio may receive nothing at all.

`etheraudio network` and the routing page's Network check show the
firewall state and say when it may block EtherAudio. Reading the state
needs no administrator password.

## 2. Two devices only: no switch needed

A Mac and one console (or two Macs) can connect with one Ethernet cable.
Both pick an address on their own (169.254.x.x). This is the simplest
setup with nothing to configure, and a good way to rule out the switch
when something goes wrong.

## 3. The switch

Use a **managed** switch for anything bigger than two devices. It does
not need to be an expensive "AV" model; most business-grade managed
switches work. Set these on every port that carries audio:

| Setting | Value | Why |
| --- | --- | --- |
| Energy Efficient Ethernet (EEE, 802.3az, "green Ethernet") | **Off** | Power saving puts the port to sleep between packets and causes latency spikes every few minutes to hours. This was the cause in the Insanity Radio case below. |
| IGMP snooping | **On, with a querier** (or **Off** on a small switch that carries only audio) | With snooping on, each multicast audio stream goes only to the ports that asked for it, instead of to every port. A switch with a handful of audio devices and no office traffic works fine with snooping off. |
| IGMP querier | **On, on exactly one switch** | Snooping without a querier works for a few minutes, then the switch forgets who wanted the stream and the audio stops. If the switch has no querier setting, EtherAudio can stand in (below), or turn snooping off instead. |
| Block Unknown Multicast (NETGEAR Plus switches such as the GS908E; other makers say "filter unregistered multicast") | **Off** | With it on, the switch drops every multicast stream it has no IGMP record for. EtherAudio's audio and clock messages are multicast, so they can stop while Dante's own audio keeps playing. |
| QoS | DSCP 46 (EF) highest priority, DSCP 34 (AF41) next | DSCP 46 is the clock (PTP), 34 is audio. Clock packets must never wait behind anything. A switch already set up for Dante prioritises DSCP 46 for audio and DSCP 56 (CS7) for Dante's clock; set EtherAudio's priority markings to Dante instead (below). |
| Spanning tree on device ports | RSTP edge port / PortFast | Otherwise a port can take 30 seconds to pass traffic after a cable is plugged in or a device restarts. |
| Speed | Auto, or 1 Gbps full duplex | Never 100 Mbps for more than a few channels. |

Keep general office and guest traffic on a different switch or VLAN from
audio when you can.

**After a factory reset, check these again.** Many switches come out of a
reset with snooping on, no querier and EEE on, which is the worst mix for
audio.

**NETGEAR Plus switches (GS908E, GS305E, GS308E and similar).** These are
set up in the NETGEAR web page or app, under Multicast (IGMP Snooping).
Turn **Block Unknown Multicast Address** off. If you cannot find a
querier setting, turn IGMP snooping off on that switch. Turn Energy
Efficient Ethernet ("Green Ethernet") off. Menu names differ a little
between models and firmware versions.

### What EtherAudio does for you (since 0.0.2-alpha.5)

EtherAudio cannot change how a switch or an adapter behaves, but it now
helps an ordinary switch carry its audio. All of this is in the routing
page under Settings, Network protection, and in `etheraudio network`;
changes apply at once.

- **Backup IGMP querier** (Automatic by default). If EtherAudio hears no
  IGMP querier on a wired, gigabit network for about 2 minutes while it
  sends or receives audio, it becomes the querier itself and sends a
  query every 60 seconds. A querier with a lower address than this Mac
  (a switch's own querier, for example) takes over at once. One with a
  higher address stops itself and leaves EtherAudio as the querier: to
  move the job to the switch, also set EtherAudio's querier to Off. It
  never steps in on Wi-Fi,
  on a slow link, or on a network where a switch or router querier was
  heard in the last 24 hours. "Always" forces it on; "Off" turns it off.
- **Keep multicast subscriptions alive** (on by default). On a network
  without a querier, EtherAudio repeats its subscriptions for the streams
  it receives every 60 seconds, so a snooping switch does not forget
  them. It never unsubscribes and resubscribes (that could cut the
  audio).
- **Priority markings.** "AES67 (default)" marks audio DSCP 34 and the
  clock DSCP 46, as before. That is also what Dante devices with current
  firmware (4.x) send in AES67 mode, so keep it unless the switch is set
  up for Dante. "Dante" marks audio and clock DSCP 46, for a switch that
  gives DSCP 46 top priority. "Dante, clock events CS7" marks audio DSCP
  46 and the clock's timing messages DSCP 56, as Audinate's own table
  and older Dante firmware (3.x) in AES67 mode do. A capture of what your
  Dante device sends (FIRST-MAC-TEST A10.3) settles which one matches.
- **Network check.** EtherAudio watches the adapter, link, querier,
  firewall, clock and its received streams, and shows the worst problems
  as an amber banner on the routing page, "Network warning" lines in the
  menu bar menu and in `etheraudio status` (section 7).

The querier and the subscriptions need the installed EtherAudio service
(it has the network access they need). A copy started by hand shows them
as unavailable; everything else still works.

### What the switch still needs

- **One real querier is still best.** EtherAudio's querier is a backup
  for small switches without one. A querier receives every multicast
  stream on the network (switches send all multicast to the querier's
  port), so on a network with many streams the querier belongs in the
  main switch, not on an audio Mac. EtherAudio warns when that load gets
  high (over 30% of its link); then turn on the switch's querier and set
  EtherAudio's querier to Off. Turning on the switch's querier alone is
  not enough when the switch has a higher address than the Mac: it then
  stops itself and leaves EtherAudio querying.
- **Block Unknown Multicast off** (NETGEAR Plus) and **EEE off**, as in
  the table. EtherAudio cannot change either.
- **QoS on the switch.** Markings only help when the switch honours them.
  On a small switch with only audio traffic, QoS matters little.

### Why Dante working is not proof the switch is fine

Dante sends its own audio between Dante devices (and to and from Dante
Virtual Soundcard) as **unicast** by default: one copy addressed to one
device. The switch passes unicast without looking at IGMP at all.
EtherAudio's AES67 streams are **multicast** (addresses 239.69.x.x), so
they depend on the IGMP and multicast settings above. A switch can pass
Dante perfectly and still block or cut off EtherAudio. The quickest test:
connect the Mac straight to the Dante device with one cable (section 2).
If the problem goes away, it is the switch.

## 4. The clock

Everything on an audio network follows one clock leader. If two devices
disagree about the clock, audio goes one way only, or cuts out every few
seconds.

- **With Dante gear present**, the Dante clock leader is the leader.
  EtherAudio follows it automatically (its own clock priority is set low
  on purpose). Keep EtherAudio's **Clock role** (Settings tab) on
  **Automatic**. Never use "Always lead" on a network with Dante gear: it
  makes two clock leaders. Check in `etheraudio status` or the routing
  page: the clock should say "locked to network leader", with the Dante
  leader's identity. The only clock warning that is expected is
  "Following the network clock leader, but no delay measurement yet":
  some Dante leaders never answer this Mac's delay requests, and audio
  still stays in step. The clock then says "locked to network leader, no
  delay measurement" (menu bar: "PTP locked, no delay measurement").
- **Checking the clock with PTP tools.** EtherAudio answers PTP
  management queries read-only, so `pmc` from linuxptp on another
  computer can read its clock: for example
  `pmc -4 -b 0 'GET DEFAULT_DATA_SET' 'GET PORT_DATA_SET'` (current,
  parent and time properties data sets and the clock description too).
  Settings cannot be changed that way; use the routing page or the
  config.
- **Dante Virtual Soundcard on the same Mac.** Both programs use the clock
  ports (UDP 319 and 320). EtherAudio shares them when Dante Virtual
  Soundcard allows it; whether it does has not been checked yet (see
  docs/FIRST-MAC-TEST.md, A8c). If it does not, EtherAudio shows "PTP is
  off: UDP port 319 is in use by another program", runs on its own clock
  and tries again every 5 seconds, so it follows once Dante Virtual
  Soundcard quits; no restart is needed.
  - When both share the ports, macOS gives unicast clock messages sent to
    this Mac to whichever program opened the ports first. If that is Dante
    Virtual Soundcard and the Dante leader answers delay requests by
    unicast, EtherAudio gets no answers and shows "no delay measurement
    yet". That is harmless: it still follows the leader's rate.
  - The config setting `ptp.unicast_replies` (default off) makes
    EtherAudio take those answers whatever the order, but then it takes
    **all** unicast clock messages sent to this Mac, so Dante Virtual
    Soundcard on the same Mac loses its own unicast answers. Leave it off
    while Dante Virtual Soundcard runs.
- **A Dante card in a console (X32 X-DANTE, WING-DANTE) must follow the
  console's clock.** In Dante Controller, open the card's Device View;
  on the Clock Status tab turn on **"Enable Sync to External"**, then
  reboot the card if asked (menu names vary a little between Dante
  Controller versions). If the card runs on its own clock while the console runs on
  another, you get exactly the one-way or cutting-out audio described
  above.
- **AES67 mode on the Dante device** must be on for EtherAudio to see it
  (Dante Controller, Device View, AES67 Config). Dante clocks its own
  flows with PTP version 1; in AES67 mode it also sends PTP version 2,
  which is what EtherAudio follows.
- **Without Dante gear**, one EtherAudio Mac becomes the leader by
  itself. Nothing to set.
- **When an EtherAudio Mac leads a mixed AES67 network** (other AES67
  devices follow it), its clock settings are inside the AES67 ranges but
  faster than the AES67 defaults: an announcement every second (AES67: 2 s)
  and up to 8 delay requests per second from each follower (AES67: 1).
  That gives faster failover and a better delay measurement. To use the
  AES67 defaults instead, set `ptp.log_announce_interval` to 1 and
  `ptp.log_min_delay_req_interval` to 0 in the config (ranges 0..4 and
  -3..2; `ptp.announce_receipt_timeout`, 2..10, default 3, is how many
  announcement intervals a silent leader is waited for). They apply at
  once, no restart. With many followers, 0 for the delay requests eases the
  load on the Mac.

### Clock warnings and what to do

EtherAudio shows these as an amber banner at the top of the routing page,
under Settings > Clock, as "Clock warning" lines in the menu bar menu, and
in `etheraudio status`.

| Warning | What it means | What to do |
| --- | --- | --- |
| "PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?)..." | Another program holds the clock ports, so this Mac runs on its own clock. A Dante device cannot play EtherAudio's audio cleanly like this. | Quit Dante Virtual Soundcard (or the other program). EtherAudio tries again every 5 seconds and starts following by itself. Clock settings you change meanwhile apply then. |
| "Another clock leader is on the network. Set Clock role to Automatic." | Clock role is "Always lead" while a better leader (usually Dante) is on the network: two leaders. | Settings > Clock role > Automatic. |
| "Following the network clock leader, but no delay measurement yet..." | The leader does not answer this Mac's delay requests (some Dante devices do this, a switch drops the answers, or Dante Virtual Soundcard on this Mac gets them). EtherAudio still follows the leader's rate, so audio stays in step; the clock may run behind the leader by the network delay, a few microseconds to a fraction of a millisecond, which uses up that much more of a Dante device's latency. | Usually nothing. If audio to Dante also crackles, check the switch settings above and raise the Dante latency (section 5). |
| "Clock priority 1 is set to N, below 128..." | The clock priority was lowered (config `ptp.priority1`), so in Automatic this Mac may beat a Dante device and become the leader. | Set it back to 250 unless every device on the network is EtherAudio. |
| "The network clock leader stopped sending time messages..." | The leader went away (rebooted, cable pulled, or multicast blocked by the switch). EtherAudio keeps the last measured rate for now. | Check the leader device and its cable. If it happens every few minutes, check IGMP and "Block Unknown Multicast" above. |

A route can also warn **"Some audio from this source arrives too late or
too early to play (N% of packets)"**: more than 2% of its recent packets
missed the receive buffer. Raise the receive buffer (5 or 10 ms), then
check the clock and the switch.

## 5. Dante devices receiving EtherAudio: latency

A Dante device plays each packet at its timestamp plus its own **latency**
setting (Dante Controller, Device View, Latency). Since 0.0.2-alpha.5
EtherAudio's packets leave the Mac about 0.25 ms after their timestamp. On
the Mac mini with a clock simulator they arrived 0.3 to 0.5 ms after it;
on a real network add the switches and, while the "no delay measurement
yet" warning shows, twice the network delay. **None of this has been
measured with Dante gear yet** (docs/FIRST-MAC-TEST.md, A8c), so:

- **For a first test on a network, set the Dante device's latency to
  5 ms.** Lower it only after a long clean run.
- **2 ms is expected to work** and leaves about 1.5 ms for a busy Mac or
  network. It is confirmed only once the Dante retest (A8c) passes.
- **1 ms is untested** and has almost no reserve. Do not use it for
  services. Dante devices often come set to 1 ms, so check this first.
- **0.25 and 0.5 ms do not work** with EtherAudio.
- If you hear static, try 5 ms (or 10 ms just for the test). If that is
  clean and a lower value is not, the timing is too tight; check the clock
  warnings and the switch.
- EtherAudio 0.0.2-alpha.2 and earlier sent each packet 1 to 2 ms after
  its timestamp and need **5 ms** on the Dante side.

Then set EtherAudio's **Delay at the receiving device** (Settings tab, or
`etheraudio latency playout 5`) to the same value, so apps know the real
delay. That setting only reports the delay; it does not change the
timing.

Many Dante devices set one latency for everything they receive, so
raising it also adds delay to their other flows.

## 6. Addresses

- Dante's AES67 multicast streams use 239.69.x.x. EtherAudio's automatic
  addresses use the same range and skip any address another device
  already announces. The routing page warns if two senders still collide.
- Do not use 239.255.255.255 or 224.0.1.129 to 224.0.1.132 for audio.
  Those are the discovery (SAP) and clock (PTP) addresses; EtherAudio
  refuses them.

## 7. Symptoms and the first thing to check

| What you hear or see | Most likely cause | Check first |
| --- | --- | --- |
| Audio goes one way only, or cuts out every few seconds | Two clocks | Clock in `etheraudio status`; "Enable Sync to External" on the console's Dante card |
| Audio from EtherAudio to a Dante device is clean, then turns to static or drops out every minute or two | EtherAudio's clock not following the Dante leader, or the Dante device's latency too low | Clock warnings (section 4); Dante latency 5 ms for the test (section 5); Clock role Automatic |
| Dante to Dante is fine, but EtherAudio's streams stop after a few minutes or never arrive | The switch blocks or forgets multicast | IGMP querier, or snooping off; "Block Unknown Multicast" off (section 3); test with one cable |
| A route warns "Some audio from this source arrives too late or too early" | A receive buffer too small for the network, or a clock problem | Raise the receive buffer to 5 or 10 ms; check the clock warnings |
| Dropouts every 20 minutes to a few hours | Power saving (EEE) on a switch port or a weak adapter | Turn EEE off on the switch; try another adapter |
| A multicast stream plays for a few minutes, then stops | IGMP snooping without a querier | Turn the querier on, on one switch; or keep EtherAudio's backup querier on Automatic (section 3) and check `etheraudio network` |
| A stream never arrives at all | AES67 mode off on the Dante device, wrong network port, or a firewall | Is the source listed under network streams? Which interface does EtherAudio use? `etheraudio network` for the firewall |
| A network warning says a stream "stopped ... after it started, while it was still announced" | The switch forgets multicast subscriptions (snooping without a querier) | IGMP querier on one switch, or EtherAudio's backup querier on Automatic; "Block Unknown Multicast" off |
| Clicks with one adapter but not another, or after plugging into a dock | The adapter or the hub sends in bursts, runs at USB 2 speed, or uses the slower ECM driver (RTL8153) | `etheraudio network` (Adapter line, `usb_ecm`); plug straight into the Mac; an RTL8156 (NCM) adapter |
| Route says "out of time: Receive buffer too small" | Network or sender jitter bigger than the buffer | Raise the receive buffer to 5 or 10 ms |
| Late packets climb during heavy routing changes | Many streams created and removed at once | Make big routing changes before the service, not during it |
| Everything stops after the Mac wakes from sleep | Sleep during a service | Energy settings above |

Where EtherAudio shows the numbers: `etheraudio status` (lost, late, the
clock, its warnings and the clock message counters, the network
warnings), `etheraudio network` and the routing page's Status tab
(Network check), and the routing page's status pills, banners and route
states. A per-minute history of late packets is planned for 0.0.3, so a
pattern such as "a spike every 40 minutes" is visible at a glance.

### The network check

`etheraudio network` (or Status, Network check in the routing page)
lists what EtherAudio sees, worst first, each with a fix:

- **Adapter and link**: built-in, Thunderbolt, USB (maker, model, USB
  speed, hubs) or Wi-Fi; speed, duplex, MTU.
- **Querier and refresh**: whether the network has an IGMP querier,
  whether EtherAudio is the backup querier, whether it keeps its
  subscriptions alive.
- **Markings**: the priority markings profile.
- **Firewall**: off, on and allowing EtherAudio, or blocking it.
- **Clock**: late clock messages ignored and clock jumps in the last
  hour, missing delay measurement, other clock leaders, sources on
  another leader.
- **Receive**: streams that stopped while their source was still
  announced. One that stops a few minutes after it started points at the
  switch (snooping without a querier).

## Source

The power-saving, adapter and clock-sync points come from a real station
build: Jamie Woods, "Troubleshooting Dante, AES67 etc. for dummies",
Insanity Radio, 3 October 2022,
https://tech.insanityradio.com/2022/10/03/troubleshooting-dante-aes67-etc-for-dummies/
Their latency spikes every 20 minutes to 2 hours stopped completely once
Energy Efficient Ethernet and interrupt moderation were turned off, and a
second network card took general traffic off the audio port.
