# How domus works

domus makes one machine match a folder of modules. The folder is the config, usually a git repository.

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

domus only adds. It installs missing packages and never removes a package. It enables units and never disables a unit. It writes tracked files and never deletes a file on its own: a file that leaves the config becomes a [leftover](leftovers.md).

Files are copies, not symlinks. You can edit the live file or the repository copy. A 3-way comparison against the state finds the side that changed, and domus refuses to overwrite a change on both sides. [Tracked files](files.md) gives the rules.
