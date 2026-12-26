//! What the icon in the taskbar shows, and where the page is. The icon itself
//! is `wstack-tray`'s.

mod place;
mod view;

pub use place::Place;
pub use view::{Light, SIZE, Status, View, picture, view};
