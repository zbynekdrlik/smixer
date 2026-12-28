//! A small window to try the crate on: a slider, a field for a value and two
//! buttons, one that opens a menu and one that opens a field. It writes down what
//! happens to it, a line for each thing. The tests start it; by itself it can be
//! tried with the mouse.
//!
//! With `asks` it asks Windows for the pointer where JUCE does. Without it, it
//! believes the messages. With `waits` nobody sees a window: it waits for the next
//! picture of the display again and again, as JUCE 8 does, and says how long. With
//! `later` the window comes when it is told a line.

#[cfg(windows)]
mod sample;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    sx_window::answers::serve()?;
    sx_window::wine::mend()?;
    let is_said = |word: &str| std::env::args().any(|argument| argument == word);
    if is_said("waits") {
        sample::wait_for_pictures()?;
    } else {
        if is_said("later") {
            sample::wait_without_a_window()?;
        }
        sample::run(is_said("asks"))?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    println!("{}", sx_window::WindowError::System);
}
