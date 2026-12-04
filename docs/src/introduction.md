# domus

domus describes a machine as a folder of modules, one per intent (`kitty`, `docker`,
`backup`…). Each module lists what it needs: packages, config files, services and setup
steps. `domus apply` makes the machine match.

It runs on Arch Linux, Debian/Ubuntu, Fedora, openSUSE and macOS, and installs
packages with pacman, the AUR, apt, dnf, zypper, Flatpak and Homebrew.

## Install

```sh
curl -LsSf https://github.com/zerbiniandrea/domus/releases/latest/download/domus-installer.sh | sh
```

It installs the binary to `~/.local/bin`. Run it again to update. Binaries are also on the
[releases page](https://github.com/zerbiniandrea/domus/releases). From source (Rust 1.100
or newer): `cargo install --git https://github.com/zerbiniandrea/domus --locked`.

## This guide

Start with [How domus works](concepts.md), then [Setting up](setup.md). `domus guide`
prints the same pages for the installed version.

[Why domus](why.md) tells why it exists, and how it compares with NixOS, Home Manager,
chezmoi, Ansible, aconfmgr and decman.
