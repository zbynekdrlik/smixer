//! How large a plug-in draws on a scaled screen.
//!
//! The window around a plug-in is made by a thread that knows of the scaling
//! and tells the plug-in. In a process that does not know of it, Windows gives
//! the plug-in's own windows other pixels than that window's: on a screen of
//! 125 % a quarter of the window stayed black, and the plug-in's edges were cut
//! (#7). So the whole process knows, as Live's does, which the plug-ins are
//! made for.

/// Tells Windows that this process draws in the pixels of each screen. It has
/// to come before the first window.
///
/// # Errors
///
/// Fails when Windows was told something about it before.
#[cfg(windows)]
#[allow(unsafe_code)] // Windows' own function.
pub(crate) fn know_it() -> Result<(), String> {
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };

    // SAFETY: a plain call about this process alone.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|error| error.to_string())
}

/// Elsewhere a plug-in asks the desktop itself.
#[cfg(not(windows))]
pub(crate) fn know_it() -> Result<(), String> {
    Ok(())
}
