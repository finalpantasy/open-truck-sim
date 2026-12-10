# Diagnostics: the session log and crash report

`ots` writes `ots.log` in its home folder (`%LOCALAPPDATA%\OpenTruckSim\home`, next to `profiles\` and `mod\`).
The previous run's log stays as `ots.prev.log`. The menu starts the drive as a second process; that process
continues in the same log (`OTS_LOG_SESSION`).

The header names what a report needs: ots version and build, OS, CPU and core count, the game folder (your
user folder shown as `~`), installed mods, and each profile's active mods in load order. The GPU line is
added by the renderer once it starts (`diag::note`, hook point, not wired yet).

A panic appends the message, source location, thread and a backtrace to `ots.log` and writes
`crash-<yyyymmdd-hhmmss>.txt` (UTC) with the header on top. Send that file. Stderr output is unchanged.

Nothing is written per frame. `--no-log` turns the log and the hook off. Code: `crates/wts-app/src/diag.rs`.
