# Installation

## 1. Build

`scripts/build.sh --install` builds with the locked dependencies for macOS arm64 and for Linux
x86-64 (glibc 2.31 or newer, so the same file runs on SteamOS and on common servers). It writes
`dist/SHA256SUMS` and installs:

| Path on the Mac | Content |
| --- | --- |
| `~/.local/bin/deckctl` | the Mac binary |
| `~/.local/share/deckctl/x86_64-unknown-linux-gnu/deckctl` | the build that `bootstrap` uploads |
| `~/.config/deckctl/config.toml` | your config, private, never in Git |
| `~/.local/state/deckctl` | SSH sockets, wake trials |
| `~/.local/share/deckctl/history.db` | benchmark history. Safe to delete, nothing else needs it |

Shell completion: `deckctl completions zsh > <a folder in your fpath>/_deckctl`.

## 2. Connect

`ssh` must already work without a password prompt, with the host key accepted by you. deckctl uses
the system OpenSSH with strict host key checking and never answers a prompt for you.

`deckctl connect <name> --ssh <alias>` reads facts without changing anything and stores a hash of
the machine ID. A different machine behind the same address is refused later.

## 3. Bootstrap

`deckctl bootstrap` uploads the Linux build next to the active one, compares its SHA-256, runs a
self-test and then switches a link atomically. Running it again changes nothing.

| Path on the Deck | Content |
| --- | --- |
| `~/.local/bin/deckctl` | link to the active release |
| `~/.local/share/deckctl/releases` | active, previous and one older release |
| `~/.config/deckctl/config.toml` | only what the Deck needs, without SSH details of other machines |
| `~/.local/state/deckctl` | session state, jobs, captures |
| `~/.local/share/deckctl/backups` | world backups |
| `~/.local/share/deckctl/projects` | deployed game builds |

`--linger` lets user services run without a login session. That is required for `desktop` (a session
switch ends everything otherwise) and for the T3 background service. `uninstall` puts the old
setting back if deckctl changed it.

The Deck copy of the config is written by `bootstrap`. Run it again after you change a `[server.*]`
or `[agents]` section on the Mac.

## 4. Services

Adopt an existing systemd user unit with `unit = "name.service"`. deckctl starts, checks and
watches it, but never edits it, and `down` leaves it running if it ran before the session.

Without `unit`, deckctl writes one from `argv`. That unit sees only its own directory: no SSH keys,
no Steam data, no agent credentials. deckctl never accepts a license for you. Read the Minecraft
EULA and edit `eula.txt` yourself.

## Update and rollback

```sh
scripts/build.sh --install && deckctl bootstrap
deckctl bootstrap --rollback          # swaps the active and the previous release on the Deck
```
