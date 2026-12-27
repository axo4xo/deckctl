# Agents and T3 Code

deckctl reads T3 Code only through its documented command line. It never edits T3's database, never
ends a thread to change a mode, and does not control jobs that were started elsewhere.

## T3 Code on the Deck

T3's installer needs no sudo and no Node, verifies checksums and writes to `~/.t3` and `~/.local/bin`:

```sh
deckctl bootstrap --linger            # the service needs lingering
deckctl ssh
curl -fsSL https://t3.codes/install.sh -o install.sh && less install.sh && sh install.sh
mkdir -p ~/.t3 && echo 'T3CODE_HOST=127.0.0.1' >> ~/.t3/service.env   # no port in the network
t3 up --connect --no-lan              # prints a link, sign in on any device
t3 environment name "Steam Deck"
```

`deckctl t3 doctor` then checks the service, Connect, LAN access, and whether Git and the provider
command run without a terminal. Set the environment to **Manual only** under Settings, Environments,
Load balancing, so that ordinary threads do not land on a gaming handheld.

T3 is optional. A free T3 Connect account can hold three machines.

## Background jobs that deckctl starts

```sh
deckctl agents enable
deckctl agents deploy --directory '~/work/demo' -- ./task.sh
deckctl agents status
deckctl agents logs <unit> --follow
deckctl agents drain                  # running jobs finish, new ones are refused
```

A job is accepted only on AC, without a running game, with 2 GiB of free memory, enough battery and
fewer than `max_jobs` running. It runs as a systemd unit with low CPU and I/O weight and a memory
limit, so it survives a closed laptop, `play` and a lost connection.

## One task, three machines

A workflow that keeps every role in its own checkout:

1. The Mac implements in a worktree and commits.
2. The VPS reviews the commit in a second worktree. It needs no Deck and no Mac to be awake.
3. The Deck runs the build: `deckctl deploy <project> --rev <commit> --run`, then `benchmark`.

Start these as separate T3 threads with the machine chosen by hand. deckctl does not start paid
agents on its own.
