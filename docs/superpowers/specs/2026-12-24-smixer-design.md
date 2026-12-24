# smixer: the stream mixer in place of Ableton Live (design, #1)

Status: draft for the owner's approval, 24.12.2026. No code before it. Mockup: `docs/mockups/smixer-page-v1.html`. This repository is public: tracks are described, not named; no hosts, addresses or channel numbers.

## 0. Zhrnutie pre vlastníka

- **Čo to je:** vlastný mixér streamu na malom počítači s Linuxom. Je sám zariadením v Dante sieti, rovnako ako iemmixer. Bez Windowsu, bez ASIO, bez Abletonu.
- **Čo vie:** presne to, čo dnes v Abletone naozaj hrá. 12 pásov, tri submastre so spracovaním, jeden hotový zväzok bez spracovania, výstup do streamu a odposluch.
- **Fadre sa nemenia:** dotyková obrazovka aj FOH stránka ostávajú vo fohmixeri.
- **Oneskorenia sa počítajú samy:** dnes sú ručne nastavené na dvoch miestach tak, aby všetko vyšlo na jednu sekundu. smixer drží jednu sekundu sám, nastavuje sa len to, ako neskoro zdroj príde.
- **Prechod:** smixer beží potichu vedľa Abletonu a porovnáva sa s ním. Prepnutie je zmena jedného prepojenia v Dante sieti, návrat tiež.

## 1. Intent

The stream's sound depends on Ableton Live on one Windows notebook that none of our projects can test, watch or update, and that costs steady work around ASIO and Windows. The set has not changed for a long time and uses a small part of Live (#1, Findings 2). smixer does that part, on our own audio stack.

**Success:** the operators and the listeners notice nothing on the day of the change; afterwards nobody has to look after Windows, ASIO or Live for the stream.

## 2. Goals

- G1. The engine runs on Linux and is its own Dante device through dstack. No ASIO, no Windows, no sound card in the path.
- G2. The same mix: inputs, trims, strips, submasters and their processing, stream output, headphone monitoring.
- G3. One second from the source to the stream output, the same as today to the sample where it can be measured, because the picture of the stream is lined up to it.
- G4. The operators keep fohmixer's strips. smixer answers fohmixer's protocol as today's Live does, names and labels included.
- G5. Loudness inside: per strip, per submaster and for the stream (target -14 LUFS), and true peak. No meter plug-ins.
- G6. A change-over that is proven beforehand and undone in one step.

## 3. Not goals

- A general DAW: no clips, no timeline, no recording, no MIDI, no free routing editor.
- A stream fader. The owner's ruling (fohmixer#184): loudness is corrected on the submaster that is off.
- A second look for the faders.
- Lower delay than today. One second is wanted.

## 4. Failure even if it works technically

- The stream is without sound or without control at any moment of the change-over.
- The offset between picture and sound moves at the change-over.
- An operator has to learn something on the day of the change.
- A plug-in or a page that crashes silences the stream.

## 5. Design

### 5.1 Reuse, read in the source on 24.12.2026

| Part | From | How |
|---|---|---|
| Dante device, clock, resend | dstack | git dependency at a tag |
| Real-time patterns: command ring, meters, no allocation, RealtimeSanitizer, bench, golden sound tests, soak | iemmixer `iem-engine` | the patterns and CI jobs; not the crate, its model has no buses on purpose |
| EQ kernels, ramps, pan, meters | iemmixer `iem-dsp` | git dependency |
| The box: real-time kernel, isolated cores, read-only root, two slots with a way back, backup | iemmixer `scripts/gen3` | the same procedure |
| Strips, protocol types, loudness display | fohmixer `fohmixer-proto` | git dependency; its hub is the test partner |
| Headphones at the operator's place | dstack `dlisten` | unchanged |
| Loudness | `ebur128` crate | dependency |

New here: the bus graph, the delay lines, compressor, limiter, de-esser, gate, the page.

### 5.2 Architektúra

