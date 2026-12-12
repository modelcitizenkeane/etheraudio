# EtherAudio identity kit

## Core idea
The braided signal represents two audio paths meeting and staying in sync across a network.

## Wordmark
Avenir Next Medium pairs a calm, modern humanist sans with a subtle split in color: **Ether** stays soft white; **Audio** carries the signal gradient. Use SF Pro Display Medium as a system fallback.

## Palette
- Midnight: `#080B1D`
- Ether white: `#F5F7FF`
- Signal teal: `#36D8D2`
- Signal blue: `#238CFF`
- Signal violet: `#7776FF`
- Signal magenta: `#D45AF2`
- Signal amber: `#FFAB50`

## macOS app icon
`AppIcon.appiconset` is an Xcode asset catalog app icon set with the standard macOS 1x and 2x sizes, built from the supplied 1024 × 1024 PNG. Add the `.appiconset` folder to `Assets.xcassets` and select `AppIcon` as the app icon source. This classic asset catalog format is the compatibility path for macOS 15 and later, including systems that support newer icon authoring features.

The PNG preserves the original braided concept. The area outside its rounded-square artwork has transparent alpha; the dark gradient inside the icon tile remains part of the design. macOS applies its own presentation mask when displaying app icons.

## Included files
- `app-icon-1024.png` — 1024 × 1024 icon master.
- `AppIcon.appiconset/` — macOS asset catalog with 10 standard icon sizes.
- `braided-signal.png` — crop from the original concept sheet for reference.
- `wordmark.svg` — editable vector wordmark.
- `horizontal-lockup.svg` — icon and wordmark combination.
