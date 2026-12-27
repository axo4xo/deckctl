# Recovery

Work through this list from the top. The first three need no Mac and no network.

1. **Hold Volume Up and Volume Down together for two seconds.** Works while a session is active, in
   Gaming Mode and on the desktop. Servers and jobs keep running.
2. **Wait.** Until `deckctl recover test` has proven the gesture once, every dark session ends by
   itself after 20 minutes. During the switch itself the limit is 45 seconds. The Deck stays awake,
   only the screen comes back.
3. **Hold the power button for ten seconds** as the last resort. This is a hard power-off, the world
   loses what it had not saved yet.
4. From the Mac: `deckctl play`, or `deckctl recover` if that fails. `recover` ignores config, saved
   state, a full disk and running jobs. It stops deckctl's own transitions (a running backup or
   benchmark continues), switches the screen on and raises a brightness that is almost zero.
5. If `deckctl` itself is broken: `deckctl ssh`, then on the Deck

   ```sh
   systemctl --user stop 'deckctl-hold-*' 'deckctl-guard*' 'deckctl-restore-*'
   gamescopectl drm_sleep_internal_screen 0     # always with the value, without it the panel turns on too
   ```

## Test it

`deckctl recover test`, or "Recovery, Test the way back" in Deck Control. The screen goes dark for
30 seconds. Press the gesture. The result says whether the buttons or the timer brought it back.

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
