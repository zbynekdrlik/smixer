#!/usr/bin/env bash
# test-install.sh <package> <plug-in>: installs smixer on a computer that is
# thrown away afterwards (a CI runner), with its real services, and changes its
# version in every way there is. As root.
set -euo pipefail

package="$(realpath "$1")"
plugin="$(realpath "$2")"
api=http://127.0.0.1:8490/api
var=/var/lib/smixer
work="$(mktemp -d)"

show_logs() {
  systemctl status --no-pager 'smixer-*' || true
  journalctl --no-pager -o cat -u 'smixer-*' | tail -60 || true
  tail -n 60 $var/logs/* || true
}
trap '[ $? = 0 ] || show_logs; rm -rf -- "$work"' EXIT

is() { # what it is that must be true, and how that is seen
  local what="$1"
  shift
  "$@" || { echo "NOT TRUE: $what"; exit 1; }
  echo "ok: $what"
}

comes() { # what must be true within a minute
  local what="$1" end=$((SECONDS + 60))
  shift
  until "$@" > /dev/null 2>&1; do
    [ $SECONDS -lt $end ] || { echo "WAITED IN VAIN: $what"; exit 1; }
    sleep 0.3
  done
  echo "ok: $what"
}

refused() { ! "$@"; }
status() { curl -fsS --max-time 3 $api/status | jq -e "$1"; }
main() { systemctl show -P MainPID "smixer-$1.service"; }
runs() { [ "$(main "$1")" != 0 ]; }
another() { runs "$1" && [ "$(main "$1")" != "$2" ]; }
version_of() { basename "$(readlink "/proc/$(main "$1")/cwd")"; }
is_of() { [ "$(version_of "$1")" = "$2" ]; }
current() { basename "$(readlink /opt/smixer/current)"; }
# The rack of the only chain. The plug-ins' own process has the same name and is
# not the engine's child; it outlives a rack that is killed for a moment.
rack() { pgrep -P "$(main engine)" -f 'smixer-engine\.exe'; }
# The chain has its plug-in: the mixer runs, which has its device then, and says
# nothing against it. It says so once a second, so one look may see what was.
well() { rack && status '.dante_device != null and (.problems | any(test("the plug-ins of")) | not)'; }
plays() { well && sleep 1.5 && well; }
# The unit's program sees no graphics card, and has no driver of one.
draws_in_memory() {
  local process
  process="$(main "$1")"
  [ ! -e "/proc/$process/root/$card" ] && ! grep -qE 'lib(EGL|GLX_|gallium)' "/proc/$process/maps"
}
crashes() { cat $var/logs/engine.*.log | grep -c crashed || true; }
plays_in_another() { plays && [ "$(rack)" != "$1" ]; }

# The same programs as another version.
another_package() {
  cp -r "$package" "$work/$1"
  echo "$1" > "$work/$1/version.txt"
  echo "$work/$1"
}

# This computer may have no graphics card: something in its place.
card=/dev/dri/smixer-test
mkdir -p /dev/dri
mknod -m 666 $card c 1 3

mkdir -p $var/site /etc/systemd/system/smixer-engine.service.d
# The engine's Dante device stays on this computer.
printf '[Service]\nEnvironment=DSTACK_TEST_LOOPBACK=1\n' > /etc/systemd/system/smixer-engine.service.d/test.conf
cp "$plugin" $var/site/astack-testplug.vst3
cat > $var/site/site.toml << 'SITE'
[mixer]
rate = 96000
total_ms = 500.0
[[mixer.submaster]]
id = "speech"
name = "Speech"
[[mixer.strip]]
id = "voice"
name = "Voice"
submaster = "speech"
[[mixer.strip.insert]]
kind = "plugins"
[[mixer.strip.insert.plugin]]
file = "astack-testplug.vst3"
[[mixer.strip.source]]
id = "cable"
name = "Cable"
channels = ["Voice"]

[computer]
rack = ["chrt", "--idle", "0", "wine/bin/wine", "windows/smixer-engine.exe"]

[dante]
name = "smixer-ci"
state = "smixer-ci.toml"
address = "127.0.0.1"
[[dante.receive]]
label = "Voice"
source = "Voice@nobody"
[[dante.transmit]]
label = "Stream L"
[[dante.transmit]]
label = "Stream R"

[server]
port = 8490
SITE

echo '=== The first installation'
version="$(cat "$package/version.txt")"
RATE=100M "$package/install.sh"
is 'the version is the current one' test "$(current)" = "$version"
comes 'the engine is there and switched on' status ".engine_version == \"$version\" and .state == \"on\""
is 'the server has the version of the package' status ".version == \"$version\""
comes 'the plug-in plays in a rack under Wine' plays
is 'the mixer and its plug-ins leave the graphics card to others' draws_in_memory engine
is 'and so does the display' draws_in_memory display
is 'nobody but smixer reads what was set' test "$(stat -c '%U %a' $var/data)" = 'smixer 750'
is 'the programs are not its own to change' refused runuser -u smixer -- touch /opt/smixer/current/x
is 'the server carries its page' grep -q sx-ui <(curl -fsS http://127.0.0.1:8490/)

echo '=== What ends is started again'
before="$(main engine)"
kill -KILL "$before"
comes 'there is another engine' another engine "$before"
comes 'with the plug-in' plays
before="$(rack)"
kill -KILL "$before"
comes 'the plug-in plays in another rack' plays_in_another "$before"
before="$(main display)"
kill -KILL "$before"
comes 'there is another display' another display "$before"
comes 'and the plug-in on it' plays

echo '=== A new version leaves the engine alone'
engine="$(main engine)"
server="$(main server)"
"$(another_package 99.0.0)/install.sh"
is 'the engine is the one from before' test "$(main engine)" = "$engine"
is 'the server is a new one' another server "$server"
is 'of the new version' is_of server 99.0.0
is 'the engine is not' is_of engine "$version"
comes 'the new server has the engine' plays
before="$(rack)"
kill -KILL "$before"
comes 'the plug-in plays in a rack it starts now' plays_in_another "$before"
is 'which is of its own version' grep -qF "/opt/smixer/app/$version/windows/" "/proc/$(rack)/maps"
kill -KILL "$engine"
comes 'the next engine is of the new version' is_of engine 99.0.0
comes 'and plays' plays

echo '=== A version that does not run'
broken="$(another_package 99.0.1)"
cp /usr/bin/false "$broken/smixer-server"
is 'it is refused' refused "$broken/install.sh"
is 'the version before is the current one' test "$(current)" = 99.0.0
is 'and its server runs' is_of server 99.0.0
is 'and it is noted' test "$(cat $var/failed.txt)" = 99.0.1

echo '=== A release'
web="$work/web"
mkdir -p "$web/latest/download"
release() {
  mkdir -p "$web/download/v$1"
  tar -C "$(another_package "$1")" -czf "$web/download/v$1/smixer-linux-$1.tar.gz" .
  (cd "$web/download/v$1" && sha256sum "smixer-linux-$1.tar.gz") > "$web/latest/download/SHA256SUMS"
}
export SMIXER_RELEASES="file://$web"
rm -r "$work/99.0.1"
release 99.0.1
/opt/smixer/current/update.sh
is 'one that did not run is not tried again' test "$(current)" = 99.0.0
release 99.0.2
sed -i 's/^......../00000000/' "$web/latest/download/SHA256SUMS"
is 'a file that is not what the release says is refused' refused /opt/smixer/current/update.sh
is 'and nothing changed' test "$(current)" = 99.0.0
rm -r "$work/99.0.2"
release 99.0.2
/opt/smixer/current/update.sh
is 'the right one is installed' test "$(current)" = 99.0.2
is 'and its server runs' is_of server 99.0.2
is 'only it and the one before are kept' test "$(cd /opt/smixer/app && echo *)" = '99.0.0 99.0.2'
is 'it looks for the next one by itself' systemctl is-active --quiet smixer-update.timer

echo '=== The end'
comes 'the plug-in plays once more' plays
crashed="$(crashes)"
# As a plug-in does with its licence, a moment before the end.
nsenter --target "$(main engine)" --mount runuser -u smixer -- env WINEPREFIX=$var/wine WINEDEBUG=-all \
  /opt/smixer/current/wine/bin/wine reg add 'HKCU\Software\SmixerTest' /v kept /d yes /f
systemctl stop smixer-engine.service smixer-server.service smixer-display.service
is 'the engine ended its rack, which is no crash' test "$(crashes)" = "$crashed"
is 'what a plug-in wrote into the registry is kept' grep -qF '"kept"="yes"' $var/wine/user.reg
is 'nothing of it is left' refused pgrep -u smixer
is 'and no sound of a rack is left either' test -z "$(find /dev/shm -name 'astack-*')"
echo '=== All is well'
