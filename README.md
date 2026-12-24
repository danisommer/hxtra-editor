# hxtra-editor

An independent, open-source editor toolkit for the Line 6 HX Stomp running the
[HXtra](https://github.com/wisemandenny/hxtra) modified firmware. It talks to the
unit over USB the way HX Edit does, and it keeps what HX Edit drops: HXtra's
snapshots 4–6 live in each preset file, and HX Edit's exports and backups leave
them out.

Not affiliated with or endorsed by Line 6 or Yamaha. This repository holds no
Line 6 code, firmware or data. Model catalogs are meant to be generated locally
from your own firmware file and never committed.

## Status

Early, Windows tested (HX Stomp, HXtra v1.2.1 on stock 3.80.0). **Back up the unit before writing
to it** (`hxs backup <dir>`): a preset write has once left a slot reading as empty, and the unit
has stayed on "Transferring Data" until it was power cycled. Neither cause is known yet.

## Download

Prebuilt files for Windows x64 are on the [Releases](https://github.com/danisommer/hxtra-editor/releases)
page. Each release has:

- `hxtra-editor-Setup.exe`, the installer. It installs the editor and `hxs` for the current user,
  without administrator rights; a newer installer replaces the installed version;
- `hxtra-editor-windows-x64.zip`, the same two programs, portable;
- a `.sha256` file for each, to check the download;
- `winget-manifest.zip`, the manifest for the Windows Package Manager (not in the winget community
  repository yet);
- a [Scoop](https://scoop.sh) manifest:

  ```powershell
  scoop install https://github.com/danisommer/hxtra-editor/releases/latest/download/hxtra-editor.json
  ```

The files are not signed yet, so Windows SmartScreen may warn the first time: choose **More info**,
then **Run anyway**. The unit's USB driver comes with HX Edit, which has to be installed but closed.
No model catalog is included: on first run the editor asks for your firmware file and creates it
(see below).

## Commands

| Command | What it does | Writes to the unit |
|---|---|---|
| `hxs info` | device, firmware, setlists, current preset | no |
| `hxs presets` | presets in slot order | no |
| `hxs backup <dir>` | every preset file as stored (with snapshots 4–6), IRs, favorites, globals, plus a manifest with SHA-256 hashes | no |
| `hxs inspect <file.l6p> [--hidden]` | sections of a preset file, its blocks (named with a catalog) and its six snapshots | no (offline) |
| `hxs show SLOT [--hidden]` | a stored preset's blocks with model names and each parameter's value as the unit shows it, then its snapshots | no |
| `hxs catalog [SEARCH]` | the model catalog in use, or the models whose names contain SEARCH | no (offline) |
| `hxs capture FILE.nam [--wav OUT.wav]` | converts a NAM A2 Lite capture as HXtra's NAM block plays it (byte for byte as HXtra's `nam2ir.py`), optionally as a .wav for HX Edit | no (offline) |
| `hxs upload-capture FILE.nam --slot N [--name NAME]` | dry run by default; with `--yes` converts the capture, writes it into an empty User IR slot and reads it back | yes, one IR slot |
| `hxs restore-preset <file.l6p> --slot N --name NAME` | dry run by default; with `--yes` writes the file into the slot and reads it back to compare byte for byte | yes, one slot |
| `hxs restore-globals <backup>` | dry run by default; with `--yes` writes the global settings with their original bytes (HX Edit's restore turns some ints into floats and rounds floats) and reads them back | yes |
| `hxs monitor [--seconds N] [--all] [--midi-channel N]` | keeps the connection open and prints the unit's events live (settings, parameters, snapshots with their bank when known, preset loads, unknown notifications); accepts `select SLOT`, `set ID VALUE`, `param BLOCK PARAM VALUE` (with a catalog PARAM can be a name and VALUE is typed and range-checked), `block BLOCK on\|off`, `snapshot 1-6` (over MIDI CC 69, which reaches HXtra's snapshots 4–6) and `quit` | only what you type; nothing is saved to a preset |
| `hxs restore <backup>` | checks every backup file's SHA-256, lists only what differs from the unit (IRs, presets, favorites, global settings); with `--yes` writes that list and compares again | yes, what differs |

Close HX Edit first: it holds the unit's USB interface while it runs.

`hxtra-editor` (crate `hxs-gui`) is a first, plain window over the same functions: the preset
list, the current preset's blocks with every parameter (NAM captures pick their IR slot by
name), snapshots 1–6, save, backup, restore with a comparison first, writing one preset file,
IRs, the catalog and the global settings. Every write to the unit asks for a confirmation box
or is an explicit edit.

`hxtra-editor --demo` connects to a simulated unit instead (`hxs-core/src/demo.rs`): invented
presets, IRs and favorites, named by a catalog of invented models, with no pedal or firmware
data involved. It keeps parameter, on/off, preset load and save edits in memory and refuses the
rest; snapshots, which the editor recalls over MIDI, do not change in it.

### Model catalog

Model and parameter names come from `hxs-catalog.json`, extracted from your own
firmware file (format in `docs/catalog-format.md`). When the editor finds none, it opens a setup
screen: pick the `.hxf` of the firmware on the unit and, with HXtra, the stock file it was built
from. `tools/catalog/hxs_catalog.py` does the same from the command line. The firmware layouts and
the real-world names come from [HXtra](https://github.com/wisemandenny/hxtra).
One build of `hxs` reads catalogs of stock and HXtra firmware alike: HXtra's real-world
names, added models and added parameters are marked from the catalog's data
(`--names unit|line6|real` picks which names to print). `hxs` looks for it in this
order: `--catalog FILE`, `$HXS_CATALOG`, next to the executable, then
`%APPDATA%\hxtra-editor\`. Without one everything works with numbers for names; a
catalog made for another firmware version than the unit's is not used.

No catalog is ever shipped: it holds Line 6 data. The page in `web/` (published to GitHub Pages
by `.github/workflows/pages.yml`) extracts it from your `.hxf` in the browser with Pyodide,
running this repository's extractor on HXtra's firmware tools at a pinned commit; nothing is
uploaded. To try it locally:

```
python web/build_site.py PATH_TO_HXTRA_CHECKOUT work/site
python -m http.server -d work/site 8000
```

then open http://localhost:8000.

## Release

Set the version in `Cargo.toml` (`[workspace.package]`), commit it with the updated `Cargo.lock`,
then push a tag of the same version (`git tag v0.1.0`, `git push origin v0.1.0`).
`.github/workflows/release.yml` tests, builds and publishes the files above. It also signs them when
the repository has the `SIGNPATH_*` variables and secret set.

## Build

Rust stable (MSVC toolchain on Windows), then:

```
cargo build --release
cargo test
```

The device is reached through its WinUSB interface with [nusb](https://crates.io/crates/nusb); no driver change is needed on Windows.

## Layout

- `crates/hxs-core`: USB link, transport, streams, sessions, MessagePack messages, the editor and librarian commands, preset files and blocks, snapshots, backups, the model catalog.
- `crates/hxs-cli`: the `hxs` command.
- `tools/catalog/`: the catalog extractor (runs HXtra's firmware tools on your `.hxf`).
- `scripts/`: USB capture (USBPcap) and decoding helpers used to study the protocol.
- `docs/findings.md`: research notes (Portuguese), each claim tagged as verified or hypothesis.

## Credits and license

The protocol notes build on the research published by the HXtra project and are cross-checked against the protocol notes of [tonepush](https://github.com/crmne/tonepush) (MIT). Licensed under GPL-3.0-or-later (see `LICENSE`).
