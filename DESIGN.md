# domus — design

A system/dotfiles manager for one machine: Linux (Arch, Debian/Ubuntu, Fedora or openSUSE)
or a Mac. The system is described as **modules** (one folder per intent). Files are **copied, not symlinked**, and
synced both ways. Every module has a `description` saying why it exists. One repo may
describe machines of several platforms (see "Platforms"); a single-machine module needs
none of that.

This is the spec: what domus must do, down to error messages. The user guide is
[docs/reference.md](docs/reference.md); how to work on the code is in [AGENTS.md](AGENTS.md).

## Concepts

| Concept  | What it is |
|----------|------------|
| Module   | One intent: `modules/<name>/module.toml` + payload (scripts, tracked file copies, unit files). |
| Resource | Declarative item domus can plan/apply/diff: package, tracked file, unit. |
| Step     | Shell hook run at a phase, for what resources can't express. |
| State    | domus's memory: per-file hash at the last sync. |

Phases, in order: `prepare → packages → files → system → units → session`. `prepare`
holds steps that packages depend on (enable a repo, add a flatpak remote). Within
`packages`: the platform's own manager (pacman, apt, dnf, zypper) → AUR helper bootstrap
(when needed) → AUR installs → flatpak installs.

A **platform** (arch, debian, fedora, opensuse, macos) is detected, never configured. A
module may be limited to some platforms (`platforms`) and add keys for one platform
(`[platform.<name>]`); everything runs on the *effective* module for the current platform.

## Config layout

```
<config>/                         # any folder: see "Config location"
├── domus.toml                    # the machine profile: settings (aur_helper)
└── modules/
    └── noctalia/
        ├── module.toml
        ├── session.sh            # optional step script
        ├── files/
        │   ├── home/.config/noctalia/…     # tracked copies of ~/…
        │   └── root/etc/sysctl.d/…         # tracked copies of /…
        └── units/                          # the module's own unit files
            ├── user/backup@.timer          # ↔ ~/.config/systemd/user/backup@.timer
            ├── system/sddm.service.d/override.conf
            │                               # ↔ /etc/systemd/system/sddm.service.d/override.conf
            ├── agent/…                     # ↔ ~/Library/LaunchAgents/… (macos)
            └── daemon/…                    # ↔ /Library/LaunchDaemons/… (macos)
```

Module identity is the folder name. Nested folders under `modules/` are allowed for
organisation only (`modules/desktop/noctalia/`): they carry no meaning, the name is still
the leaf folder name and must be unique (duplicate → error). A module folder cannot contain another module folder.
Discovery skips hidden directories (name starting with `.`) and never descends into a
module's `files/` or `units/` folder, so tracked copies may themselves be named `module.toml`.

### Config location

There is no default folder and no flag or variable naming one. The config is, in order:

1. the nearest folder with a `domus.toml`, from the current directory up (as git finds its
   repo), so any command run inside a config uses it;
2. otherwise the folder registered for this machine by `domus init`, in
   `<root><home>/.config/domus/config.toml` (`config = "/home/me/domus"`, an absolute path;
   anything else → ``invalid …/config.toml: `config` must be an absolute path: run `domus
   init` in your config folder to rewrite it``);
3. neither → ``no domus config here and none set up for this machine: run `domus init` in
   your config folder (or in an empty one to start a config)``.

A registered folder without `domus.toml` → ``no domus config at <dir> (no domus.toml
there): it is this machine's registered config (<registration file>): clone your config
back there, or run `domus init` in the folder it moved to``.

The state is per machine, not per config. So when rule 1 finds another config than the
registered one, the commands that write (`apply`, `fetch`, `adopt`, `forget`) first print
``note: using the config in <dir>, not this machine's registered config <dir>`` to stderr.
Without a registration nothing is said: there is no other config to mix up.

The registration is stored as given to `init`: under `--root`, register on the booted
system, not from the installer (which can work from inside the config instead).

### Platforms

**Platforms** are a fixed list: `arch`, `debian`, `fedora`, `opensuse`, `macos`. The
current one is detected before the config is loaded, never configured: on Linux from
`<root>/etc/os-release` (`ID`, then each word of `ID_LIKE`: `arch`/`archlinux` → arch,
`debian`/`ubuntu` → debian, `fedora` → fedora, `opensuse*`/`suse` → opensuse; a missing
`ID` is `linux`, values may be quoted), on macOS from the OS itself
(`std::env::consts::OS`). A derivative counts as its family (EndeavourOS, CachyOS → arch;
Ubuntu, Mint → debian). Nothing matched → ``unsupported platform (os-release ID=gentoo):
domus supports arch, debian, fedora, opensuse, macos`` (`, ID_LIKE=…` added when set).
Artix (`ID=artix`) is rejected on purpose (no systemd), although its `ID_LIKE` names
arch: an explicit exception, since the `ID`-then-`ID_LIKE` rule alone would accept it.
A missing os-release → ``cannot read <root>/etc/os-release to detect the platform``. On
macOS a non-`/` root is an error (``--root is not supported on macos (got /mnt): leave it
at /``).

