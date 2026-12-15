# EtherAudio brand guide

How the EtherAudio identity is used in the application: the macOS app, the
menu bar, the Core Audio device, the routing page, the installer and the
docs. The files in this folder are the masters, as the designer delivered
them. The build reads them; nobody edits, redraws or resizes them by hand.
Sizes that Apple's own tools (`actool`, `iconutil`) make from these files
are fine.

## Core idea

The braided signal: two audio paths meeting and staying in sync across a
network.

## The icon package

This is the second icon package (December 2026). It replaces the first
brand kit, whose icon was a pre-rounded tile with dark gutters at the sides.
The designer rebuilt the icon as two layers: a transparent braided
foreground over a separate midnight background. The braid itself did not
change. The square master is full-bleed on purpose (no rounded tile, no
margins): macOS 26 and later cut the shape and add the margins and the
shadow themselves, and for macOS 15 Apple's `actool` makes the rounded
versions from the Icon Composer file (see "How the build makes the
icons").

The designer's notes that came with the package are merged into this guide.
Their README told an Xcode project how to use the files; EtherAudio is built
by scripts, so those steps are written out below instead, and this guide
stays the one place that says how the files are used.

## Files

| File | What it is | Used for |
| --- | --- | --- |
| `EtherAudio.icon/` | Icon Composer file: `icon.json` plus `Assets/braided-foreground.png`. One layer (the braid, with a neutral shadow and light translucency) over a linear gradient fill from navy (`srgb 7, 21, 56` at the top) to purple (`srgb 29, 16, 64` at the bottom), the top and bottom colours of `icon-background.png`, so the Dock icon matches the flat artwork. Chosen by the owner over the delivered automatic Midnight gradient (which rendered grey to midnight) and over using `icon-background.png` as a layer: a colour fill lets macOS adapt the background in its dark, tinted and clear icon styles | The app icon and the device icon: the build compiles it with `actool` |
| `braided-foreground.png` | 1024 x 1024 transparent foreground layer (the same file as in `EtherAudio.icon/Assets/`) | Source layer. Not read by the build |
| `icon-background.png` | 1024 x 1024 opaque midnight background layer | Source layer for other tools, and the source of the fill colours. Not read by the build (the Icon Composer file uses a gradient fill) |
| `app-icon-1024.png` | 1024 x 1024 flattened icon, full-bleed square: foreground over background, no rounded tile, no gutters | Store and fallback source; `horizontal-lockup.svg` shows it |
| `AppIcon.appiconset/` | The 10 standard macOS sizes (16 to 1024 px, `iconutil` names, plus `Contents.json`), full-bleed squares like the master | Routing page symbol and favicon; the app and device icon only when `actool` cannot be used |
| `wordmark.svg` | "Ether" in Ether white, "Audio" in the signal gradient | Product name in the routing page header and docs |
| `horizontal-lockup.svg` | Icon plus wordmark (it links `app-icon-1024.png` by relative path) | Docs and artwork on a Midnight background. Not used by the routing page (an SVG shown as an image cannot load the linked PNG) |
| `brand-guide.md` | This guide | |

## How the build makes the icons

EtherAudio's app and driver are built by scripts, not an Xcode project.

- With Xcode 26 or later installed, `macos/app/build-app.sh` compiles
  `EtherAudio.icon` with Apple's asset catalog compiler:

  ```
  xcrun actool <tmp>/AppIcon.icon --compile <app>/Contents/Resources \
      --app-icon AppIcon --standalone-icon-behavior all \
      --platform macosx --minimum-deployment-target 15.0 \
      --output-partial-info-plist <tmp>/AppIcon-partial.plist
  ```

  `<tmp>/AppIcon.icon` is an unchanged copy of `EtherAudio.icon`, renamed so
  the icon is called `AppIcon` everywhere; the paths are absolute because
  `actool` runs as a background service. It writes `Assets.car`, which
  macOS reads through `CFBundleIconName` = `AppIcon`, and `AppIcon.icns`
  (all 10 sizes, with the rounded tile, the macOS margins and the shadow
  already applied) through `CFBundleIconFile` = `AppIcon`. Both keys come
  from the partial Info.plist that `actool` writes.
- The driver's CMake build runs the same `actool` command and installs the
  generated `.icns` as `DeviceIcon.icns`.
- With only the command line tools (no Xcode, so no `actool`), or an Xcode
  older than 26 that cannot read `.icon` files, both builds fall back to
  `iconutil -c icns` on `AppIcon.appiconset/` and print a note. That icon is
  a square with sharp corners, so release builds are made with Xcode.
- The installer's background and the disk image's volume icon come from the
  app's `AppIcon.icns`, so they show the same rounded icon.

## Where each piece appears

### App icon (Finder, Dock, Launchpad, Activity Monitor, the installer)
- macOS 26 and later draw the icon from `Assets.car`: the braid on the
  navy-to-purple gradient, in the system's rounded shape, also in the dark and
  tinted styles.
- macOS 15 shows the rounded tile that `actool` rendered. (Apple went
  from macOS 15 straight to macOS 26.)
- Do not add a shadow, border or second mask, and never ship the full-bleed
  square as the app icon on purpose. macOS or `actool` applies the shape.

### Menu bar
- Never the colour icon. At 16 to 18 points it turns into a blur, and menu
  bar icons must be single-colour so macOS can tint them for light and dark
  menu bars.
- Use a single-colour template symbol of the braid (a figure eight lying on
  its side): `macos/app/Resources/StatusIconTemplate.png` and `@2x`, drawn
  from its curve by `make-icons.py`. The braid shape did not change in this
  package, so the template stays. Apple's `infinity` symbol is the stand-in
  if the template is missing.
- Warning state: swap to `exclamationmark.triangle`. Only an unreachable or
  stopped engine shows a warning.

### Core Audio device (Audio MIDI Setup, Sound settings)
- The driver bundle carries the same icon as `DeviceIcon.icns` (the
  `actool` output, or the `iconutil` fallback). Where macOS shows a device
  icon, it shows this one.
- Device name stays plain text: "EtherAudio".

### Routing page (app window and browsers)
- Header: a Midnight band in both light and dark mode, with the icon at 32
  px (from `icon_32x32.png`, `icon_32x32@2x.png` for Retina) and the
  wordmark at 40 px tall.
- The symbol PNGs are full-bleed squares, so the page rounds their corners
  with CSS (`border-radius: 22.5%`, close to the macOS icon shape). That is
  a display rule, not an edit of the files.
- Below 720 px window width, hide the wordmark and keep the icon. The
  wordmark is never shown narrower than 180 px.
- A 3 px signal-gradient rule under the header band is the only decorative
  use of the gradient. Never use the gradient to carry information.
- Favicon: `icon_32x32@2x.png` (64 px), shown square by browsers.

### Installer and docs
- Installer background: the app's rounded icon at 128 points (bottom left).
- README: `docs/images/app-icon-256.png`, the 256 px rounded icon taken
  unchanged out of the `AppIcon.icns` that `actool` makes, because Markdown
  viewers cannot round the full-bleed square. `macos/app/make-readme-icon.sh`
  makes it.
- Use `horizontal-lockup.svg` on a Midnight background. On white pages,
  place it on a Midnight tile.

## Palette

| Name | Value | Role in the app |
| --- | --- | --- |
| Midnight | `#080B1D` | Dark mode background, header band in both modes, the icon's gradient fill |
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
icon, the installer background and the disk image pick up the new files.
For the routing page, run `crates/ea-engine/ui/brand/make-brand.py` and
commit its output; colours live in one stylesheet (`brand.css`) in the
routing page source. For the README icon, run
`macos/app/make-readme-icon.sh` (Xcode 26 or later) and commit
`docs/images/app-icon-256.png`.
