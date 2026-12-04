# AGENTS.md

## What domus is

A CLI that describes one machine (Arch, Debian, Fedora, openSUSE or macOS) as a folder of
modules and makes the machine match it: packages (pacman, AUR, apt, dnf, zypper,
flatpak, Homebrew), tracked config files (copied, never symlinked, synced both ways with a
3-way comparison), systemd or launchd units and shell steps.

- [DESIGN.md](DESIGN.md) is the spec: resolution, the sync table, exact command
  behaviour, error messages. Read the relevant section before changing behaviour.
- [docs/reference.md](docs/reference.md) is the user guide; [README.md](README.md) the
  landing page.

A behaviour change updates the code, its tests, DESIGN.md and (if user-visible)
docs/reference.md in the same change. If the README example or command list is
affected, update it too.

## Code map

| Path | Responsibility |
|---|---|
| `src/model.rs` | Shared types (the contract between modules). |
| `src/config/` | Parse/validate `domus.toml` and `module.toml` for every platform, discover modules, build the effective modules for the current one (`raw.rs` serde shapes, `validate.rs` rules, tests in `tests.rs`). |
| `src/platform.rs` | Detect the platform (`<root>/etc/os-release`, or macOS). |
| `src/graph.rs` | Enabled set and order. |
| `src/files/` | Path mapping, expansion, hashing, state store, 3-way classification (`sync.rs`), file ops, sudo access (`privileged.rs`), symlink adoption (`adopt.rs`). |
| `src/backend/` | Package, unit and step backends over the `CommandRunner` trait (`runner.rs`), real impls and fakes. |
| `src/backend/units/` | Everything service-manager specific, picked per scope: `UnitNaming` (unit dirs, which unit a file belongs to, templates, restarted types) and `UnitBackend` (enable, reload, restart); systemd in `systemd.rs`, launchd in `launchd.rs`. |
| `src/plan.rs` | Build the plan: pure data (`Plan`, per-phase items, `Summary`). |
| `src/apply.rs` | Execute a plan, record and save the state. |
| `src/cli/` | clap CLI, wiring, config lookup and exit codes (`mod.rs`), rendering (`render.rs`), `fetch`, `adopt`, `why`, `init` (registration, AGENTS.md block, `guide` text). |
| `src/main.rs` | Entry point, calls `cli::main`. |

Planning is pure: everything that touches the system goes through `CommandRunner` (shell
commands) or the privileged-file layer, so it can be faked.

## Rust conventions

Lints are in `Cargo.toml` (`[lints]`): clippy pedantic plus `unwrap_used`, `use_self`,
`allow_attributes_without_reason` and others, `unsafe_code` forbidden. Don't silence a
lint to get green; if an `#[allow]`/`#[expect]` is truly needed, give it a `reason`.

- Errors: `anyhow::Result` at command boundaries, `thiserror` enums inside modules when
  callers match on them. No `unwrap()`/`expect()` outside tests. Add `.context(...)` that
  says what was being done. Error text is user-facing: follow the style in DESIGN.md
  (say what is wrong and what to do, name the module and file).
- Keep it simple and flat: early returns, small functions, owned types over lifetimes,
  no abstraction that has one user, no dead code.
- Comments say why, not what.
- No new dependency without asking first.
- Output is part of the interface: changes to `plan`/`status`/`why` text show up in
  snapshots and trycmd cases, so make them deliberately.

## Tests

Tests never touch the real system: no real `pacman`, `systemctl`, `sudo` or `$HOME`.

- **Unit tests** live in `#[cfg(test)] mod tests` at the bottom of the file
  (`src/config/tests.rs` for config). Command execution is faked with `FakeRunner`
  (`src/backend/runner.rs`: scripted outputs, records calls, `has_program`); sudo file
  access with `FakePrivileged` (`src/files/testutil.rs`). Everything runs against a temp
  dir as `--root`.
- **CLI tests** in `tests/cli.rs` (assert_cmd + insta) start from fixture trees in
  `tests/fixtures/` (`Env::standard()`); per-test edits stay in Rust next to the
  assertions. See `tests/fixtures/README.md`.
- **trycmd cases** in `tests/cmd/<case>.toml` (+ `.stdout`/`.stderr`/`.in`), registered in
  `tests/cmd.rs`: one binary run per case, mostly config errors. Prefer these for "this
  input prints that".
- **Snapshots** (insta): review every changed snapshot; never commit `*.pending-snap` or
  `*.snap.new` (gitignored). Without `cargo-insta`, `INSTA_UPDATE=always cargo test`
  rewrites them; check the diff before keeping it.

Every behaviour change or bug fix gets a test; a bug fix gets one that fails without it.

## Before calling a task done

Run what CI runs:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features      # CI uses cargo nextest; same tests
cargo deny check                        # when dependencies changed (needs cargo-deny)
```

All must pass. To try the binary on this machine: `cargo install --path . --locked`.

## Commits

Conventional Commits without emoji: `type(scope): description`, e.g.
`fix(files): keep the mode on adopt`. Scope is usually the module touched (`config`,
`files`, `plan`, `cli`, …). No co-author lines.