domus runs on every platform above. The config itself is fully validated for every
platform on every machine (see "module.toml").

**Where things apply.** Each package source and unit scope exists on some platforms only:

| Key | Platforms |
|---|---|
| `packages.pacman`, `packages.aur` | arch |
| `packages.apt` | debian |
| `packages.dnf` | fedora |
| `packages.zypper` | opensuse |
| `packages.brew`, `packages.cask` | macos |
| `packages.flatpak` | arch, debian, fedora, opensuse |
| `units.system`, `units.user` (systemd) | arch, debian, fedora, opensuse |
| `units.daemon`, `units.agent` (launchd) | macos |

Top-level keys apply wherever they can: a source or scope on the platforms that have it,
files and steps everywhere. Same rule for the `units/` folder: `agent/` (↔
`~/Library/LaunchAgents/<rel>`) and `daemon/` (↔ `/Library/LaunchDaemons/<rel>`) are
tracked only on macos, `user/` and `system/` only on the Linux platforms; all four are
validated everywhere.

### domus.toml

```toml
aur_helper = "paru"     # needed when an enabled module lists AUR packages
```

An empty file is a valid profile; the file is what marks a folder as a domus config (see
"Config location"). Every module under `modules/` is enabled unless its own
`module.toml` says `disabled = true`. Keys of older formats are rejected with an
explanation: `requires`, and `disabled` (the list of turned-off modules, which moved to
the modules: ``…/domus.toml: `disabled` moved to the modules: put `disabled = true` in
each module's module.toml (it listed `niri`, `alacritty`)``, the names shown when the old
value was a list of strings).

`aur_helper` is the command used for AUR installs: a plain command name (non-empty, no
whitespace or `/`, not starting with `-`). It is optional, but there is no default: if any
enabled module running on the current platform lists AUR packages in its effective module
(`[packages] aur = [...]` or `platform.arch.packages.aur`) and it is unset, loading fails
naming those modules (``modules `docker`, `toolchains` list AUR packages: set `aur_helper` in
domus.toml (e.g. "paru" or "yay")``). It must accept pacman syntax (`-S --needed`), as paru, yay and
pikaur do; helpers with another syntax are not supported yet.

### module.toml

```toml
description = "Shell: bar, notifications, launcher, theming"   # required, non-empty
requires = ["hyprland"]          # must exist and be enabled; runs before this module
after = ["sddm"]                 # ordering only, if that module is enabled
disabled = true                  # optional, default false: the module is not applied
platforms = ["arch", "debian"]   # optional, default every platform: skipped elsewhere

[packages]                       # one optional list per source (see "Platforms")
pacman = ["noctalia"]
aur = ["visual-studio-code-bin"]
flatpak = ["app.zen_browser.zen"]

[files]
track = ["~/.config/noctalia", "/etc/sysctl.d/99-sysrq.conf"]   # files or directories
generated = ["~/.config/hypr/noctalia.lua"]                      # never tracked/reported

[units]                          # units to enable (files in units/, from packages, instances)
system = ["earlyoom.service"]
user = ["syncthing.service", "backup@wow.timer"]

[steps]
prepare = "sudo sed -i …"           # before package installs
system = "sysctl --system"          # inline command…
session = { script = "session.sh" } # …or a script relative to the module dir

[platform.debian]                   # added to the top level on debian only
packages.flatpak = ["dev.noctalia.Shell"]
steps.prepare = { script = "debian-repo.sh" }
```

Unknown keys are errors (`deny_unknown_fields`); an unknown `[packages]` source names the
valid ones (`pacman`, `apt`, `dnf`, `zypper`, `brew`, `cask`, `aur`, `flatpak`), an unknown
`[units]` scope the valid ones (`system`, `user`, `daemon`, `agent`), an unknown
`platforms` entry or `[platform.<name>]` the platforms. Package names must be non-empty
without whitespace, and a module lists each package once on a platform (see below). Paths
in `track`/`generated` must start with `~/` or `/`.

**`platforms`:** a module is applied only where its list includes the current platform;
elsewhere it is skipped like a disabled module (see "Resolution"). Unset = every platform.
The list must be non-empty (``…: `platforms`: must not be empty: remove it to run the
module everywhere``), without repeats (``…: `platforms[2]`: duplicate platform `arch` ``);
unknown names fail to parse.

**`[platform.<name>]`** holds the same keys as the top level, minus `description`,
`disabled` and `platforms`: `packages.*`, `files.track`, `files.generated`, `units.*`,
`steps.*`, `requires`, `after`. Convention: one `[platform.<name>]` header per platform
with dotted keys under it. TOML forbids defining a table twice, so the parse error for a
`duplicate key` in a table whose header starts with `[platform` gets a hint:
``hint: write one [platform.<name>] header per platform, with dotted keys under it
(packages.flatpak = [...], steps.system = "...")``. It is a struct with one optional field
per platform (not a map), so an unknown name is an error with its position.

- **Effective module** on platform P = top level (what applies on P) + `platform.P`. Lists
  are joined, top level first. Nothing can be removed per platform: what does not apply
  everywhere does not go in the top level.
