# vendor

Code of others that smixer needs changed. It goes as soon as they have the change.

## plughost-helper 0.6.2

From crates.io, of <https://github.com/emulette/plughost> at
`a6a7b15d1ba45eab4de1670f25b2a17d64953661`, `crates/plughost-helper`, under the
MIT licence or the Apache licence 2.0. One constant in `src/editor/windows.rs` is
changed, in the import and in `DpiContext::enter`:

```diff
-DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
+DPI_AWARENESS_CONTEXT_UNAWARE
```

plughost makes the window around a plug-in as one that knows of scaled screens,
and tells the plug-in the scale. The plug-ins in use are made with JUCE 6.1.6:
such a one draws as large as it is told, but takes the place of a press as if the
screen were not scaled, so on a screen of 125 % a press hit something a quarter
further to the right and down (#7). Now nobody in the plug-ins' process
knows of the scaling: Windows tells all of them the same places, and enlarges the
window on the computer's own screen. `sx-window` counts places as that window
does. `a_plug_in_and_its_window_know_nothing_of_a_scaled_screen` in `sx-host`
notices when the change gets lost.

## plughost 0.6.2

From crates.io, of the same commit, `crates/plughost`, under the same licences.
Its callback never waits, which is right for an audio callback. In a rack
(#50) no audio callback calls it but a thread that hands on what the engine sent
and has time until the engine looks for it. So there is a latency of 0 quanta,
with which a callback plays its own output, and `RealtimeEndpoint::wait_while`,
which says how long it may wait for that. Without latency there are no callbacks
that play nothing after a new start, so `RealtimeEndpoint::generation` tells of it:

- `src/realtime/endpoint.rs`: the field `wait`, the functions `wait_while` and
  `generation`, and in `serve` the loop between handing a quantum over and reading
  an output.
- `src/chain/realtime.rs`: a latency of 0 is taken; it has all lanes, and its
  deadline is its patience.
- `src/realtime.rs`: `RealtimeConfig::patience` and the words about it.
- `src/chain.rs`: `Chain::set_control_timeout`. A plug-in that starts may take
  longer for an answer than one that runs, which nobody looks after meanwhile.

The tests of a chain in a rack (`sx-host`, `tests/live`) notice when it gets lost.
