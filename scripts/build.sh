#!/bin/bash
# Reproducible release builds for this Mac and for the Deck and VPS.
# Usage: scripts/build.sh [--install]
set -euo pipefail
cd "$(dirname "$0")/.."

# Homebrew's cargo has no Linux standard library, so use the rustup toolchain for both targets.
export PATH="$(dirname "$(rustup which cargo --toolchain stable)"):$HOME/.cargo/bin:$PATH"
commit=$(git rev-parse --short=12 HEAD 2>/dev/null || echo uncommitted)
[ -n "$(git status --porcelain 2>/dev/null)" ] && commit=$commit-dirty
export DECKCTL_COMMIT=$commit

mac=aarch64-apple-darwin
linux=x86_64-unknown-linux-gnu
glibc=2.31 # keep in step with GLIBC in src/setup/bootstrap.rs

rustup target add --toolchain stable $linux >/dev/null 2>&1
# rustup's rust-objcopy cannot find its LLVM library on macOS, so strip with Apple's tool instead.
CARGO_PROFILE_RELEASE_STRIP=none cargo build --locked --release --target $mac
strip -x target/$mac/release/deckctl
cargo zigbuild --locked --release --target $linux.$glibc

for target in $mac $linux; do
  mkdir -p dist/$target
  cp target/$target/release/deckctl dist/$target/deckctl
done
(cd dist && shasum -a 256 */deckctl | tee SHA256SUMS)

if [ "${1:-}" = --install ]; then
  data=${XDG_DATA_HOME:-$HOME/.local/share}/deckctl
  mkdir -p ~/.local/bin "$data/$linux"
  # Replace by rename: overwriting a running signed binary makes macOS kill the next start.
  for pair in "dist/$mac/deckctl:$HOME/.local/bin/deckctl" "dist/$linux/deckctl:$data/$linux/deckctl"; do
    cp "${pair%%:*}" "${pair#*:}.new"
    mv -f "${pair#*:}.new" "${pair#*:}"
  done
  echo "installed ~/.local/bin/deckctl ($commit)"
fi
