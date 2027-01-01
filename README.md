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
sx-record difference --in recordings/2026-01-31_19-45-00 "Old stream L" "New stream L"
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

`difference` is for two recordings of the same mix, such as the streams of two
mixers. It lays them on each other and tells how their levels differ, in all, in
every octave and from moment to moment. Then it lists the faults, the heaviest
first: where one is silent or far softer than the other, where the level is not
the usual one, and, when the two are otherwise alike to the sample, where it is
not the same sound, such as clicks and gaps of a few milliseconds. What the
difference usually is where it is loud is named and taken off before. With
`--in`, what the recorder itself lost is left out, and what did not come over
the network is told: there it may be the mixer that was away.

### Playing a recording again

```toml
# player.toml: a device that only sends
[dante]
name = "player-a"
interface = "eth1"
state = "player-a.toml"

[[dante.transmit]]
label = "Speech 1"             # the recorded channel with this label
```

```
sx-record play --site player.toml --from recordings/2026-01-31_19-45-00
```

It sends the channels in step and to the sample, once, or with `--again` until
Ctrl-C. It begins as soon as it has the network's clock, whoever receives it
then: with `--again` nobody misses anything. Two mixers that receive it get the
same sound at the same moment: record what both make of it and compare the two
with `difference`. It says which channels nobody receives, and what it could not
send in time, which should be nothing.

## The mixer

Two programs and an icon run on the mixing computer, in the session of the user
of the desktop, because plug-ins have windows:

- `smixer-engine` mixes. It is a Dante device of its own, keeps what was set, and
  plays on whatever happens to the others.
- `smixer-server` has the page, the PIN and the status for other programs.
- `smixer-tray` shows by its colour how the mixer does and opens the page.

`GET /api/status` of the server needs no PIN. Its `heard` has the ids of the strips
that can be heard in the stream at this moment. A strip is in it as soon as it and
its submaster are open. After a mute it stays for as long as sound needs through the
whole mixer (`total_ms`) and a tenth of a second more, since what passed the fader
before is still on its way; after a start of the server or the engine every strip is
in it for that long. `heard` names strips, not sources: which source a strip has is
in `source` of `/api/config`. It is missing while the mixer does not run or sends
nothing, for want of a network or of its clock, and whoever asks knows nothing then:
that is not silence.

In the page a plug-in's own window can be seen and worked. On the computer it
opens and goes at once behind everything else, without taking the keyboard; its
pictures go to the page. Several pages may look at one window, and while one of
them holds something in it the others only watch.

The devices of a source are tuned for a certain strength at the input, its
point. AUTO keeps a source there by itself: at most 6 dB up or down, by a
quarter of a decibel in a second, judged by the last twenty seconds in which it was
heard, and not in pauses, while it is muted, or for what is more than 10 LU under
the point. The gain that was set stays as it is; when AUTO is switched off, what
it added becomes part of that gain. For a microphone of which the hall says that
somebody speaks into it and into no other one, it goes up to 20 dB, by one decibel
in a second while it is more than 6 dB off: that brings back a microphone that was
exchanged, or whose gain was changed, as long as its sound is not under -40 LUFS,
where a pause begins. The page and the log then say so. When it turns out to be far
too much, it is taken back by three decibels in a second.

A strip with `led_by_hall = true` in the site file has no AUTO. Its sound comes behind
the fader of whoever mixes in the hall, and how strong it is belongs to the event: held
on a point, it would lose just that. The page says HALL at its input and why, and asks
nobody to bring it to its point; its gain can still be set by hand. A lesson takes it as
it comes. A submaster with such a strip in it is treated the same. An engine older than 0.25 does
not start with that line: install first, and take the line out before going back.

A cable that brings another sound at times, which must not be in the stream, is told
to its strip in the site file:

```toml
[mixer.strip.silent_while]
at = "camera:8893"                        # the computer that decides it, and the port of its status
service = "intercom"                      # the id of what runs there then
says = "v jacku kamery je interkom"       # for the page: "silent because ...", "nobody knows whether ..."
```

The server asks that computer twice a second for `/api/status`, the service contract
of the rig, and looks at `active` of that service. The strip is silent in the stream
while that runs, starts or ends, whatever its mute says, and as soon as nobody has
known for two seconds that it does not: the computer, the network or the server is
gone, or an engine has just started. The mute stays as it was set and counts again
afterwards; the headphones hear the strip all the time. The page says on the strip why
it is silent, `heard` in `/api/status` leaves it out, and a strip that is open while
nobody knows is a problem to look at. When that service starts under an open strip, as
much of it is heard as its computer takes to say so, less what the sound waits before
the fader. An engine older than 0.30 does not start with these lines.

