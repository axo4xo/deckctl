# Handoff

State of 27 December 2026. Test device: Steam Deck OLED, SteamOS 3.8.11, Gaming Mode, Wi-Fi only,
no dock. Mac: Apple silicon. Addresses and account details are not in this repository.

**Live** means it ran on the real Deck and the effect was checked there. **Simulated** means the real
code ran against a fake system (`tests/deck`, `tests/cli.rs`) or in a container. **Blocked** names
what is missing. Nothing in the last list is claimed to work.

## Live

| Area | What was proven |
| --- | --- |
| Install | `build.sh --install` and `bootstrap` twice without duplicates, `bootstrap --rollback` and forward again, `--linger`, `doctor` |
| Telemetry | `status`, `watch`, sensors, session, games, inhibitors, running services |
| Hosting | `host` adopts a running world and returns to `play` three times from the Mac, same JVM |
| Unattended | 20 minutes dark with every SSH session closed: 21 of 21 public status probes answered, no suspend, the Deck's own timer restored the screen on time |
| Local return | `deckctl play` started on the Deck three times with no SSH connection open, screen back after 1.1 s each time, same JVM |
| Power button | SteamOS's button service pauses with the first hold and returns with `play`, `down` and right after a killed guard, Steam's power menu opens |
| Stuck Steam | a refused suspend reproduced on the Deck, found by `doctor`, repaired by `play` in 10.6 s, same JVM |
| Speed | `play` from the Mac over a new SSH connection 1.2 to 1.5 s, `headless` 2.6 s |
| Sleep | holds appear and disappear with `headless` and `down`, `sleep` refuses while something holds the Deck |
| Backup | `mc backup`, integrity check and a restored copy |
| Development | `deploy`, `rev`, `rollback`, `watch`, `run`, `logs`, `stop`, `push`, `pull`, `sync`, `capture`, `benchmark`, `compare` with a small test program |
| Steam | "Deck Control" added once by `steam setup`, host flow with a cancelled and a completed countdown, timer path of "Test the way back" |
| Steam library | `games`, `downloads`, `screenshots`, `proton prefix`, `saves backup` of three games, compared with the originals |
| Gateway | Deck to a container gateway over the restricted key: open, renewed past the lease end, `hide`, `server stop`, `down`, gateway lost while open |
| Containers | `docker` with `run`, `build`, `compose`, `logs -f`, Ctrl-C, exit codes, parallel calls and a cut connection, limits checked for containers and builds, a container unit adopted as a server |
| Agents | T3 Code service on loopback with T3 Connect signed in, `work`, a background job that survived a closed SSH connection, a dark screen and `play`, `down` afterwards |

## Simulated

- Failed display switch, display that stays dark, full disk, broken state file, reboot while dark.
- A stale timer cannot darken a recovered screen, duplicate requests run once.
- Battery at 12 percent saves and stops, a dock change, both volume buttons, a lost guard.
- The power button switches the screen and nothing else, a stuck Steam with a running game is only reported.
- Wake: packet bytes, interface choice, foreign network, host key error sends nothing, an
  unreachable Deck never opens a public route.
- KDE Plasma: display and brightness commands, session switch.
- Gateway installer: `scripts/test-gateway.sh`, 11 checks with real systemd, sshd and sudo in Debian.

## Only tested with fixtures

- `launch` and `stop` for a Steam game, `steam add <project>`, `saves restore`, `proton logs`,
  `uninstall`. They work on data nobody wanted to risk in this session.

## Needs a person at the Deck

1. Press the power button once while the screen is dark, or run `deckctl recover test`. Until a button
   has brought the screen back once, every dark session ends after 20 minutes on purpose.
2. `deckctl sleep`, then the power button. An earlier suspend of this Deck hung in the kernel, so the
   first try should not happen while friends play.
3. `deckctl wake setup`, then `deckctl wake test --i-can-press-the-button`. No wake has been tried. Wake over Wi-Fi
   depends on firmware and router, and `wake setup` changes one NetworkManager setting with a prompt.
4. `deckctl desktop` and back: closes the running game or program, so it needs consent.

## Blocked

| Item | Missing |
| --- | --- |
| Gateway on the real VPS | administrator access, see [docs/gateway.md](docs/gateway.md). Another always-on tunnel serves the world today, deckctl leaves it alone |
| Remote wake while away | an always-on machine at home, see [docs/wake.md](docs/wake.md) |
| A T3 thread on the Deck | Claude or Codex signed in on the Deck, then a thread started from the T3 client |
| Ethernet and dock tests | a dock with a network port |

## Known limits

- `docker -v` cannot mount folders of the Mac. Build scripts that mount their checkout need another way.
- The world's own configuration is not touched. If it runs without online authentication, a name can
  be claimed by anyone, so keep the whitelist and a login mod.
- After a timed restore the screen is on, but the hold stays until `deckctl down`.
- "Sleep" in Steam's power menu still leads to a black Steam while something holds the Deck awake. The
  power button, `play` and `recover` repair it.
- `bootstrap` does not replace a guard that is already running. The new one starts with the next session
  after `deckctl down`.
- FPS appears only when a game reports frames (MangoHud log). Otherwise it is shown as unknown.
- T3 schedules its own threads. deckctl only limits jobs it started itself.
- No license file yet.

## Undo

```sh
deckctl play && deckctl down          # visible, nothing held
deckctl bootstrap --rollback          # previous version on the Deck
deckctl uninstall --purge             # everything of deckctl on the Deck, backups stay
t3 uninstall                          # on the Deck: T3 Code
loginctl disable-linger               # on the Deck, only if nothing else needs it
```
