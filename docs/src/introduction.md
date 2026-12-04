# domus

domus describes a machine as a folder of modules, one for each intent, for example `kitty`, `docker` or `backup`. Each module lists what it needs: packages, config files, services and setup steps. `domus apply` makes the machine match.

It runs on Arch Linux, Debian/Ubuntu, Fedora, openSUSE and macOS. It installs packages with pacman, the AUR, apt, dnf, zypper, Flatpak and Homebrew.

## This guide

Read the pages in order:

1. [Install and set up](setup.md) installs domus and applies a first module.
2. [How domus works](concepts.md) gives the terms and the order of a run.
3. [Writing modules](modules.md) and its subpages tell what a module can declare.
4. [Commands](commands.md) is the reference for each command.

`domus guide` prints the same pages for the installed version. [Why domus](why.md) compares domus with NixOS, Home Manager, chezmoi, Ansible, aconfmgr and decman.
