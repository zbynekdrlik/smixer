# vendor

Code of others that smixer needs changed. It goes as soon as they have the change.

## plughost-formats 0.6.2

From crates.io, of <https://github.com/emulette/plughost> at
`a6a7b15d1ba45eab4de1670f25b2a17d64953661`, `crates/plughost-formats`, under the
MIT licence or the Apache licence 2.0. One condition in `src/vst3/editor.rs`,
`resizeView`, is changed:

```diff
-        if (cfg!(target_os = "linux") && resize) || view_size(&view) != size {
+        if (cfg!(any(target_os = "linux", target_os = "windows")) && resize)
+            || view_size(&view) != size
+        {
```

A plug-in made with JUCE that is told the scale of the screen says at once that
it is larger, but has the size only when it is told so. plughost does that on
Linux only. On Windows the plug-in stayed as large as without the scale, and the
rest of its window was black (#7). `a_plug_in_fills_its_window_on_a_scaled_screen`
in `sx-host` notices when the change gets lost.
