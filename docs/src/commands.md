# Commands

```sh
domus init            # set up or register the config of this machine
domus guide           # print this guide
domus plan            # show what apply would do
domus plan --diff     # the same, with file diffs
domus apply           # show the plan, ask, then apply it
domus pull            # git pull the config, then apply it
domus push            # git push the config
domus status          # files out of sync, and leftover files
domus fetch           # copy files edited live into the repository
domus merge           # resolve conflicts in a merge tool
domus forget /etc/x   # stop listing a leftover file, and keep it
domus adopt -n        # list the stow symlinks that adopt would replace
domus why kitty       # the modules that declare a module, package, path or unit
domus self update     # update domus to the latest release
```

The usual loop: edit a file in place, `domus status` shows it as live-changed, `domus fetch` copies it into the repository, and you commit. Or edit the repository copy and run `domus apply`.

## Global flags

| Flag | Effect |
|---|---|
| `--root <dir>` | Applies to another root, for example `/mnt` from an install ISO. The default is `/`. The home folder is `$HOME` inside that root. macOS supports only `/`. |
| `--machine <name>` | The name of this machine, for modules with [`machines`](modules.md#several-machines). The default is the short hostname. |
| `-v` | Shows diffs, each step in the plan, and info logs. `-vv` shows debug logs and `-vvv` trace logs. |

Logs go to stderr. `DOMUS_LOG` overrides the log level with a tracing filter. Output has colors only when it goes to a terminal and `NO_COLOR` is not set: stdout for the output, stderr for `error:` and `note:`.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success, or nothing to do. |
| 2 | `plan` and `status` only: there are changes or files out of sync. |
| 1 | An error, a refused conflict or a declined question. |

## domus init

`domus init [<dir> | <git-url>] [--yes] [--agents | --no-agents] [--no-git]` makes a folder the config of this machine.

- Without `<dir>`, and when the current directory has no `domus.toml`, `init` says that it will use the current directory, and warns when that is your home folder. Press Enter to use it, type another folder, or paste a git URL. A relative path starts from the current directory, and `~` is your home. The folder is created if it does not exist.
- A git URL is a `<scheme>://` URL or the `[user@]host:path` form, as git reads it: a `:` with no `/` before it. For a URL, `init` asks where to clone, by default `<current directory>/<repository name>`, and runs `git clone` on the terminal, so git can ask for a passphrase or password. If the clone fails, or has no `domus.toml` at its root, `init` stops and registers nothing. Otherwise it goes on as for an existing config.
- If the folder has a `domus.toml`, `init` creates nothing. This is the case for a cloned config. `--agents` adds an `AGENTS.md` to it if it has none.
- Otherwise, `init` creates `domus.toml`, with [`min_version`](concepts.md#domustoml) set to its own version, and `modules/`. With `<dir>` it first asks to create them; without it, the folder you chose is the answer. It also asks to add an `AGENTS.md`. `--agents` adds it without asking, and `--no-agents` skips it.
- For a new config, `init` also asks to run `git init` in the folder. It does not ask when the folder or a folder above it is already a git repository, or when `git` is not installed. On macOS, `git` also needs the Command Line Tools (`xcode-select -p`). `--no-git` skips that question. If you say yes, `init` also asks for a remote to push to, and adds it as `origin` after `git init`. An empty answer skips it. `init` makes no commit. If `git init` or adding the remote fails, `init` prints a warning and goes on.
- If another folder is registered, `init` also asks whether to switch to this one. `init` asks every question before it writes anything, so if you decline one, nothing is created.
- Then `init` creates what you chose, lists it, and registers the folder.
- At the end, `init` prints what to do next: for a new config, to follow [Start a new config](setup.md#start-a-new-config); for an existing one, to run `domus plan`.
- `--yes` answers yes to all questions, uses the current directory, clones into the default folder and adds no remote. Without a terminal, the current directory is used, a question with the default yes counts as yes, and the switch question is an error.

The `AGENTS.md` contains a block between `<!-- domus:begin ... -->` and `<!-- domus:end -->`. It tells coding agents which commands only read, what to ask the user before they run a command, and to read `domus guide`. If you run `init` again, it replaces only the block. A file without both markers stays as it is.

### How domus finds the config

There is no default folder, and no flag or variable names one. Each command uses the first match:

1. The nearest folder with a `domus.toml`, from the current directory up, as git finds a repository.
2. The folder that `domus init` registered in `~/.config/domus/config.toml`.

If no rule matches, the command stops and asks you to run `domus init`.

The state belongs to the machine, not to the config. If rule 1 finds a config other than the registered one, the commands that write (`apply`, `pull`, `fetch`, `merge`, `adopt` and `forget`) print a note that names both folders.

If you install from a live ISO with `--root /mnt`, run `domus init` later on the installed system. The registration stores the path as you give it.

## domus guide

`domus guide` prints this guide for the installed version. It needs no config.

## domus plan

`domus plan [--diff] [--force]` shows what `apply` would do, phase by phase:

- packages to install, for each source
- files to write, live-changed files, conflicts and leftover files
- reloads, restarts and units to enable

Files in sync and enabled units are not listed. `--diff` or `-v` adds unified diffs. A line before the summary names the disabled modules, and lines after it name the modules for other platforms and for other machines.

Steps run on every `apply` (an `on_change` step only when a file of its module changes: see [Steps](steps.md)), so `plan` does not list them one by one. A `steps:` line before the summary names the modules whose steps run, and a `skipped steps:` line names the others, with the reason. `-v` lists each step under its phase instead. When steps are the only work, the summary says `Nothing to change.`

`plan` exits with 2 if there are packages to install, files to write, units to enable, conflicts or an AUR helper to build. Steps, live-changed files and leftover files do not count, because `apply` does not change them or runs them every time.

## domus apply

`domus apply [--yes] [--force] [--diff]` shows the plan, asks `Proceed? [y/N]` and runs the phases. It does not ask when there is nothing to do. Without a terminal, `--yes` is necessary.

- If there are conflicts, `apply` refuses. `--force` writes the repository side over them.
- `apply` writes exactly the content that the plan shows. See [Sync](files.md#sync) for the check before each write.
- `apply` stops at the first error. It saves the state of the files that it wrote.

## domus pull

`domus pull [--yes] [--force] [--diff]` runs `git pull --ff-only` in the config, then does what `apply` does with the same flags.

- git runs on the terminal, so it can show progress and ask for a passphrase or password. It runs before domus loads the config, so a pull can bring the fix for a config that does not load.
- `--ff-only` refuses a pull that needs a merge, for example when you committed on this machine too. Then `pull` stops before it applies anything: merge or rebase with git in the config folder, then run `domus pull` again.
- The config must be in a git repository, as the config folder or a folder above it.

## domus push

`domus push [<git push arguments>...]` runs `git push` in the config, from any folder. Arguments go to git unchanged, for example `domus push -u origin main` or `domus push --force-with-lease`. `push` does not commit: commit with git first, or set [`commit = true`](concepts.md#domustoml) so that `fetch`, `merge` and `adopt` commit what they write.

## domus status

`domus status [--diff]` prints one line for each tracked file that is not in sync and for each leftover file, plus warnings about symlinks and special files. It prints nothing and exits with 0 when everything is in sync. Otherwise, it exits with 2.

## domus fetch

`domus fetch [<path>...] [--force]` copies live-changed files into the repository and records their bases.

- A path can be `~/...`, absolute, or relative to the current directory. An absolute path is inside `--root`.
- A tracked directory selects every tracked file under it. A path that selects no tracked file is an error.
- If a selected file is in conflict, `fetch` copies nothing. `--force` copies the live side over the repository.
- `fetch` does not touch repo-changed files.
- With [`commit = true`](concepts.md#domustoml) in `domus.toml`, `fetch`, `merge` and `adopt` commit the repository copies that they wrote.

## domus merge

`domus merge [<path>...]` resolves files that differ on both sides: you edit the repository copy in a merge tool, next to a copy of the live file.

- Without paths, `merge` takes every conflict. A path selects files as for `fetch`, and then `merge` also takes live-changed and repo-changed files. It skips a file that is missing on one side and says which command handles it.
- The tool opens on a read-only copy of the live file, `{live}`, and the repository copy, `{repo}`. Edit the repository copy: domus ignores changes to the live copy, and it never writes the live file.
- When the tool exits and the repository copy changed, `merge` records the live file as the base. The file is then repo-changed, and the next `domus apply` writes it. If the repository copy now equals the live file, the file is in sync.
- If the repository copy did not change, `merge` records nothing and the file keeps its status.
- If the tool fails, or the live file changed while the tool was open, `merge` stops. The files merged before stay merged.

The tool is `merge` in [`domus.toml`](concepts.md#domustoml), for example `merge = "nvim -d {live} {repo}"`. Without it, domus runs `$DIFFPROG {live} {repo}`, as `pacdiff` does, and without `$DIFFPROG`, `vimdiff {live} {repo}`.

domus stores hashes, not the content of the last sync, so `merge` is a 2-way merge: the tool shows the two sides, not what they started from.

## domus forget

`domus forget <path>... [--delete]` removes [leftover](files.md#leftovers) files from the state. Paths work as for `fetch`, and a directory selects every leftover under it. A path that selects no leftover is an error, and then `forget` changes nothing.

With `--delete`, `forget` also deletes each live file, but only if its content and mode are still as domus last synced them. If one file changed, `forget` deletes nothing. Emptied folders stay.

## domus adopt

`domus adopt [<path>...] [--dry-run]` replaces symlinks under tracked paths with real files. See [Migrating from GNU stow](stow.md).

## domus why

`domus why <name>` shows what the config says about a name. It reads only the config, and it shows every platform.

| Name | Output |
|---|---|
| a module | Its description, folder, status, platforms, order, packages, files, units and steps. |
| a package | Each module that lists it, for each source. |
| a unit | Each module that ships its file, a drop-in or its template, and each module that enables it. |
| a path | Each module that tracks it, or a path above or under it. |

A name that starts with `~` or `.`, or contains `/`, is a path. A module and a package can have the same name: then `why` shows both. A name that matches nothing is an error.

## domus self update

`domus self update` updates domus to the latest release, if the [installer](setup.md#install) installed it. It needs no config and ignores `--root`.

- It reads the receipt that the installer writes, `${XDG_CONFIG_HOME:-~/.config}/domus/domus-receipt.json`. Without a receipt, domus came from somewhere else, and `self update` says to update it the way you installed it, for example with `cargo install` or a package manager.
- The running domus must be the one in the receipt's install folder. If another copy runs, for example one from a package manager earlier in `PATH`, `self update` refuses and names both.
- It downloads the latest release's installer with curl and reads the version from it. If that version is not newer, it stops.
- Otherwise it runs the installer into the same folder, without editing your shell startup files again. The installer checks the archive's sha256 and replaces the binary. Then `self update` checks that the new binary prints the new version, and prints the link to the release notes.
