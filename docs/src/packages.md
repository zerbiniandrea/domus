# Packages

```toml
[packages]
pacman = ["kitty", "ttf-jetbrains-mono-nerd"]
aur = ["visual-studio-code-bin"]
flatpak = ["app.zen_browser.zen"]
```

domus installs the packages that are missing and never removes a package. The wanted set is the union of the enabled modules. A package that several modules list under the same source is installed once. The same name under two sources is an error.

## Sources

| Source | Platform | Installed list | Install command |
|---|---|---|---|
| `pacman` | arch | `pacman -Qq` | `sudo pacman -S --needed` |
| `aur` | arch | `pacman -Qq` | `<aur_helper> -S --needed` |
| `apt` | debian | `dpkg-query -W` | `sudo apt-get update`, then `sudo apt-get install --no-upgrade` |
| `dnf` | fedora | `rpm -qa` | `sudo dnf install` |
| `zypper` | opensuse | `rpm -qa` | `sudo zypper install` |
| `brew` | macos | `brew list --formula` | `brew install` |
| `cask` | macos | `brew list --cask` | `brew install --cask` |
| `flatpak` | Linux | `flatpak list --app` | `flatpak install --system -y flathub`, or `--user`: see [Flatpak](#flatpak) |

`sudo` in the table stands for the root command, `sudo` unless [`domus.toml`](concepts.md#domustoml) sets another.

The packages phase installs in this order: the native manager, the AUR helper build if necessary, AUR packages, then Flatpak packages. On macOS, `brew` comes before `cask`. Prompts stay with the tools: domus adds no `-y` or `--noconfirm`, except for Flatpak.

A new machine often has no `flatpak` or `brew`. During `apply`, a `prepare` step can install either one, and a native package can install `flatpak`. If the program is not in `PATH`, `plan` cannot list the installed packages. It shows every wanted package of that source as missing, for example `flatpak: app.zen_browser.zen (flatpak not installed yet)`. If the program is still not in `PATH` when `apply` reaches these packages, `apply` stops with an error.

domus reads `PATH` once, when it starts. The Homebrew installer adds `brew` to `PATH` only for new shells. If a `prepare` step installs Homebrew, open a new shell after the first `apply` and run `domus apply` again.

## Flatpak

Flatpak has two installations. The system installation is in `/var/lib/flatpak` and all users share it. The user installation is in `~/.local/share/flatpak` and only you can use it. `flatpak` in `domus.toml` selects the installation for installs:

```toml
flatpak = "user"
```

The default is `system`, which is also the default of Flatpak. domus runs `flatpak install --system` or `flatpak install --user`, without the root command. For a system install, Flatpak asks polkit for permission. On Arch Linux, the users of the `wheel` group get it without a password.

The remote `flathub` must exist in the selected installation. A `prepare` step can add it, for example with `flatpak remote-add --if-not-exists --system flathub https://dl.flathub.org/repo/flathub.flatpakrepo`. Some distributions add it to the system installation when you install Flatpak.

`flatpak list --app` lists the apps of both installations. Thus an app in the other installation counts as installed, and domus does not install a second copy.

## AUR

`aur_helper` in `domus.toml` names the command for AUR installs:

```toml
aur_helper = "paru"
```

The key is necessary when an enabled module lists AUR packages. It has no default. The command must accept pacman syntax (`-S --needed`), as paru, yay and pikaur do.

If AUR packages are missing and the helper is not in `PATH`, `apply` builds the helper first:

1. `sudo pacman -S --needed git base-devel`.
2. `git clone https://aur.archlinux.org/<aur_helper>.git` in a temporary folder.
3. `makepkg -si` in the clone.

`plan` shows the build as `aur: build paru from the AUR (not installed)`, and the build counts as a change. If the build fails, `apply` stops before the AUR installs. domus looks for the helper only when AUR packages are missing, so a complete system does not need it.

## apt

Only fully installed packages (status `ii`) count. A package counts as `name` and as `name:arch`, so a module can list `libc6` or `libc6:i386`. If apt packages are missing, `apply` runs `sudo apt-get update` before the install, so apt knows a repository that a `prepare` step added. `--no-upgrade` keeps the install from upgrading other packages.

## Homebrew

domus takes `brew` from `PATH` and never runs it with sudo, because Homebrew refuses root. A tap formula can have the form `owner/tap/name`. A formula listed under an alias shows as missing on every `plan`. To install it again does no harm.

## Another root

With `--root /mnt`, domus expects to run as root and uses no sudo:

| Source | Install command |
|---|---|
| `pacman` | `pacman --root /mnt -S --needed` |
| `dnf` | `dnf --installroot=/mnt install` |
| `zypper` | `zypper --root /mnt install` |

AUR, apt and Flatpak packages need the live system. `plan` lists them as skipped, and the AUR helper build too.