How late a source arrives is set at its SYNC, and measured there too: a press on
another source that hears the same, such as the other microphone of the same
person, compares the two as they come in, before gain and mute, and what is heard
in the stream is not changed by it. After 17 seconds in which both hear the same
the page says how late the source is, if the other one is as late as is set, and a
key sets it so. It ends by itself when five pieces of the sound agree. Whether that is right is for ears to judge: a microphone in the
hall hears a voice from the loudspeakers, and may be wanted later than that.

SAVE remembers how the sound is tuned: the gains and points at the inputs, how
late the sources are, our own devices and what is set in the plug-ins. COMPARE
lets the stream sound as it was saved, and back, without a gap: plug-ins whose
settings differ run a second time beside the first. They are loaded first, and a
second press calls it off. Then everything changes at one moment of the stream,
which is as long after the press as the sound takes through the mixer, up to a
second. Meanwhile the faders and mutes go on working and the tuning cannot
be changed. The second ones stay ready for five minutes after the last
comparison. Whatever is heard, a mixer that is started again begins with the
tuning of now. Taking the saved one over makes the two change places: the one of
now is the saved one then, and the same two keys bring it back.

MASTERING shows one group on one page: how each of its sounds comes, its
plug-ins in the order of the sound, how loud it leaves, and how strong it is by
frequency before the group's own plug-ins and behind them. Their windows are seen
small there; to look at them changes nothing. An open window costs as much of the
computer as several plug-ins, so they are opened one after the other for their
picture, which is kept until the plug-in has other settings. How much a
plug-in turns down is measured, as none of them tells it: the sound behind its
chain against the same moment before it, and that against the most it let through
in the last half minute, which leaves its make-up gain out. Plug-ins that share a
chain share that number, their window and their switch.

LEARN has a plug-in learn from the sound that comes, if it has a switch for that.
It happens in a second one beside the first, once the sound is at its point. An
input that is off its point is brought there first, which the stream hears (not one
that is `led_by_hall`);
nothing else changes in it. What was learned takes the place of the saved tuning,
to be heard with COMPARE and taken over or left; the loudness it learned from
becomes the point of its strip or group where there was none. When it is left, or
called off, the inputs go back to where they were. A plug-in that waits for a sound
for five minutes gives up.

The key IN BROWSER plays in the page what the operator's headphones get, a few
tenths of a second later; whoever chooses another place to listen to chooses it
for all. A browser lets only a page sound that was opened with `https://` (or on
the mixing computer itself), so the page needs a way in that has it: a tunnel, or a
public name of its own.

With `[server.https]` in the site file the page is there under that name too, on
port 443, with a certificate of Let's Encrypt that the server gets and renews by
itself. Nobody has to reach the computer from the internet for it, but the name's
zone has to be at Cloudflare, and a token that may write its records is given to the
server once. Other programs of the computer that have their pages from `wstack-https`
can be at the same port:

```toml
[server.https]
name = "mixer.example.org"
```

```
smixer-server token --data <the folder of --data>     # the token on the standard input
```

When nobody gets in, or a newer certificate cannot be got (it is tried for a month
before the old one ends), `/api/status` says so among its problems.

