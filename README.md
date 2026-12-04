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
  <a href="https://ko-fi.com/zerbyy"><img src="https://img.shields.io/badge/ko--fi-FF5E5B?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</p>

---

domus describes a machine as a folder of **modules**, one per intent (`kitty`, `docker`,
`backup`…). Each module lists what it needs: packages, config files, services and setup
steps. `domus apply` makes the machine match.

It runs on **Arch Linux, Debian/Ubuntu, Fedora, openSUSE and macOS**, and installs
packages with **pacman, the AUR, apt, dnf, zypper, Flatpak and Homebrew**.

## Example

A module is a folder with a `module.toml`:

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

On an Arch machine, `domus plan` shows:

```
$ domus plan
packages
  + pacman: kitty ttf-jetbrains-mono-nerd
files
  + ~/.config/kitty/kitty.conf (terminal): new, mode 644

Plan: install 2 packages, write 1 file.
```

`domus apply` does it. `kitty.conf` lives in the module under `files/home/.config/kitty/`;
edit the live file and `domus fetch` copies it back into the repo. A package source is
used wherever its tool exists; a `[platform.<name>]` block adds what only one platform
needs. Modules can also enable services, ship their own unit files, require other modules
and run steps at other points: see the [docs](https://zerbiniandrea.github.io/domus/).

For a complete config, see [zerbiniandrea/dotfiles](https://github.com/zerbiniandrea/dotfiles).

## Features

- **Real files, synced both ways.** Dotfiles are copied, not symlinked. Edit the live file
  or the repo copy: a 3-way comparison finds which side changed and never silently
  overwrites a conflict.
- **One repo, every machine.** `[platform.debian]` or `[platform.macos]` blocks add what
  differs; domus detects where it runs. [More](https://zerbiniandrea.github.io/domus/platforms.html)
  `machines = ["desktop"]` keeps a module to the machines it is for. [More](https://zerbiniandrea.github.io/domus/modules.html#several-machines)
- **Plan before apply.** `domus plan` shows exactly what would change, with diffs.
- **Services included.** Enable systemd units or launchd jobs, or ship your own.
- **Self-contained modules.** Disable a module and `domus status` lists what it left
  behind. `domus why` tells you which module owns a package, file or unit.
- **Easy to leave GNU stow.** `domus adopt` turns stow symlinks into real files.
  [How](https://zerbiniandrea.github.io/domus/stow.html)

## Install

On Linux (x86_64, aarch64; any supported distro) and macOS (Intel, Apple silicon):

```sh
curl -LsSf https://github.com/zerbiniandrea/domus/releases/latest/download/domus-installer.sh | sh
```

`domus self update` updates it.

From source (Rust 1.100 or newer):

```sh
cargo install --git https://github.com/zerbiniandrea/domus --locked
```

To start, run `domus init` in an empty folder (say `~/domus`): it makes that folder this
machine's config. On another machine, `domus init <your repo's git URL>` clones it and
does the same.

## Commands

```sh
domus plan          # what would change (exit 2 if anything)
domus apply         # show the plan, confirm, apply
domus pull          # git pull the config, then apply
domus push          # git push the config
domus status        # tracked files out of sync, files left behind
domus fetch         # copy live edits back into the repo
domus merge         # resolve conflicts in a merge tool
domus why kitty     # which module owns a package, file or unit
domus adopt         # replace stow symlinks with real files
domus init          # make this folder the machine's config
domus guide         # the full reference, for this version
domus self update   # update domus to the latest release
```

`domus init` can also write an `AGENTS.md` so coding agents working in the config folder
know how to use domus.

## Documentation

The full docs are at [zerbiniandrea.github.io/domus](https://zerbiniandrea.github.io/domus/),
and `domus guide` prints them for your installed version.
[Why domus](https://zerbiniandrea.github.io/domus/why.html) compares it with NixOS, Home
Manager, chezmoi, Ansible, aconfmgr and decman.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
