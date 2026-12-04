# Test fixtures

Real file trees used by the CLI tests, so a test config can be read (and run by hand) as
files instead of Rust strings. Each fixture is a whole test world laid out like the temp
dir the tests run in:

- `cfg/` — the domus config: `domus.toml` and `modules/`. Tests run domus from inside it
  (`fs.cwd` in trycmd cases, `current_dir` in `tests/cli.rs`), which is how it is found.
- `root/` — the target passed as `--root`; `root/home/me` is `$HOME` (`HOME=/home/me`).

`.keep` files only exist so git keeps empty directories; both harnesses skip them.

Users:

- `tests/cli.rs`: `Env::standard()` copies `standard/` into a fresh temp dir (and forces
  file modes to 0644 so snapshots don't depend on the checkout's umask). Per-test edits
  (live changes, conflicts, mode changes, ad-hoc configs) stay in Rust next to the
  assertions.
- `tests/cmd/*.toml` (trycmd): a case can use a fixture as its sandbox template with
  `fs.base = "../fixtures/<name>"`. trycmd copies modes as checked out.

Every target root has `root/etc/os-release` with `ID=arch`: domus detects the platform
from it before anything else, and stops when it is missing or unsupported. `Env::new()` in
`tests/cli.rs` and `tests/adopt.rs` writes it too, and so must each `tests/cmd/<case>.in/`
with a root (the `platform-*` cases change or omit it on purpose, and
`plan_on_debian_uses_the_debian_block` in `tests/cli.rs` switches it to Ubuntu).

Fixtures:

- `standard/` — module `kitty` tracks `~/.config/kitty`, module `base` tracks
  `/etc/hostname`; repo copies of both, nothing on the target yet.
- `why/` — config only (for `domus why`): modules `base`, `sddm`, `alacritty`
  (`disabled = true`), `desktop/kitty` and `desktop/hyprland`, with shared
  packages (`git`, `kitty`), `requires`, `after`, units and steps. Never planned or
  applied: it declares packages.
- `platforms/` — module `kitty` (`platforms = ["arch", "debian", "macos"]`, a `cask`
  package, `[platform.arch]` and `[platform.debian]` blocks) and module `iterm`
  (`platforms = ["macos"]`). Plannable on arch: no arch packages or units.

Only `cfg/` is ever passed to domus, so this README is never seen by module discovery.
