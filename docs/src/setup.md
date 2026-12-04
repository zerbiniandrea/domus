# Install and set up

## Install

```sh
curl -LsSf https://github.com/zerbiniandrea/domus/releases/latest/download/domus-installer.sh | sh
```

The installer puts the binary in `~/.local/bin`. To update, run [`domus self update`](commands.md#domus-self-update), or run the installer again. The [releases page](https://github.com/zerbiniandrea/domus/releases) has the binaries too.

To build from source, you need Rust 1.100 or newer:

```sh
cargo install --git https://github.com/zerbiniandrea/domus --locked
```

The install is complete when `domus --version` prints a version.

## Start a new config

This example tracks the kitty config of this machine.

1. Run `domus init ~/domus`, and answer the questions. Without a folder, `init` offers the current directory and lets you type another. domus creates `domus.toml`, the `modules/` folder and, if you agree, an `AGENTS.md` for coding agents and a git repository.
2. Create `~/domus/modules/kitty/module.toml`:

   ```toml
   description = "Terminal"

   [packages]
   pacman = ["kitty"]

   [files]
   track = ["~/.config/kitty"]
   ```

   On a platform other than Arch, use its package source, for example `apt` or `brew`. See [Packages](packages.md#sources).
3. Run `domus fetch ~/.config/kitty`. domus copies the live files into the module folder.
4. Run `domus plan` to see the changes, then `domus apply`.
5. Commit the folder to git, and push it to a remote to use it on another machine. If you gave `init` a remote, `domus push -u origin main` is enough.

The setup is complete when `domus plan` exits with 0. For more modules, read [How domus works](concepts.md), then [Modules](modules.md).

[`domus init`](commands.md#domus-init) explains the questions and the `AGENTS.md` block.

## Use the config on another machine

1. Install domus. See [Install](#install).
2. Run `domus init <your repo>`, for example `domus init git@github.com:you/dotfiles`. domus clones it into the current directory, in a folder named after the repository unless you type another, and registers the clone as the config of this machine. A config that you cloned yourself works too: run `domus init <the clone>`.
3. Run `domus plan` to see the changes, then `domus apply`.

The setup is complete when `domus plan` exits with 0. Later, after you push a change from another machine, `domus pull` brings it here and applies it.
