# Modules

A module describes one intent. Its `module.toml` lists what the intent needs.

```toml
description = "Shell: bar, notifications, launcher"   # required
requires = ["hyprland"]          # must be enabled, runs first
after = ["sddm"]                 # runs after it, if it is enabled
disabled = true                  # the module is not applied
platforms = ["arch", "debian"]   # the module runs only there

[packages]
pacman = ["noctalia"]
flatpak = ["app.zen_browser.zen"]

[files]
track = ["~/.config/noctalia", "/etc/sysctl.d/99-sysrq.conf"]
generated = ["~/.config/noctalia/cache.json"]

[units]
user = ["backup@wow.timer"]

[steps]
prepare = "sudo sed -i ..."           # an inline command
session = { script = "session.sh" }   # a script in the module folder

[platform.debian]
packages.flatpak = ["dev.noctalia.Shell"]
```

| Key | Meaning | Page |
|---|---|---|
| `description` | Why the module exists. It is required and cannot be empty. | |
| `requires`, `after` | Order between modules. | [Order](#order) |
| `disabled` | Turns the module off. | [Disable a module](#disable-a-module) |
| `platforms`, `[platform.<name>]` | Where the module runs, and what it adds on one platform. | [Multiple platforms](platforms.md) |
| `[packages]` | Packages to install, one list for each source. | [Packages](packages.md) |
| `[files]` | Files to track, and files to leave alone. | [Tracked files](files.md) |
| `[units]` | Units to enable. | [Units](units.md) |
| `[steps]` | Commands to run at a phase. | [Steps](steps.md) |

## Module folders

The folder name is the module name.

- Folders between `modules/` and the module only organize: `modules/desktop/kitty/` is the module `kitty`. Two modules with the same name are an error.
- A module folder cannot contain another module folder.
- domus skips hidden folders. It does not look for modules in `files/` or `units/` of a module, so a tracked file can have the name `module.toml`.

A module folder holds:

| Path | Content |
|---|---|
| `module.toml` | The declaration. |
| `files/home/...` | Tracked copies of files under `~`: see [Tracked files](files.md). |
| `files/root/...` | Tracked copies of files under `/`. |
| `units/<scope>/...` | Unit files of the module: see [Units](units.md). |
| other files | Step scripts, for example `session.sh`: see [Steps](steps.md). |

An unknown key in `domus.toml` or `module.toml` is an error. A key of an older format gets an error that tells the new form.

## Keep modules self-contained

List every package that a module needs, even if another module lists it too. domus installs a shared package once. Use `requires` only when a module needs the files, steps or setup of another module, for example a repository that the `prepare` step of the other module enables. Do not use `requires` to share packages.

## Order

domus orders the enabled modules once and uses that order in each phase.

- `requires = ["x"]`: module `x` must exist and be enabled, and it runs first. `requires` does not enable `x`.
- `after = ["x"]`: if `x` is enabled, it runs first. A name that does not exist is an error, so a typo does not go unnoticed.
- Modules without an order between them run in name order.
- A cycle is an error that names the modules in the cycle.

## Disable a module

To turn a module off and keep its folder, add `disabled = true` to its `module.toml`. A disabled module is not applied at all: no packages, files, units or steps.

The setting stays next to the description of the module, so the reason that it is off stays in one place.

- `domus plan` prints a `disabled: niri, alacritty` line, so that you do not forget the module.
- An enabled module that requires a disabled module is an error.
- The files that the module synced become [leftovers](files.md#leftovers).

## One file, one module

A file can belong to one enabled module only. Two modules that track the same path, or a directory that contains a file of another module, are an error. This includes unit files.

- A path inside a `generated` entry of the outer module is not a conflict.
- Disabled modules are not part of this check, so alternative modules can track the same files.
- Two modules can track the same path if no platform runs both.
- In one module, `track` entries can overlap. A unit file of the module inside its own `track` entry is an error.
