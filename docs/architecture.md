# Architecture

One crate, one binary, two roles. On the Mac it is a client, on the Deck it is the helper that does
the work. Plain synchronous Rust with threads, no daemon framework and no async runtime.

```text
Mac                                 Deck
cli -> transport (OpenSSH) ------> deckctl internal rpc -> ops -> power, modes, services, ...
        one JSON request on stdin        |
        frames on stdout                 +-> systemd-run --user  deckctl-job-<id>
```

## Modules

| Module | Task |
| --- | --- |
| `cli` | arguments, dispatch, terminal views. Handlers only parse, call and render |
| `config` | strict TOML, validation, edits that keep comments |
| `protocol`, `transport` | typed requests and frames, SSH and in-process transports |
| `ops` | maps a request to the module that handles it |
| `platform` | program runner with deadlines, file roots, both replaceable in tests |
| `telemetry` | sysfs, hwmon, power, displays, sessions. Unknown values carry a reason |
| `power` | sleep holds, displays, brightness, buttons, guard |
| `modes` | `host`, `play`, `down` and the rest as jobs, plus the saved session state |
| `services` | systemd units, readiness, Minecraft protocol and RCON, backups |
| `gateway` | leases for public routes, both the client and the gateway side |
| `wake` | packet, sender, relay, adapter setup, supervised trials |
| `containers` | Podman socket and shared limits behind `deckctl docker` |
| `agents` | admission and limits of background jobs, T3 status |
| `files`, `deploy`, `history` | transfers, releases, runs, benchmarks, SQLite history |
| `steam`, `control` | libraries, launch, shortcuts, saves, the controller menu |
| `setup` | connect, bootstrap, rollback, uninstall |

## Decisions

**The remote command is fixed.** Paths and user input travel as JSON on stdin, never inside a shell
string. The few remote words that exist are checked against a small character set.

**The Deck owns every transition.** `host`, `play` and `down` run as transient systemd units. The
request carries an ID, so a retry after a lost answer finds the same job instead of starting a second
one. The client only follows a log.

**One transition at a time, but recovery never waits.** Transitions share a lock. `display on`,
`recover` and the buttons do not take it.

**A generation number protects the screen.** Every request to go dark or light raises it. A timer or
a slow job that carries an older number does nothing, so nothing can darken a screen that somebody
has just brought back.

**Going dark comes last.** First the sleep hold, then the guard with the buttons, then a timed
restore on the Deck, then the display. The result is read from the kernel, not assumed.

**Buttons only count when somebody listens.** The guard holds a file lock while it reads the
buttons. Without that lock, or without one proven use, the timer stays armed. If the buttons
disappear during a dark session, the guard switches the screen on.

**The power button has one owner.** Steam answers it with a suspend request and goes black, and a
refused request leaves it black. While a hold exists, SteamOS's button service is paused and the guard
switches the screen instead. The guard's unit starts that service again in `ExecStopPost`, which also
runs after a crash. The guard cannot claim the input device alone, because the volume buttons are on
the same one.

**Lighting needs nothing else.** A full disk, a lost network or a broken state file is logged, but the
screen is switched on anyway. `down` reports an error and keeps buttons and timer if the screen does
not come back.

**A reboot ends a session.** The saved state carries the boot ID. Holds, ownership and darkness of an
earlier boot do not count, the proven button does.

**Holds are processes.** Each hold is a `systemd-inhibit` unit with an owner and a reason. When the
unit ends, the hold is gone, whatever happened to deckctl. `status` reads them from logind and also
shows foreign ones.

**Ownership decides what `down` stops.** A service that already ran before the session is only
reported and saved. A service that deckctl started is stopped.

**A public route is a lease.** The Deck has to renew it. No code path has to succeed for a route to
close: a dead Deck, a dead network and a reboot of the gateway all end in "closed".

**The gateway trusts its own list.** The Deck sends a route name. Units, ports and targets are in a
file that belongs to the gateway's administrator.

**State is small and replaceable.** Atomic JSON files. A damaged file counts as empty. SQLite holds
only benchmark history, sits behind a feature flag, and no recovery path opens it.

## Units on the Deck

| Unit | Lifetime |
| --- | --- |
| `deckctl-job-<id>` | one transition |
| `deckctl-hold-<owner>` | as long as the reason exists |
| `deckctl-guard` | while a session is active: buttons, battery, media, route renewal |
| `deckctl-restore-<generation>.timer` | until the way back is proven or used |
| `deckctl-svc-<name>` | a service without a unit of its own |
| `deckctl-run-<project>`, `deckctl-agent-<id>` | a game build, a background job |

## SteamOS facts this depends on

- gamescope turns outputs off with the convars `drm_sleep_internal_screen` and
  `drm_sleep_external_screen`. Calling one **without a value also switches the panel on**, so the code
  never reads them and checks `/sys/class/drm` instead.
- Gaming Mode shows only windows that Steam started. Other programs need a Non-Steam entry, which
  `steamos-add-to-steam` adds while Steam runs. deckctl never writes `shortcuts.vdf`.
- Steam hands controllers to programs as virtual pads named `Microsoft X-Box 360 pad N`. The menu
  reads only those, otherwise every press counts twice.
- On macOS an `.local` name without an IPv6 answer costs five seconds, so SSH uses IPv4 for them.

## Tests

`tests/cli.rs` runs the real binary against a fake `ssh`. `tests/deck` runs the operations against a
simulated Deck: a captured and redacted sysfs tree plus a small systemd, logind and gamescope.
`scripts/test-gateway.sh` runs the gateway script in a container with a real systemd, sshd and sudo.
