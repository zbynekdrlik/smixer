# smixer

The stream mixer on the MBC computer, in the place of Ableton Live. Assignment and state: #1. Design, what is still to go and the form of every helper: `docs/design.md`.

- The first version runs on Windows with the plug-ins in use today. Linux and other plug-ins come after the change-over, one dependency at a time (owner, 24.12.2026).
- Public repository: no names of tracks or people from the set, no addresses, no `.als` files or plug-in settings. Site data lives in `~/.config/smixer/site/` on the dev box.
- Messages to the owner in Slovak; code, commits and docs in English.

## Build and test

- `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`, `cargo test`; for Windows `cargo build --release --target x86_64-pc-windows-gnu`. CI runs the checks on Linux and Windows; its Windows program is built with the MSVC toolchain. The Rust version is in `rust-toolchain.toml`, the house one.
- Version: `[workspace.package].version` in `Cargo.toml`. CI wants it higher than on `main`.
- `sx-engine`: line coverage has a floor (`.github/coverage-floor`), the mixer has a speed limit (`examples/bench.rs`). The tests must notice every mutant of the lines a pull request touches; what is left out, and why, is in `.cargo/mutants.toml`. CI looks for them in twelve parts; on the dev box, which is everyone's, only one file at a time (`cargo mutants --jobs 2 -f <file>`), and without `CARGO_TARGET_DIR`: with it the copies build into one folder and judge each other's programs.
- `sx-dante`: whatever cargo runs here serves a Dante device on 127.0.0.1 only (`.cargo/config.toml`); a built program run by itself goes on the real network, whose names and subscriptions are dcontroller's (zbynekdrlik/dcontroller#346). Its tests with whole devices run in real time: they wait for sound that arrived, never for a time.
- The page looks and works like fohmixer. A service is run from its first view, MIX, alone: "another application for the faders is nonsense" (owner, 27.12.2026; mockup v5). What it does beyond fohmixer: it brings each sound to the strength its devices were tuned for, and all of them to the same moment, so that an engineer who did not build it understands it (owner, 25.12.2026; mockup v4). Keys are English as in fohmixer, explanations Slovak, in `crates/sx-ui/src/logic/words.rs`.
- The page (`crates/sx-ui`) is its own build: `trunk build --release` in its folder, and clippy with `--target wasm32-unknown-unknown`. `sx-server` takes `crates/sx-ui/dist` in when it is compiled. `cargo run -p sx-mixer --example rehearsal -- 8490 39301` is all of smixer on this computer with invented sources (PIN 2468); `e2e/` drives the page of it in a browser (`npx playwright test`).
- The hand microphones come behind the hall's fader and effects in every case, and nothing here takes back what its engineer does with them; speech averages -19 LUFS in the stream whoever speaks, and the mood of the event stays in it (owner, 28.12.2026; `led_by_hall`, HOLD, #43).
- What is done to the sound is astack's (zbynekdrlik/astack); listening, login, controls, their look and the icon are wstack's (zbynekdrlik/wstack): a fault or a wish goes there, no copy comes back here.
- Browser tests with `@windows` in their name need a real plug-in window and run only in the job `windows`; the others run on Linux.
- Installing on Windows is wstack's `wstack-install`; `installer/app.ps1` says what there is of smixer (Windows PowerShell 5.1, ASCII only). `installer/linux/`: Bash and systemd. Their tests (`tests/real-install.ps1`, `linux/tests/test-install.sh`) run in CI on a computer that is thrown away, never here or on the mixing computer.
- fohmixer: `fohmixer-proto` has what the hub in the hall says of what goes on there, and the way of a fader. Its tag goes up when that hub does.
- Hosting plug-ins and showing their windows is astack's too (`astack-host`, `astack-window`, since 0.30.3): a fault or a wish goes there, and its own tests run there. What loads, plays or measures a plug-in by itself on a computer is `astack-probe`, which `cargo install --git https://github.com/zbynekdrlik/astack --tag <ours> astack-probe` builds; until 0.30.2 it was `sx-probe` in our packages.
- Plug-ins for Windows run on Linux in racks (#50): a rack is the Windows program of any of ours that has plug-ins, under Wine. The CI job `wine` shows how that is tried here: with `SMIXER_TEST_WINE`, `SMIXER_TEST_WINDOWS` and a display (`xvfb-run`) the rehearsal has its plug-ins there, and `npx playwright test` runs the `@windows` tests on Linux.
- The mixer's tests with plug-ins run `astack-testplug`, which crashes, hangs and stalls on demand. A new test of a live chain judges the sound by what the chain reports, not by the clock: CI computers miss quanta. Its file is built by `cargo build -p sx-mixer -p astack-testplug --lib --example rehearsal`; alone, as a dependency of tests only, cargo cannot build it.

## Tests on the MBC computer

It carries the sound of the stream, alone: Ableton Live is closed since 27.12.2026, 22:36 CET (owner, #9), so the stream has no other source, and a stop of the engine is silence. Before one, dcontroller is told on a ticket. Live's set stays untouched on the disk.

- CPU 0 is the network card's alone, 1, 10 and 11 are everyone's, 2-3 are dasio's, 4-9 the mixer's: start whatever runs there without sound with `/affinity C02`. **What makes sound in time runs on 4-11** (`/affinity FF0`; the engine on 4-9 and its plug-ins on 1 and 4-11 below normal, both by `[computer]` in its site file). The reason, dasio#24: a program that finds no CPU for 4 s is lifted by Windows to the level of our sound threads for a moment, and they slept up to 60 ms (26.12.2026). That packets were lost with large transfers was not the layout but dasio's own filter in Windows, exchanged on 28.12.2026. `astack-probe` opens no sound card and no network.
- `astack-probe live` needs `/normal`: at idle priority its clock starves whenever anything else runs, and it proves nothing.
- Copies to and from it go over the Dante network card: the card does not stop any more (dasio 1.0.22, 28.12.2026), but 4 to 18 MB/s beside the sound make packets late at whoever receives it (2.1.2027, mcontrol#481: the engine warns, `dstack::traffic`). So none on a day with a service or while anybody measures or tests on the rig: look at mcontrol's ticket of the week first. `remoteos-call win-mbc-snv get|put`, one at a time; for a part of a recording cut it there and copy only that. An installation by day is fine; it runs on `C02`.
- End `sx-record` with Ctrl-Break, never by a kill: a sound card there lost three blocks when it was killed.
- Loading smart:comp 2 or smart:deess rewrites the plug-in's own `default` preset in the user's documents.
