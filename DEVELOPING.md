# Building and working on Nyx

Nyx is written in Rust. The interface uses [Slint](https://slint.dev) with its software renderer, so there
is no GPU context and the memory use stays low; graphs are drawn with tiny-skia.

## Building

You need a recent stable Rust toolchain from [rustup](https://rustup.rs).

```
git clone https://github.com/KillaMeep/Nyx.git
cd Nyx
cargo build --release
```

The program lands in `target/release/nyx.exe` on Windows and `target/release/nyx` on Linux. `cargo run -p nyx`
builds and starts a debug copy.

On Debian or Ubuntu, install these first:

```
sudo apt install build-essential pkg-config libfontconfig1-dev libfreetype-dev libxkbcommon-dev libwayland-dev
```

Other distributions need the same libraries under their own package names: fontconfig, freetype, xkbcommon
and wayland, with their development headers.

## Layout

| Path | What's there |
|---|---|
| `crates/nyx-core` | Everything that reads the system: processes, CPU, memory, GPU, disks, network, power, sensors, the event log, open files, and the updater. No UI code. |
| `crates/nyx` | The app: the Slint interface in `ui/`, and the Rust that feeds it in `src/`. |
| `crates/nyx-core/examples` | Small programs that print what one part of `nyx-core` reads, handy when adding support for new hardware. `cargo run -p nyx-core --example power`, for instance. |
| `installer/nyx.nsi` | The Windows installer, built with [NSIS](https://nsis.sourceforge.io). |
| `.github/workflows/release.yml` | Builds the release files when a version tag is pushed. |

## The Windows installer

With NSIS installed, after a release build:

```
makensis -DVERSION=1.2.3 -DEXE=..\target\release\nyx.exe -DOUT=NyxSetup.exe installer\nyx.nsi
```

It installs for the current user into `%LOCALAPPDATA%\Programs\Nyx`, with a Start menu entry and an entry
under Settings > Apps, and offers to set up the scheduled task that starts Nyx as administrator.

## Running it while you work

- `--page <name>` opens on a page: `overview`, `processes`, `cpu`, `memory`, `gpu`, `disk`, `network`,
  `startup`, `services`, `power`, `problems`, `locks` or `settings`.
- `NYX_NO_UPDATE=1` skips the update check at start.
- A debug build never checks for updates unless `NYX_UPDATE_URL` points it at a manifest.

## Updates

A running copy checks `latest.json` on the update server, downloads the build for its platform, and replaces
itself only if the file is newer and signed with the release key, whose public half is
`crates/nyx-core/src/update.pub`. The signature also names the version and platform, so an older signed build
can't be passed off as a newer one.

## Third-party parts

- [Geist](https://vercel.com/font) by Vercel, under the SIL Open Font License (`crates/nyx/assets/fonts`)
- icons from [Phosphor](https://phosphoricons.com), under the MIT license
- the official signed [PawnIO modules](https://github.com/namazso/PawnIO.Modules), unchanged, under the
  LGPL 2.1 (`crates/nyx-core/pawnio`)

## Contributing

Bug reports and pull requests are welcome. For anything bigger than a fix, open an issue first so we can talk
about it. By contributing you agree that your work is released under the GPL-3.0, like the rest of Nyx.
