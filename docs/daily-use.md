# Daily use

Every command works from the Mac and, without network, in a terminal on the Deck. `--host <name>`
picks another machine, `--detach` returns as soon as the Deck has accepted a job.

## Host, play, stop

| You want to | Command |
| --- | --- |
| let friends play while the Deck lies dark on the desk | `deckctl host` (add `--wake` if it sleeps) |
| play on the Deck meanwhile | press the power button, or `deckctl play` |
| only switch the screen off again | press the power button |
| use the desktop meanwhile | `deckctl desktop` |
| only keep it awake and dark | `deckctl headless` |
| let agents work | `deckctl work` |
| end everything this session started | `deckctl down` |
| suspend now | `deckctl sleep`, refused while something needs the Deck |

`host` starts or reuses the world, waits until it really answers, checks the public address if one
is configured, and only then switches the screen off. If a step after the start fails, the world
keeps running and the result says what is missing.

Closing the laptop or losing the connection changes nothing. `deckctl logs --follow` attaches again.

`deckctl mode gaming|server|development|portable|media` are presets for `play`, `host minecraft`,
`work`, a battery-friendly handheld mode, and staying awake only while something plays.

## Look

`status`, `top`, `sensors`, `battery`, `storage`, `processes`, `fan monitor`, `doctor`, `jobs`.

## Minecraft

`deckctl mc status|players|stats|logs --follow|start|stop|restart|backup|backups|restore`

- `stop` and `restart` warn connected players and count down, 30 seconds by default.
- `backup` pauses saving, copies the world and resumes saving, the world stays online.
- `restore` unpacks into a separate folder and checks it. It never touches the live world.

`deckctl server <command> <name>` does the same for every other configured server.

## Files

```sh
deckctl push ./build/ deck:~/Games/test-build/
deckctl pull deck:~/Pictures/ ./pictures/
deckctl sync music                    # profile from the config, deletions need --yes
```

A trailing slash means "the content of this folder", as in rsync. `--dry-run` lists the changes.
To browse the Deck's files in Finder, install macFUSE and sshfs yourself and run
`sshfs deck@<deck>:/home/deck ~/mnt/deck`. deckctl does not install kernel extensions.

## Game development

```toml
[project.mygame]
host = "deck"
directory = "~/projects/mygame"      # source on the Mac
build = ["./build-linux.sh"]          # any command that creates `output`
output = "dist/linux"                 # what gets deployed
launch = ["./game.x86_64"]            # relative to the output
frame_log = "frames.csv"              # optional, if the game writes its own frame times
```

```sh
deckctl deploy mygame                # build, upload, verify checksums, activate atomically
deckctl deploy mygame --watch        # again after every change, a failed build changes nothing
deckctl deploy mygame --rev HEAD~1   # another revision from a temporary checkout
deckctl deploy mygame --rollback
deckctl run mygame                   # or: deckctl run ./build/game.x86_64
deckctl logs mygame --follow
deckctl stop mygame
deckctl benchmark mygame --duration 120
deckctl benchmark compare mygame HEAD~1 HEAD
deckctl capture                       # screenshot into ./captures
```

Frame times come from MangoHud or from the game's own `frame_log`. Without them there is no FPS
number. Gaming Mode only shows windows that Steam started, so add a project once with
`deckctl steam add mygame`, or run it `--in offscreen` to measure without the screen.

## Containers

`deckctl docker` runs the docker command of your Mac against Podman on the Deck. Docker Desktop does
not need to run, only its command line tools must be installed.

```sh
deckctl docker ps
deckctl docker run --rm -it debian:12 bash
deckctl docker build -t mytool .      # the folder comes from the Mac, the build runs on x86-64
deckctl docker compose up -d
```

- `-v ./folder:/data` names a folder on the Deck. A folder of the Mac cannot be mounted, use
  `deckctl push`, `docker cp` or a build instead.
- `-p 8080:80` opens the port to every network of the Deck. `-p 127.0.0.1:8080:80` keeps it private.
- All containers and builds together get a low CPU weight and at most half of the memory, so that
  games and servers keep running smoothly.
- Podman has no BuildKit, so builds use the classic builder and docker prints a deprecation note.
  `--secret` and `--ssh` need `DOCKER_BUILDKIT=1 deckctl docker build --load`, which runs BuildKit in
  a container of its own.
- Containers do not keep the Deck awake and do not start by themselves after a reboot.

For a container that should behave like a server, describe it on the Deck in
`~/.config/containers/systemd/web.container` and let deckctl adopt the unit:

```ini
[Quadlet]
# SteamOS never reaches the network target that Podman waits for, every start would lose 90 seconds.
DefaultDependencies=false

[Container]
Image=docker.io/library/nginx:stable
PublishPort=127.0.0.1:8080:80
```

```toml
[server.web]
kind = "command"
host = "deck"
unit = "web.service"
tcp = [8080]
```

After `deckctl bootstrap`, `deckctl server start web`, `stop`, `logs` and `deckctl host web` work as
for every other server. These containers run with normal priority.

## Steam

`games`, `launch <appid>`, `stop <appid>`, `downloads`, `screenshots`, `proton prefix <appid>`,
`proton logs <appid>`, `saves backup|list|restore <appid>`.

`launch` separates "Steam accepted the request" from "the game runs". `saves restore` first copies
the current saves, and refuses games with Steam Cloud unless you pass `--accept-cloud-conflict`.
