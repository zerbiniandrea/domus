<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/logo-dark.svg">
    <img src="assets/logo/logo-light.svg" alt="domus" height="72">
  </picture>
</p>

<p align="center">Your machines, declared in modules.</p>

---

domus describes one machine (Arch, Debian/Ubuntu, Fedora, openSUSE or macOS) as a folder of
**modules**: one per intent (`kitty`, `docker`, `backup`…), each saying why it exists and
what it needs. `domus apply` makes the machine match: packages, config files, services
(systemd or launchd) and setup steps, in a fixed order.

- **Real files, synced both ways.** Tracked files are copied, not symlinked. Edit the live
  file or the repo copy; a 3-way comparison finds which side changed and never silently
  overwrites a conflict.
- **One repo, every machine.** Arch desktop, Ubuntu laptop, Mac: `[platform.debian]` /
  `[platform.macos]` blocks add what differs, and domus detects where it runs.
- **Plan first.** `domus plan` shows exactly what `apply` would do, with diffs.
- **Packages from pacman, apt, dnf, zypper, Flatpak and Homebrew**, and on Arch from the
  AUR with the helper you choose.
- **Self-contained modules.** A module lists everything it needs; disable or delete it
  and `domus status` lists the files it left behind. `domus why` tells you which module
  owns a package, file or unit.
- **Leaving stow is one command.** `domus adopt` turns stow symlinks into real files.

## Install

Requires Rust 1.100 or newer.

```sh
git clone https://github.com/zerbiniandrea/domus
cargo install --path domus --locked
```

## A module

```
~/dotfiles/
├── domus.toml                 # machine settings, e.g. aur_helper = "paru"
└── modules/
    └── kitty/
        ├── module.toml
        └── files/home/.config/kitty/kitty.conf
```

```toml
# modules/kitty/module.toml
description = "Terminal emulator"

[packages]
pacman = ["kitty"]

[files]
track = ["~/.config/kitty"]
```

The same module on several machines: top-level sources apply where they exist, and a
`[platform.<name>]` block adds what only one platform needs.

```toml
description = "Terminal emulator"

[packages]
pacman = ["kitty"]                  # Arch
cask = ["kitty"]                    # macOS

[files]
track = ["~/.config/kitty"]

[platform.debian]
packages.flatpak = ["net.kovidgoyal.kitty"]
```

Modules can also enable services (systemd units, launchd jobs), ship their own unit
files, require other modules and run shell steps. See the [reference](docs/reference.md)
and its [multiple platforms](docs/reference.md#multiple-platforms) section.

## Use

```sh
domus plan          # what would change (exit 2 if anything)
domus apply         # show the plan, confirm, apply
domus status        # tracked files out of sync, files left behind
domus fetch         # copy live edits back into the repo
domus why kitty     # which module owns a package, file or unit
```

The config lives in `~/dotfiles` by default (`--config` or `DOMUS_CONFIG` to change it).

## Docs

- [Reference](docs/reference.md): config format, every command, migrating from stow
- [Design](DESIGN.md): the model and why it is this way

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