All three read one site file: `[mixer]`, `[dante]` and `[server]`.
On a computer that other sound programs use too, `[computer]` says what the mixer
and the processes with its plug-ins may take of it. That works on Windows only so
far. The threads that compute have their priority from its MMCSS service, or, where
that is switched off, Windows' highest one below real time. The class of the mixer
says how the rest of it stands to other programs: "above normal" is enough, and with
"high" the rest comes level with the sound and holds it up (#9). `work_margin_ns` in
`[dante]` says how long the sound thread may be held up before sound is lost; the
mixer takes that time off its total delay. Give the mixer processors on which the
computer's other programs do not run: one that finds no processor for about four
seconds is lifted by Windows to the level of the sound's threads for a moment, and
they wait until it is over (60 ms were seen). Keep both off the processor that takes
the network card's interrupts, mostly 0. Where other Dante programs run on the
computer, `slot` gives the mixer control ports of its own, apart from those they are
fixed to (`--ports`): 3 is 4443, 8803 and 4458. When another program keeps them for
three seconds, the mixer runs on the highest free ones and says so among its
problems. Without `slot` it has those of last time, and the first free ones at its
first start:

```toml
[computer]
mixer = { processors = [4, 5, 6, 7], priority = "above normal" }
plugins = { processors = [1, 2, 3, 4, 5, 6, 7], priority = "below normal" }

[dante]
work_margin_ns = 40000000      # 40 ms; at most 42.6 at 96 kHz
slot = 3

[server]
# The faders of the page MIX, in their order. Without it: every strip.
mix = [{ strip = "hand-1" }, { strip = "band" }, { submaster = "hands" }]
```

`crates/sx-mixer/examples/rehearsal.rs` writes a whole one with invented sources
and runs everything on this computer alone:

```
(cd crates/sx-ui && trunk build --release)
cargo build -p sx-mixer -p sx-server --bins --example rehearsal
cargo run -p sx-mixer --example rehearsal -- 8490 39301     # PIN 2468
```

### Installing it

Every push to `main` makes a release with `smixer-windows-<version>.zip`. Unpacked
on the computer, with the site file at `C:\ProgramData\smixer\site\site.toml`, as
an administrator:

```
powershell -ExecutionPolicy Bypass -File install.ps1 -User <user of the desktop>
```

From then on it looks for a newer release by itself and installs it between 3 and
5 in the morning; `C:\ProgramData\smixer\update.off` stops that. An engine that
runs is never touched: its new version begins with its next start, which the page
offers. A version that does not answer is taken back. To go back by hand, to 0.30.2
or a later one, run the `install.ps1` in `C:\ProgramData\smixer\app\<version>`; the
updates then leave out the version you went back from. All of it is `wstack-install`
of [wstack](https://github.com/zbynekdrlik/wstack); `installer/app.ps1` tells it what
there is of smixer.

### On Linux, with plug-ins for Windows

It is on its way there (#50): it can be installed, and the stream does not come from
there yet. The engine and the server are programs for Linux. Each chain of plug-ins
is at home in a rack: the Windows program of the same smixer, which Wine runs. A rack
that fails takes only its chain with it, and another one takes its place, as with a
plug-in that fails.

A release has `smixer-linux-<version>.tar.gz` for a computer with Ubuntu 24.04 or newer.
Unpacked there, with the site file at `/var/lib/smixer/site/site.toml`, as root:

```
./install.sh
```

The site file says how a rack is started, with the Wine and the program that come
with the version:

```toml
[computer]
rack = ["chrt", "--idle", "0", "wine/bin/wine", "windows/smixer-engine.exe"]
```

`chrt --idle 0` lets the plug-ins compute whenever the sound does not want the
processor, and the sound never waits for them. Without it 50 blocks a minute came
late on the stream's computer, with it one in two minutes. The plug-ins then wait
for everything else on their processors too, so the processors have to be smixer's
alone, with room to spare (`CPUAffinity` of the service).

Three services run then as the user `smixer`: `smixer-engine`, `smixer-server`, and
`smixer-display`, a display of X in memory for the plug-ins' windows. It is smixer's
alone: whoever works a window in the page moves its pointer. Without a display the
plug-ins play all the same, but their windows cannot be opened. What ends is started
again. The disk C: of the plug-ins is `/var/lib/smixer/wine/drive_c`, and the site
file names each by its place below it. Newer releases come at night, with the rule of
Windows: the engine that runs is left alone, a version that does not answer is taken
back, and `/var/lib/smixer/update.off` stops them.
A file of a plug-in that runs there is never written over, as Windows would forbid:
the new one is written beside it and takes its name.

The network card and the clock of such a computer are not smixer's: dstack says how
they are set.

## What goes on in the hall

fohmixer's hub in the hall says whether somebody speaks, the band plays, or
neither, and which microphones are open. With this section of the site file the
server listens to it:

```toml
[hall]
hub = "foh:8480"               # its name or address, and the port
token_file = "hall-token"      # beside this file

speech = "hands"               # the submaster of those who speak: HOLD (below)
played = ["lyrics"]            # strips the loudspeakers play too, of which the hub says nothing

[[hall.microphone]]            # a microphone of the hall, and where it comes here
instance = "pa"
label = "HAND 1"
strip = "hand-1"
source = "cable"
```

With the microphones AUTO knows which one speaks alone (above). It makes no
difference to those that are `led_by_hall`. No microphone speaks alone while the
band plays or one of the strips under `played` sounds: every open microphone hears
the loudspeakers. The log says why there is none. The page's aim, SPEECH or MUSIC,
goes with the hall too. After five seconds without a word of the hub nobody knows
what goes on, and nothing is guessed.

**HOLD** keeps speech at -19 LUFS on the average, whoever speaks: the middle of
where it may be, from -20 to -18. The server follows the submaster under `speech`
with astack's rider, and has the engine make all of it louder or softer, by at most
12 dB, before its devices, so that they get the strength they are tuned for:

- It goes slowly: 1 dB a second in the first 15 seconds of a speaker, then 0.2 up
  and 0.3 down. What the hall's engineer does within a phrase is heard as it is,
  and half of what lasts for some minutes too (`mood` under `[hall.rider]`).
- Another speaker is led to -19 at once, by 1 dB a second: after a pause of 7
  seconds, when another microphone is the only one that is heard for 3 seconds, and
  when somebody is 6 dB louder for some seconds than the last minutes were. A
  microphone that is handed on faster than that to somebody much softer looks like
  the same one in a prayer: that takes minutes.
- All of them share one gain. Of two who speak in turn, a sermon with an
  interpreter, the softer one stays under -19 and the louder one over it, or the
  gain would swing from one to the other, always a turn too late: turns of up to a
  minute, no more than a minute apart, are one conversation. When the two are 8 dB
  apart or more, it still moves by some dB with every turn. Whoever spoke for
  longer than a minute is led to -19 at once after anybody else had a word of 3
  seconds, also in a prayer.
- Long applause or laughter that is louder than speech in an open microphone of the
  group takes something away, too; it is back within a minute.
- It goes by the submaster behind its devices and before its fader. So a band under
  somebody who speaks does not count, and the fader of the submaster stays the
  operator's. What somebody does at the fader of one microphone it makes up for
  in time.
- Only speech that comes through that submaster moves it: the submaster is at most
  6 LU under the whole stream, and over -40 LUFS without what HOLD adds. In a song
  and a pause it stays. Ten minutes after the last word it goes back to nothing.
- While nobody knows what goes on (the hub is away) it adds nothing, but takes away
  what it had added when that is 4 dB too loud for 6 seconds. It goes back to
  nothing after ten minutes of silence without a break: under -45 LUFS.
- HOLD SPEECH on the first page tells what it adds, and switches it off. Then it
  goes back to nothing by 0.3 dB a second. After an hour in which nothing goes on in
  the hall it is on again by itself, for the next event.
- No fader moves for it. It is not saved: an engine that starts anew is told it
  within a second, and a server that starts anew goes on from what the engine does.
  When the server is gone it stays as it is.
- It needs an engine from 0.26 on; an update leaves the one that runs alone until
  its next start. Before going back to a server from before 0.26, switch HOLD off
  and take the line out: that server does not start with it. A server without the
  line lets go of what was led; one without `[hall]` leaves it to the engine's next
  start.

What HOLD will not do is told: when the stream should be 4 dB or more louder or
softer for a minute of speech or music, and not because HOLD is still on its way,
the page says so over the faders, with how much (`off_db` in `/api/status`; `rider_db` is what is missing now, or was before a pause, `hold_db`
what HOLD adds). Without `speech` that is all that is done. `[hall.rider]` sets where
speech and music belong; whoever writes it writes all of it.

## The faders on another page

Programs with a page of their own, such as the mixer of the hall, show and work
smixer's faders over `/api/v1` on the page's port, in the language of all our
mixers (`wstack-mixer` of zbynekdrlik/wstack, whose `follow` is their half of it).
A file with a key turns it on, at least 20 characters without a space:

```toml
[server]
surface_key_file = "surface-key"  # beside this file
```

They get every strip, every submaster and the stream with their levels, and may
write faders and mutes, and the pan of a strip. The stream has no fader: its
loudness is set at the submaster that is off. A fader that is sent somewhere in a
time of its own stops as soon as somebody moves it, there or here. What is asked
for in one step is one change for the sound. Who moved
something last is told beside the value, and is `smixer` for all that was done on
smixer's page.

The ids are `strip:` or `submaster:` and the id in the site file, and `stream`.
The rehearsal (above) has the key `a-key-for-the-rehearsal`.

## In the place of Ableton Live, for fohmixer

fohmixer's hub talks to a control script inside Ableton Live. smixer's server
answers it in the same words, so the operators keep their faders: every strip
and submaster is a track of a set that smixer plays to the hub. This section of
the site file turns it on:

```toml
[fohmixer]
port = 39121                   # where the hub on this computer finds it
# loudness = "127.0.0.1:39110" # where that hub takes loudness, while it is connected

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

## The stream from a recording

`sx-render` mixes a recording of `sx-record` as the mixer would have done it live,
with the same site, settings and plug-ins, so that both can be compared with a
recording of the stream itself:

```
sx-render --site site.toml --recording recordings/2026-01-31_19-45-00 --data data --out rendered
```

A frame of the result stands for the same moment as in the recording. A plug-in
that fails on the way ends the run. `--moves` names a file with what was moved
meanwhile, a line each, in the order of time; the second is the place in the
recording's files. All that is not moved stays as `--data` has it, so a list
begins with how the faders were:

```
{"second":0,"do":"fader","of":{"strip":"hand-1"},"db":-3.5}
{"second":12.5,"do":"mute","of":{"submaster":"hands"},"muted":true}
```

A list that does not fit the site or the recording is refused before anything is
computed; only a source later than its plug-ins and the place of the faders
(`faders_ahead_ms` in the site) leave room for is found on the way.
