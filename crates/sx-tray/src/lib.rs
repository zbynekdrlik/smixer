//! What the icon in the taskbar shows, and where the page is. The rest, which
//! needs Windows, is in the program.

mod place;
mod promote;
mod view;

pub use place::{Place, own_address};
pub use promote::{Icon, hidden};
pub use view::{Light, SIZE, Status, View, picture, view};
