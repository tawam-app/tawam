# Brand

Tawam (توأم) means "twin". The brand is about two things that belong together: your phone and
your desktop.

![Tawam logo](../brand/png/logo-1200.png)

## The mark

The mark is the Arabic letter **ت**, the first letter of توأم: a bowl with **two dots** above it.
The two dots are the twins — phone and desktop — and they are the heart of the brand. One dot is
blue, the other mint: two different devices, one pair.

The bowl is wide and shallow, with the right end rising higher, the way ت is written. Keep it that
way. A deep, symmetric U turns the mark into a smiley face.

All geometry lives in [`scripts/brand.py`](../scripts/brand.py). **Never edit generated files by
hand**: change the script and run `just brand`.

| File | Use |
| --- | --- |
| `brand/mark.svg` | Mark on light backgrounds |
| `brand/mark-dark.svg` | Mark on dark backgrounds |
| `brand/mark-mono.svg` | One-color uses (print, embossing, favicons on busy backgrounds) |
| `brand/logo.svg`, `brand/logo-dark.svg` | Mark + wordmark, horizontal |
| `brand/wordmark.svg`, `brand/wordmark-dark.svg` | Name alone, when the mark is already nearby |
| `brand/icon.svg` | App icon (512 px and up) |
| `brand/icon-small.svg` | App icon for 16–32 px: same design, larger mark |
| `brand/png/` | PNG exports for the website, stores and social media |

## Wordmark

"Tawam", Latin letters only, in a custom monoline geometric style: same round-cap stroke as the
mark's bowl, single-story `a`. It's drawn as paths, so no font is needed or licensed. Write the
name **Tawam** in running text (capital T, no all-caps), and "توأم" only when explaining the name.

## Colors

| Swatch | Name | Hex | Use |
| --- | --- | --- | --- |
| 🟦 | Tawam blue | `#1F66E5` | Primary color, app icon background, buttons. 5.1:1 with white text (WCAG AA) |
| 🟩 | Mint | `#8CE8C8` | The second dot on blue or dark backgrounds; highlights on dark UI |
| 🟢 | Deep mint | `#12A57C` | The second dot on light backgrounds (3.1:1 on white) |
| ⬛ | Ink | `#071A33` | Text on light backgrounds; dark-mode background |
| 🔵 | Sky | `#6EA8FF` | Blue on dark backgrounds (7.2:1 on ink) |

Rules:

- **Never put mint text on white** (1.45:1, unreadable). Mint is for shapes on blue or dark.
- On light backgrounds: blue + deep mint + ink. On dark backgrounds: sky + mint + white.
- Blue is the brand; mint is the accent. Use mint sparingly — the second dot, a connection-healthy
  indicator, a highlight. Not large areas.

In the Flutter app these live in [`app/lib/src/brand.dart`](../app/lib/src/brand.dart) as
`TawamColors` and `tawamTheme()`, and the mark is drawn (and animated) natively by the `TawamMark` widget in `tawam_mark.dart`.

## In the app

The UI is calm and tonal, and the pair is the one bold thing on screen.

- **The band.** Both apps open with a band in Tawam blue (a raised ink, `#0F2E57`, in dark mode)
  running under the app bar, which takes the band's color once the page scrolls under it. The
  desktop window shows one phone at a time on it; with several, a segmented switcher above the
  dots picks which. Its actions are tiles across the band's lower edge, as on the phone. On
  it sit the mark's two dots, big: the phone (white, or sky on ink) and the desktop (mint). **How
  far apart they are is how the link is**: side by side and breathing slowly while together, apart
  with the phone's dot leaning toward the other while looking, far apart and dim while away. Meeting,
  they glide in and nudge each other. While away the band itself turns slate (`#55657F`, ink
  `#14243C`), so blue means together. A sentence says the same in words: "Together with
  Workstation", "Workstation is away". `TwinDots` and `PairBand` in `pair_band.dart`.
- **Surfaces.** Light: cool, faintly blue whites (`#F4F6FB`) with white cards edged in
  `#D5DDE9`. Dark: ink, with lighter inks above it (`#0C2241`, `#10284A`, `#152F55`); never a
  neutral gray. Both schemes are written out role by role in `tawamTheme()`, not seeded. On the
  phone the send tiles sit across the band's lower edge.
- **Controls.** What can be done is a tile: an icon in a tinted square, a name and a line under or
  beside it. A tile turns mint while its thing is on (the webcam, the flashlight, the phone ringing
  to be found). Modes are a track with the chosen one lifted out of it; sliders carry their name and
  figure above them.
- **Status elsewhere.** A dot (mint connected, blue looking, gray away, amber when the user must
  act: `TawamStatusColors`).
