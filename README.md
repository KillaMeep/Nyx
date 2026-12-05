<p align="center">
  <img src="crates/nyx/assets/icons/nyx-256.png" width="96" alt="Nyx">
</p>

<h1 align="center">Nyx</h1>

<p align="center">A task manager for Windows and Linux that shows more than the one you have, and uses less.</p>

<p align="center">
  <a href="https://github.com/KillaMeep/Nyx/releases/latest"><b>Download</b></a> ·
  <a href="DEVELOPING.md">Build it yourself</a> ·
  <a href="LICENSE">GPL-3.0</a>
</p>

![The overview page](docs/screenshots/overview.png)

Nyx shows what your computer is doing and lets you deal with it: which programs are busy, what's filling
your memory and disks, how hot the CPU is, which app is hogging the network, what crashed last night and
which program won't let go of a file. It stays around 40 MB of memory while it does.

| | |
|---|---|
| ![Processes](docs/screenshots/processes.png) | ![CPU](docs/screenshots/cpu.png) |
| ![GPU](docs/screenshots/gpu.png) | ![Disks](docs/screenshots/disk.png) |

## Get it

Download the latest version from [Releases](https://github.com/KillaMeep/Nyx/releases/latest):

- `NyxSetup-x.y.z.exe` installs Nyx on Windows for your account and adds it to the Start menu. It doesn't
  need administrator rights.
- `Nyx-x.y.z-portable.exe` is the same program as a single file you can run from anywhere.
- `nyx-x.y.z-linux-x86_64` is the Linux version. Mark it executable and run it.

Nyx updates itself in the background. You can turn that off in Settings > About.

## Administrator rights

Windows only gives a few things to programs running as administrator: network use
per program, CPU temperature and fan speeds, and the deeper memory cleanup. The installer offers to set Nyx
up so it starts that way without asking each time, and you can change your mind in Settings > Window. For CPU
temperature, Nyx installs [PawnIO](https://pawnio.eu), a small signed driver that other monitoring tools use
too.

## Antivirus warnings

Nyx ends processes and reads system information, which some antivirus programs find
suspicious in a new app. If yours flags it, please
[report it as a false positive](https://www.microsoft.com/wdsi/filesubmission) and
[open an issue](https://github.com/KillaMeep/Nyx/issues).

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

Releases are built from this repository by GitHub Actions and signed only after the maintainer approves
them. Committers, reviewers and approvers: [KillaMeep](https://github.com/KillaMeep).

## Privacy

Nyx collects no personal data and has no telemetry or accounts. It connects to the internet only for these:

- checking for updates and downloading them, from `updates.fluxure.org` (you can turn this off in
  Settings > About)
- downloading the PawnIO driver from its official GitHub releases, once, when Nyx first runs as
  administrator
- the network speed test, against `speed.cloudflare.com`, when you start one
- "Search online" in a process's menu, which opens a DuckDuckGo search in your browser

## License

Nyx is free software under the [GNU General Public License v3.0](LICENSE).
