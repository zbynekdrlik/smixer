#!/usr/bin/env bash
# get-wine.sh <folder>: the Wine that smixer is tested with, in <folder>/<version>.
# It prints that place. CI takes it from here too.
set -euo pipefail

version=12.0-rc2
sum=f4b0b25f0814bbef17e272bca8bb689629540927802cfaef94675b9395233421

folder="$1/$version"
if [ ! -x "$folder/bin/wine" ]; then
  mkdir -p "$1"
  work="$(mktemp -d -p "$1")"
  trap 'rm -rf -- "$work"' EXIT
  name="wine-$version-amd64-wow64"
  # Slowly: the sound of the mix may come over the same network card.
  curl -fsSL --retry 3 --limit-rate "${RATE:-2M}" -o "$work/wine.tar.xz" \
    "https://github.com/Kron4ek/Wine-Builds/releases/download/$version/$name.tar.xz"
  echo "$sum  $work/wine.tar.xz" | sha256sum --check --quiet
  tar --no-same-owner -xf "$work/wine.tar.xz" -C "$work"
  chmod -R go+rX "$work/$name"
  mv -T "$work/$name" "$folder"
fi
echo "$folder"
