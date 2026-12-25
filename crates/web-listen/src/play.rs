//! The page's player (`player.js`): decodes the packets, keeps a store of them
//! that fits the way they come, and plays them through a limiter.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/player.js")]
extern "C" {
    /// Whether this browser can play it, and this page may.
    #[wasm_bindgen(js_name = canPlay)]
    pub fn can_play() -> bool;
    /// Starts the player. `limiter` is where the page's server has this crate's
    /// `limiter.js`: a browser takes such a program only from an address. Call
    /// it while the key is being pressed: later a browser does not let the page
    /// sound.
    pub fn start(limiter: &str);
    /// Ends the sound and forgets everything.
    pub fn stop();
    /// How much louder than it comes: [`gain`](crate::rules::gain).
    #[wasm_bindgen(js_name = setGain)]
    pub fn set_gain(gain: f64);
    /// Goes on where a browser stopped the sound: a page that was hidden, a
    /// screen that was locked. Call it when the page is seen again and whenever
    /// a finger is lifted.
    pub fn resume();
    #[wasm_bindgen(js_name = feed)]
    fn feed_bytes(packet: &js_sys::Uint8Array);
}

/// Plays a packet.
pub fn feed(packet: &[u8]) {
    feed_bytes(&js_sys::Uint8Array::from(packet));
}
