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
