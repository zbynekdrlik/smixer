#!/usr/bin/env bash
# Installs smixer from the folder this script is in, or changes to its version.
# As root, on Ubuntu 24.04 or newer, with the site file in its place:
#
#   /opt/smixer/app/<version>  the programs of a version
#   /opt/smixer/current        the version that is started next
#   /opt/smixer/wine           Wine, which runs the plug-ins' racks
#   /var/lib/smixer/site       the site file (site.toml) and the plug-ins' settings
#   /var/lib/smixer/data       what was set, the PIN and the logins
#   /var/lib/smixer/logs       what the programs say
#   /var/lib/smixer/wine       the disk C: of the plug-ins
#
# An engine that runs is left alone: its new version begins when somebody asks
# for it on the page, or with its next start. When the new server does not
# answer, the version before is put back.
set -euo pipefail
umask 022

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
opt=/opt/smixer
var=/var/lib/smixer
units=(smixer-display.service smixer-engine.service smixer-server.service smixer-update.service smixer-update.timer)
# What Wine and the display need of the system, and the package that has it.
needs=(Xvfb=xvfb curl=curl xz=xz-utils pkill=procps libfreetype.so.6=libfreetype6 libfontconfig.so.1=libfontconfig1
  libgnutls.so.30=libgnutls30 libX11.so.6=libx11-6 libXext.so.6=libxext6 libXrandr.so.2=libxrandr2
  libXcomposite.so.1=libxcomposite1 libXcursor.so.1=libxcursor1 libXi.so.6=libxi6 libXrender.so.1=libxrender1
  libXfixes.so.3=libxfixes3 libXinerama.so.1=libxinerama1 libGL.so.1=libgl1 libEGL.so.1=libegl1)

say() { echo "smixer: $*"; }

version_of() {
  local version
  version="$(cat "$1/version.txt")"
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { say "'$version' in $1 is no version" >&2; return 1; }
  echo "$version"
}

# The version `current` leads to; nothing before the first installation.
current() { [ ! -L $opt/current ] || basename "$(readlink $opt/current)"; }

# The port of the page: `port` in the section [server] of the site file.
port() {
  awk -F '[][ \t=]+' '/^[ \t]*\[/ { of = $2 }
    of == "server" && /^[ \t]*port[ \t]*=/ { sub(/^[ \t]*port[ \t]*=[ \t]*/, ""); port = $0 + 0 }
    END { print port ? port : 8490 }' $var/site/site.toml
}

# Whether the server of the version $1 answers within a minute.
answers() {
  local end=$((SECONDS + 60)) port process
  port="$(port)"
  while [ $SECONDS -lt $end ]; do
    process="$(systemctl show -P MainPID smixer-server.service)"
    if [ "$process" != 0 ] && [ "$(readlink "/proc/$process/cwd")" = "$opt/app/$1" ] \
      && curl -fsS --max-time 3 "http://127.0.0.1:$port/api/status" 2> /dev/null | grep -q '"app":"smixer"'; then
      return 0
    fi
    sleep 0.5
  done
  return 1
}

# Has everything but a running engine change to the version $1.
use() {
  local app="$opt/app/$1"
  ln -sfn "$app" $opt/next
  mv -T $opt/next $opt/current
  for unit in "${units[@]}"; do install -m 644 "$app/$unit" "/etc/systemd/system/$unit"; done
  systemctl daemon-reload
  systemctl enable --quiet smixer-display.service smixer-engine.service smixer-server.service smixer-update.timer
  systemctl start smixer-display.service smixer-update.timer
  systemctl restart smixer-server.service
  systemctl start --no-block smixer-engine.service
  answers "$1"
}

[ "$(id -u)" = 0 ] || { say "this needs root" >&2; exit 1; }
[ -f $var/site/site.toml ] || { say "there is no site file: $var/site/site.toml" >&2; exit 1; }
version="$(version_of "$here")"
before="$(current)"
say "installing $version over '$before'"

missing=()
libraries="$(ldconfig -p)"
for need in "${needs[@]}"; do
  thing="${need%=*}"
  case "$thing" in
    *.so.*) grep -qF "$thing (" <<< "$libraries" || missing+=("${need#*=}") ;;
    *) command -v "$thing" > /dev/null || missing+=("${need#*=}") ;;
  esac
done
if [ ${#missing[@]} != 0 ]; then
  apt-get -qq update
  DEBIAN_FRONTEND=noninteractive apt-get -qq install --no-install-recommends "${missing[@]}" > /dev/null
fi

id smixer > /dev/null 2>&1 || useradd --system --user-group --home-dir $var --shell /usr/sbin/nologin smixer
install -d -m 755 $opt $opt/app $opt/wine
install -d -m 750 -o smixer -g smixer $var $var/site $var/data $var/logs
chown -R smixer:smixer $var/site

# Beside the others. A file of a program that runs is not written over: the new
# one takes its name.
app="$opt/app/$version"
install -d -m 755 "$app"
[ "$here" = "$app" ] || cp -r --remove-destination --no-preserve=ownership "$here"/. "$app"
wine="$("$app/get-wine.sh" $opt/wine)"
ln -sfn "$wine" "$app/wine"
if [ ! -d $var/wine ]; then
  say "making the plug-ins' disk"
  # It has its name when it is whole. One that was begun is made anew.
  rm -rf -- $var/wine.new
  install -d -m 750 -o smixer -g smixer $var/wine.new
  # Without a display: there is nothing to see. Neither .NET nor a browser.
  on_it() {
    (cd / && runuser -u smixer -- env -u DISPLAY HOME=$var WINEPREFIX=$var/wine.new "WINEDLLOVERRIDES=mscoree=;mshtml=" "$@")
  }
  { on_it "$wine/bin/wineboot" --init && on_it "$wine/bin/wineserver" --wait; } > $var/logs/wine.log 2>&1 \
    || { say "Wine does not run here:" >&2; tail -n 20 $var/logs/wine.log >&2; exit 1; }
  mv -T $var/wine.new $var/wine
fi

if ! use "$version"; then
  say "$version does not run" >&2
  if [ -n "$before" ] && [ "$before" != "$version" ]; then
    # The one before runs here, so it is the version: no update tries it again.
    use "$before" && say "$before is back" >&2 && echo "$version" > $var/failed.txt
  fi
  exit 1
fi

# The versions nobody needs: not these two, and not the one the engine began with.
engine="$(systemctl show -P MainPID smixer-engine.service)"
used="$(readlink "/proc/$engine/cwd" || true)"
for folder in "$opt"/app/*; do
  case "$folder" in "$app" | "$opt/app/$before" | "$used") ;; *) rm -rf -- "$folder"; say "$(basename "$folder") is removed" ;; esac
done
for folder in "$opt"/wine/*; do
  readlink "$opt"/app/*/wine | grep -qxF "$folder" || rm -rf -- "$folder"
done
say "$version is installed"