- **Steps:** a phase is set at most once across the top level and the block:
  ``…/modules/kitty/module.toml: steps.system is set at the top level and in
  platform.debian: keep one (a shared script can branch on $DOMUS_PLATFORM)``.

**Validation runs for every platform on every machine**, so a mistake in the macOS block
fails on Arch and in CI. Each value is checked on its own (names, paths, scripts), with
its full key (`platform.debian.files.track[0]`). Then:

- a `[platform.P]` block for a P outside `platforms` → ``…: `platform.debian`: debian is
  not in platforms = ["arch", "macos"]: this block would never apply``; a source or scope
  in `[platform.P]` that P does not have → ``…: `platform.macos.packages.flatpak`: macos
  has no flatpak (sources there: brew, cask)`` (``macos has no user units (scopes there:
  daemon, agent)`` for a scope); a top-level source or scope that none of the module's
  `platforms` has → ``…: `packages.cask`: cask is on macos only, none of platforms =
  ["arch"]: it would never apply``;
- for each platform P the module runs on, on its effective module for P: each package is
  listed once (a repeat in one list or across the top level and the block → ``…:
  `packages.flatpak[2]`: duplicate package "a"``; the same name under two sources →
  ``…: `platform.debian.packages.apt[0]`: package "a" is also listed in
  `packages.flatpak` ``), each step phase is set once (above), and no unit file of P's
  scopes is covered by the module's own `track` entries. The same name under the native
  managers of two platforms (`pacman = ["kitty"]`, `cask = ["kitty"]`) is fine: they are
  never in one effective module;
- `requires` (top level and blocks) must name existing modules, and on each platform P the
  module runs on, every `requires` entry of its effective module must run on P too
  (``module `waybar` requires `hyprland`, which does not run on macos (platforms =
  ["arch"])``), for disabled modules too (it is a property of the config, like an unknown
  name); see "Resolution".

`units/` (optional) may only contain the folders `system/`, `user/`, `daemon/` and
`agent/`; everything below them must be a regular file or a folder (a symlink → error, put
the real file there). A `[units]` entry naming a unit this module ships only in another
scope's folder (or an instance of such a template) is an error (`` `backup@.timer` is in
units/user/, not units/system/; list `backup@x.timer` under `units.user` ``); names not
shipped by the module (package units) are not checked.

No file may belong to two enabled modules on one platform. The check runs for each
platform P, among enabled modules running on P, on their effective modules for P: every
`track` entry and every unit file of P's scopes is a claim; two claims of different
modules that are equal, or one inside the other (`~/.config/x` and `~/.config/x/y`), are an
error naming both (``module `a` tracks ~/.config/x (files.track) and module `b` tracks
~/.config/x/y (platform.arch.files.track): a file can belong to one module only``) —
unless the inner path is inside one of the outer module's `generated` entries. So two
modules may track the same path on different platforms. Disabled modules are not checked
(alternatives may claim the same files). Within one module, overlapping `track` entries
are fine, but a unit file covered by the module's own `track` is an error.

Keys of the old format get dedicated errors: `why` (renamed to `description`) and
`packages` as an array (now the `[packages]` table).

## Resolution

- Everything below works on the **effective modules** for the current platform (top level
  + `[platform.<current>]`, see "module.toml"); plan, apply, status, fetch and adopt never
  see the other platforms' blocks.
- Enabled set = every module under `modules/` except those with `disabled = true` in their
  `module.toml` and those whose `platforms` leave out the current platform. A disabled
  module is not applied at all (no packages, files, units or steps), is skipped by the
  file-overlap check and the `aur_helper` requirement, and is shown as disabled by
  `domus why`; `plan` lists the disabled modules in one line. A module of other platforms
  is skipped the same way (and by the overlap check of the platforms it does not run on);
  `plan` lists those in a second line (`other platforms: …`).
- A module's `requires` enables nothing. Each entry (top level and every block) must name
  an existing module (unknown → ``…/module.toml: `platform.macos.requires[0]`: unknown
  module `ghost` ``, checked for disabled modules too) that runs on each platform the
  requiring module runs on with that entry (see "module.toml"), that is enabled
  (``module `hyprland` requires `kitty`, which is disabled
  (modules/apps/kitty/module.toml)``, the path relative to the config, checked for enabled
  modules only), and that module runs before this one in each phase.
- An `after` (top level or block) naming a module that doesn't exist at all → config error
  (catches typos).
- Order = topological sort over edges from `requires` and `after` (an `after` pointing to a
  disabled module is ignored). Ties broken by name (deterministic). Cycle → error listing
  the cycle.

Guideline: **modules are self-contained.** List every package a module needs, even if
another module lists it too (the desired set is a union, so a shared package is installed
once). Use `requires` only when a module needs another module's files, steps or setup
(e.g. a repo enabled in its `prepare` step), never just to share packages. Folders under
`modules/` only organise.

Guideline: **disabling lives in the module.** `disabled = true` sits next to the module's
`description`, so the reason it is off is in one place and a disabled module travels with
the repo. A per-machine override list (in `domus.toml`) may come back if a second machine
appears; not now.

## Resources

