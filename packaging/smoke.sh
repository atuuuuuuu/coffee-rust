#!/usr/bin/env bash
# Edit and export a small video with the packaged app: smoke.sh <coffee> <ffmpeg>
set -euo pipefail
t="$(mktemp -d)"
command -v cygpath > /dev/null && t="$(cygpath -m "$t")"
"$2" -v error -f lavfi -i testsrc2=size=640x360:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 3 -c:v mpeg4 -q:v 3 -c:a aac "$t/clip.mp4"
"$1" --selftest "$t/clip.mp4" "$t/out.mp4"
test -s "$t/out.mp4"
"$2" -v error -xerror -i "$t/out.mp4" -map 0:v:0 -map 0:a:0 -f null -
echo "export works"
