# smixer
smixer: our own mixer for the stream, in place of Ableton Live

## Recording channels of a Dante network

`sx-record` is a Dante device that only receives. It writes every channel into
a WAV file of its own (mono, 24 bit), all on one time line: a frame number means
the same moment of the network's clock in every file, however late a source came
in. What did not arrive is silence of the same length and is listed in
`recording.json`, beside the labels, the rate and the media time of the first
frame.

```toml
# site.toml
[dante]
name = "recorder-a"            # its name on the network
interface = "eth1"             # or: address = "192.0.2.10"
state = "recorder-a.toml"      # what Dante Controller sets on it; beside this file

[[dante.receive]]
label = "Speech 1"
source = "Out 1@stagebox"      # channel@device

[[dante.receive]]
label = "Stream L"
source = "Main L@mixing-computer"
```

```
sx-record record --site site.toml --out recordings --for "1h 30m"
sx-record record --site site.toml --out recordings --until 21:30
sx-record compare --in recordings/2026-01-31_19-45-00 "Speech 1" "Stream L"
```

It ends after its time, with Ctrl-C, or before the disk is full; a WAV file
holds 4 h 8 min at 96 kHz. A recorder that was killed leaves files that can be
read, up to its last two seconds.

It needs the network's clock: from dsync's service on the computer, or by
listening itself, which on Linux needs the right to port 319
(`CAP_NET_BIND_SERVICE`) and on Windows Npcap. Without a clock it waits, records
nothing and says so.

`compare` tells how many frames and milliseconds the second channel is behind
the first, how many parts of the recording agree on it and whether it stays the
same, also when the second one carries other sources as well. Where nothing can
be told it says so and ends with an error.

## In the place of Ableton Live, for fohmixer

fohmixer's hub talks to a control script inside Ableton Live. smixer's server
answers it in the same words, so the operators keep their faders: every strip
and submaster is a track of a set that smixer plays to the hub. This section of
the site file turns it on:

```toml
[fohmixer]
port = 39121                   # where the hub on this computer finds it
# loudness = "127.0.0.1:39110" # where that hub takes loudness
# send_loudness = true         # only once Live's own devices are silent

[[fohmixer.track]]
strip = "hand-1"               # or: submaster = "hands"
name = "Hand 1 st"             # the track's name in the set
marker = '"HAND 1" +G:MBC:1 +LUFS:-18'  # what makes a fader of it in fohmixer
```

A strip without such an entry is there under its own name, for what camera-box
asks through the hub: which tracks can be heard in the stream. That is answered
from the state of the engine. While the engine does not play, the hub is told
that nobody is there.

`crates/sx-conformance/run.sh` runs smixer against fohmixer's own hub, at the
tag `Cargo.toml` names, and against its simulator of Live.