- Crates `sx-engine` (graph, real-time), `sx-dsp` (what `iem-dsp` lacks), `sx-proto`, `sx-server` (axum: page, API, fohmixer's protocol), `sx-ui` (Leptos, WASM). House stack.
- **Two processes.** The engine plays on when the server or the page fails or is updated. Same split as iemmixer.
- **The graph is fixed by a site file**, not drawn by hand: sources, strips, submasters, outputs. The file with real names stays outside this repository.
- **Delay.** One value for the whole mixer (1000 ms). Per source only its lateness. The engine takes the lateness and the processing time of that path from the total and waits the rest. Changing a processing block can then never shift the sound.
- **Lateness can be measured** by comparing a source with a reference microphone, instead of recording both and reading the waveforms, as it is done today.
- **Two venues.** A strip has one source per venue and one per way it arrives (cable, Wi-Fi), and exactly one is chosen. Both at once is not possible.
- **Rig contract.** Status, settings and on/off for dcontroller's map, version 2. dcontroller gives the Dante names.
- **Security.** The page and the API need a login, as fohmixer does.

Rejected: smixer on the Windows notebook through dasio (the owner's ruling of 24.12.2026); extending iemmixer's engine (its model excludes buses on purpose, and a fault there would reach the band's ears); one more general DAW or a Linux DAW (the same upkeep under another name).

### 5.3 Processing

Every place where sound is shaped today, and what it does: equaliser on three presenters and four ambience inputs, de-esser on two hand mics, gate on the presenters, brick wall on the ambience, ducking of the ambience by the hand mics, compressor and limiter on the hand mic and band submasters.

**Proposed: our own processing inside the engine.** Read on 24.12.2026:

- The four Sonible plug-ins exist only for Windows and macOS. Through Wine (yabridge) users report patched files and crashes with them, so that is good for reference recordings at most.
- Loudness (`ebur128`) and equaliser (`iem-dsp`, `biquad`) are solved. Compressor, gate, limiter and de-esser are written here after published designs; the young crates (`bisque`, `truepeak`) are read as examples and tested before any of their code is used.
- What is lost: the adaptive part of the Sonible equaliser and the learned part of its de-esser. A fixed chain matches their result on our voices, not their behaviour on anything. The de-esser is the largest risk to quality.

**How the sound is matched:** the same dry recordings go through today's chain and through ours. Equaliser by its frequency response, compressor by its gain over time, the whole by loudness (within 0.5 LU), spectrum (within 1 dB per third of an octave) and true peak. Last comes a blind comparison by the owner, block by block.

**Way out per block:** if ours loses the blind comparison, a native Linux plug-in takes that one place: LSP (open source, CLAP) first, ToneBoosters (paid, VST3) second. It runs in a process of its own, and our limiter stays last, so a crashed plug-in can neither stop the mixer nor send an unlimited signal. The plug-in host is built only if a block needs it.

### 5.4 Change-over

1. **Shadow.** smixer subscribes to the same Dante sources under its own name. Its output goes nowhere. fohmixer's fader and mute moves on Ableton are followed, so both mixes stay alike.
2. **Comparison** over real services: time offset, loudness, spectrum per submaster, and faults. Ableton's stream output is received as a reference.
3. **The owner listens** to both and says when it is the same.
4. **Switch.** The stream's receiver takes its audio from smixer instead of the notebook: one Dante subscription, made by dcontroller. fohmixer's hub is pointed at smixer in the same step.
5. **Back** is the same step reversed. The notebook keeps running with Ableton until the owner ends it.

Each source needs one more free Dante flow while both run. Checked before the shadow starts.

### 5.5 Proof

- Unit and golden sound tests, real-time checks and a bench in CI.
- fohmixer's own hub against smixer as a conformance test.
- On the rig: camera-box's marker measures the offset of picture and sound before and after.
- A soak on the box before the first shadow service.

## 6. Order of work

- [ ] The owner approves this design, the page and the choice in section 7
- [ ] A recorded service: sources and Ableton's outputs, as the reference for the sound
- [ ] The engine with the graph and the delays, proven against the recording
- [ ] The processing, proven against the recording
- [ ] The box and the Dante device
- [ ] The page and fohmixer's protocol
- [ ] Shadow, comparison, change-over

## 7. Open

1. The owner's choice for the four Sonible plug-ins: own processing with the way out above (proposed), or Linux plug-ins from the start.
2. Which computer smixer runs on. Its load is far below iemmixer's, whose box has a 4-core N100. A second box of that kind is enough by estimate; to be measured.
3. Measured on the running set, not read from the file: the delay of each path, and whether both presenter chains really sound at once (#1, Findings 2).
