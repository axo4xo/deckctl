# Lets user services outlive a login session. Remembers whether deckctl turned it on.
set -euo pipefail
marker=$HOME/.local/state/deckctl/linger-was-off
now=$(loginctl show-user "$(id -un)" -p Linger --value)
case $1 in
  enable)
    [ "$now" = yes ] && { echo "already on"; exit 0; }
    mkdir -p "${marker%/*}" && touch "$marker"
    loginctl enable-linger
    ;;
  restore)
    [ -e "$marker" ] || { echo "left unchanged"; exit 0; }
    loginctl disable-linger && rm -f "$marker"
    ;;
esac
echo "linger is $(loginctl show-user "$(id -un)" -p Linger --value), was $now"
