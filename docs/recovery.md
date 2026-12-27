# Recovery

Work through this list from the top. The first four need no Mac and no network.

1. **Press the power button.** Works while something keeps the Deck awake. Servers and jobs keep
   running, and so does the hold. The next press switches the screen off again. A long press opens
   Steam's power menu.
2. **Hold Volume Up and Volume Down together for two seconds.** Also works in every session, and ends
   the headless hold as well.
3. **Wait.** Until a button has brought the screen back once, every dark session ends by itself after
   20 minutes. During the switch itself the limit is 45 seconds. The Deck stays awake,
   only the screen comes back.
4. **Hold the power button for ten seconds** as the last resort. This is a hard power-off, the world
   loses what it had not saved yet.
5. From the Mac: `deckctl play`, or `deckctl recover` if that fails. `recover` ignores config, saved
   state, a full disk and running jobs. It stops deckctl's own transitions (a running backup or
   benchmark continues), switches the screen on and raises a brightness that is almost zero.
6. If `deckctl` itself is broken: `deckctl ssh`, then on the Deck

   ```sh
   systemctl --user stop 'deckctl-hold-*' 'deckctl-guard*' 'deckctl-restore-*'
   gamescopectl drm_sleep_internal_screen 0     # always with the value, without it the panel turns on too
   ```

## Test it

`deckctl recover test`, or "Recovery, Test the way back" in Deck Control. The screen goes dark for
30 seconds. Press the power button. The result says whether a button or the timer brought it back.

## The screen is on but black

Steam goes black before it asks for a suspend and stays black until the Deck wakes up. If a sleep hold
refuses the suspend, nothing wakes up. The panel has power, so `status` calls the screen on.

deckctl therefore pauses `steamos-powerbuttond.service` while something holds the Deck awake, and
answers the power button itself. It is started again when the last hold ends, and also if deckctl
crashes. "Sleep" in Steam's own power menu still leads to the black screen during a session.

The power button, `deckctl play` and `deckctl recover` detect this state and restart Steam. Servers
keep running, Steam may ask for its PIN. With a game running, they only report it, because the
restart would end the game: quit it first. `deckctl doctor` lists the state as `steam.screen`.

## The Deck does not sleep

`deckctl status` lists every hold with its owner and reason. `deckctl down` releases deckctl's own.
If Steam is set to "Suspend when plugged in: never", the Deck stays awake on AC without any hold.

## "failed units" in doctor

`deckctl ssh -- systemctl --user status <unit>` shows why. If nothing needs the unit any more, clear
the mark with `deckctl ssh -- systemctl --user reset-failed <unit>`.
`podman-user-wait-network-online.service` fails when a container unit lacks
`DefaultDependencies=false`, see [daily use](daily-use.md#containers).

## A bad update

`deckctl bootstrap --rollback` activates the previous release after a self-test. A damaged state file
is treated as empty. A damaged `history.db` only affects `benchmark list` and `compare`.

## Battery

On battery for more than a minute: no new agent jobs. At 12 percent: worlds that deckctl started are
saved and stopped, all holds end, SteamOS may suspend. Worlds that ran before the session are saved
but keep running.
