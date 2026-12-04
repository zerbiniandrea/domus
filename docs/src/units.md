# Units

A module can ship unit files and enable units. The unit manager is systemd on Linux and launchd on macOS.

```toml
[units]
system = ["earlyoom.service"]      # enable these
user = ["backup@wow.timer"]
```

## Unit files

Unit files of a module go in its `units/` folder, one folder for each scope:

| Folder | Live directory | Platform |
|---|---|---|
| `units/system/` | `/etc/systemd/system/` | Linux |
| `units/user/` | `~/.config/systemd/user/` | Linux |
| `units/daemon/` | `/Library/LaunchDaemons/` | macOS |
| `units/agent/` | `~/Library/LaunchAgents/` | macOS |

A unit file syncs like a [tracked file](files.md), and drop-ins too, for example `units/system/sddm.service.d/override.conf`. Only the files in the repository folder are tracked. domus ignores the other files in the live directory, for example the enable links in `*.wants/`.

The `units/` folder can contain only these four folders. A symlink in it is an error: put the real file there.

## Enable

`[units]` lists the units to enable: units from `units/`, units from packages, or instances of a template, for example `backup@wow.timer` for `units/user/backup@.timer`. A name that the module ships only in the folder of another scope is an error.

On systemd, `systemctl [--user] is-enabled` tells if a unit is enabled. domus enables it with `sudo systemctl enable --now` or `systemctl --user enable --now`. With `--root`, domus runs `systemctl --root=<root> enable` without `--now`, and skips user units with a warning.

## Reload and restart

If the files phase writes unit files of a scope, the units phase does these actions for that scope, first `system`, then `user`:

1. It runs `daemon-reload` once.
2. For each unit with a written file or drop-in, if the unit is active, it runs `try-restart`. For a template, it restarts each active instance. A timer restart applies a new `OnCalendar=`.
3. It enables the units.

Only `.service`, `.timer` and `.path` units restart. For other types, `plan` notes that the unit does not restart: restart it by hand if necessary. `plan` shows these actions:

```
units
  ~ daemon-reload (user): backup@.timer, foo.service.d/override.conf changed
  ~ try-restart active instances of backup@.timer (user)
  ~ try-restart foo.service (user) if active
  + enable backup@wow.timer (user, backup)
```

If a unit file of `sddm.service` or of a compositor changes, `apply` restarts that unit and your session ends. Read the `units` part of the plan before you proceed. With `--root`, no manager runs: domus writes the files and lists the reload and restarts as skipped. If `apply` stops before the units phase, the written files stay without a reload until the next change or a manual `daemon-reload`.

## launchd

On macOS, a unit is a job with a label. Its file is `<label>.plist`, and domus expects the label in the plist to match the file name. Other files, and files in subfolders, belong to no job. launchd has no templates and no drop-ins.

- Agents run in the `gui/<uid>` domain. Daemons run in the `system` domain, and domus uses `sudo` for their actions. Daemon plists are owned by root, as launchd requires.
- A job is enabled if `launchctl print-disabled` does not list it as disabled and `launchctl print` finds it loaded.
- To enable a job, domus runs `launchctl enable` and, if the job is not loaded, `launchctl bootstrap`.
- launchd has no reload. If `apply` writes the plist of a loaded job, it runs `launchctl bootout` and `launchctl bootstrap`, so the job uses the new plist. `plan` shows `~ bootout and bootstrap com.me.backup (agent) if loaded`.
