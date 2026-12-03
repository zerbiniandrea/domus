# Test fixtures

Real file trees used by the CLI tests, so a test config can be read (and run by hand) as
files instead of Rust strings. Each fixture is a whole test world laid out like the temp
dir the tests run in:

- `cfg/` — the domus config (`DOMUS_CONFIG`): `domus.toml` and `modules/`.
- `root/` — the target passed as `--root`; `root/home/me` is `$HOME` (`HOME=/home/me`).

`.keep` files only exist so git keeps empty directories; both harnesses skip them.

Users:

- `tests/cli.rs`: `Env::standard()` copies `standard/` into a fresh temp dir (and forces
  file modes to 0644 so snapshots don't depend on the checkout's umask). Per-test edits
  (live changes, conflicts, mode changes, ad-hoc configs) stay in Rust next to the
  assertions.
- `tests/cmd/*.toml` (trycmd): a case can use a fixture as its sandbox template with
  `fs.base = "../fixtures/<name>"`. trycmd copies modes as checked out.

Fixtures:

- `standard/` — module `kitty` tracks `~/.config/kitty`, module `base` tracks
  `/etc/hostname`; repo copies of both, nothing on the target yet.
- `why/` — config only (for `domus why`): modules `base`, `sddm`, `alacritty`
  (disabled in `domus.toml`), `desktop/kitty` and `desktop/hyprland`, with shared
  packages (`git`, `kitty`), `requires`, `after`, units and steps. Never planned or
  applied: it declares packages.

Only `cfg/` is ever passed to domus, so this README is never seen by module discovery.
