# Coding standards

These rules are for code that you write or change, and the code review checks them. Tools enforce the mechanical rules: `rustfmt.toml`, `clippy.toml`, and `[lints]` in `Cargo.toml`. This file holds the judgment calls.

## Changes

- Before you add a feature, read the code where it lands. If the feature needs edits in several modules, a copy of existing logic, or a flag through several layers, refactor first so that the feature becomes a small change.
- A refactor keeps the behaviour: the tests pass without changes. Put it in its own commit, before the feature.
- A change leaves no new debt: no workaround, no second way to do a job, no code without a caller. If the fix is too big for the change, tell the user.

## Structure

- Put code in the module that owns its job. The code map in `AGENTS.md` names the owners.
- Keep planning pure. Code that touches the system goes through `CommandRunner` (shell commands) or the privileged-file layer (`src/files/privileged.rs`), so that tests can fake it.
- Give one job one implementation. Before you add a helper, search for code that does the job already.
- When a change moves a job, delete the old path in the same change. Leave no alias, no forwarding wrapper, and no second way to do the job.
- Add an abstraction (a trait, a generic, a wrapper type) when it has two users. A test fake counts as a user.
- When a change removes the last caller of an item, delete the item.
- Use the words of `docs/src` for names, for example module, step, unit, phase, tracked file. One concept has one name in the code, the docs, and the output.

## Control flow

- Write a function that reads from top to bottom: the guards and early returns first, then the main path at one level of indentation.
- If a block needs a comment to say what it does, move it into a function whose name says it.
- Return or split the function instead of a flag variable that picks a branch further down.
- Use owned types instead of lifetimes when the copy is cheap.

## Errors

- Use `anyhow::Result` at command boundaries. Inside a module, use a `thiserror` enum when callers match on the error.
- Use no `unwrap()` or `expect()` outside tests. Add a `.context(...)` that says what domus was doing.
- Fix the code to satisfy a lint. If an `#[allow]` or `#[expect]` is necessary, give it a `reason`.

## User-facing text

Error text and command output are part of the interface. A change to the `plan`, `status` or `why` text changes snapshots and trycmd cases, so make it on purpose.

An error message says what is wrong and what to do. It names the module and the file, and the full key of a config value, for example ``…/modules/kitty/module.toml: `platform.debian.files.track[0]`: …``. If an old config format causes the error, the message tells the new form.

## Comments

- A comment gives the reason, the constraint, or the trap. The code shows what it does.
- Write a comment on one line. Use more lines only when the reason needs them.
- A doc comment (`///`) gives the contract: what the caller gets, the invariants, and when it fails. It adds to the name and the type.
- Describe the code as it is. The history of a change goes in its commit message.
- Delete code instead of commenting it out. A `TODO` names what blocks it.
