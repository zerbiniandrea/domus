# Migrating from GNU stow

domus tracks real files, so it skips symlinks into a stow directory, with a warning. `domus adopt` replaces them with real files.

1. Add the paths to modules, for example `track = ["~/.config/kitty"]`.
2. Run `domus adopt --dry-run` to see what `adopt` would do.
3. Run `domus adopt`.
4. Resolve each conflict that `adopt` reports, with `domus fetch --force <path>` or `domus apply --force`.

The migration is complete when `domus status` shows no symlink warnings and `find ~ -lname '*<stow dir>*'` finds nothing. Then you can archive the stow directory.

Do not run `stow -D`. The adopted links are gone already, and `stow -D` removes only the links that domus did not adopt, which can still be in use. Do not run `stow` again for an adopted package: it stops with a conflict, or with `--adopt` it moves the files of domus into the stow directory.

## What adopt does

`adopt` looks at each part of the path from the `track` entry down, for example a folded `~/.config/kitty` link of stow, and at every symlink under a real directory. Without a path, it looks at every `track` entry and unit file. It skips `generated` paths.

- A link to a file becomes a regular file with the content and mode of the target.
- A link to a directory becomes a real directory with a copy of the tree. Links in the tree are followed. Broken links, loops and special files are reported and left out.
- `adopt` only reads the link targets, inside `--root`.
- A symlinked directory above the `track` entry, for example `~/.config`, is reported and left alone. Replace it by hand.

Then each new file syncs like a first `fetch`. If the repository copy is missing, `adopt` copies the file to it. If the copy is equal, it records the base. If the copy differs, the file stays as a conflict.

`adopt` exits with 0 when it reports skips or conflicts, and with 1 on an error.

## Example: a real migration

[zerbiniandrea/dotfiles](https://github.com/zerbiniandrea/dotfiles) moved from stow and shell scripts to domus in [one commit](https://github.com/zerbiniandrea/dotfiles/commit/2cd2d4e5331db182fb23a818cf4993893544df15). Stow handled the home files; a package list and an `apply.sh` handled the rest. Take one intent, "don't freeze when RAM runs out": zram swap, earlyoom and SysRq. [Before](https://github.com/zerbiniandrea/dotfiles/tree/b044a9dd1c93a732bac7559726d082ac9db2fe3d), it was spread over four places:

```
dotfiles/
├── .config/…                       stow packages
└── system/
    ├── packages.sh                 line 8:  zram-generator earlyoom (next to pacman-contrib man-db)
    │                               line 70: earlyoom.service
    ├── apply.sh                    lines 79-83: reload rules in the /etc copy loop, by path
    │                               lines 87-94: zswap.enabled=0 kernel parameter
    └── etc/                        mixed with the sddm and makepkg files
        ├── default/earlyoom
        ├── sysctl.d/99-sysrq.conf
        ├── sysctl.d/99-vm-zram-parameters.conf
        └── systemd/zram-generator.conf
```

[After](https://github.com/zerbiniandrea/dotfiles/tree/2cd2d4e5331db182fb23a818cf4993893544df15/modules/system/memory), it is one module:

```
modules/system/memory/
├── module.toml
├── reload.sh                       sysctl --load, restart earlyoom, zswap.enabled=0
└── files/root/etc/
    ├── default/earlyoom
    ├── sysctl.d/99-sysrq.conf
    ├── sysctl.d/99-vm-zram-parameters.conf
    └── systemd/zram-generator.conf
```

```toml
description = "Don't freeze when RAM runs out: zram swap, earlyoom, SysRq as last resort"

[packages]
pacman = [
  "zram-generator",   # compressed swap in RAM instead of a swap partition
  "earlyoom",         # kills the biggest process before the kernel thrashes the desktop
]

[files]
track = [
  "/etc/systemd/zram-generator.conf",
  "/etc/sysctl.d/99-vm-zram-parameters.conf",
  "/etc/default/earlyoom",
  "/etc/sysctl.d/99-sysrq.conf",   # REISUB when the desktop is frozen
]

[units]
system = ["earlyoom.service"]

[steps]
system = { script = "reload.sh" }
```

The comments that explained the script now sit next to what they explain. `domus why earlyoom` names the module, `domus plan` shows what a change to it would do, and disabling it makes `domus status` list what it left behind.

Modules can also depend on each other: the desktop's [`hyprland`](https://github.com/zerbiniandrea/dotfiles/blob/2cd2d4e5331db182fb23a818cf4993893544df15/modules/desktop/hyprland/module.toml) module `requires` the [`noctalia`](https://github.com/zerbiniandrea/dotfiles/blob/2cd2d4e5331db182fb23a818cf4993893544df15/modules/desktop/noctalia/module.toml) shell, which runs `after` the modules its theme templates write into.
