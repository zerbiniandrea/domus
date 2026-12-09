# Steps

A step is a shell command for setup that packages, files and units cannot express.

```toml
[steps]
prepare = "sudo sed -i 's/^#ParallelDownloads/ParallelDownloads/' /etc/pacman.conf"
system = "sysctl --system"
session = { script = "session.sh" }
```

| Phase | Runs |
|---|---|
| `prepare` | Before the packages, for example to add a package repository. |
| `system` | After the files. |
| `session` | At the end, for the desktop session of the user. |

A step is an inline command or a script in the module folder. domus runs it with `bash -euo pipefail`, in the module folder, on every `apply`. Write steps that you can run many times with the same result.

A step in table form sets `command` for an inline command or `script` for a script, not both. Only the table form can set `on_change`.

A step gets these variables:

| Variable | Value |
|---|---|
| `DOMUS_ROOT` | The target root. |
| `DOMUS_MODULE` | The module name. |
| `DOMUS_MODULE_DIR` | The module folder. |
| `DOMUS_CONFIG` | The config folder. |
| `DOMUS_PLATFORM` | The platform, for example `arch`. |

## Run a step only when its files change

If `on_change = true`, the step runs only when `apply` writes a tracked file of its module. Use it to reload a service after its configuration changes, without a reload, or a `sudo` password prompt, on every `apply`.

```toml
[files]
track = ["/etc/sysctl.d/99-swappiness.conf"]

[steps]
system = { command = "sudo sysctl --system", on_change = true }
```

Otherwise, `plan` lists the step as skipped. A tracked file of the module includes its unit files. A `prepare` step cannot set `on_change`, because it runs before the files.

If `apply` stops after it writes a file and before the step, the file is in sync on the next `apply`, and the step does not run. Run the step by hand in that case.

## Session steps

On Linux, `session` steps run only on the live system (root `/`) with `WAYLAND_DISPLAY` set. Otherwise, `plan` lists them as skipped. With `--root`, they never run, because the session belongs to the machine that runs domus.

On macOS, `session` steps always run. Put `defaults write` and `killall Dock` there. A run over SSH runs them too.
