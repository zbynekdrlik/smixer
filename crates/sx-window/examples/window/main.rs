//! A small window to try the crate on: a slider, a field for a value and two
//! buttons, one that opens a menu and one that opens a field. It writes down what happens to it, a line for each
//! thing. The tests start it; by itself it can be tried with the mouse.
//!
//! With `asks` it asks Windows for the pointer where JUCE does. Without it, it
//! believes the messages.

#[cfg(windows)]
mod sample;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    sx_window::answers::serve()?;
    sample::run(std::env::args().any(|argument| argument == "asks"))?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    println!("{}", sx_window::WindowError::System);
}
