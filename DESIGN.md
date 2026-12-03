# domus — design (milestone 1)

A system/dotfiles manager for a single Arch Linux machine. The system is described as
**modules** (one folder per intent). Files are **copied, not symlinked**, and synced both
ways. Every module says **why** it exists.

## Concepts

| Concept  | What it is |
|----------|------------|
| Module   | One intent: `modules/<name>/module.toml` + payload (scripts, tracked file copies). |
| Group    | A module with only `requires` (e.g. `desktop`). The machine profile (`domus.toml`) is a group too. |
| Resource | Declarative item domus can plan/apply/diff: package, tracked file, unit. |
| Step     | Shell hook run at a phase, for what resources can't express. |
| State    | domus's memory: per-file hash at the last sync. |

Phases, in order: `packages → files → system → units → session`.

## Config layout

```
<config>/                         # --config / $DOMUS_CONFIG, default ~/dotfiles
├── domus.toml                    # the profile
└── modules/
    └── noctalia/
        ├── module.toml
        ├── session.sh            # optional step script
        └── files/
            ├── home/.config/noctalia/…     # tracked copies of ~/…
            └── root/etc/sysctl.d/…         # tracked copies of /…
```

Module identity is the folder name. Nested folders under `modules/` are allowed for
organisation (`modules/desktop/noctalia/`); the name is still the leaf folder name and
must be unique (duplicate → error). A module folder cannot contain another module folder.
Discovery skips hidden directories (name starting with `.`) and never descends into a
module's `files/` folder, so tracked copies may themselves be named `module.toml`.

### domus.toml

```toml
requires = ["base", "desktop", "dev"]
```

### module.toml

```toml
why = "Shell: bar, notifications, launcher, theming"   # required, non-empty
requires = ["hyprland"]          # pulls these modules in (transitively)
after = ["sddm"]                 # ordering only, if that module is enabled

packages = [
  "noctalia",                                   # from = "pacman" (default)
  { name = "visual-studio-code-bin", from = "aur" },
  { name = "app.zen_browser.zen", from = "flatpak" },
]

[files]
track = ["~/.config/noctalia", "/etc/sysctl.d/99-sysrq.conf"]   # files or directories
generated = ["~/.config/hypr/noctalia.lua"]                      # never tracked/reported

[units]
system = ["earlyoom.service"]
user = ["syncthing.service"]

[steps]
system = "sysctl --system"          # inline command…
session = { script = "session.sh" } # …or a script relative to the module dir
```

Unknown keys are errors (`deny_unknown_fields`). Paths in `track`/`generated` must start
with `~/` or `/`.

## Resolution

- Enabled set = profile `requires`, closed transitively over each module's `requires`.
  Unknown module name → error naming who required it.
- An `after` naming a module that doesn't exist at all → config error (catches typos).
- Order = topological sort over edges from `requires` and `after` (an `after` pointing to a
  module that isn't enabled is ignored). Ties broken by name (deterministic). Cycle → error
  listing the cycle.

## Resources

### Packages
Desired set = union over enabled modules, per source. Same name declared with different
sources → error naming both modules. Milestone 1 **only installs** missing packages
(no removal). Backends:

| Source  | Installed list                           | Install |
|---------|------------------------------------------|---------|
| pacman  | `pacman -Qq`                             | `sudo pacman -S --needed <names>` |
| aur     | `pacman -Qq` (foreign pkgs are in the db) | `paru -S --needed <names>` |
| flatpak | `flatpak list --app --columns=application` | `flatpak install --user -y flathub <ids>` |

Interactive prompts are left to the tools (no `--noconfirm`).

### Tracked files
- Path mapping: `~/x` ↔ `files/home/x`, `/x` ↔ `files/root/x`. Live path = `<root>` +
  path, with `~` = the user's home inside root.
- A tracked directory expands to every regular file under it (repo side ∪ live side),
  minus `generated` paths and their descendants. Symlinks inside tracked dirs are reported
  and skipped. State is per file.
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

  Deletions are never propagated automatically in milestone 1.
- Writes: atomic (write temp file in the target dir, fsync, rename), create parent dirs,
  preserve mode from the source. For paths outside `~` when root is `/`, writes go through
  `sudo install -D -m <mode>`; reads of unreadable files through `sudo cat`. When root is
  not `/` (tests, chroot) sudo is never used.

### Units
Enabled check: `systemctl [--user] is-enabled <unit>`. Enable: `sudo systemctl enable --now`
/ `systemctl --user enable --now`. With a non-`/` root: `systemctl --root=<root> enable`
(no `--now`, user units via `--global` is out of scope → skipped with a warning).

### Steps
Run with `bash -euo pipefail -c <inline>` or `bash -euo pipefail <script>`, cwd = module
dir, env `DOMUS_ROOT`, `DOMUS_MODULE`, `DOMUS_MODULE_DIR`, `DOMUS_CONFIG`. Steps run on
every apply and must be idempotent. `session` steps run only when `WAYLAND_DISPLAY` is
set; otherwise reported as skipped.

## State

`<root><home>/.local/state/domus/state.json`:

```json
{ "version": 1, "files": { "~/.config/kitty/kitty.conf": { "hash": "sha256:…" } } }
```

Written atomically. A missing state file = empty state. Unknown `version` → error.

## Commands (milestone 1)

Global flags: `--config <dir>`, `--root <dir>` (default `/`), `-v/--verbose`.

- `domus plan` — what `apply` would do: packages to install per source, files to write
  (with unified diff), units to enable, steps that would run, conflicts. Exit code 0 when
  nothing to do, 2 when there are changes, 1 on error.
- `domus apply [--yes]` — shows the plan, asks for confirmation (unless `--yes`), executes
  phases in order, module by module in resolved order within each phase. Stops on first
  error. Updates state for files it wrote or found in sync.
- `domus status` — per tracked file: in-sync / repo-changed / live-changed / conflict.
  Quiet when everything is in sync.
- `domus fetch [<path>…] [--force]` — copy live-changed files back into the repo; with
  paths, only those.

## Out of scope for milestone 1
Disable/undo, generated meta-packages, line edits, `adopt`, `why`, secrets, handlers,
packaging/releases.

## Code map

| Path | Responsibility |
|---|---|
| `src/model.rs` | Shared types (the contract between modules). |
| `src/config/` | Parse/validate `domus.toml` and `module.toml`, discover modules. |
| `src/graph.rs` | Enabled set + order. |
| `src/files/` | Path mapping, expansion, hashing, state store, 3-way classification, file ops. |
| `src/backend/` | Package backends, unit backend, step runner — real impls + fakes. |
| `src/plan.rs`, `src/apply.rs` | Build the plan; execute it. |
| `src/cli.rs`, `src/main.rs` | clap CLI, wiring, exit codes. |
