<p align="center"><img src="docs/images/app-icon-256.png" width="128" height="128" alt="EtherAudio icon"></p>

<h1 align="center">EtherAudio</h1>

<p align="center">An open AES67 virtual soundcard and network audio router for macOS, given freely to churches and ministries by Friday Night Light Ministries, Inc.</p>

## Release status

| Channel | Where | Version | State |
| --- | --- | --- | --- |
| Latest tested release | `main` branch, tag `v0.0.1-alpha.1` | 0.0.1-alpha.1 | **Alpha.** Builds, installs and passes audio on a Mac mini (Apple silicon, macOS 27.0.1). Not yet used in a service. |
| Development | `v0.0.2` branch | 0.0.2-alpha.6 (development alpha) | **Every install now starts from a clean slate**: the installer removes what any earlier EtherAudio left (old engines, apps, launch daemons, receipts) and keeps only your settings. The clock was checked against IEEE 1588-2008 and the AES67 media profile: stricter receive rules, the right timescale after taking over from another leader, a clock identity that no longer changes on a restart, delay requests at random intervals as the standard asks, and the AES67 default clock intervals selectable in the config; beyond the standard, finer receive timestamps, a clear "locked, no delay measurement" state, and read-only answers to PTP management queries (`pmc`). Already in 0.0.2-alpha.5: **clock and send-timing fixes after the first test with Dante gear**, the `etheraudio` command in the installer, and **network protection for ordinary switches and adapters**: a backup IGMP querier and membership refresh keep multicast audio flowing through switches with IGMP snooping but no querier, an optional Dante priority markings profile, and a network check (adapter, link, querier, firewall, clock and receive health) with plain fixes in the routing page, menu bar and `etheraudio network`. New identifiers (`org.fnlm.etheraudio`): after upgrading from a build before 0.0.2-alpha.5, choose EtherAudio again once in each app that used it. Tested on a Mac mini (M4, macOS 27) on loopback; **to be checked on a real network and with Dante gear** (`docs/FIRST-MAC-TEST.md`, A8c and A10). **Do not install on a service machine yet.** CPU is above target (planned for 0.0.3). See `CHANGELOG.md`. |

Rules for this repository:

- `main` always holds the latest build that passed the Mac test checklist (`docs/FIRST-MAC-TEST.md`). Every such build gets a tag, `vX.Y.Z-alpha.N`, `-beta.N`, or plain `vX.Y.Z` once it is stable.
- New work happens on a development branch named after the version it leads to. Fixes made on `main` are merged into the development branch right away, so the two stay as close as possible.
- A development branch merges into `main` only after it passes the Mac checklist on real hardware. Then `main` gets the next tag.
- Alpha: features incomplete, expect breaking changes. Beta: feature complete for its version, being tested in real use. Stable: used in services without known problems.

## What it does

- Adds an **EtherAudio** audio device to macOS (64 outputs and 64 inputs at 48 kHz in 0.0.1). Any app can play into it or record from it.
- Sends and receives that audio over the network as AES67, the open standard Dante devices support in AES67 mode.
- Syncs its clock with PTP, finds streams on the network with SAP, and shows routing in a local web page and a menu bar app.

## Requirements

- macOS 15 or later, Apple silicon or Intel. Windows 10+ and Ubuntu 24.04 are planned later.
- A wired network connection. A USB or Thunderbolt Ethernet adapter is recommended for Dante networks.

## Install and test

Follow [`docs/FIRST-MAC-TEST.md`](docs/FIRST-MAC-TEST.md). It covers the tools, the build, the install and every check, stage by stage.

## Documentation

- [`docs/SPEC.md`](docs/SPEC.md): the technical contract between the parts.
- [`docs/BUILDING-macOS.md`](docs/BUILDING-macOS.md): building and troubleshooting the driver.
- [`docs/NETWORK-SETUP.md`](docs/NETWORK-SETUP.md): network setup for church audio: adapter, switch settings, clock rules, symptoms.
- [`macos/packaging/README.md`](macos/packaging/README.md): installer and download disk image, signing, uninstall.
- [`EtherAudio-Icon-Package/brand-guide.md`](EtherAudio-Icon-Package/brand-guide.md): the icon package and how the brand is used in the app.
- [`CHANGELOG.md`](CHANGELOG.md): what changed in each release.

## License

Copyright © 2026 Friday Night Light Ministries, Inc.

EtherAudio is given away freely so churches and ministries everywhere can use it, share it and improve it. It is free and open source under the Mozilla Public License 2.0: anyone may use, copy, change and redistribute it, including in their own products, and changes to EtherAudio's own files stay open under the same license. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
