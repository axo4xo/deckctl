# Public address through a VPS

The home connection has no public IPv4 address, so friends connect to a small server that forwards
to the Deck through a private network (Tailscale or WireGuard).

There are two ways to use it:

- **A route that someone else manages.** Set `public_address` and leave `public = false`. deckctl
  checks the address on every `host` and never opens or closes anything.
- **A route that deckctl manages.** Set `public = true`. The route exists only while the Deck renews
  its lease every 35 seconds. If the Deck disappears, the gateway closes it within about two minutes.

## Set up a managed route

```sh
deckctl connect deck --gateway deckctl-gw@<public address>
deckctl bootstrap
deckctl net setup       # creates the Deck's key and prints the exact commands and ports
```

The printed commands are for the administrator of the gateway. The script there installs:

- a login `deckctl-gw` whose key can run exactly one command, without shell or port forwarding
- one sudo rule for that command, no other rights
- `/etc/deckctl/gateway.toml`, the list of routes the Deck may open
- one socket and one service per route (TCP, IPv4 only), closed after a reboot
- a timer that closes routes whose lease ended or that you removed from the list

It does not change `sshd_config`, the firewall or any other service, and it refuses a port that is
already in use. Allow the port in the firewall yourself. UDP needs a unit of your own, listed in the
policy file.

Then `deckctl net expose <server>`, `net hide <server>`, `net status`, `net test`.

## What to know before you share an address

- Players see only the address of the gateway. The server sees only the gateway's private address for
  every player, so ban names, not IP addresses.
- Only configured ports are forwarded. SSH, RCON, T3 and dashboards are never offered.
- Use `online-mode=true` and a whitelist. With `online-mode=false` anyone can claim a friend's name,
  and only an extra login plugin protects the account.
- The Deck's own port also listens in the home network. Bind it to the private address
  (`server-ip=` in `server.properties`) if other people use that network.
- `tailscale ping <deck>` on the gateway should say "via <address>:<port>". "via DERP" means a relay
  with much more latency.
