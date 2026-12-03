# domus

A declarative system and dotfiles manager for a single Arch Linux machine.

The machine is described as **modules**, one folder per intent, each saying *why* it
exists. A module can declare packages (pacman, AUR via paru, flatpak), tracked files,
systemd units to enable, and shell steps. Tracked files are **copied, not symlinked**, and
synced both ways with a 3-way comparison against the last sync, so edits on either side
are detected and conflicts are never overwritten silently.

See [DESIGN.md](DESIGN.md) for the full model.

## Install from source

Requires Rust 1.100 or newer.

```sh
git clone <this repo> domus
cd domus
cargo install --path .
```

## Example config

```
~/dotfiles/
├── domus.toml
└── modules/
    ├── kitty/
    │   ├── module.toml
    │   └── files/home/.config/kitty/kitty.conf
    └── earlyoom/
        └── module.toml
```

`domus.toml` (the machine profile):

```toml
requires = ["kitty", "earlyoom"]
```

`modules/kitty/module.toml`:

```toml
why = "Terminal emulator"
packages = ["kitty"]

[files]
track = ["~/.config/kitty"]
```

`modules/earlyoom/module.toml`:

```toml
why = "Kill runaway processes before the system freezes"
packages = ["earlyoom"]

[units]
system = ["earlyoom.service"]
```

## Commands

```sh
domus plan            # what apply would do (exit 0: nothing, 2: changes)
domus plan --diff     # … with unified diffs of files
domus apply           # show the plan, confirm, execute
domus status          # tracked files that are out of sync (exit 0/2)
domus fetch           # copy files edited live back into the repo
domus fetch ~/.config/kitty
```

Global flags: `--config <dir>` (or `DOMUS_CONFIG`, default `~/dotfiles`), `--root <dir>`
(operate on another root, e.g. `/mnt` from an install ISO; default `/`), `-v` (diffs and
more logs; repeat for more).

Typical loop: edit a file in place, `domus status` shows it as live-changed, `domus fetch`
copies it into the repo, commit. Or edit the repo copy and `domus apply`.

Phases run in order: packages → files → system steps → units → session steps.
