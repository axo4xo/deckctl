#!/bin/bash
# Stands in for a real game: draws a Vulkan cube until it is stopped.
cd "$(dirname "$0")" && cat data/greeting.txt
exec vkcube "$@"
