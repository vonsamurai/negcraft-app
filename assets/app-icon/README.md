# NegCraft app icon

A 35 mm film frame on a strip of orange-masked film: the left half of the frame is the negative,
the right half the positive. Flat shapes only (rectangles, one circle, three polygons), so any SVG
renderer draws it the same.

It replaces LightCraft's lynx icon, which is not used in this fork. The file names and the app id
in them are still LightCraft's (`lightcraft.*`, `ai.storyteller.lightcraft`), because the build
and the packaging scripts read those paths. They change with the app id before any binary release
(see `packaging/README-FORK.md`).

## Palette

| Colour | Hex | Used for |
|---|---|---|
| Ink | `#15171c` | the tile and the sprocket holes |
| Film base | `#c2622b` | the strip (the orange mask) |
| Paper | `#f2ead8` | the positive sky |
| Sun | `#e8a13a` | the sun |
| Slate | `#34445a` | the positive hills |
| Dense | `#4a2410` | the negative sky |
| Thin | `#e9c9a0` | the negative hills |

## Geometry

`viewBox="0 0 512 512"`, a rounded-square tile with `rx=112`. macOS files (`.icns`,
`lightcraft-macos-512.png`) add Apple's transparent margin (an 824/1024 body) by widening the
viewBox to `-62 -62 636 636`. Windows and Linux files use the full tile.

## Files

| File | What |
|---|---|
| `lightcraft.svg`, `lightcraft-small.svg` | the vector (the same file twice; upstream kept two sizes of a traced drawing) |
| `lightcraft-1024.png` | 1024 px render |
| `lightcraft-macos-512.png` | runtime window and Dock icon on macOS (embedded by `apps/lightcraft/src/main.rs`) |
| `lightcraft.icns` | macOS bundle icon |
| `lightcraft.ico` | Windows icon, 16 to 256 px, embedded by `apps/lightcraft/build.rs` |
| `hicolor/<n>x<n>/apps/ai.storyteller.lightcraft.png` | Linux icon theme, 16 to 512 px; the 256 px one is also the runtime window icon on Windows and Linux |
| `hicolor/scalable/apps/ai.storyteller.lightcraft.svg` | Linux scalable icon |

## Regenerate

`packaging/icons.sh` renders every file from `lightcraft.svg` with `resvg`. The files committed on
2026-10-08 were rendered with ImageMagick instead (`magick -background none -density 600`), the
`.ico` packed by ImageMagick and the `.icns` by `iconutil`, because `resvg` was not installed.
Licence: `LICENSE.txt` (MIT OR Apache-2.0, like the repo).
