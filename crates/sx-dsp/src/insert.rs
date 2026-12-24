//! Something a path's sound runs through.

/// Something a path's sound runs through: a device of ours or a chain of
/// plug-ins. It lives in the sound thread; whoever controls it from another
/// thread does so without a lock.
pub trait Insert: Send {
    /// Frames of delay it adds now. The mixer waits that much less in front of
    /// it. When the delay changes while it runs, the path is out of its place
    /// for about the new delay and then right again: sound that is on its way
    /// already cannot be hurried.
    fn latency(&self) -> usize;

    /// Runs one block through it, in place. `key` is the sound that steers it
    /// when another path does (a ducking gate), and empty otherwise. All
    /// slices that are not empty have the same length, which may change from
    /// call to call up to the block the mixer was made for.
    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]);

    /// Forgets all sound it holds: what comes next does not follow on what
    /// came before (a long hole, a clock that was set). Afterwards it gives
    /// silence for as long as [`Insert::latency`] says, as at the start.
    fn restart(&mut self);
}
