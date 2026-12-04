# domus reference

Configuration, commands and migration details. For the model and its rationale see [DESIGN.md](../DESIGN.md).

## Setting up

The config is a folder anywhere, e.g. `~/domus`, usually a git repo. On a new machine:

```sh
git clone <your repo> ~/domus && cd ~/domus
domus init            # make it this machine's config
domus plan            # then apply
```

To start from nothing, run `domus init` in an empty folder (or `domus init ~/domus`): it
creates `domus.toml` and `modules/`, and offers an `AGENTS.md` telling coding agents working
in the folder how to use domus (`--no-agents` not to ask). For Claude Code, add a
`CLAUDE.md` containing `@AGENTS.md`. Rerunning `domus init` later refreshes
the domus section of `AGENTS.md` and leaves the rest of it alone.

Every command uses the config of the folder it runs in (or above it), else the one `domus
init` registered, so after `init` domus works from anywhere. `domus guide` prints this
reference for the installed version.

## Config layout

```
~/domus/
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
domus init            # make the current folder this machine's config (creating it if needed)
domus guide           # print this reference
domus plan            # what apply would do (exit 0: nothing, 2: changes)
domus plan --diff     # … with unified diffs of files
domus apply           # show the plan, confirm, execute
domus status          # tracked files out of sync, leftover files (exit 0/2)
domus fetch           # copy files edited live back into the repo
domus fetch ~/.config/kitty
domus forget /etc/x   # stop listing a leftover file, keep it
domus forget --delete ~/.config/kitty   # … delete the leftovers, if unchanged
domus adopt -n        # which stow symlinks would be replaced by real files
domus adopt           # … replace them
domus why kitty       # module kitty, and every module declaring package kitty
domus why ~/.config/kitty/kitty.conf   # which module tracks it
domus why backup@wow.timer             # which module ships its unit file / enables it
```

Global flags: `--root <dir>`
(operate on another root, e.g. `/mnt` from an install ISO; default `/`), `-v` (diffs and
more logs; repeat for more).

Typical loop: edit a file in place, `domus status` shows it as live-changed, `domus fetch`
copies it into the repo, commit. Or edit the repo copy and `domus apply`.

### Leftovers

domus never deletes files on its own. When a module is disabled or deleted (or a `track`
entry removed), the files it synced stay on the machine, and `plan` and `status` list them
as leftovers (`status` exits 2). Delete what you no longer want; the next `apply` stops
listing it. To keep a file but stop hearing about it, `domus forget <path>` (a directory
selects every leftover under it). `domus forget --delete <path>` deletes the files as
well, but only those still exactly as domus last synced them; if one was edited, nothing
is deleted. Emptied directories are left in place. Packages and enabled units are not
tracked this way: remove them by hand.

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

## Multiple platforms

One repo can describe machines of several platforms: `arch`, `debian` (Ubuntu, Mint…),
`fedora`, `opensuse` and `macos`. domus detects the platform (from `/etc/os-release` on
Linux) and applies only what belongs to it. The config for every platform is checked on
every machine, so a mistake in the macOS part fails on your Arch
desktop too.

Package sources and unit scopes exist where their tool does: `pacman` and `aur` on arch,
`apt` on debian, `dnf` on fedora, `zypper` on opensuse, `brew` and `cask` on macos,
`flatpak` on the Linux ones; `[units] system`/`user` (systemd) on Linux,
`daemon`/`agent` (launchd, files in `units/daemon/`, `units/agent/`) on macos. A
top-level key applies on every platform that has it, so a module can list each
platform's package side by side:

```toml
description = "kitty with a Nerd Font"
platforms = ["arch", "debian", "macos"]   # optional: skipped elsewhere (default: everywhere)

[packages]
pacman = ["kitty", "ttf-jetbrains-mono-nerd"]       # arch
apt = ["kitty"]                                     # debian
cask = ["kitty", "font-jetbrains-mono-nerd-font"]   # macos

[files]
track = ["~/.config/kitty"]                         # everywhere

[platform.debian]                                   # added on debian only
steps.system = { script = "install-font.sh" }
```

A `[platform.<name>]` block takes the same keys as the top level (`packages.*`,
`files.track`, `files.generated`, `units.*`, `steps.*`, `requires`, `after`), added to
it on that platform. Write one header per platform with dotted keys under it, as above:
TOML does not allow the same table twice. A block can only add: anything that is not for
every platform belongs in the blocks. A step phase is set either at the top level or in a
block, not both; a shared script can branch on `$DOMUS_PLATFORM`.

`plan` lists the modules skipped on this platform (`other platforms: iterm`), and
`domus why` shows every platform, tagging what comes from a block
(`kitty (apt) [debian]`). Two modules may track the same file if they never run on the
same platform.

Packages are installed with `sudo apt-get install --no-upgrade`, `sudo dnf install` and
`sudo zypper install`, prompts left to the tool. Before installing missing apt packages,
`apply` runs `sudo apt-get update`, so a repository added by a `prepare` step is picked
up. With `--root`, dnf and zypper install into that root (`dnf --installroot`,
`zypper --root`); apt packages, like AUR and flatpak ones, are listed as skipped.

Phases run in order: prepare steps → packages (the platform's manager: pacman, apt, dnf
zypper, or brew then cask on macOS; then the AUR helper build if needed, AUR, flatpak) → files → system steps → units (daemon-reload and restarts for changed unit
files, then enables) → session steps.

## macOS

- **Packages:** `brew = [...]` (formulae) and `cask = [...]` (apps), installed with
  `brew install` / `brew install --cask`. `brew` must be on `PATH`; domus never runs it
  with sudo. Tap formulae may be written `owner/tap/name`.
- **Jobs:** launchd plists go in `units/agent/` (↔ `~/Library/LaunchAgents/`) or
  `units/daemon/` (↔ `/Library/LaunchDaemons/`), named `<label>.plist` after the plist's
  `Label`. `[units] agent = ["com.me.backup"]` (labels, without `.plist`) are enabled
  with `launchctl enable` and loaded with `launchctl bootstrap` (`gui/<uid>` for agents,
  `system` with sudo for daemons). When `apply` writes a plist of a loaded job it runs
  `launchctl bootout` and `bootstrap` again, so the new plist takes effect; there is no
  daemon-reload. `plan` shows `~ bootout and bootstrap com.me.backup (agent) if loaded`.
- **Files:** `/etc`, `/var` and `/tmp` are symlinks to `/private/…`; track `/etc/hosts` or
  `/private/etc/hosts`, both work, but pass the same spelling to `fetch`, `adopt` and
  `why`. The disk is case-insensitive by default: don't track one path under two
  spellings (`~/.Config` and `~/.config`), domus would not see the overlap.
- **Session steps** always run (there is no `WAYLAND_DISPLAY` to check): `defaults write`
  and `killall Dock` belong there.
- `--root` is not supported on macOS.
