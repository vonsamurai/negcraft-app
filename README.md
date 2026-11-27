# NegCraft

A photo library and raw developer with film-negative conversion built in. Scan your negatives with
a camera or a scanner, import them, and convert, crop, balance and export them in one program.

NegCraft is two things put together:

- **A fork of [LightCraft](https://github.com/storytold/lightcraft)**, the open-source, pure-Rust
  photo library and non-destructive raw developer by the ArtCraft team. Almost all of the code in
  this repository is theirs.
- **The [negcraft](https://github.com/vonsamurai/negcraft) engine**, a separate Rust library
  that does the film maths. This fork adds a Negative panel, commands and tests that call it.

NegCraft is an independent, clean-room alternative to Negative Lab Pro that needs no other
program to run in. The conversion was written from published densitometry and from the public
user documentation of what such a converter does. It contains no code, curves, LUTs or profiles
from Negative Lab Pro, and nobody who wrote it opened or decompiled that product.

NegCraft is not affiliated with, sponsored by or endorsed by the ArtCraft Team, the makers of
Negative Lab Pro, or Adobe. Those names are their owners' trademarks and appear here only to say
what NegCraft is based on or is an alternative to.

## Status

Early, and built by one person for their own scans.

- **Source only.** There are no installers or app bundles yet. The packaging scripts in this
  repository are still LightCraft's and must not be used for this fork as they are
  (`packaging/README-FORK.md`).
- **Checked:** B&W camera scans from a Nikon D3200, synthetic colour negatives and slides, and a
  few public colour sample raws judged by eye.
- **Not checked:** colour accuracy on a measured C-41 or E-6 roll. Builds on Windows and Linux.
- The programs are still called `lightcraft` and `lightcraft-cli`, and the crates
  `lightcraft-*`, as in LightCraft.

## Features

### Film negatives (what this fork adds)

- **Convert** in the Edit view: a Negative panel and a Convert dialog. Camera raws, scanner DNGs,
  TIFF and JPEG. Colour negative, B&W negative, positive (slides) and edit-only.
- **Non-destructive:** the conversion is a develop setting, saved in the XMP sidecar with the rest
  of the edit. Undo, virtual copies, copy, paste and sync all work on it.
- **Crop:** to the photo, or to the full film width with sprocket holes and edge print. Optional
  straightening. A crop you set before converting is respected.
- **White balance:** auto neutral and other modes, a neutral picker, a film-base eyedropper, and
  the bare backlight measured through the sprocket holes.
- **Tone and colour:** tone profiles, brightness, contrast, highs, whites, lows and blacks, colour
  models, pre-saturation, per-zone colour balance.
- **Rolls:** Roll Analysis across a selection, Match to a master frame, a roll library.
- **Batch Crop + WB** for a whole selection (Cmd+Shift+B).
- **Auto Orient:** upright from faces (optional model) and un-mirrored from the edge print. Frames
  without enough evidence are left alone and named on the status line.
- **Presets:** conversion presets with save, update, reload and defaults, among them a gritty
  high-contrast B&W starter, Are-Bure-Boke.
- **Film metadata:** stock, camera, lens and development notes, with captions, keywords and EXIF
  on export. Positive copies as TIFF or JPEG.
- **Scriptable:** every negative action is a `develop.negative.*` command, so it also works from
  the command line, the control channel and MCP.

### Inherited from LightCraft

The library (folders, albums, ratings, keywords, search), the raw developer (light, colour, tone
curve, colour grading, masks, crop and geometry, presets and profiles), HDR and panorama merge,
export, the headless `lightcraft-cli`, the MCP server and the browser build. LightCraft's own
documentation is in `docs/` (see `docs/README.md`).

## Build

NegCraft is written in Rust. The build needs a C toolchain only to assemble the `tract` crates'
maths kernels (`.S` files, through the `cc` crate): the Xcode command line tools on macOS, gcc or
clang on Linux and, expected but not tested, the MSVC build tools on Windows.

1. Install Rust 1.95 or newer from https://rustup.rs. This is the same on macOS, Windows and
   Linux.
2. Clone this repository and the engine **next to each other**. The app reads the engine from
   `../negcraft`:

```bash
git clone https://github.com/vonsamurai/negcraft
```

```bash
git clone https://github.com/vonsamurai/negcraft-app
```

3. Build and run from the app's folder:

```bash
cd negcraft-app && cargo run --release -p lightcraft
```

The first build takes several minutes. The app opens its library at
`~/Pictures/NegCraft Library`; a new library starts with a few generated demo photos.

| Platform | State |
|---|---|
| macOS (Apple silicon) | Built and tested by the author |
| Windows | Expected to build with the steps above (LightCraft does). Not tested for this fork |
| Linux | Expected to build with the steps above (LightCraft does). Not tested for this fork. The window needs a desktop session (Wayland or X11) |

Other ways to run it:

```bash
cargo run --release -p lightcraft -- ~/Pictures/scans
```

```bash
cargo run --release -p lightcraft -- --memory
```

```bash
cargo run --release -p lightcraft-cli -- --help
```

The first imports a folder, the second starts a throwaway session that writes nothing, the third
is the headless program.

### Optional parts

- **Chinese and Japanese text** need LightCraft's shared font repository as a build input:
  clone https://github.com/storytold/craft-fonts next to this repository and build with
  `CRAFT_FONTS_DIR=../craft-fonts`. Without it everything works, but those scripts have no glyphs.
- **Models for Auto Orient.** Faces with landmarks, people and body keypoints, frontal faces,
  and edge print and words in the picture are read with optional model files that are in neither
  repository. Fetch them as `negcraft/assets/MODELS.md` describes, into
  `../negcraft/assets/models`, or set `NEGCRAFT_MODELS` to their folder. Each is optional:
  without a model its cue is off, and a frame no remaining cue decides is left as it is and
  flagged.
- **Fuji compressed RAF.** The app cannot read these, and it must not link the LGPL decoder that
  can. Use the engine's command line tool, built with its `lgpl-raw` feature, to write DNGs, then
  import those: `negcraft to-dng <files or folder> -o <dir>` (the engine's README has the details).
- **AI masks** use SAM 3, Meta's model under Meta's own licence. It is not included and nothing
  downloads it by default: `docs/ai-masks.md` says how to install it by hand or set download
  mirrors.

## Tests

```bash
cargo test --release -p lightcraft-engine -p lightcraft-ui-egui -p lightcraft-develop -p lightcraft-catalog -p lightcraft-meta -p lightcraft-mcp -p lightcraft-merge -p lightcraft-codecs
```

Most negative tests build their own synthetic scans. The ones that need a real camera raw of a
negative skip and say so unless you give them one:

```bash
NEGCRAFT_TEST_NEF=/path/to/a/negative.NEF cargo test --release -p lightcraft-engine
```

`cargo xtask ci` is LightCraft's full check (format, lints, tests, layering, assets, wasm).

## What differs from LightCraft

- Added: the negative engine as a dependency, `crates/engine/src/negmode.rs` and
  `crates/engine/src/cmd/neg*.rs` and `film.rs`, the Negative panel
  (`crates/ui-egui/src/panels/negative.rs`), negative settings in `crates/develop`, and their tests.
- Renamed: the product name in the interface, the default library and settings folders, and the
  `Software` tag of written files, from LightCraft to NegCraft.
- Removed: the ArtCraft marks (`docs/brand/`), the links to the ArtCraft website and Discord, and
  LightCraft's app icon, replaced by an icon of our own.
- Unchanged: everything else, including LightCraft's rule against GPL and LGPL code in the app.

## Licence and credits

NegCraft is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option, like LightCraft. One crate, `crates/segment`, is Apache-2.0 only. Required notices are in
[NOTICE](NOTICE).

LightCraft is Copyright (c) 2026 ArtCraft Team and the LightCraft contributors. The people who
wrote it are listed in `contributors/` and in the app under Help, About.

Bundled fonts, images and other assets keep their own licences, listed in
[assets/ATTRIBUTION.md](assets/ATTRIBUTION.md). The showcase photographs in `docs/images/` are
public-domain works by Ansel Adams, Dorothea Lange and NASA.

Unless you state otherwise, any contribution you submit for inclusion in this work, as defined in
the Apache-2.0 licence, is dual licensed as above, without additional terms or conditions.
