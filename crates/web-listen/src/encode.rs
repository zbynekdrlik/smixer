//! Opus, as iemmixer and fohmixer have it: stereo, 20 ms, 128 kbit/s, without
//! the look ahead that only speech needs.

pub use opus::Error;
use opus::{Application, Bitrate, Channels};

use crate::RATE;

const BITRATE: i32 = 128_000;
/// The largest packet; Opus itself recommends the room.
const PACKET: usize = 4000;

pub struct Encoder(opus::Encoder);

impl Encoder {
    /// # Errors
    ///
    /// Fails when Opus has no memory.
    pub fn new() -> Result<Self, Error> {
        let mut encoder = opus::Encoder::new(RATE, Channels::Stereo, Application::LowDelay)?;
        encoder.set_bitrate(Bitrate::Bits(BITRATE))?;
        Ok(Self(encoder))
    }

    /// The packet of a [`FRAME`](crate::FRAME), left and right in turn.
    ///
    /// # Errors
    ///
    /// Fails for a frame of another length.
    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>, Error> {
        self.0.encode_vec_float(frame, PACKET)
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::{FRAME, SIDES};

    #[test]
    fn a_tone_comes_out_of_the_packets_as_loud_as_it_went_in() {
        let mut encoder = Encoder::new().unwrap();
        let mut decoder = opus::Decoder::new(RATE, Channels::Stereo).unwrap();
        let (mut heard, mut bytes) = (Vec::new(), 0);
        for frame in 0..50 {
            let tone = |n: usize| 0.5 * (TAU * 1000.0 * n as f32 / RATE as f32).sin();
            // Left only.
            let sound: Vec<_> = (frame * FRAME..(frame + 1) * FRAME)
                .flat_map(|n| [tone(n), 0.0])
                .collect();
            let packet = encoder.encode(&sound).unwrap();
            bytes += packet.len();
            let mut out = vec![0.0; FRAME * SIDES];
            let frames = decoder.decode_float(&packet, &mut out, false).unwrap();
            assert_eq!(frames, FRAME);
            heard = out;
        }
        let peak = |side: usize| {
            let side = heard.iter().skip(side).step_by(SIDES);
            side.fold(0.0f32, |peak, x| peak.max(x.abs()))
        };
        assert!((peak(0) - 0.5).abs() < 0.05, "{}", peak(0));
        assert!(peak(1) < 0.02, "{}", peak(1));
        // One second.
        let bits = bytes * 8;
        assert!((100_000..=140_000).contains(&bits), "{bits}");
    }

    #[test]
    fn a_frame_of_another_length_is_refused() {
        let mut encoder = Encoder::new().unwrap();
        assert!(encoder.encode(&[0.0; 100]).is_err());
    }
}
