# Leftovers

A leftover is a file that domus synced and that no enabled module tracks now. The module was disabled or deleted, runs only on other platforms, or lost the `track` entry.

domus never deletes a leftover on its own. While the file exists, `plan` and `status` list it, and `status` exits with 2. To clear a leftover, do one of these:

- Delete the file. The next `apply` stops listing it.
- Run `domus forget <path>` to keep the file and stop listing it. A directory selects every leftover under it.
- Run `domus forget --delete <path>` to delete the file. domus deletes it only if it did not change after the last sync.

If you enable the module again before you do any of these, domus finds the bases and the files are in sync.

Packages and units leave no leftovers, because domus does not record which ones it installed or enabled. Remove them by hand.
