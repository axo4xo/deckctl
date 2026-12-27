# Wake

`deckctl wake` first tries to log in. Only when nothing answers does it send a magic packet
(102 bytes, UDP port 9, to the broadcast address of the home network). It reports success only after
a verified SSH login on the right machine. Host key and login errors never lead to a packet.

## Set it up

```sh
deckctl wake doctor                             # adapters, driver support, what is missing
deckctl wake setup --interface wlan0 --dry-run
deckctl wake setup --interface wlan0            # add --reconnect to apply it now
deckctl wake test --i-can-press-the-button      # suspends the Deck and wakes it once
deckctl wake restore                            # the original values come back
```

`setup` changes one NetworkManager connection and stores the old value first. `--reconnect` drops
Wi-Fi for a moment, so connected players lose the connection.

`test` needs a person next to the Deck, because a wake that fails can only be fixed by the power
button. It counts kernel suspends before and after, so "never slept" cannot look like success.

Wi-Fi and dock Ethernet are separate paths with separate results. Suspend and shutdown are too:
these trials cover suspend only. After a shutdown, expect to need the power button.

## Away from home

The Mac sends packets only when it is on the configured home network: same subnet and same router.
Everywhere else it needs a relay, an always-on machine at home that you already own. deckctl never
opens a wake port to the internet.

On the relay:

1. Install the Linux build as `~/.local/bin/deckctl` (x86-64, glibc 2.31 or newer).
2. Copy [`deploy/wake-relay/relay-config.toml`](../deploy/wake-relay/relay-config.toml) to
   `~/.config/deckctl/config.toml` and fill in the `[host.deck.wake]` values from the Mac.
3. Add the line from [`deploy/wake-relay/authorized_keys`](../deploy/wake-relay/authorized_keys) with a
   key that is used for nothing else.

On the Mac, set `relay_ssh = "<alias>"` in `[host.deck.wake]`. The key can only trigger the packet
for the Deck pinned on the relay. It cannot choose a target, open a shell or forward a port. Reach the
relay through Tailscale or WireGuard, not through a port on your router.
