# How domus works

domus makes one machine match a folder of modules. The folder is the config, usually a git repository.

## Layout

```
~/domus/
├── domus.toml
└── modules/
    ├── kitty/
    │   ├── module.toml
    │   └── files/home/.config/kitty/kitty.conf
    ├── earlyoom/
    │   └── module.toml
    └── backup/
        ├── module.toml
        ├── session.sh
        └── units/user/
            ├── backup@.service
            └── backup@.timer
```

`domus.toml` marks the folder as a domus config. It holds the settings of the machine, and it can be empty. Each folder under `modules/` with a `module.toml` is a module: see [Modules](modules.md#module-folders).

## domus.toml

```toml
min_version = "0.2"   # the oldest domus that can use this config
aur_helper = "paru"   # the command for AUR packages
sudo = "doas"         # the command that runs commands as root
merge = "nvim -d {live} {repo}"   # the tool for `domus merge`
commit = true         # commit what fetch, merge and adopt write into the config
flatpak = "user"      # the Flatpak installation for Flatpak packages
```

| Key | Default | Meaning |
|---|---|---|
| `min_version` | none | The oldest domus version that can use the config, as `X`, `X.Y` or `X.Y.Z`. An older domus stops with an error that asks you to update it. domus checks this key before the rest of `domus.toml`, so a newer key gets this error and not an "unknown field" error. Versions before the key existed report it as an unknown field. `domus init` sets it to its own `X.Y` in a new config; raise it when you use a key that a newer domus added. |
| `aur_helper` | none | The command for AUR installs. See [Packages](packages.md#aur). |
| `sudo` | `sudo` | The command that runs commands as root on the live system, for example `doas` or `run0`. It must be a command name in `PATH`, without arguments. domus uses it for package installs, files outside `~`, system units and launchd daemons. It does not change your steps, the AUR helper, or `makepkg`, which run their own commands. With `--root`, domus uses no root command. |
| `merge` | `$DIFFPROG`, else `vimdiff` | The tool for [`domus merge`](commands.md#domus-merge). domus splits the line on spaces, without a shell and without quotes, and replaces `{live}` and `{repo}` with the two files. Both must appear. |
| `commit` | `false` | After `fetch`, `merge` and `adopt`, commit the repository copies that the command wrote, with a message such as `domus fetch: ~/.config/kitty/kitty.conf`. domus runs `git add` and `git commit` on those paths only, so other staged or edited files stay out of the commit. It never pushes: run [`domus push`](commands.md#domus-push). If the config is not in a git repository, or git fails, domus warns and keeps the files. |
| `flatpak` | `system` | The Flatpak installation that domus installs Flatpak packages into: `system` or `user`. See [Packages](packages.md#flatpak). |

## Terms

| Term | Meaning |
|---|---|
| Module | One intent, for example `kitty` or `backup`: a folder with a `module.toml`, the tracked copies of its files and its scripts. |
| Resource | An item that domus can compare and apply: a package, a tracked file or a unit. |
| Step | A shell command that runs at a phase, for setup that resources cannot express. |
| State | The memory of domus: the hash of each tracked file at its last sync. |
| Platform | The kind of machine: `arch`, `debian`, `fedora`, `opensuse` or `macos`. domus detects it. |

## Phases

`domus apply` runs the phases in this order:

1. `prepare` steps: setup that packages need, for example a package repository.
2. Packages: the native manager of the platform, then the AUR helper build if necessary, then AUR packages, then Flatpak packages.
3. Files: tracked files and unit files.
4. `system` steps.
5. Units: reload and restart for changed unit files, then enables.
6. `session` steps.

In each phase, the modules run in the order that [Modules](modules.md#order) describes.

## What domus changes

domus only adds. It installs missing packages and never removes a package. It enables units and never disables a unit. It writes tracked files and never deletes a file on its own: a file that leaves the config becomes a [leftover](files.md#leftovers).

Files are copies, not symlinks. You can edit the live file or the repository copy. A 3-way comparison against the state finds the side that changed, and domus refuses to overwrite a change on both sides. [Tracked files](files.md) gives the rules.