### Packages
Desired set = union over enabled modules (effective, for the current platform), per
source; the same package listed by several
modules with the same source is wanted once (the intended pattern, see the guideline
above). Same name declared with different sources → error naming both modules. domus **only installs** missing packages
(no removal). Backends:

| Source  | Installed list                           | Install |
|---------|------------------------------------------|---------|
| pacman  | `pacman -Qq`                             | `sudo pacman -S --needed <names>` |
| aur     | `pacman -Qq` (foreign pkgs are in the db) | `<aur_helper> -S --needed <names>` |
| apt     | `dpkg-query -W --showformat='${db:Status-Abbrev} ${Package}:${Architecture}\n'` | `sudo apt-get update`, then `sudo apt-get install --no-upgrade <names>` |
| dnf     | `rpm -qa --qf '%{NAME}\n'`               | `sudo dnf install <names>` |
| zypper  | `rpm -qa --qf '%{NAME}\n'`               | `sudo zypper install <names>` |
| flatpak | `flatpak list --app --columns=application` | `flatpak install --user -y flathub <ids>` |
| brew    | `brew list --formula -1`                 | `brew install <names>` |
| cask    | `brew list --cask -1`                    | `brew install --cask <names>` |

`pacman -Qq` exits 1 also when nothing is installed (a fresh `--root`): with empty stdout
and no `error:` line on stderr that is an empty list, not a failure.

`brew` is taken from `PATH` (wherever Homebrew lives, `/opt/homebrew` or `/usr/local`) and
never run under sudo, since Homebrew refuses root. A tap-qualified name
(`owner/tap/name`) is installed when `brew list` shows `name`; other aliases (a formula
listed under another name than the one installed) show as missing on every `plan`, and
installing them again is harmless (`brew install` of an installed package only warns).
macOS has no `--root`, so brew and cask need no skip rule.

**apt.** Only packages with status `ii` (fully installed) count. Each counts both as
`name` and `name:arch`, so a module may list `libc6` (any architecture) or `libc6:i386`
(that one). Whenever apt packages are missing, `apply` runs `sudo apt-get update` right
before installing them, so a repository added by a `prepare` step is known; nothing
missing, no update. `plan` does not show the update. `--no-upgrade` keeps an install
from upgrading what is already there.

Interactive prompts are left to the tools (no `--noconfirm`, no `-y`).

**With a non-`/` root** (no sudo: domus is expected to run as root already):

| Source  | Installed list | Install |
|---------|----------------|---------|
| pacman  | `pacman --root <root> -Qq` | `pacman --root <root> -S --needed <names>` |
| dnf     | `rpm --root <root> -qa --qf '%{NAME}\n'` | `dnf --installroot=<root> install <names>` |
| zypper  | `rpm --root <root> -qa --qf '%{NAME}\n'` | `zypper --root <root> install <names>` |

AUR, apt and flatpak packages cannot be installed there: `plan` lists them as skipped
(`apt installs need the live system (--root /mnt)`) instead of failing. AUR packages are
still queried (`pacman --root <root> -Qq`), so only the missing ones are listed; apt and
flatpak are not queried, so every wanted package is listed.

**Order.** The packages phase installs from the platform's own manager first (pacman,
apt, dnf, zypper), then builds the AUR helper (when needed), then AUR, then flatpak.
`plan` lists the items in that order.

**AUR helper bootstrap.** When AUR packages are to be installed (some are missing) and
`aur_helper` is not an executable in `PATH`, the packages phase first builds it from the
AUR. `plan` shows `aur: build paru from the AUR (not installed)` between the pacman and
AUR items, and it counts as a change (exit 2). `apply` runs, attached to the terminal:
`sudo pacman -S --needed git base-devel`, then in a fresh temporary directory
`git clone https://aur.archlinux.org/<aur_helper>.git` and `makepkg -si` inside the
clone; the temporary directory is removed afterwards, also on failure. A failure stops
apply before the AUR installs. The helper is looked up only when AUR packages are missing:
a run that would not use it does not build it (a removed helper is rebuilt by the next
apply that needs it), and a fully installed system stays at exit 0. With a non-`/` root
the host's `PATH` says nothing about the target, so it is not checked: the build is listed
as skipped, like the AUR packages.

### Tracked files
- Path mapping: `~/x` ↔ `files/home/x`, `/x` ↔ `files/root/x`. Live path = `<root>` +
  path, with `~` = the user's home inside root.
- A tracked directory expands to every regular file under it (repo side ∪ live side),
  minus `generated` paths and their descendants. Symlinks (at or inside tracked paths)
  are reported and skipped, pointing at `domus adopt`. State is per file.
- Hash = sha256 of content + unix mode bits.
- 3-way classification per file with R = repo hash, L = live hash, B = base (state):

  | Condition | Status | apply | fetch |
  |---|---|---|---|
  | R == L | in-sync (record B = R) | — | — |
  | L == B, R ≠ B | repo-changed | write live | — |
  | R == B, L ≠ B | live-changed | — (warn) | copy to repo |
  | R, L, B all differ | conflict | refuse | refuse (unless `--force`, picks a side) |
  | no B, R ≠ L | conflict (first sync) | refuse | refuse |
  | L missing, R present | repo-changed if B absent or B == R; conflict if B ≠ R | write live | — |
  | R missing, L present | live-changed (new live file under a tracked dir) | — | copy to repo |

  Deletions are never propagated automatically.
