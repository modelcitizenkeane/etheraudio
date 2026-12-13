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
| IGMP snooping | **On** | Sends each multicast audio stream only to the ports that asked for it, instead of to every port. |
| IGMP querier | **On, on exactly one switch** | Snooping without a querier works for a few minutes, then the switch forgets who wanted the stream and the audio stops. |
| QoS | DSCP 46 (EF) highest priority, DSCP 34 (AF41) next | DSCP 46 is the clock (PTP), 34 is audio. Clock packets must never wait behind anything. |
| Spanning tree on device ports | RSTP edge port / PortFast | Otherwise a port can take 30 seconds to pass traffic after a cable is plugged in or a device restarts. |
| Speed | Auto, or 1 Gbps full duplex | Never 100 Mbps for more than a few channels. |

Keep general office and guest traffic on a different switch or VLAN from
audio when you can.

## 4. The clock

Everything on an audio network follows one clock leader. If two devices
disagree about the clock, audio goes one way only, or cuts out every few
seconds.

- **With Dante gear present**, the Dante clock leader is the leader.
  EtherAudio follows it automatically (its own clock priority is set low
  on purpose). Check in `etheraudio status` or the routing page: Clock
  should say follower, locked, with the Dante leader's identity.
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

## 5. Addresses

- Dante's AES67 multicast streams use 239.69.x.x. EtherAudio's automatic
  addresses use the same range and skip any address another device
  already announces. The routing page warns if two senders still collide.
- Do not use 239.255.255.255 or 224.0.1.129 to 224.0.1.132 for audio.
  Those are the discovery (SAP) and clock (PTP) addresses; EtherAudio
  refuses them.

## 6. Symptoms and the first thing to check

| What you hear or see | Most likely cause | Check first |
| --- | --- | --- |
| Audio goes one way only, or cuts out every few seconds | Two clocks | Clock in `etheraudio status`; "Enable Sync to External" on the console's Dante card |
| Dropouts every 20 minutes to a few hours | Power saving (EEE) on a switch port or a weak adapter | Turn EEE off on the switch; try another adapter |
| A multicast stream plays for a few minutes, then stops | IGMP snooping without a querier | Turn the querier on, on one switch |
| A stream never arrives at all | AES67 mode off on the Dante device, wrong network port, or a firewall | Is the source listed under network streams? Which interface does EtherAudio use? |
| Route says "out of time: Receive buffer too small" | Network or sender jitter bigger than the buffer | Raise the receive buffer to 5 or 10 ms |
| Late packets climb during heavy routing changes | Many streams created and removed at once | Make big routing changes before the service, not during it |
| Everything stops after the Mac wakes from sleep | Sleep during a service | Energy settings above |

Where EtherAudio shows the numbers: `etheraudio status` (lost, late and
the clock), the routing page's status pills and route states. A
per-minute history of late packets is planned for 0.0.3, so a pattern
such as "a spike every 40 minutes" is visible at a glance.

## Source

The power-saving, adapter and clock-sync points come from a real station
build: Jamie Woods, "Troubleshooting Dante, AES67 etc. for dummies",
Insanity Radio, 3 October 2022,
https://tech.insanityradio.com/2022/10/03/troubleshooting-dante-aes67-etc-for-dummies/
Their latency spikes every 20 minutes to 2 hours stopped completely once
Energy Efficient Ethernet and interrupt moderation were turned off, and a
second network card took general traffic off the audio port.
