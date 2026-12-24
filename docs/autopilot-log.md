# Autopilot log

One line per delivery: date, ticket, pull request, what came of it.

- 24.12.2026 · #3, #5 (both stay open) · PR #10 · v0.2.0 · the mixer from the sources to the stream, with our own gate, compressor, brick wall and equaliser. Open: the offline run (#3), the comparison with Live (#5).
- 24.12.2026 · #6 (stays open) · smixer on the Dante network as a device of its own (`sx-dante`), the recorder and the comparison of two channels (`sx-record`). Tests `a6fb7a5` → `e076ea7`, `e899402` → `caa0fad`. Open: a recorded service, the names from dcontroller, the run beside Live.
- 24.12.2026 · #4 (stays open) · on `dev`, for v0.3.0 · plug-ins in real time, every chain in a process of its own that is started again when it crashes or hangs, the dry sound meanwhile; the same in step for renders; `sx-probe live`; a test plug-in for CI. RED 53d807e, 8c4d827 → GREEN 3219dd2, a554c36. Open: all 13 at once on the computer with the real ones, the equaliser's settings compared with the set, a window opened there.
- 24.12.2026 · #3 · for v0.4.0 · the run from a recording (`sx-render`): the live mixer's site, settings and plug-ins, sample by sample at the total delay; tests in `crates/sx-mixer/tests/it/render.rs`.
- 24.12.2026 · #8 · for v0.4.0 · smixer answers fohmixer's hub as Live's control script does (`sx-server`, module `live`), with loudness and what camera-box asks; tested against fohmixer's own hubs and its simulator of Live (`sx-conformance`), a job of its own in CI. Tests `live::*` and `sx-conformance`. Open: the site file with the real names, TEST and SERVICE set once through the real hub at the change-over, and whether the hub ever calls smixer busy on the mixing computer: on the overloaded dev box it did 0 to 6 times of 120, so the test allows 29.