- **Leftovers.** A state record that lies within no enabled module's `track` entry and is
  none of their unit files (on the current platform) is a leftover: the module was disabled
  or deleted, runs on other platforms only, or the entry was removed. domus deletes it
  only when asked (`domus forget --delete`). While the live path exists (any kind of entry, looked up through sudo when
  unreadable) `plan` lists it under `files` (`? /etc/x: leftover, no enabled module tracks
  it: delete it or `domus forget` it`, a `leftover file` note in the summary, not a change)
  and `status` too (exit 2). Once it is gone, `apply` drops the record (no output). `domus
  forget` drops records while keeping the files, `--delete` deletes them too. Re-enabling the module before either
  finds its bases still there. Packages and units are not recorded, so they leave no
  leftovers: domus does not know which of them it installed or enabled.
- Writes: atomic (write temp file in the target dir, fsync, rename), create parent dirs,
  preserve mode from the source. For paths outside `~` when root is `/`, writes go through
  `sudo install -D -m <mode>`; reads of unreadable files through `sudo cat`. When root is
  not `/` (tests, chroot) sudo is never used.
- **Privileged commands per OS.** Everything run under sudo is a stock command-line tool,
  with GNU flags on Linux and BSD flags on macOS (picked from `std::env::consts::OS`):

  | Operation | Linux (GNU) | macOS (BSD) |
  |---|---|---|
  | kind of a path | `test -e p -o -L p`, `find p -maxdepth 0 -printf %y` | `test -e p -o -L p`, `stat -f %p p` (type bits of `st_mode`) |
  | list a directory | `find d -mindepth 1 -printf '%y\t%P\0'` | `find d -mindepth 1 -type f -print0`, same with `-type d`, `-type l`, `! -type f ! -type d ! -type l` |
  | read | `find p -maxdepth 0 -type f -printf %m`, `cat -- p` | `stat -f %p p` (permission bits, must be a regular file), `cat -- p` |
  | write | `install -D -m <mode> -- src dest` | `mkdir -p -- <parent>`, `install -m <mode> -- src dest` |
  | make a directory | `install -d -m <mode> -- d` | same |
  | rename | `mv -T -- from to` | `mv -h -- from to` |
  | remove a file or symlink | `rm -- p` | same |

  Per-OS command variants were chosen over re-running domus itself under sudo (a hidden
  internal subcommand): the variants keep Linux exactly as it was, need no protocol
  between two domus processes and no trust in the path of the running binary, and the
  BSD set is POSIX apart from `stat -f` and `mv -h`.
- **macOS paths.** `/etc`, `/var` and `/tmp` are symlinks to `/private/…` on macOS. A
  `track` entry may use either spelling: reads and writes go through the symlink, and
  `adopt` follows a top-level symlink `/<x>` → `private/<x>` instead of reporting it as a
  symlink above the tracked path. Paths given to `fetch`, `adopt` and `why` must be
  spelled as in `track`. APFS is case-insensitive by default, while domus compares paths
  case-sensitively: two `track` entries differing only in case are not reported as
  overlapping but name the same file on the Mac. Keep one spelling.

