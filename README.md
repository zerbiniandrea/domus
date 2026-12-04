<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/logo-dark.svg">
    <img src="assets/logo/logo-light.svg" alt="domus" height="72">
  </picture>
</h1>

<p align="center"><b>Your machines, declared in modules.</b></p>

<p align="center">
  A declarative dotfiles and system configuration manager for Linux and macOS.
</p>

<p align="center">
  <a href="https://github.com/zerbiniandrea/domus/actions/workflows/ci.yml"><img src="https://github.com/zerbiniandrea/domus/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT or Apache-2.0"></a>
  <img src="https://img.shields.io/badge/platforms-Arch%20%7C%20Debian%20%7C%20Fedora%20%7C%20openSUSE%20%7C%20macOS-informational" alt="Platforms: Arch, Debian, Fedora, openSUSE, macOS">
</p>

---

domus describes a machine as a folder of **modules**, one per intent (`kitty`, `docker`,
`backup`…). Each module lists what it needs: packages, config files, services and setup
steps. `domus apply` makes the machine match.

It runs on **Arch Linux, Debian/Ubuntu, Fedora, openSUSE and macOS**, and installs
packages with **pacman, the AUR, apt, dnf, zypper, Flatpak and Homebrew**.

## Features

- **Real files, synced both ways.** Dotfiles are copied, not symlinked. Edit the live file
  or the repo copy: a 3-way comparison finds which side changed and never silently
  overwrites a conflict.
- **One repo, every machine.** `[platform.debian]` or `[platform.macos]` blocks add what
  differs; domus detects where it runs.
- **Plan before apply.** `domus plan` shows exactly what would change, with diffs.
- **Services included.** Enable systemd units or launchd jobs, or ship your own.
- **Self-contained modules.** Disable a module and `domus status` lists what it left
  behind. `domus why` tells you which module owns a package, file or unit.
- **Easy to leave GNU stow.** `domus adopt` turns stow symlinks into real files.

## Install

On Linux (x86_64, aarch64; any supported distro) and macOS (Intel, Apple silicon):

```sh
curl -LsSf https://github.com/zerbiniandrea/domus/releases/latest/download/domus-installer.sh | sh
```

It installs the binary to `~/.local/bin`; run it again to update. Binaries are also on the
[releases page](https://github.com/zerbiniandrea/domus/releases).

From source (Rust 1.100 or newer):

```sh
cargo install --git https://github.com/zerbiniandrea/domus --locked
```

## Quick start

`domus init` in a folder (say `~/domus`) creates the config and makes it this machine's:

```
~/domus/
├── domus.toml                 # machine settings, e.g. aur_helper = "paru"
└── modules/
    └── terminal/
        ├── module.toml
        ├── install-font.sh
        └── files/home/.config/kitty/kitty.conf
```

```toml
# modules/terminal/module.toml
description = "kitty with a Nerd Font"

[packages]
pacman = ["kitty", "ttf-jetbrains-mono-nerd"]       # Arch
apt = ["kitty"]                                     # Debian/Ubuntu
cask = ["kitty", "font-jetbrains-mono-nerd-font"]   # macOS

[files]
track = ["~/.config/kitty"]                         # same config everywhere

[platform.debian]                                   # only on Debian/Ubuntu
steps.system = { script = "install-font.sh" }       # no Nerd Font package there
```

On an Arch machine:

```
$ domus plan
packages
  + pacman: kitty ttf-jetbrains-mono-nerd
files
  + ~/.config/kitty/kitty.conf (terminal): new, mode 644

Plan: install 2 packages, write 1 file.
```

`domus apply` does it. Later, edit `kitty.conf` in place and `domus fetch` copies it back
into the repo. A package source is used wherever its tool exists; a `[platform.<name>]`
block adds what only one platform needs. Modules can also enable services, ship their own
unit files, require other modules and run steps at other points: see the
[docs](https://zerbiniandrea.github.io/domus/).

## Commands

```sh
domus plan          # what would change (exit 2 if anything)
domus apply         # show the plan, confirm, apply
domus status        # tracked files out of sync, files left behind
domus fetch         # copy live edits back into the repo
domus why kitty     # which module owns a package, file or unit
domus adopt         # replace stow symlinks with real files
domus init          # make this folder the machine's config
domus guide         # the full reference, for this version
```

The config is any folder: `domus init` in it (or in an empty one, to start) makes it this
machine's config, and domus then works from anywhere. It can also write an `AGENTS.md` so
coding agents working in the folder know how to use domus.

## Documentation

- [Docs](https://zerbiniandrea.github.io/domus/) (sources in [docs/src](docs/src)): config format, every
  command, [multiple platforms](https://zerbiniandrea.github.io/domus/platforms.html),
  [migrating from GNU stow](https://zerbiniandrea.github.io/domus/stow.html)

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