- **The big mark** appears only on first run and empty screens (`MarkHero`); elsewhere it sits small
  in the title bar, drawn for the band (`TawamMark(onBand: true)`: white bowl, mint second dot, like
  the app icon).
- **Appearance.** The title bar's button picks Match system, Light or Dark; every window follows it
  (`Appearance`, saved in `~/.config/tawam/appearance` or the phone app's files folder).
- **Finished transfers** show a check in a thin ring that runs down (8 s; a "!" and 30 s when it
  failed), then the row leaves the list.
- **Shape and space.** Continuous (squircle) corners, `RoundedSuperellipseBorder`: 12 for small
  parts, 22 for cards, 28 for dialogs. Light cards float on a soft blue-black shadow, no outline.
  Spacing steps of 4, 8, 12, 16, 24, 32 (`Space`). Titles are semibold; body text stays regular.
- **Touch.** No ink ripples: a press dims slightly, and tiles and quick actions give a little under
  the finger (`Pressable`) with a light haptic tap. Pages slide in from the side and swipe back, on
  every platform. Icons are Material's rounded set; "more" is a horizontal ellipsis.
- **The band's light.** The band is lit faintly from above (a 9% white gradient). While looking,
  rings go out from the phone's dot, like a search sweeping outward; while together, a soft mint glow
  breathes around the pair.
- **Type.** [Rubik](https://github.com/googlefonts/rubik) (OFL, bundled in `app/assets/fonts/`, one
  variable-weight file): its rounded ends match the mark's round caps, and it writes Arabic too.
  Tracking is tight, never Material's wide default: about −0.5 on headlines, −0.2 on titles and
  body.

The website (`site/`) uses the same colors and type. It opens on the band with the twin dots, meeting
once the page loads, and below it each feature plays between a round phone on the left and a wide
desktop on the right. Away from the band the two sides are pale tints (`#DCE7FC` and `#D3F5E8`),
never large areas of full mint.

`just screens` renders every main screen, light and dark, to `app/build/screens/` for checking a
change by eye.

## App icon

White mark on Tawam blue, the second dot in mint, on a rounded square.

- **Android:** adaptive icon (vector drawables): blue background layer, mark as the foreground
  inside the 66 dp safe zone, plus a monochrome layer for Android 13+ themed icons.
- **Linux:** hicolor icons named `app.tawam.Desktop` in `packaging/flatpak/icons/` (scalable SVG,
  PNGs from 16 to 512 px, and a `-symbolic` icon for GNOME).

## Motion

![Mark animations](../brand/motion.gif)

The mark moves only when something is happening, and every motion means something. In the app
it doubles as the connection-health indicator: `TawamMark(state: …)` in
[`app/lib/src/tawam_mark.dart`](../app/lib/src/tawam_mark.dart).

| State | Motion | Meaning |
| --- | --- | --- |
| Intro (`animateIn: true`) | Bowl draws in, then each dot drops in with a small bounce (1.1 s) | App launch, empty states |
| `searching` | The dots hop in turn, looping | Looking for your twin device |
| `connected` | The dots slide together, touch, and settle back (0.7 s, once) | The twins found each other |
| `offline` | The second dot fades into a hollow gray ring | Your twin is away |
| `idle` | Still | Nothing to report, so nothing moves |

Rules:

- **No idle motion.** A mark that breathes or spins forever is noise and costs battery.
- **Respect reduced motion.** With the system's "remove animations" setting on, the mark jumps
  straight to each state's resting look (the widget does this for you).
- **Android launch screen:** Android 12+ plays the intro natively (an animated vector generated
  by `scripts/brand.py`, 850 ms, under the system's 1 s cap) on Tawam blue. Android 10–11 show the
  still mark on blue.

`brand/motion.gif` is rendered from the Flutter widget itself, so it shows the real timing.

## Clear space and minimum size

- Keep clear space around the logo equal to the **diameter of one dot** on every side.
- Minimum size: mark 16 px tall on screen; full logo 80 px wide. Below that, use the mark alone.

## Don'ts

- Don't recolor the dots the same color as each other in the colored versions (they're twins, not
  clones), except in the one-color mono version.
- Don't rotate, stretch, outline or add shadows or gradients to the mark.
- Don't put the mark on busy photos without a solid backing.
- Don't redraw the bowl as a symmetric U.
- Don't set the wordmark in another font.

## Regenerating

```bash
just brand
```

Needs Python 3 and ImageMagick (`convert`) for the PNG exports.

## License

The brand files (`brand/`, the app icons) are covered by the repository's license
(GPL-3.0-or-later), like the rest of the repo.
