# EtherAudio brand guide

How the EtherAudio identity is used in the application: the macOS app, the
menu bar, the Core Audio device, the routing page, the installer and the
docs. The files in this folder are the masters. The build reads them; nobody
edits the copies it makes.

## Core idea

The braided signal: two audio paths meeting and staying in sync across a
network.

## Files

| File | What it is | Used for |
| --- | --- | --- |
| `app-icon-1024.png` | 1024 x 1024 icon master, transparent outside the rounded tile | Source for every icon size |
| `AppIcon.appiconset/` | The 10 standard macOS sizes (16 to 1024 px), made from the master | App icon, driver icon, routing page symbol, favicon |
| `wordmark.svg` | "Ether" in Ether white, "Audio" in the signal gradient | Product name in the routing page header and docs |
| `horizontal-lockup.svg` | Icon plus wordmark | Docs, README, installer artwork |
| `braided-signal.png` | 520 px crop of the original concept sheet | Reference only. Not used by the build |

## Where each piece appears

### App icon (Finder, Dock, Launchpad, Activity Monitor, the installer)
- Use the full-colour icon from `AppIcon.appiconset/`.
- EtherAudio's app is built by a script, not an Xcode project, so the build
  turns the set into `AppIcon.icns` with Apple's `iconutil` and lists it in
  the app's Info.plist. The PNG names in the set already follow the
  `iconutil` naming, so no file is renamed or resized.
- Do not add a shadow, border or second mask. macOS applies its own.

### Menu bar
- Never the colour icon. At 16 to 18 points it turns into a blur, and menu
  bar icons must be single-colour so macOS can tint them for light and dark
  menu bars.
- Use a single-colour template symbol of the braid (a figure eight lying on
  its side). Apple's `infinity` symbol is the approved stand-in until a
  custom template is drawn.
- Warning state: swap to `exclamationmark.triangle`. Only an unreachable or
  stopped engine shows a warning.

### Core Audio device (Audio MIDI Setup, Sound settings)
- The driver bundle carries the same icon as `DeviceIcon.icns`, made from
  `AppIcon.appiconset/` the same way as the app icon. Where macOS shows a
  device icon, it shows this one.
- Device name stays plain text: "EtherAudio".

### Routing page (app window and browsers)
- Header: a Midnight band in both light and dark mode, with the icon at 32
  px (from `icon_32x32.png`, `icon_32x32@2x.png` for Retina) and the
  wordmark at 40 px tall.
- Below 720 px window width, hide the wordmark and keep the icon. The
  wordmark is never shown narrower than 180 px.
- A 3 px signal-gradient rule under the header band is the only decorative
  use of the gradient. Never use the gradient to carry information.
- Favicon: `icon_32x32@2x.png` (64 px).

### Installer and docs
- Use `horizontal-lockup.svg` on a Midnight background. On white pages,
  place it on a Midnight tile.

## Palette

| Name | Value | Role in the app |
| --- | --- | --- |
| Midnight | `#080B1D` | Dark mode background, header band in both modes |
| Ether white | `#F5F7FF` | Text on dark, light mode background |
| Signal teal | `#36D8D2` | Dark mode accent: selection, active routes, focus |
| Signal blue | `#238CFF` | Dark mode links and primary buttons |
| Signal violet | `#7776FF` | Gradient only |
| Signal magenta | `#D45AF2` | Gradient only |
| Signal amber | `#FFAB50` | Dark mode warnings and the -18 to -3 dBFS meter band |

Contrast rules (WCAG AA, 4.5:1 for text):
- On Midnight, teal (11.1:1) and blue (5.8:1) work as text.
- On Ether white, blue (3.1:1) and violet (3.4:1) fail as text. Light mode
  uses darker tones for anything that carries text: accent `#0A62D0`, focus
  `#5452E0`, warning `#9A5A00`.
- Success (green) and error (red) stay standard semantic colours. Brand
  colours never replace them, and clipping on a meter is always red.

## Type

- Avenir Next Medium for the wordmark, the header and headings. It ships
  with macOS, so the app needs no web font. Fallback: SF Pro Display Medium,
  then the system font.
- Body text, tables and controls use the system font. Numbers (channel
  numbers, levels, addresses) use the system monospaced font so columns line
  up.
- Keep tracking slightly tight in the wordmark. Never set it in all caps.

## Clear space and minimum sizes

- Clear space around the icon: about one ribbon width on every side.
- Icon alone below 180 px of horizontal space; full wordmark only at 180 px
  wide or more.

## Changing the brand

Replace the masters in this folder and rebuild. The app icon, the driver
icon and the routing page pick up the new files; colours live in one
stylesheet (`brand.css`) in the routing page source.
