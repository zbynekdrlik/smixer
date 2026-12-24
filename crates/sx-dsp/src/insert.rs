//! Something a path's sound runs through.

/// Something a path's sound runs through: a device of ours or a chain of
/// plug-ins. It lives in the sound thread; whoever controls it from another
/// thread does so without a lock.
pub trait Insert: Send {
    /// Frames of delay it adds now. The mixer waits that much less in front of
    /// it, so a change moves nothing in time.
    fn latency(&self) -> usize;

    /// Runs one block through it, in place. `key` is the sound that steers it
    /// when another path does (a ducking gate), and empty otherwise. All
    /// slices that are not empty have the same length, which may change from
    /// call to call up to the block the mixer was made for.
    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]);
}
