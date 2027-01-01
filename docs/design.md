# smixer: the design

As of 28.12.2026. It says what smixer is and where it goes, not how it came to be: the change-over from Ableton Live is over (#9), and the first design, which was about it, is in the history of this file. This repository is public: strips are described, not named; no hosts, addresses or channel numbers.

## 0. Zhrnutie pre vlastníka

- **Čo to je:** vlastný mixér streamu. Z mikrofónov, kapely a sály spraví jeden zosúladený zvuk so správnou hlasitosťou. Ableton už k nemu nepatrí.
- **Kde sa ovláda:** na jednej stránke. Bohoslužba sa vedie z jej prvého pohľadu MIX.
- **Pluginy sonible ostávajú.** Sú kúpené, znejú dobre a na Linuxe dávajú ten istý zvuk. Staviame okolo nich.
- **Kam ide:** celý na Linux, na počítač, kde už beží OBS streamu. Stream tak bude mať jeden počítač namiesto dvoch (rozhodnutie vlastníka, 28.12.2026). Dnešný počítač ostane vedľa, kým nový neukáže, že to zvládne.
- **Pomocníci:** smixer postupne preberá prácu, ktorú dnes robí zvukár. Každý pomocník najprv len hovorí, potom ponúka a až keď sa to na bohoslužbách potvrdí, robí sám. Nikdy nevracia späť, čo nastaví zvukár v sále.
- **Čo ešte zmizne:** napodobenina Abletonu a s ňou `mbcmixer`. Stránka sály (fohmixer) dnes ide cez ne. Bude sa pýtať priamo smixera (rozhodnutie vlastníka, 1.1.2027).

## 1. What it is for

Sources in different states come at different times and strengths: hand microphones as the hall's engineer leads them, a band that is mixed already, microphones that hear the hall. smixer makes one sound of them for the stream, lined up in time, mastered live, at a steady loudness. That is less mixing than live mastering: the faders are touched a little, the work is that every sound comes to its devices as they were tuned for it.

**It is right when** an engineer who did not build it runs a service from its page and understands what happens to the sound, and when the listeners never notice that something was restarted, exchanged or repaired.

**Not goals:** a general workstation (clips, a timeline, MIDI, free routing); a fader for the stream (loudness is corrected on the submaster that is off, owner's ruling in fohmixer#184); less delay than the picture has.

## 2. What always holds

1. **The sound goes on.** The program that mixes does nothing else and waits for nobody. The page, the plug-ins and the helpers may crash or be exchanged beside it.
2. **One delay.** From a sample's stamp at its sender to the stream every path takes the same time, whatever its plug-ins add. Changing a plug-in never moves the sound.
3. **No plug-in in the mixer's process.** Without its plug-ins a path goes on dry, in its place in time.
4. **Every setting has one home** (section 5), and what is heard is what is kept.
5. **Nothing changes the sound of the stream behind the operator's back.** What is tuned is heard first (COMPARE) and can be undone.
6. **What is general is not here.** Processing is astack's, the page's basics, listening, the log and the kept file are wstack's, Dante is dstack's.

## 3. The parts

| Program | What it does | When it fails |
|---|---|---|
| `smixer-engine` | mixes; a Dante device of its own on the control ports of its slot (on the highest free ones, and with a warning, when another program has them); keeps the settings; AUTO | the stream is silent for some 5 s until it runs again |
| a process for each chain of plug-ins, or a *rack* under Wine | loads the plug-ins with their settings, shows their windows | its path goes on dry, it starts again |
| `smixer-server` | the page and its login, also under a public name of its own (`wstack-https`), the faders for the pages of other mixers (`wstack-mixer`), what the rig asks, what the hall says, the helpers | the sound goes on, the page comes back |
| `smixer-tray` (Windows) | shows by its colour how the mixer does | nothing |
| the updater | installs what was released, at night or by hand | the version of now stays |

`sx-proto` is all they say to each other, `sx-engine` the mixer without any computer around it, `astack-host` the only crate that knows plug-ins, `astack-window` their windows, `sx-dante` the network and the recorder, `sx-ui` the page.

Rejected: plug-ins inside the engine (one crash silences the stream); a sound card between (`dlink` does it without one); iemmixer's engine with buses added (a fault there would reach the band's ears).

## 4. The sound

**source** (trim, inserts, how late it is) → **strip** (inserts, fader, pan, mute; one of its sources is heard) → **submaster** (inserts, fader, mute) → **stream** (a safety limiter that is idle in normal use).

- The graph is fixed by the site file. What somebody needs to change while a service runs is on the page, the rest is not a knob.
- The total delay is that of the picture. What a path does not need it waits; a part of the wait lies behind the strips' faders, 379 ms of 889 today. So a move meets sound that is half a second old, not nearly a whole one: who mutes a moment after the last word does not cut it.
- The plug-ins get their sound well ahead of its moment. One that stalls for 32 ms is not heard.
- Submasters may listen to each other: the ambience steps back while somebody speaks or the band plays.

**A thought for later, not planned:** the wait before the faders could work for the operator in both directions. An unmute reaches half a second back already, so the first word is there although the hand was late. A mute could wait for the sound of its own moment, and never cut what was said before it. It becomes a ticket when a recording shows a word that was cut.

## 5. Where a setting lives

| What | Home | Changed by |
|---|---|---|
| what there is: sources and their channels, strips, submasters, chains, the total delay, the network | the site file | whoever installs |
| how it is set: faders, mutes, sources, trims, lateness, points, our own devices, chains taken out | `state.json` | the page, and helpers that may |
| what is set in the plug-ins | a file for each plug-in beside it | their windows, LEARN |
| the tuning to compare with | the same files with the time they were saved | SAVE, LEARN |
| what others gave: the PIN, tokens | files that only smixer's user reads | the installation |

The site file also has values of the second line (trims, lateness, our devices' settings) and names the first settings of the plug-ins. **They only count where nothing was ever set**, so after the first day they say something that is not so. In one design an installation begins with the site file and one saved tuning, and the site file says only what there is. This is done when the Linux computer gets its site file; until then the page is what is true.

## 6. Helpers

What an engineer does for the stream by hand, smixer takes over piece by piece. What there is today was built one by one, in three places, each with its own way to say something:

| Helper | Knows | Today | Ticket |
|---|---|---|---|
| the strength at the input (AUTO) | the loudness of each source, and who speaks alone | does, within bounds; there is none where the hall leads the strength (`led_by_hall`) | #44 |
| the loudness of speech in the stream (HOLD) | what goes on in the hall, and whether it comes through the group of those who speak | does, slowly and up to 12 dB, before that group's devices; one press switches it off | #43 |
| the loudness of music in the stream | the same | says when it is far off for long | #43 |
| how late a source is | two sources that hear the same | measures when asked, a press takes it | #36 |

**What the hall's engineer does is not taken back** (owner, 28.12.2026). The hand microphones come behind the fader and the effects of the hall in every case: its engineer knows what has to be open when, and gives a voice the strength that carries the mood of the event. So a helper never works against that fader. The strength of such an input is left alone (`led_by_hall`): no AUTO, no lesson that changes its gain, no word on the page that asks for it. When the stream is far off for long, the page asks for the fader of the whole group and shows it. And it gets no equaliser of its own (#51: one would be learned from the hall's settings of that day, on top of the hall's). How loud speech is in the stream is another matter: it averages -19 LUFS whoever speaks (owner, 28.12.2026), measured as EBU R128 has it, without the pauses between the words, and HOLD sees to it for the whole group at once, slowly, so that a good part of the difference between soft and loud stays (#43). It acts before the group's compressor and limiter, because they are tuned for a strength; behind them the stream would be louder but not better.

**The next one is built in one form, and the others move into it when they are touched:**

- **Three steps, and none is skipped.** It *says* (on the page, and in the log), it *offers* (one press takes it, it is heard with COMPARE and undone), it *does*. The step from one to the next is the owner's, with the numbers of the services before. The loudness of speech went from the first to the third at once (28.12.2026): nobody had led it for two services, and an offer needs somebody who takes it.
- **One log:** what it said or did, what it would have done, and what the operator did in the same minute. That is the proof for the next step.
- **One place in the code:** `sx-server`, module `helpers`; the loudness is there, the others are not yet. The server has the levels, the sound of any point of the mixer, the hall's word and the way to the engine, and it can be exchanged in the middle of a service without a gap in the sound. AUTO stays in the engine: it has to hold a microphone also while no server is there.
- **One place on the page:** at the thing it is about, in a sentence that says what is off and what to do, in Slovak.
- A model that needs much of the computer gets a process of its own below normal priority, as the plug-ins have. It gives way; nothing waits for it.
- It runs on the computer itself. No sound and no voiceprint of a person leaves it.

Rejected: helpers in the engine (every better version would cost 5 s of silence, and a fault in one the stream); a program of their own from the start (the server has everything they need; one more thing to install and watch); a cloud service (the stream must not depend on the way there).

What comes after these is read from what an operator still does by hand (the recording and the log of the services from 31.12.2026 on). The first candidate: somebody speaks into a microphone that is muted here, or one is open that nobody uses.

## 7. The computer

**Today** Windows 11, in the signed-in session, because the plug-ins open windows. What makes sound in time has processors of its own (`[computer]` in the site file): a program that finds none for four seconds is lifted by Windows to the level of the sound.

**Next** Linux, on the computer that runs the stream's OBS (#50; the owner, 28.12.2026: two computers for one stream are one too many, as OBS is worked before the stream begins and the mixer after it, and each has a page for any other screen): processors of its own beside OBS, services of systemd, no session of a person. The mixer stays a Dante device there, and whoever makes the broadcast on the same computer receives it with a subscription, as today: a way of its own would save a millisecond of hundreds. The engine, the server and the network are native programs there. Only the plug-ins live in racks under Wine, on a display nobody sees; their windows are on the page as today. The same program is built for both, and its tests run on both.

Proven: the plug-ins give the same sound there (the largest difference 136 dB below it), the installer brings an empty computer to a running mixer. A bought licence of the plug-ins' maker works under Wine and outlives its restart (zbynekdrlik/astack#8). Open: a free place for that computer in every licence, two to a key; whether that computer, a notebook that OBS alone brings to 86 to 95 °C, carries both for days while OBS sends and records (beside an OBS that did neither it was no worse for two hours, 29.12.2026); a service on the real sources. It is tried as a second device that nobody hears before anything changes for the stream.

## 8. What of Live is still here, and when it goes

| What | Where | When |
|---|---|---|
| the imitation of Live for fohmixer's hub: a set with tracks, its commands and its loudness device | `sx-server/src/live/` (some 2,000 lines), `regular.rs`, `[fohmixer]` in the site file | when the hall's page has the stream's faders and loudness straight from smixer (zbynekdrlik/fohmixer#379) over `sx-server/src/surface.rs`; the owner's word of 1.1.2027 (#48) |
| the tests against that hub | `sx-conformance`, a job in CI, `fohmixer-proto` but for the hall's word | with it |
| the comparison of two mixes | `sx-record difference` | stays until Linux has taken over: the same question is asked there once more |
| the names of the first settings' files, after tracks of the set | the private site folder | with the Linux site file |
| dasio's card on the mixing computer, whose only user was Live | not ours | dasio's own date, 1.1.2027 |

**What looks like Live and stays, because it is ours:** the way of a fader and its top (fohmixer's too, the operators' hands know it); the wait behind the faders (section 4); the order and the names of the strips, which the operators know.

## 9. How it is proven

- Unit and golden sound tests, no allocation in the sound thread, a speed limit, and every changed line must be noticed by a test (mutants). Linux and Windows, and the plug-in parts under Wine.
- A test plug-in of ours that crashes, hangs and stalls on demand; the bought ones cannot run in CI.
- The page in a real browser against the whole mixer with invented sources.
- The installers on a computer that is thrown away.
- On the rig: recordings of every service with all inputs; camera-box measures the picture against the sound; a trial crash after changes of the engine's start (28.12.2026: heard again after 4.3 s).

## 10. Order

- [x] The change-over (#9), the service from one page (#41), following Live gone (#48)
- [x] The plug-ins under Wine, the installer for Linux (#50)
- [ ] The service of 31.12.2026 from the page MIX (#41)
- [x] The first helper in the new form: the loudness of speech in the stream, with the mood of the event left in it (#43)
- [ ] The imitation of Live goes (#48)
- [ ] On the computer of the stream's OBS: first beside today's and heard by nobody, then in its place (#50)
- [ ] The next helper, chosen from the logs
