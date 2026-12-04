# Setting up

## Use an existing config on a new machine

1. Clone the config: `git clone <your repo> ~/domus`.
2. Run `domus init ~/domus`. This registers the folder as the config of this machine.
3. Run `domus plan` to see the changes, then `domus apply`.

The setup is complete when `domus plan` exits with 0.

## Start a new config

1. Run `domus init ~/domus`, or `domus init` in an empty folder.
2. Answer the questions. domus creates `domus.toml`, the `modules/` folder and, if you agree, an `AGENTS.md` for coding agents.
3. Add a module: see [Modules](modules.md).

For Claude Code, add a `CLAUDE.md` that contains `@AGENTS.md`. [`domus init`](commands.md#domus-init) explains the questions and the `AGENTS.md` block.

## How domus finds the config

There is no default folder, and no flag or variable names one. Each command uses the first match:

1. The nearest folder with a `domus.toml`, from the current directory up, as git finds a repository.
2. The folder that `domus init` registered in `~/.config/domus/config.toml`.

If no rule matches, the command stops and asks you to run `domus init`.

The state belongs to the machine, not to the config. If rule 1 finds a config other than the registered one, the commands that write (`apply`, `fetch`, `adopt` and `forget`) print a note that names both folders.

If you install from a live ISO with `--root /mnt`, run `domus init` later on the installed system. The registration stores the path as you give it.
