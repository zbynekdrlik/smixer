#!/usr/bin/env bash
# Installs the newest release of smixer when there is one: smixer-update.timer
# runs it at night, the file /var/lib/smixer/update.off stops that.
set -euo pipefail

releases="${SMIXER_RELEASES:-https://github.com/zbynekdrlik/smixer/releases}"
current="$(cat /opt/smixer/current/version.txt)"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
cd "$work"
curl -fsSL --retry 3 --max-time 60 -o SHA256SUMS "$releases/latest/download/SHA256SUMS"
name="$(grep -oE 'smixer-linux-[0-9]+\.[0-9]+\.[0-9]+\.tar\.gz$' SHA256SUMS)"
version="${name#smixer-linux-}"
version="${version%.tar.gz}"
[ "$version" != "$current" ] || exit 0
[ "$(printf '%s\n' "$current" "$version" | sort -V | tail -1)" = "$version" ] || exit 0
if [ "$(cat /var/lib/smixer/failed.txt 2> /dev/null)" = "$version" ]; then
  echo "smixer: $version did not run here before and is not tried again"
  exit 0
fi

# Slowly: the sound of the mix comes over the same network card.
curl -fsSL --retry 3 --limit-rate 2M --max-time 600 -o "$name" "$releases/download/v$version/$name"
grep -F "  $name" SHA256SUMS | sha256sum --check --quiet
mkdir package
tar --no-same-owner -xf "$name" -C package
package/install.sh
