# domus

A declarative system and dotfiles manager for a single Arch Linux machine.

The machine is described as **modules**, one folder per intent, each with a `description`
of why it exists. A module can declare packages (pacman, AUR via a helper such as paru,
flatpak), tracked files, its own systemd unit files, systemd units to enable, and shell
steps. Tracked files are
**copied, not symlinked**, and synced both ways with a 3-way comparison against the last
sync, so edits on either side are detected and conflicts are never overwritten silently.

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
    ├── earlyoom/
    │   └── module.toml
    └── backup/
        ├── module.toml
        └── units/user/
            ├── backup@.service
            └── backup@.timer
```

Every module under `modules/` is enabled, unless its `module.toml` says
`disabled = true` (see below). `domus.toml` (the machine profile) holds machine settings,
and may be empty:

```toml
aur_helper = "paru"   # required once an enabled module lists AUR packages
```

`aur_helper` names the command used for `[packages] aur = [...]`; it must take pacman
syntax (`-S --needed`), like paru, yay or pikaur. If it is not installed when AUR packages
are missing, `apply` builds it from the AUR first (`git clone` + `makepkg -si`, after
installing `git` and `base-devel`).

`modules/kitty/module.toml`:

```toml
description = "Terminal emulator"

[packages]
pacman = ["kitty"]

[files]
track = ["~/.config/kitty"]
```

To turn a module off without deleting it, add `disabled = true` to its `module.toml`
(after `description`, `requires` and `after`). It is then not applied at all; `plan` and
`apply` print a `disabled: niri, alacritty` line so it is not forgotten, and an enabled
module that `requires` it is an error. (A per-machine override list may come back if a
second machine appears.)

`modules/earlyoom/module.toml`:

```toml
description = "Kill runaway processes before the system freezes"

[packages]
pacman = ["earlyoom"]

[units]
system = ["earlyoom.service"]
```

`modules/backup/module.toml`:

```toml
description = "Daily backups"

[units]
user = ["backup@wow.timer"]
```

A module's own unit files go in `units/user/` (↔ `~/.config/systemd/user/`) or
`units/system/` (↔ `/etc/systemd/system/`), drop-ins included
(`units/system/sddm.service.d/override.conf`). They are tracked like `[files] track`
entries (only the files in the repo folder: enable links and other units in the live
directory are ignored). `[units]` lists what to enable. When `apply` writes unit files it
runs `daemon-reload` once per scope, then `try-restart`s the affected `.service`, `.timer`
and `.path` units that are active (for a template: its active instances), before
enabling; `plan` lists these steps. A file can belong to one enabled module only: two
modules tracking the same path, or one tracking a directory containing another's file,
is a config error.

Modules are self-contained: list every package a module needs, even if another module
lists it too (a package shared by several modules is installed once). Use
`requires = ["other"]` only when a module needs another module's files, steps or setup: it
does not enable anything, it means "`other` must be enabled, and runs first". `after`
orders without requiring. Folders under `modules/` only organise (`modules/desktop/kitty/`
is module `kitty`).

## Commands

```sh
domus plan            # what apply would do (exit 0: nothing, 2: changes)
domus plan --diff     # … with unified diffs of files
domus apply           # show the plan, confirm, execute
domus status          # tracked files that are out of sync (exit 0/2)
domus fetch           # copy files edited live back into the repo
domus fetch ~/.config/kitty
domus adopt -n        # which stow symlinks would be replaced by real files
domus adopt           # … replace them
domus why kitty       # module kitty, and every module declaring package kitty
domus why ~/.config/kitty/kitty.conf   # which module tracks it
domus why backup@wow.timer             # which module ships its unit file / enables it
```

Global flags: `--config <dir>` (or `DOMUS_CONFIG`, default `~/dotfiles`), `--root <dir>`
(operate on another root, e.g. `/mnt` from an install ISO; default `/`), `-v` (diffs and
more logs; repeat for more).

Typical loop: edit a file in place, `domus status` shows it as live-changed, `domus fetch`
copies it into the repo, commit. Or edit the repo copy and `domus apply`.

### Migrating from GNU stow

domus tracks real files, so symlinks into a stow directory are skipped (with a warning)
until they are replaced:

1. Track the paths in modules (`track = ["~/.config/kitty"]`) and run
   `domus adopt --dry-run` to see what would happen.
2. `domus adopt` replaces every symlink under a tracked path (including stow's folded
   directory links) with a real copy of its target, copies files missing from the repo
   into it and reports files whose repo copy differs (resolve them with
   `domus fetch --force <path>` or `domus apply --force`). The stow directory is only
   read.
3. `stow -D` is not needed: the adopted links are already gone. It would only remove
   the links domus did *not* adopt (untracked or skipped files), which may still be in
   use. Do not run `stow` again for adopted packages: it would find real files where it
   wants its links and stop with a conflict (or, with `--adopt`, move domus' files into
   the stow directory). Once every package is adopted (`domus status` shows no symlink
   warnings and `find ~ -lname '*<stow dir>*'` finds nothing), the stow directory can be
   archived.

A symlinked directory *above* a tracked path (say `~/.config` itself) is reported and
left alone; replace it by hand.

Phases run in order: prepare steps → packages (pacman, AUR helper build if needed, AUR,
flatpak) → files → system steps → units (daemon-reload and restarts for changed unit
files, then enables) → session steps.
