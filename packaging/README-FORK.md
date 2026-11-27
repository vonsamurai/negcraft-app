# Packaging: not ready for this fork

Everything in `packaging/`, `nix/`, `flake.nix` and `.github/` is LightCraft's, unchanged. It still
carries LightCraft's identity: the app id `ai.storyteller.lightcraft`, the product name, the
publisher, the installer upgrade codes, the signing set-up and links to getartcraft.com and the
ArtCraft Discord.

**Do not build or publish installers, app bundles, packages or a web deployment of this fork with
these files as they are.** That would ship a modified program under LightCraft's name and
identifiers, and it would collide with a real LightCraft install on the same machine.

Before any binary release:

1. Choose an app id you control (for example `io.github.<owner>.negcraft`) and replace
   `ai.storyteller.lightcraft` everywhere: `git grep -l 'ai\.storyteller'`. That includes
   `APP_ID` in `apps/lightcraft/src/main.rs`, the Linux desktop, metainfo and MIME files (and
   their file names), the Flatpak manifest, `nix/package.nix`, `packaging/icons.sh` and the icon
   file names under `assets/app-icon/hicolor/`.
2. macOS (`packaging/macos/Info.plist.in`, `package.sh`): bundle name, bundle identifier, document
   type identifiers, copyright line, your own signing identity.
3. Windows (`packaging/windows/lightcraft.wxs`, `package.ps1`, `sign.ps1`): product name,
   manufacturer, a new `UpgradeCode` and component GUIDs, the About and help links, your own
   signing certificate.
4. Linux (`packaging/linux/`): package name, maintainer, homepage, desktop entry name, metainfo
   text, links and screenshots.
5. Web (`packaging/web/`, `apps/lightcraft-web`): the deployment target and any analytics or
   headers that name LightCraft.
6. Decide whether the programs keep the names `lightcraft` and `lightcraft-cli`, and rename the
   icon files if not.
7. Release workflows in `.github/`: they are LightCraft's and reference its secrets and
   repositories.

Building from source for your own use (`cargo run --release -p lightcraft`) needs none of this.
