# About these documents

Everything in this folder except this file and the top of `whats-new.md` comes from LightCraft
(https://github.com/storytold/lightcraft), the project NegCraft is a fork of. The documents
describe the code the two projects share and are kept as LightCraft wrote them, so they say
LightCraft, name its programs (`lightcraft`, `lightcraft-cli`) and link to its repository. NegCraft
keeps those program names for now.

What NegCraft adds (film negative conversion) is described in the top-level `README.md`.

`docs/images/` holds LightCraft's screenshots and public-domain showcase photographs
(`assets/ATTRIBUTION.md`). They show LightCraft, not this fork.

`releasing.md` describes LightCraft's release pipeline. Its workflow file
(`.github/workflows/release.yml`) was removed from this fork, because it builds installers that
carry LightCraft's identity (`packaging/README-FORK.md`). `AGENTS.md` and `CLAUDE.md` at the top
level are LightCraft's instructions for coding agents and mention that workflow too.

**Folder names differ in this fork.** Where a document names LightCraft's settings folder
(`~/Library/Application Support/LightCraft/`, `%APPDATA%\LightCraft\`, `~/.config/lightcraft/`),
NegCraft uses `~/Library/Application Support/NegCraft/`, `%APPDATA%\NegCraft\` and
`~/.config/negcraft/`. The default library is `~/Pictures/NegCraft Library`. The scripts
`tools/install-sam3.sh` and `tools/install-sam3.ps1` install into NegCraft's folder. Environment
variables keep their `LIGHTCRAFT_` names.
