# Config layout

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

## domus.toml

`domus.toml` holds the settings of the machine. The file marks the folder as a domus config, and it can be empty.

```toml
aur_helper = "paru"   # the command for AUR installs
```

`aur_helper` is necessary when an enabled module lists AUR packages. It has no default. The command must accept pacman syntax (`-S --needed`), as paru, yay and pikaur do. [Packages](packages.md#aur) tells how domus builds the helper if it is not installed.

## Modules

Each folder under `modules/` with a `module.toml` is a module. The folder name is the module name.

- Folders between `modules/` and the module only organize: `modules/desktop/kitty/` is the module `kitty`. Two modules with the same name are an error.
- A module folder cannot contain another module folder.
- domus skips hidden folders. It does not look for modules in `files/` or `units/` of a module, so a tracked file can have the name `module.toml`.

A module folder holds:

| Path | Content |
|---|---|
| `module.toml` | The declaration: see [Modules](modules.md). |
| `files/home/...` | Tracked copies of files under `~`. |
| `files/root/...` | Tracked copies of files under `/`. |
| `units/<scope>/...` | Unit files of the module: see [Units](units.md). |
| other files | Step scripts, for example `session.sh`. |

An unknown key in `domus.toml` or `module.toml` is an error. A key of an older format gets an error that tells the new form.
