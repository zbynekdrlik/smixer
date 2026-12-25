//! The page's player (`player.js`): decodes the packets, keeps a store of them
//! that fits the way they come, and plays them through a limiter.

use wasm_bindgen::prelude::*;

/// Runs beside the page, on the browser's own thread of the sound.
const LIMITER: &str = include_str!("../limiter.js");

#[wasm_bindgen(module = "/player.js")]
extern "C" {
    /// Whether this browser can play it, and this page may.
    #[wasm_bindgen(js_name = canPlay)]
    pub fn can_play() -> bool;
    #[wasm_bindgen(js_name = start)]
    fn start_with(limiter: &str);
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

/// Starts the player. Call it while the key is being pressed: later a browser
/// does not let the page sound.
pub fn start() {
    start_with(LIMITER);
}

/// Plays a packet.
pub fn feed(packet: &[u8]) {
    feed_bytes(&js_sys::Uint8Array::from(packet));
}
