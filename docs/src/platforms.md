# Multiple platforms

One config can describe machines of several platforms: `arch`, `debian`, `fedora`, `opensuse` and `macos`. A single-platform config needs nothing from this page.

## Detection

domus detects the platform and never reads it from the config. On Linux, it reads `ID` in `/etc/os-release`, then each word of `ID_LIKE`. A derivative counts as its family: EndeavourOS and CachyOS are `arch`, Ubuntu and Mint are `debian`. domus rejects Artix, because Artix has no systemd.

## Where keys apply

A key at the top level of `module.toml` applies on each platform that has it. Files and steps apply everywhere.

| Key | Platforms |
|---|---|
| `packages.pacman`, `packages.aur` | arch |
| `packages.apt` | debian |
| `packages.dnf` | fedora |
| `packages.zypper` | opensuse |
| `packages.brew`, `packages.cask` | macos |
| `packages.flatpak` | arch, debian, fedora, opensuse |
| `units.system`, `units.user` | arch, debian, fedora, opensuse |
| `units.daemon`, `units.agent` | macos |

So one module can list the package of each platform next to each other:

```toml
description = "kitty with a Nerd Font"
platforms = ["arch", "debian", "macos"]

[packages]
pacman = ["kitty", "ttf-jetbrains-mono-nerd"]       # arch
apt = ["kitty"]                                     # debian
cask = ["kitty", "font-jetbrains-mono-nerd-font"]   # macos

[files]
track = ["~/.config/kitty"]                         # everywhere

[platform.debian]
steps.system = { script = "install-font.sh" }       # debian only
```

## platforms

`platforms` limits a module to the listed platforms. On other platforms, domus skips the module like a disabled module, and `plan` names it in an `other platforms: ...` line. Without `platforms`, the module runs everywhere.

## Platform blocks

A `[platform.<name>]` block adds keys on that platform. It takes the keys of the top level except `description`, `disabled` and `platforms`.

- The effective module on a platform is the top level plus the block of that platform. Lists join, top level first.
- A block can only add. Put a value that does not apply on every platform in the blocks, not at the top level.
- A step phase is set at the top level or in one block, not in both. A shared script can read `$DOMUS_PLATFORM`.
- Write one header for each platform, with dotted keys under it. TOML does not allow the same table twice.

## Validation

domus checks the config for every platform on every machine, so a mistake in the macOS block fails on Arch and in CI. These are errors:

- A block for a platform outside `platforms`.
- A source or scope that the platform does not have, for example `flatpak` in `[platform.macos]`.
- A top-level source that none of the `platforms` has.
- A package listed twice in the effective module of a platform, or under two sources.
- A `requires` entry that names a module that does not run on every platform of the requiring module.

The same name under the native managers of two platforms, for example `pacman = ["kitty"]` and `cask = ["kitty"]`, is not a repeat.

`domus why` shows every platform. It tags an entry from a block with the platform, for example `kitty (apt) [debian]`.
