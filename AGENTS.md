# AGENTS.md

domus is a CLI that describes one machine as a folder of modules and makes the machine match it: packages, tracked config files, systemd or launchd units, and shell steps.

## Where behaviour is written

- `docs/src/` is the spec and the user guide. mdBook publishes it to GitHub Pages, and `domus guide` prints it. Before you change behaviour, read the page of that area.
- The exact text of errors and output is in the code, and the snapshots and trycmd cases test it.
- `README.md` is the landing page.

A behaviour change updates the code, its tests and the page in `docs/src/` in the same change. If the change affects the README example or command list, update the README too.

To add a page, add it to `docs/src/SUMMARY.md` and to `GUIDE` in `src/cli/init.rs`, in the same order. A unit test fails if the two differ.

## Code map

| Path | Responsibility |
|---|---|
| `src/model.rs` | Shared types: the contract between modules. |
| `src/config/` | Parse and validate `domus.toml` and `module.toml` for every platform, discover modules, build the effective modules for the current platform. Serde shapes in `raw.rs`, rules in `validate.rs`, tests in `tests.rs`. |
| `src/platform.rs` | Detect the platform. |
| `src/graph.rs` | The enabled set and the order. |
| `src/files/` | Path mapping, expansion, hashing, the state store, the 3-way classification (`sync.rs`), file operations, sudo access (`privileged.rs`) and symlink adoption (`adopt.rs`). |
| `src/backend/` | Package, unit and step backends over the `CommandRunner` trait (`runner.rs`), real and fake. |
| `src/backend/units/` | Everything specific to a service manager, picked for each scope: `UnitNaming` and `UnitBackend`, with systemd in `systemd.rs` and launchd in `launchd.rs`. |
| `src/plan.rs` | Build the plan as pure data. |
| `src/apply.rs` | Run a plan, then record and save the state. |
| `src/cli/` | The clap CLI, config lookup and exit codes (`mod.rs`), rendering (`render.rs`), and the `fetch`, `adopt`, `why` and `init` commands. |

Planning is pure. Everything that touches the system goes through `CommandRunner` (shell commands) or the privileged-file layer, so that tests can fake it.

## Rust conventions

The lints are in `Cargo.toml` under `[lints]`: clippy pedantic plus `unwrap_used`, `use_self`, `allow_attributes_without_reason` and others, and `unsafe_code` is forbidden. Fix the code to satisfy a lint. If an `#[allow]` or `#[expect]` is necessary, give it a `reason`.

- Use `anyhow::Result` at command boundaries, and `thiserror` enums inside modules when callers match on them.
- Use no `unwrap()` or `expect()` outside tests. Add a `.context(...)` that says what domus was doing.
- Keep the code flat: early returns, small functions, owned types over lifetimes, no abstraction with one user, no dead code.
- Write comments that say why, not what.
- Ask the user before you add a dependency.

## User-facing text

Error text and command output are part of the interface. A change to the `plan`, `status` or `why` text changes snapshots and trycmd cases, so make it on purpose.

An error message says what is wrong and what to do. It names the module and the file, and the full key of a config value, for example ``…/modules/kitty/module.toml: `platform.debian.files.track[0]`: …``. If an old config format causes the error, the message tells the new form.

## Tests

Tests never touch the real system: no real `pacman`, `systemctl`, `sudo` or `$HOME`. Every behaviour change or bug fix gets a test. For a bug fix, the test fails without the fix.

| Kind | Where | Use |
|---|---|---|
| Unit tests | `#[cfg(test)] mod tests` at the bottom of the file, `src/config/tests.rs` for config | Logic. `FakeRunner` (`src/backend/runner.rs`) fakes commands, `FakePrivileged` (`src/files/testutil.rs`) fakes sudo file access, and a temp folder is the `--root`. |
| CLI tests | `tests/cli.rs` (assert_cmd and insta) | Flows that start from the fixture trees in `tests/fixtures/`. Per-test edits stay in Rust next to the assertions. See `tests/fixtures/README.md`. |
| trycmd cases | `tests/cmd/<case>.toml` with `.stdout`, `.stderr` and `.in`, registered in `tests/cmd.rs` | One binary run for each case, mostly config errors: "this input prints that". |

Review every changed insta snapshot. Do not commit `*.pending-snap` or `*.snap.new`. Without `cargo-insta`, `INSTA_UPDATE=always cargo test` rewrites the snapshots: read the diff before you keep it.

## Before a task is done

The `justfile` runs what CI runs. After each change, and always before a commit, run:

```sh
just fix     # cargo fmt, then clippy's automatic fixes
just check   # fmt --check, clippy -D warnings, tests: must pass
```

Read what `just fix` changed before you commit it. The task is done when `just check` passes. Also run `just deny` when dependencies changed (needs cargo-deny), and `just docs` when you changed `docs/` (needs mdBook). `just test <filter>` runs some of the tests. CI runs the tests with cargo nextest; they are the same tests. To try the binary on this machine, run `cargo install --path . --locked`.

## Commits

Use Conventional Commits without emoji: `type(scope): description`, for example `fix(files): keep the mode on adopt`. The scope is usually the module that the change touches, for example `config`, `files`, `plan` or `cli`. Add no co-author lines.

## Releases

Release only when the user asks. Use `cargo release <patch|minor|major|X.Y.Z> --execute` from a clean, pushed `main` with green CI (config in `release.toml`). It bumps the version in `Cargo.toml` and `Cargo.lock`, commits `chore: release vX.Y.Z`, tags `vX.Y.Z` and pushes. The tag starts `.github/workflows/release.yml` (dist), which builds the binaries and the installer and publishes the GitHub Release. Don't tag by hand: dist fails when the tag doesn't match the version in `Cargo.toml`.
