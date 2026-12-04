# Tracked files

```toml
[files]
track = ["~/.config/kitty", "/etc/sysctl.d/99-sysrq.conf"]
generated = ["~/.config/kitty/current-theme.conf"]
```

## Paths

A `track` entry is a file or a directory, and it starts with `~/` or `/`. The repository copy is in the module folder:

| Live path | Repository copy |
|---|---|
| `~/x` | `files/home/x` |
| `/x` | `files/root/x` |

A tracked directory stands for every regular file under it, on the repository side and on the live side. The files under a `generated` entry are left out: use `generated` for files that a program writes. A symlink at or under a tracked path is reported and skipped until [`domus adopt`](stow.md) replaces it.

## Sync

domus compares three hashes for each file: R for the repository copy, L for the live file and B for the base, the hash at the last sync. A hash covers the content and the mode bits.

| Condition | Status | `apply` | `fetch` |
|---|---|---|---|
| R equals L | in sync, B becomes R | nothing | nothing |
| L equals B, R differs | repo-changed | writes the live file | nothing |
| R equals B, L differs | live-changed | warns | copies to the repository |
| R, L and B all differ | conflict | refuses | refuses |
| no B, R differs from L | conflict on the first sync | refuses | refuses |
| no L, B is absent or equals R | repo-changed | writes the live file | nothing |
| no L, B differs from R | conflict | refuses | refuses |
| no R, L under a tracked directory | live-changed | nothing | copies to the repository |

domus never propagates a deletion. For a conflict, `apply --force` keeps the repository side, `fetch --force` keeps the live side, and [`domus merge`](commands.md#domus-merge) lets you combine them.

Before `apply` or `fetch` writes a file, it reads both sides again. If a side changed after the plan, the command stops and asks you to run it again. One exception: `apply` replaces a live file that appeared after the plan, because a package in the packages phase usually installs it.

## Writes

A write goes to a temporary file in the target folder and then replaces the target. domus creates missing parent folders and keeps the mode of the source. On the live system, domus uses `sudo` (or the [`sudo`](concepts.md#domustoml) command of `domus.toml`) for paths outside `~`, and for files that it cannot read. With `--root`, domus never uses sudo.

## State

The state is in `~/.local/state/domus/state.json`. It holds the base hash of each tracked file. A missing state file is an empty state. A record stays when its module is disabled or deleted, so a module that you enable again finds its bases. See [Leftovers](#leftovers).

## Leftovers

A leftover is a file that domus synced and that no enabled module tracks now. The module was disabled or deleted, runs only on other platforms or machines, or lost the `track` entry.

domus never deletes a leftover on its own. While the file exists, `plan` and `status` list it, and `status` exits with 2. To clear a leftover, do one of these:

- Delete the file. The next `apply` stops listing it.
- Run `domus forget <path>` to keep the file and stop listing it. A directory selects every leftover under it.
- Run `domus forget --delete <path>` to delete the file. domus deletes it only if it did not change after the last sync.

If you enable the module again before you do any of these, domus finds the bases and the files are in sync.

Packages and units leave no leftovers, because domus does not record which ones it installed or enabled. Remove them by hand.

## macOS paths

On macOS, `/etc`, `/var` and `/tmp` are symlinks to `/private/...`. A `track` entry can use either form. Give `fetch`, `adopt` and `why` the form that the `track` entry uses.

The macOS disk ignores case, but domus compares paths with case. If two `track` entries differ only in case, for example `~/.Config` and `~/.config`, domus does not see the overlap. Use one form.
