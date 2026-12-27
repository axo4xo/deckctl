# deckctl

A command line tool for a Steam Deck that is also a Linux server, a game development target and a
coding agent host. One Rust binary runs on the Mac and on the Deck. The Mac sends typed requests
over SSH, the Deck does the work itself and finishes it even when the Mac disappears.

```text
deckctl host --wake     wake the Deck, start the world, check it from outside, screen off, stay awake
deckctl play            screen and Gaming Mode back, the world and all jobs keep running
deckctl down            close routes, save and stop what this session started, allow sleep again
```

No Mac nearby: while deckctl keeps the Deck awake, **the power button switches the screen on and off**.
Everything else keeps running. After `down`, the button suspends the Deck again.

## What it needs

- a Mac with Apple silicon, Rust through `rustup`, `zig` and `cargo-zigbuild` for the Linux build
- a Steam Deck with SteamOS 3, `sshd` enabled and key login for the `deck` user
- optional: a small VPS as public address, an always-on machine at home as wake relay

SteamOS stays read-only. deckctl never uses sudo on the Deck and installs only into the home folder.

## Install

```sh
scripts/build.sh --install            # both binaries, installs ~/.local/bin/deckctl on the Mac
deckctl init                          # ~/.config/deckctl/config.toml
deckctl connect deck --ssh deck     # an SSH alias or user@host that ssh already trusts
deckctl bootstrap --linger            # installs the helper, lets user services outlive the login
deckctl doctor
deckctl steam setup                   # Deck Control menu for Gaming Mode and the desktop
deckctl recover test                  # proves the way back by button, 30 seconds of darkness
```

Details, updates and rollback: [docs/installation.md](docs/installation.md).
A complete sample config: [examples/config.toml](examples/config.toml).

## Uninstall

```sh
deckctl uninstall                     # Deck: helper, units, launcher. Keeps state and config
deckctl uninstall --purge             # also state and config. World and save backups always stay
rm ~/.local/bin/deckctl               # Mac
rm -r ~/.config/deckctl ~/.local/share/deckctl ~/.local/state/deckctl
```

Adopted services keep running. Steam keeps its "Deck Control" entry until you remove it there
(Manage, Remove non-Steam game). A gateway is removed with `gateway-setup.sh uninstall`.

## Documentation

| File | Content |
| --- | --- |
| [docs/daily-use.md](docs/daily-use.md) | every command by task |
| [docs/recovery.md](docs/recovery.md) | black screen, broken state, rollback |
| [docs/installation.md](docs/installation.md) | setup, updates, what gets installed where |
| [docs/wake.md](docs/wake.md) | Wake-on-LAN, trials, the relay for wake while away |
| [docs/gateway.md](docs/gateway.md) | public address through a VPS, what friends and you give away |
| [docs/agents.md](docs/agents.md) | T3 Code and background jobs on the Deck |
| [docs/architecture.md](docs/architecture.md) | how it works and why |
| [HANDOFF.md](HANDOFF.md) | what is implemented, tested, simulated and blocked |

## Conventions

- `--json` prints exactly one document on stdout: `{"schema":1,"ok":true,"data":…}` or
  `{"schema":1,"ok":false,"error":{"kind","message","hint"}}`. Progress goes to stderr.
- `--dry-run` changes nothing and sends no wake packet. Commands without a preview refuse it.
- A value that cannot be measured is shown as unknown with the reason, never as zero.

| Exit code | Meaning |
| --- | --- |
| 0 | done and verified |
| 1 | a program, the protocol or a file failed |
| 2 | wrong usage |
| 3 | config missing or invalid |
| 4 | the Deck is unreachable |
| 5 | host key or login problem, nothing was sent |
| 6 | refused to protect a game, a session, data or the battery |
| 7 | not supported or not set up here |
| 8 | timed out |
| 9 | not found |

## Development

```sh
cargo test --locked                   # unit, CLI with a fake ssh, simulated Deck
cargo clippy --locked --all-targets -- -D warnings
scripts/test-gateway.sh <linux build> deploy/gateway/setup.sh   # on Linux with podman
```

`cargo build --no-default-features` leaves out the SQLite benchmark history.
