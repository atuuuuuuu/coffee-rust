#!/usr/bin/env bash
# Builds the small static ffmpeg that ships inside Coffee.app (macOS only).
# LGPL build: no --enable-gpl, no --enable-nonfree, no external codec libraries.
# Output: vendor/ffmpeg/{ffmpeg,LICENSE.txt,COPYING.LGPLv2.1,LICENSE.md}
set -euo pipefail

ver=8.0
url="https://ffmpeg.org/releases/ffmpeg-$ver.tar.xz"
# No checksum is pinned: the tarball could not be fetched when this script was
# written, so there was no real value to record. The download is only protected
# by HTTPS. To pin it, check the tarball against ffmpeg.org's .asc signature and
# set FFMPEG_SHA256 (or put the value here).
sha="${FFMPEG_SHA256:-}"

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/vendor/ffmpeg"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

curl -fL --retry 3 --proto '=https' -o "$work/ffmpeg.tar.xz" "$url"
if [ -n "$sha" ]; then
  echo "$sha  $work/ffmpeg.tar.xz" | shasum -a 256 -c -
else
  echo "warning: ffmpeg tarball checksum not verified"
  shasum -a 256 "$work/ffmpeg.tar.xz"
fi
mkdir "$work/src"
tar -xf "$work/ffmpeg.tar.xz" -C "$work/src" --strip-components=1

export MACOSX_DEPLOYMENT_TARGET=12.0
# All native decoders, demuxers, parsers, muxers and filters stay in. Only the
# encoders, protocols and devices are narrowed.
# AV1 has no native software decoder in FFmpeg: it needs VideoToolbox on a chip
# with AV1 hardware (M3 or newer) and `-hwaccel videotoolbox`.
flags=(
  --disable-autodetect
  --enable-static
  --disable-shared
  --disable-debug
  --disable-doc
  --disable-ffplay
  --disable-ffprobe
  --disable-network
  --enable-videotoolbox
  --enable-audiotoolbox
  --enable-zlib
  --disable-encoders
  "--enable-encoder=h264_videotoolbox,hevc_videotoolbox,aac,png,mjpeg,rawvideo,wrapped_avframe,pcm_s16le,pcm_s16be,pcm_s24le,pcm_f32le"
  --disable-protocols
  "--enable-protocol=file,pipe"
  --disable-indevs
  --enable-indev=lavfi
  --disable-outdevs
  --extra-cflags=-mmacosx-version-min=12.0
  --extra-ldflags=-mmacosx-version-min=12.0
)

cd "$work/src"
./configure "${flags[@]}"
make -j"$(sysctl -n hw.ncpu)" ffmpeg

mkdir -p "$out"
cp ffmpeg COPYING.LGPLv2.1 LICENSE.md "$out/"
strip -x "$out/ffmpeg"
{
  echo "FFmpeg $ver, used by Coffee as a separate program."
  echo "Licence: LGPL 2.1 or later (see COPYING.LGPLv2.1)."
  echo "Source, unmodified: $url"
  echo
  echo "Configure line:"
  printf './configure'
  printf ' %q' "${flags[@]}"
  echo
} > "$out/LICENSE.txt"

encoders="$("$out/ffmpeg" -hide_banner -encoders)"
for e in h264_videotoolbox hevc_videotoolbox aac png rawvideo pcm_s16le; do
  grep -qw "$e" <<<"$encoders" || { echo "missing encoder: $e" >&2; exit 1; }
done
# Anything outside the system folders would be missing on a user's Mac.
if otool -L "$out/ffmpeg" | tail -n +2 | grep -vE '^[[:space:]]+(/usr/lib/|/System/)'; then
  echo "ffmpeg links to a non-system library" >&2
  exit 1
fi
ls -lh "$out/ffmpeg"
