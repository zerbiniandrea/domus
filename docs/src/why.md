# Why domus

domus started on one Arch Linux desktop with a dotfiles repository: GNU stow for the home folder, and a README that listed the system setup steps to run by hand. A look back over a year of that setup (shell history, the pacman log, the commits) showed what went wrong.

- **Fixes that lived only on the machine.** About twenty: zram and swap tuning, rootless Docker (two packages, `/etc/subuid` entries, two user units, the system service disabled), a Bluetooth setting, units enabled by hand. Each one was fixed and forgotten. Nothing ever asked to record it.
- **Symlinks that broke without a warning.** A program replaced a stowed file with a real file, so the repository no longer reached it. `systemctl disable` deleted a stowed unit file. Flatpak replaced its overrides file and broke the link. stow reported none of it.
- **Leftovers.** Each experiment (Nix for a bisect, Ollama, a Docker config) left files and packages behind.
- **Configs that programs rewrite.** The desktop theme rewrites colour files, fish writes `fish_variables`, lazy.nvim writes `lazy-lock.json`. Any tool must leave those files editable.

From that came the requirements:

1. One place per intent, with the reason written next to it.
2. Edit a file live or in the repository, and never lose either change.
3. See the change before it happens.
4. One command to rebuild the machine, which is safe to run again.
5. Keep the native package manager and the normal file formats.

## The alternatives

Each of these was tried or compared on the same small setup: two pacman packages, one AUR package, a Flatpak, a file in `/etc`, a user timer and a dotfile.

### NixOS

| For | Against |
|---|---|
| Everything is declared: packages, `/etc`, services, users. | Prebuilt binaries do not run without `nix-ld`: Node version managers, editor language servers, pnpm and VS Code extensions download them. |
| Rollback: each rebuild is a boot entry. | Files are read-only links into the store, so programs that rewrite their own config break. |
| Remove a line and the thing is gone, with no leftovers. Drift is impossible. | Each small edit is an edit and a rebuild. |
| | The Nix language, and a migration of the whole machine. |

NixOS solves the drift and leftover problems completely, but at the cost of the whole system. A test install in a VM confirmed both sides. For one desktop, most of the gain is declared `/etc` files and enabled units, and those do not need Nix. Rollback after a bad upgrade comes from btrfs snapshots (snapper with snap-pac) on any distribution.

### Home Manager

| For | Against |
|---|---|
| Generations and rollback for the home folder. | Only the home folder: no system packages, no `/etc`, no system services. |
| It removes the links, packages and units that you drop. | Its packages come from Nix. On another distribution, GPU apps often fail to load the system graphics drivers. |
| | Generated files are read-only. To keep a file editable, `mkOutOfStoreSymlink` links it into the repository, which is what stow already does. |
| | Existing unit files must be rewritten in Nix. |

On a distribution other than NixOS, Home Manager covers about half of the setup, so a second tool is still necessary for the system.

### chezmoi

| For | Against |
|---|---|
| Copies files instead of symlinks. | Copies flow one way. A live edit stays in the home folder until `chezmoi re-add`; the intended path is `chezmoi edit`, then `apply`. |
| Templates, secrets from password managers, external archives. | Organized by file, not by intent. |
| Mature and widely used. | Packages and `/etc` only through scripts that you write. It never notices what you did not add. |
| | Symlink mode avoids `re-add`, but then it is stow again. |

chezmoi is the closest file model. domus keeps the copies and adds the other direction: `fetch` and a 3-way comparison, so a live edit is detected, not overwritten.

### Ansible

| For | Against |
|---|---|
| Mature, covers packages, the AUR, Flatpak, units and files. | YAML tasks: a lot of machinery for one machine. |
| Idempotent: run it again and it changes only what differs. | Files go one way, repository to machine. |
| | Organized by task, not by intent. It does not remove what you drop. |

### aconfmgr

| For | Against |
|---|---|
| Scans the whole system and lists what the config does not cover: unowned files, changed package files, extra packages. | `apply` removes every package and file that the config does not declare. That is strong, and the first scan lists hundreds of entries to sort. |
| Mature, Arch-specific, with tests. | Bash config. No home folder, no Flatpak, no user units. |

aconfmgr is the best tool for drift detection on Arch. Its model (the system equals the config, and the rest goes) is more than a desktop that you also use for experiments needs.

### decman

| For | Against |
|---|---|
| The closest design: modules that combine packages, files and units, with copied files. | A small project with one maintainer, for a tool that removes packages. |
| Removes what you no longer declare. | Python config. No way to take a live edit back into the repository, no `why`, no plan. Arch only. |

### stow and a script

The starting point. Nothing to learn, and the files stay editable. But symlinks break without a warning, and one big script is organized by kind (all packages, then all files), not by intent. Nothing checks that the machine still matches.

## What domus keeps from each

| From | domus keeps |
|---|---|
| NixOS | One declared config, validated before anything runs, for every platform. |
| chezmoi | Real files, not links. |
| aconfmgr | Report what the config no longer covers ([leftovers](files.md#leftovers)). |
| decman | Modules that combine packages, files, units and steps. |
| stow and a script | Native packages, normal file formats, shell for setup. |

## Design choices

**Modules by intent, with a description.** "Rootless Docker" is one decision that touches packages, files, units and commands. A module keeps all of it together, with the reason in `description`, and `domus why` answers which module owns a package, file or unit.

**Copies, synced both ways.** A symlink breaks when a program replaces the file, so domus copies. A state file holds the hash of each file at the last sync. Then domus can tell an edit in the repository from an edit on the machine, and it refuses to choose when both sides changed. Files that programs write go in `generated`.

**Plain formats.** Declarations are TOML, so domus can validate them and name the exact key in an error. Steps are shell, because that is what they are. Unit files are normal systemd or launchd files, not tables in another syntax, so you can copy one from a wiki or a man page.

**Self-contained modules.** A module lists every package it needs, even if another module lists it too. `requires` is only for a real need, like a repository that another module enables. Folders only organize. An earlier version let a parent folder require its children: the real dependencies became hard to see, and one change made a cycle. It was reverted.

**On unless disabled.** Every module runs unless its own `module.toml` says `disabled = true`. The reason that a module is off stays next to its description, not in a separate list.

**domus only adds.** It never removes a package, disables a unit or deletes a file on its own. Removing is where tools of this kind get risky, and NixOS and aconfmgr show what full removal demands. domus lists the files that a module left behind, and you decide.

**Plan, then apply.** `domus plan` shows every change. Before `apply` writes a file, it reads both sides again, so an edit made while the prompt was open is not lost.

**Your tools.** The native package manager does the work. The AUR helper is a setting (paru, yay, pikaur), and domus builds it if it is missing.

**One binary.** domus is written in Rust. The hard parts are logic, not commands: the 3-way comparison, the state, the order, the validation. They are easier to test in Rust than in bash, and a single binary installs with one command on a fresh machine.
