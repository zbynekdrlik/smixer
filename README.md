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
