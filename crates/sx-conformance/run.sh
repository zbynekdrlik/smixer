#!/usr/bin/env bash
# Tests smixer against fohmixer: its hub, built from the tag that Cargo.toml
# names, and its simulator of Ableton Live. The first run builds the hub, which
# takes minutes; it stays in target/ (or in the folder $FOHMIXER) for the next.
# With --tag it only says which fohmixer that is.
set -euo pipefail
cd "$(dirname "$0")/../.."

tag="$(sed -n 's/^fohmixer-proto = .*tag = "\([^"]*\)".*/\1/p' Cargo.toml)"
[ -n "$tag" ] || { echo "Cargo.toml names no tag of fohmixer" >&2; exit 1; }
if [ "${1:-}" = "--tag" ]; then
  echo "$tag"
  exit
fi
at="${FOHMIXER:-$PWD/target/fohmixer-$tag}"
if [ ! -x "$at/fohmixer-hub" ]; then
  rm -rf "$at"
  git clone --quiet --depth 1 --branch "$tag" https://github.com/zbynekdrlik/fohmixer "$at"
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
FOHMIXER="$at" cargo test --locked -p sx-conformance --features fohmixer -- --test-threads 1 "$@"
