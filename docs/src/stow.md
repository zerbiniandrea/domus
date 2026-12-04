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
