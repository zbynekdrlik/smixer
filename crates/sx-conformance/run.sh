#!/usr/bin/env bash
# Tests smixer against fohmixer: its hub, built from the revision in Cargo.lock,
# and its simulator of Ableton Live. The first run builds the hub, which takes
# minutes; it stays in target/fohmixer (or in the folder $FOHMIXER), in a folder
# of its own for each revision. With --revision it only says which one that is.
set -euo pipefail
cd "$(dirname "$0")/../.."

source="$(sed -n 's/^source = "git+\(.*fohmixer?tag=.*\)"$/\1/p' Cargo.lock)"
if ! [[ "$source" =~ ^(https://[^?]+)\?tag=([^#]+)#([0-9a-f]{40})$ ]]; then
  echo "Cargo.lock names no single fohmixer: $source" >&2
  exit 1
fi
url="${BASH_REMATCH[1]}" tag="${BASH_REMATCH[2]}" revision="${BASH_REMATCH[3]}"
if [ "${1:-}" = "--revision" ]; then
  echo "$revision"
  exit
fi

at="${FOHMIXER:-$PWD/target/fohmixer}/$revision"
if [ ! -x "$at/fohmixer-hub" ]; then
  # What a run left that was broken off.
  rm -rf "$at"
  git clone --quiet --depth 1 --branch "$tag" "$url" "$at"
  cloned="$(git -C "$at" rev-parse HEAD)"
  if [ "$cloned" != "$revision" ]; then
    echo "the tag $tag is $cloned now, not $revision" >&2
    exit 1
  fi
  # The hub wants its page, which nobody opens here.
  mkdir -p "$at/crates/fohmixer-ui/dist"
  echo placeholder > "$at/crates/fohmixer-ui/dist/index.html"
  (cd "$at" && CARGO_TARGET_DIR="$at/target" CARGO_PROFILE_DEV_DEBUG=0 \
    cargo build --locked -p fohmixer-hub --bin fohmixer-hub)
  mv "$at/target/debug/fohmixer-hub" "$at/fohmixer-hub"
  rm -rf "$at/target"
fi

# As the tests are built, for speed: they play in real time, so one at a time.
cargo build --locked --profile test -p sx-mixer -p sx-server --bins --example rehearsal
FOHMIXER_BUILT="$at" cargo test --locked -p sx-conformance --features fohmixer -- --test-threads 1 "$@"
