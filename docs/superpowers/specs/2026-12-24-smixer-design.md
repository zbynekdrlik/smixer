# smixer: the stream mixer in place of Ableton Live (design, #1)

Status: draft 2, approved by the owner on 24.12.2026 to start with; the page is complete before the change-over (owner, 25.12.2026). Mockup: `docs/mockups/smixer-page-v4.html`, approved on 25.12.2026. This repository is public: tracks are described, not named; no hosts, addresses or channel numbers.

**Since 27.12.2026 the change-over is done** (#9): the service of that day came from smixer, and Ableton Live was closed for good the same evening. What is written here about running beside Live, comparing with it and going back to it (goals 1 and 6, 5.5) is how it was done, not how it is. What comes now is #48: nothing of Live in the design; then the whole of it on Linux, as iemmixer runs, with the plug-ins of today, each chain a process of its own under Wine (#50); and models that take work off whoever mixes, step by step (owner, 27.12.2026). The bought plug-ins are not replaced: we build around them (owner, 26.12.2026, zbynekdrlik/astack#8).

Draft 1 put smixer on Linux with its own processing. The owner ruled on 24.12.2026: first on Windows with the plug-ins in use today; the dependencies are broken one by one after the change-over.

## 0. Zhrnutie pre vlastníka

- **Čo to je:** vlastný mixér streamu. Beží na tom istom počítači s Windowsom ako dnešný Ableton a načíta tie isté pluginy Sonible s dnešnými nastaveniami.
- **Čo vie:** presne to, čo dnes v Abletone naozaj hrá. 12 pásov, submastre so spracovaním, hotový zväzok bez spracovania, výstup do streamu a odposluch.
- **ASIO netreba:** smixer je v Dante sieti sám, pod vlastným menom, ako naše ostatné appky.
- **Fadre má aj smixer:** bohoslužba sa dá riadiť celá z jeho prvej stránky (rozhodnutie z 27.12.2026, #41). Dotyková obrazovka a FOH stránka vo fohmixeri fungujú ďalej a ukazujú to isté.
- **Oneskorenia sa počítajú samy** na jednu sekundu. Nastavuje sa len to, ako neskoro zdroj príde.
- **Prechod:** smixer beží potichu vedľa Abletonu a porovnáva sa s ním. Prepnutie je zmena jedného prepojenia v Dante sieti, návrat tiež.
- **Potom:** odchod z Windowsu na Linux s tými istými pluginmi Sonible (rozhodnutia z 26. a 27.12.2026, #50).

## 1. Intent

The stream's sound depends on Ableton Live, which none of our projects can test, watch or update. The set has not changed for a long time and uses a small part of Live (#1, Findings 2). smixer does that part.

**Success:** operators and listeners notice nothing on the day of the change; afterwards the mix is our own application, and what it still depends on can be replaced piece by piece.

## 2. Goals

- G1. Runs on the Windows computer that carries the mix today, beside Ableton until the change-over.
- G2. The same mix with the same plug-ins and their present settings.
- G3. The same delay as today, one second, because the picture of the stream is lined up to it.
- G4. A service is run from smixer's page alone: its first view is the desk with the strips of a service in the order the operators know (owner, 27.12.2026, #41; until then the faders were fohmixer's alone). fohmixer's strips go on working: smixer answers its protocol as Live did, names and labels included.
- G5. Loudness inside: per strip, per submaster and for the stream (target -14 LUFS), and true peak.
- G6. A change-over that is proven beforehand and undone in one step.
- G7. Nothing outside the plug-in host and the start-up knows about Windows or VST3, so that both can be replaced later without a rebuild.

## 3. Not goals

- Linux, and replacements for the plug-ins, in this first version.
- A general DAW: no clips, no timeline, no recording, no MIDI, no free routing editor.
- A stream fader. The owner's ruling (fohmixer#184): loudness is corrected on the submaster that is off.
- Lower delay than today.

## 4. Failure even if it works technically

- The stream is without sound or without control at any moment of the change-over.
- The offset between picture and sound moves at the change-over.
- smixer beside Ableton makes Ableton drop out.
- An operator has to learn something on the day of the change.
- A plug-in or a page that crashes silences the stream.

## 5. Design

### 5.1 Reuse, read in the source on 24.12.2026

| Part | From | How |
|---|---|---|
| Dante in the application | dstack `dlink` | git dependency at a tag. The owner's model there: every application carries its own Dante connector and is a device of its own; several on one PC is normal; no real-time setup asked. No ASIO |
| Real-time patterns: command ring, meters, no allocation, golden sound tests, soak | iemmixer `iem-engine` | the patterns and CI jobs; not the crate, its model has no buses on purpose |
| Compressor, gate, wall, equaliser, delay, ramps, pan, meters, loudness of a voice | astack (since 0.13.0; before that `sx-dsp` and iemmixer's `iem-dsp`) | git dependency |
| Strips, protocol types, loudness display | fohmixer `fohmixer-proto` | git dependency; its hub is the test partner |
| A plug-in's window on a web page | fohmixer `plugwin` | the way it is done there for the equaliser of the FOH |
| Listening in a browser | fohmixer's player and iemmixer's | `wstack-listen` of zbynekdrlik/wstack, made from both (zbynekdrlik/airuleset#1568) |
| Plug-in host | `plughost` 0.6.2 (MIT/Apache) | see 5.3 |
| Loudness | `ebur128` 0.1.11 (MIT) | dependency |

New here: the bus graph, the delay lines, the simple dynamics of 5.4, the page.

### 5.2 Architektúra

- Crates `sx-engine` (graph, real-time; the processing is astack's), `sx-host` (plug-ins, behind a trait of our own), `sx-proto`, `sx-server` (axum: page, API, fohmixer's protocol), `sx-ui` (Leptos, WASM). House stack.
- **Separate processes:** the engine, the server with the page, and one process per plug-in chain. The engine plays on when any other of them fails or is updated.
- **It runs in the signed-in desktop session**, as Live does today, because the plug-ins open windows.
- **The graph is fixed by a site file:** sources, strips, submasters, outputs. The file with real names stays outside this repository.
- **Delay.** One value for the whole mixer. Per source only its lateness. The engine takes the lateness, the network legs and the latency the plug-ins report from the total and waits the rest. Changing a plug-in can then never shift the sound. A part of the wait lies behind the strips' faders (`faders_ahead_ms`), as in Live's set, so that a mute meets the same sound there and here (#9).
- **Two venues.** A strip has one source per venue and one per way it arrives (cable, Wi-Fi), and exactly one is chosen. Both at once is not possible.
- **Rig contract.** Status, settings and on/off for dcontroller's map, version 2. dcontroller gives the Dante names.
- **Security.** The page and the API need a login, as fohmixer does.

Rejected: an ASIO application through dasio (not needed, `dlink` does it, and ASIO is one of the dependencies to lose); extending iemmixer's engine (its model excludes buses on purpose, and a fault there would reach the band's ears); plug-ins inside the engine's process (one crash would silence the stream).

### 5.3 The plug-ins

13 instances shape the sound: smart:EQ 4 on three presenters and four ambience inputs, smart:deess on two hand mics, smart:comp 2 with smart:limit on the hand mic and band submasters. They exist as VST3 on the computer already, and their present settings are in the set's file.

- **In processes of their own.** The one second of delay leaves several hundred milliseconds spare on every path, so sound goes to the plug-ins well ahead of time. A plug-in that stalls for a moment is not heard at all; Live cannot do this. The sound goes over in quanta of 1024 frames, three ahead of time, so every chain adds 4096 frames (42.7 ms) to its plug-ins' delay, and 32 ms of stalling are not heard (#4).
- **When one crashes,** its path goes on without it, at the same time position, while it starts again with its last settings. The page shows it. A safety limiter of our own at the output, idle in normal use, keeps the level within bounds meanwhile.
- **Their windows** open on the computer as today and can be shown on smixer's page.
- **Which host: `plughost` 0.6.2,** decided by the test of 24.12.2026 on the computer with the real plug-ins and today's settings (#1, Findings 4). All four load outside Live with their saved settings and process sound; the 13 instances need about one logical processor together. The figures below were taken with files at 96 kHz and the plug-ins told that a file is rendered; they are taken again in live mode (#4). If it disappoints later, a small host of our own on the `vst3` 0.3.0 bindings takes its place behind the same types.

| Plug-in | Delay it adds | Load, one instance |
|---|---|---|
| smart:EQ 4 | 0 on the presenters, 42.67 ms on the ambience | 6.3 % of one logical processor |
| smart:deess | 64.00 ms | 5 % |
| smart:comp 2 | 43.18 ms | 6.7 % |
| smart:limit | 55.16 ms | 12.7 % |

### 5.4 What cannot be loaded, because it is a part of Ableton

Live's own devices do not exist outside Live. smixer needs its own, with today's values: the gate on three presenters, the equaliser on the third presenter's input, the brick wall on four ambience inputs, the compressor on the ambience group and its ducking by all the other groups together. They are simple and are compared with Live one by one.

true:level (39 instances) only measures. smixer measures loudness itself, so it is proposed to leave it out.

### 5.5 Change-over

1. **Shadow.** smixer subscribes to the same Dante sources under its own name. Its output goes nowhere. Fader and mute moves made in Ableton through fohmixer are followed. A plug-in setting changed in Ableton is taken over from the saved set.
2. **Comparison** over real services: time offset, loudness, spectrum per submaster, and faults, with Ableton's stream output as the reference.
3. **The owner listens** to both and says when it is the same.
4. **Switch.** The stream's receiver takes its audio from smixer: one Dante subscription, made by dcontroller. fohmixer's hub is pointed at smixer in the same step.
5. **Back** is the same step reversed. Ableton keeps running until the owner ends it.

Each source needs one more free Dante flow while both run. Checked before the shadow starts.

**Room on the computer** (measured 24.12.2026, 10 s, one source open): 7.2 of 12 logical processors busy, Live 4.35, dasio 2.0; 8.8 of 15.7 GB of memory free. The 13 plug-ins need about one more logical processor. Live's eight are 45 to 85 % busy and dasio's two are full, so smixer gets the two the other programs share; whether that holds in real time is measured with the engine. If not, the shadow runs on another Windows computer.

### 5.6 Proof

- Unit and golden sound tests, real-time checks and a bench in CI. The plug-ins cannot run in CI (licences), so tests there use a test plug-in, and the real ones are tested on the computer itself.
- fohmixer's own hub against smixer as a conformance test.
- On the rig: camera-box's marker measures the offset of picture and sound before and after.
- Crash test: a plug-in process is ended in the middle of playing, the output is recorded and checked.

## 6. Order of work

- [x] The owner approves this design and the page (24.12.2026)
- [x] **Do the plug-ins work outside Live:** all four load with today's settings, their latency and load are measured (24.12.2026, #1 Findings 4); the equaliser's settings are still to be read back (#4)
- [x] A recorded service, the engine, the plug-in chains and the devices of 5.4, proven against it (#5, #6)
- [x] Dante, the page and fohmixer's protocol (#7, #8)
- [x] Shadow, comparison, change-over (#9): the stream from smixer since the service of 27.12.2026, Live closed the same day

## 7. After the change-over, each on its own

Not planned here; every line is a decision of its own when its time comes.

- Leaving Windows with the plug-ins of today, which run under Wine (#50)
- Lateness of a source measured by smixer itself instead of by hand (#36)

## 8. Open

1. The delay of each path measured on the running set, and whether both presenter chains (cable and Wi-Fi) really sound at once (#1, Findings 2).
2. How the Sonible licences behave when a second application on the same computer loads them.