- Unit files: each file under a module's `units/<scope>/` is tracked exactly like a
  file-level `track` entry (same table, state, `plan`/`apply`/`status`/`fetch`/`adopt`,
  sudo for system ones), with the repo copy in `units/` instead of `files/`:
  `units/user/<rel>` ↔ `~/.config/systemd/user/<rel>`, `units/system/<rel>` ↔
  `/etc/systemd/system/<rel>` (and on macos `units/agent/<rel>` ↔
  `~/Library/LaunchAgents/<rel>`, `units/daemon/<rel>` ↔ `/Library/LaunchDaemons/<rel>`;
  only the folders of the current platform's scopes are tracked). Only files present in
  the repo folder are tracked: the live
  unit directories are never listed, so enable links in `*.wants/`, other units and other
  drop-ins there are not "new live files". A live symlink at a unit file's path is
  reported and adoptable like any tracked symlink.

### Units
A module's own unit files live in its `units/` folder (see "Tracked files"); `[units]` is
only the list of units to **enable**: units from `units/`, from packages, or instances of
a template (`backup@wow.timer` for `units/user/backup@.timer`).

Enabled check: `systemctl [--user] is-enabled <unit>`. Enable: `sudo systemctl enable --now`
/ `systemctl --user enable --now`. With a non-`/` root: `systemctl --root=<root> enable`
(no `--now`, user units via `--global` is out of scope → skipped with a warning).

**Reload and restart.** When the files phase writes unit files, the units phase starts,
per scope (system, then user) with any written, with:

1. `sudo systemctl daemon-reload` / `systemctl --user daemon-reload`, once, so the
   enables below see new files;
2. for each unit whose file or drop-in was written (`x.service` or
   `x.service.d/*.conf` → `x.service`), in plan order, deduplicated:
   - `.service`, `.timer`, `.path`: `systemctl [--user] is-active <unit>`; when it answers
     `active`, `[sudo] systemctl [--user] try-restart <unit>` (a timer restart picks up a
     new `OnCalendar=`). For a template (`backup@.timer`) the active instances are listed
     with `systemctl [--user] list-units --state=active --plain --no-legend --no-pager
     'backup@*.timer'` and each is restarted;
   - other types (`.socket`, `.mount`, `.target`, …): reload only; `plan` notes them as not
     restarted (restart by hand if needed). Files that belong to no unit (`notes.txt`,
     `service.d/x.conf`) only trigger the reload;
3. the enables.

`plan` shows this under `units`, e.g.:

```
units
  ~ daemon-reload (user): backup@.timer, foo.service.d/override.conf changed
  ~ try-restart active instances of backup@.timer (user)
  ~ try-restart foo.service (user) if active
  + enable backup@wow.timer (user, backup)
```

Restarting is not counted as a change of its own (it only happens with file writes).
Beware of units whose restart ends the session (`sddm.service`, a compositor's user
service): the plan lists them before `apply` asks to proceed. With a non-`/` root there is
no running manager: the files are written, the reload and restarts are listed as skipped
(`target is not the live system (--root …)`). If apply stops before the units phase,
written files stay unreloaded until the next change or a manual `daemon-reload`.

**launchd (macos).** A unit is a job named by its label; its file is `<label>.plist` in
`~/Library/LaunchAgents` (`agent`) or `/Library/LaunchDaemons` (`daemon`), and domus
assumes the file name is the plist's `Label`. Files in those folders that are not
`*.plist`, and anything in subfolders, belong to no job. There are no templates or
drop-ins. The domain is `gui/<uid>` for agents (the uid from `id -u`, once per backend)
and `system` for daemons, whose actions run with `sudo` (queries without). Daemon plists
are written through sudo, so they are owned by root, as launchd requires.

- Enabled check: the job is not disabled (`launchctl print-disabled <domain>` has no
  `"<label>" => disabled` line, or `=> true` on older macOS) **and** it is loaded
  (`launchctl print <domain>/<label>` exits 0). A missing plist is not enabled.
- Enable: no `<label>.plist` → ``agent unit `<label>` not found``; otherwise
  `[sudo] launchctl enable <domain>/<label>`, then, unless the job is already loaded,
  `[sudo] launchctl bootstrap <domain> <plist>`.
- Reload: launchd has no `daemon-reload` (it reads a plist when the job is bootstrapped),
  so there is no reload step and no reload line in `plan` or `apply` output; a scope whose
  written files belong to no job plans nothing.
- Restart, for every job whose plist was written: when it is **loaded** (`launchctl print`
  exits 0, running or not, since a loaded job keeps its old definition until it is booted
  out, like a waiting systemd timer), `[sudo] launchctl bootout <domain>/<label>` then
  `[sudo] launchctl bootstrap <domain> <plist>`. `plan` shows:

```
units
  ~ bootout and bootstrap com.me.backup (agent) if loaded
  + enable com.me.sync (agent, sync)
```

macOS has no `--root`, so nothing is skipped for the target.

### Steps
Run with `bash -euo pipefail -c <inline>` or `bash -euo pipefail <script>`, cwd = module
dir, env `DOMUS_ROOT`, `DOMUS_MODULE`, `DOMUS_MODULE_DIR`, `DOMUS_CONFIG`,
`DOMUS_PLATFORM` (the detected platform: `arch`, …). Steps run on
every apply and must be idempotent. `session` steps run only when the target is the live
system (root `/`) **and** `WAYLAND_DISPLAY` is set and non-empty; otherwise they are reported
as skipped. Under a non-`/` root they never run, whatever `WAYLAND_DISPLAY` says (the
session belongs to the machine running domus, not the target). On macos there is no such
variable to go by and `--root` is always `/`: `session` steps always run, the user
running domus being taken to be in their login session (one run over SSH runs them too).
This is decided when the plan is built.

## State

`<root><home>/.local/state/domus/state.json` (the registered config is next to it, see
"Config location"):

```json
{ "version": 1, "files": { "~/.config/kitty/kitty.conf": { "hash": "sha256:…" } } }
```

Written atomically. A missing state file = empty state. Unknown `version` → error. A
record is kept when its module is disabled or deleted (see "Leftovers" under "Tracked
files") and dropped only by `apply` (live file gone) or `domus forget`. A key that is not a
`~/…` or `/…` path is ignored with a warning.

## Commands

Global flags:

- `--root <dir>` (default `/`) — the target. The user's home is `$HOME`, as a path
  *inside* root (`--root /mnt` with `HOME=/home/me` → `/mnt/home/me`).
- `-v/--verbose` — `-v` shows diffs and info logs, `-vv` debug, `-vvv` trace. Logs go to
  stderr; `DOMUS_LOG` (a tracing `EnvFilter` directive) overrides the level.

Every command first checks the root (``cannot access root …``), then (except `init` and
`guide`, which need no config) detects the platform (see "Platforms"), finds the config
(see "Config location") and loads it. `plan`,
`status`, `apply`, `fetch` and `adopt` work on the current platform only.

Exit codes: `0` success / nothing to do / all in sync; `2` (`plan`, `status` only) there
are changes / out-of-sync files; `1` any error, including usage errors, refused conflicts
and a declined confirmation. Errors are printed to stderr as `error: <cause chain>`.

Output is colored (plain ANSI) only when stdout is a terminal and `NO_COLOR` is unset.

- `domus init [<dir>] [--yes] [--no-agents]` — make `<dir>` (default: the current
  directory; relative to it) this machine's config.
  - `<dir>` has a `domus.toml`: nothing is created (a cloned config); only the domus block
    of an existing `AGENTS.md` is refreshed (below).
  - Otherwise asks ``Create a domus config in <dir>? [Y/n]`` and, unless `--no-agents` or
    `<dir>/AGENTS.md` exists, ``Add an AGENTS.md for coding agents working in it? [Y/n]``
    (both before writing anything), then creates `<dir>`, `modules/`, a `domus.toml` of
    comments only and the `AGENTS.md` if wanted. An existing `AGENTS.md` only has its block
    refreshed. Prints ``created <path>`` for each file.
  - Then registers `<dir>` (symlinks resolved): ``this machine's config is now <dir>``, or
    ``<dir> is already this machine's config``. When another folder is registered it asks
    ``This machine's config is <old>. Switch to <dir>? … [y/N]`` (no →
    ``aborted: this machine's config is still <old>``).
  - `--yes` answers yes to all. Without a terminal a question that defaults to yes is taken as
    yes, the switch question is an error (``… stdin is not a terminal; pass --yes to
    answer yes``).

  The `AGENTS.md` block, between `<!-- domus:begin … -->` and `<!-- domus:end -->`, tells
  coding agents what the folder is, which commands are read-only, what to ask the user
  before running, and to read `domus guide`. Only the block is domus's: rerunning `init`
  replaces it with the current version's (``updated the domus section of …``) and leaves
  the rest of the file alone; a file without both markers is not touched.

- `domus guide` — prints the reference (docs/reference.md, built into the binary), so it
  always matches the installed version. Needs no config.

- `domus plan [--diff] [--force]` — what `apply` would do, grouped by phase: packages to
  install per source, files to write (new / content changed / mode-only `mode 644 -> 755`),
  live-changed files (warning: run `domus fetch`), conflicts, steps that will run or are
  skipped (with the reason), unit managers to reload and units to restart (because unit
  files are written), units to enable or skipped. In-sync files and already-enabled
  units are not listed. When any module is disabled, one dim line right before the summary
  names them (`disabled: alacritty, niri`), so they are not forgotten; likewise a second
  dim line after it names the enabled modules skipped because their `platforms` leave out
  this one (`other platforms: hyprland, sddm`). Neither affects the exit code, nor do
  leftover files (listed under `files`). Unified diffs are shown only with `--diff` (or `-v`); by default
  just paths, a short description and a summary line. Exit 2 when there are packages to
  install, files to write, units to enable or conflicts; steps (which run on every apply)
  and live-changed files (which apply leaves alone) do not count as changes; building the
  AUR helper does.
- `domus apply [--yes] [--force] [--diff]` — renders the plan; refuses (exit 1) if there
  are conflicts, unless `--force`, which writes the repo side over them. Then asks
  `Proceed? [y/N]` unless `--yes` (stdin not a terminal and no `--yes` → error); no
  prompt when there is nothing to execute. Executes phases in order, module by module in
  resolved order within each phase, writing exactly the content shown in the plan. Right
  before writing a file it re-reads both sides and compares their hashes with the ones the
  plan was built from; if either changed (e.g. edited while the prompt was open) it stops
  with `<path> changed since the plan was made (<side> side); run `domus apply` again`.
  Exception: a live file that was missing at plan time ("new") and exists now is replaced
  (info log `replacing <path> created during apply`), since it is most likely a default
  installed by a package in the packages phase; the repo side is still checked. Stops
  on the first error; the state is saved anyway with every file written so far plus the
  bases of files found in sync.
- `domus status [--diff]` — one line per tracked file that is not in sync
  (repo-changed / live-changed / conflict), one per leftover file (`leftover      /etc/x:
  no enabled module tracks it`), plus expansion warnings. Expansion warnings
  (symlinks, special files, kind mismatches) are printed once, by the command's own
  output (`plan`/`apply` under `files`, `status`, `fetch`), never also as log lines. Prints nothing when
  everything is in sync and there are no leftovers. Exit 0 then, 2 otherwise.
- `domus fetch [<path>…] [--force]` — copy live-changed files back into the repo and
  record their bases. Paths may be `~/…`, absolute, or relative to the current directory;
  absolute paths are interpreted inside `--root` like `track` entries (so a shell-expanded
  `~/x` works). A path naming a tracked directory selects every tracked file under it; a
  path matching no tracked file is an error. If any selected file is in conflict, nothing
  is fetched (exit 1) unless `--force`, which copies live over repo. Repo-changed files are
  left alone (with a note when named explicitly). Like `apply`, each file is re-checked
  right before it is written (the live content copied must be the one classified, the repo
  copy must still have its classified hash); otherwise fetch stops there (exit 1) and saves
  the state of what was fetched so far.
- `domus forget <path>… [--delete]` — drop leftover files from the state (see
  "Leftovers"); the live files are left as they are. At least one path; path forms as for
  `fetch`, a directory selecting every leftover under it, whether its live file exists or
  not. A path selecting no leftover (tracked, never synced, or already forgotten) →
  ``<path> is not a leftover file: `domus status` lists them``, before anything is
  dropped. Prints `forgot <path>` per record, saves the state, exit 0.
  - `--delete` also deletes each selected live file (`rm` under sudo for system files),
    but only one domus last synced: a regular file whose hash (content and mode) equals
    its base. Anything else (edited, chmod-ed, replaced by a directory or symlink) →
    ``<path> changed since domus last synced it: delete it by hand, or `domus forget` it
    without --delete``, checked for every selected file before anything is dropped or
    deleted. A live file already gone is just forgotten. Prints `deleted <path>` or
    `forgot <path>` per record. Emptied parent directories stay: domus does not know
    which ones it created. A failed delete stops there (exit 1), keeping the records
    dropped before it.
- `domus adopt [<path>…] [--dry-run]` — migrate from GNU stow (or any symlink farm):
  replace live symlinks under tracked paths with real copies of what they point to. Path
  selection as for `fetch` (a path inside a tracked directory narrows the scan to it);
  no paths = every `track` entry and unit file; a path matching none of them is an error.
  - Looked at: each component from the `track` entry down to the selected path (a
    symlinked tracked file or directory, e.g. stow's folded `~/.config/noctalia`), and
    every symlink below it when it is a real directory. `generated` paths are skipped.
  - Not touched: a symlinked directory *above* the `track` entry (e.g. `~/.config`
    itself): replacing it would copy files domus does not track, so it is reported
    (`skipped … replace it by hand`) and nothing below it is adopted.
  - Link targets are resolved inside `--root` (absolute targets and `..` never leave
    it; with root `/` this is ordinary resolution). They are only read, never modified.
  - A link to a file becomes a regular file with the target's content and mode, written
    to a temp file next to the link and renamed over it. A link to a directory becomes a
    real directory: a recursive copy (modes kept) is built in a temp directory next to
    the link, then the link is removed and the temp directory renamed in its place (on
    failure before the swap the temp directory is removed; a failed final rename puts
    the link back). Symlinks inside the copied tree are followed (files and
    directories); dangling links, loops and special files are reported and left out.
  - Each new real file is then synced like a first fetch: repo copy missing → copied to
    the repo; equal → base recorded; different → left as a conflict (resolve with
    `fetch --force` or `apply --force`). Bases are saved at the end (also after an error,
    for what was done).
  - On the live system, links outside `~` are replaced through sudo (`install -d`,
    `install -D -m`, `rm`, `mv -T`; the BSD equivalents on macOS, see "Tracked files");
    with a non-`/` root sudo is never used.
  - Output: one line per symlink adopted, per repo copy written, per conflict (or other
    out-of-sync state) left, per thing skipped; `Nothing to adopt.` otherwise.
    `--dry-run` (`-n`) prints the same with `would …` and writes nothing. Exit 0, or 1
    on error (skips and conflicts are not errors).

- `domus why <name>` — read-only, from the config alone (no system queries, no state).
  It shows every platform: an entry from a `[platform.<name>]` block is tagged with it
  (`kitty (apt) [debian]`). Prints every section `<name>` matches, separated by a blank
  line:
  - a module: `module <name>: <description>`, then (empty lines omitted) `folder` (relative to the
    config), `status` (enabled / disabled / `not on arch` when its `platforms` leave out
    the current platform), `platforms` (when set), `requires`, `after` (disabled targets
    marked), `required by` and `runs before` (enabled modules that `require` it or list
    it in `after`, tagged when only a block does), `packages` (source shown unless
    pacman), `tracks`, `generated`, `units`, `unit files` (every scope's), `steps` (first
    line of an inline command, or `script <path>`); top-level entries first, then each
    block's, tagged;
  - a package (per source): `package <name> (<source>)` and each module declaring it
    with its `description`, disabled ones marked `(disabled)`, tagged with the platforms
    of the blocks declaring it when the top level does not (`[debian, fedora]`);
  - a unit: `unit <name>` with each module shipping a matching file in `units/` (the unit
    itself, a drop-in for it, or the template of an instance: `why backup@wow.timer`
    shows `units/user/backup@.timer`), as `unit file of <module>: <repo copy> -> <live
    path>`, and each module listing it in `[units]` (`enabled by <module> (<scope>)`,
    tagged when from a block);
  - when `<name>` looks like a path (starts with `~` or `.`, or contains `/`; resolved as
    for `fetch`): `path <path>` and each module with a `track` (or `generated`) entry
    (tagged when from a block) or a unit file equal to it, above it or below it.

  A module and a package may share a name (`kitty`): both sections are shown. Nothing
  matched → error, exit 1; otherwise exit 0. Colors as for the other commands.
