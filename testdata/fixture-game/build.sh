#!/bin/bash
# "Builds" the fixture into dist/linux.
set -euo pipefail
cd "$(dirname "$0")"
rm -rf dist && mkdir -p dist/linux/data
cp game.sh dist/linux/ && chmod +x dist/linux/game.sh
echo "fixture game" > dist/linux/data/greeting.txt
