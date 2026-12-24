//! Made-up sound with a known offset. What a mixer does on the way (another
//! level, an equaliser, other sources on top) must not hide it, and where there
//! is nothing to tell, the comparison has to say so.

use super::*;

const RATE: u32 = 16_000;

/// A repeatable source of noise between -1 and 1.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

/// Something like speech: noise with most of its power low, in syllables and
/// pauses, `seconds` long.
fn speech(seed: u64, seconds: f64) -> Vec<f64> {
    let mut noise = Noise(seed);
    let (mut low, mut loud, mut left) = (0.0, 0.0, 0);
    (0..(seconds * f64::from(RATE)) as usize)
        .map(|_| {
            if left == 0 {
                left = 1000 + ((noise.next() + 1.0) * 2000.0) as usize;
                loud = if noise.next() > 0.3 { 0.0 } else { 0.4 };
            }
            left -= 1;
            low += 0.2 * (noise.next() - low);
            low * loud
        })
        .collect()
}

/// A steady chord of a few notes, each with overtones.
fn chord(seconds: f64) -> Vec<f64> {
    (0..(seconds * f64::from(RATE)) as usize)
        .map(|n| {
            let t = n as f64 / f64::from(RATE) * std::f64::consts::TAU;
            [220.0, 277.18, 329.63, 440.0]
                .iter()
                .flat_map(|note| {
                    (1..5).map(move |k| (t * note * f64::from(k)).sin() / f64::from(k))
                })
                .sum::<f64>()
                * 0.05
        })
        .collect()
}

/// `samples` later by `frames`, or earlier.
fn later(samples: &[f64], frames: i64) -> Vec<f64> {
    (0..samples.len() as i64)
        .map(|n| {
            usize::try_from(n - frames)
                .ok()
                .and_then(|n| samples.get(n))
                .copied()
                .unwrap_or(0.0)
        })
        .collect()
}

fn mix(one: &[f64], gain: f64, two: &[f64], other: f64) -> Vec<f64> {
    one.iter()
        .zip(two)
        .map(|(a, b)| a * gain + b * other)
        .collect()
}

/// Bass down and treble up by 6 dB each, around 1 kHz.
fn equalised(samples: &[f64]) -> Vec<f64> {
    let step = 1.0 - (-std::f64::consts::TAU * 1000.0 / f64::from(RATE)).exp();
    let mut low = 0.0;
    samples
        .iter()
        .map(|x| {
            low += step * (x - low);
            low * 0.5 + (x - low) * 2.0
        })
        .collect()
}

fn wav(path: &Path, samples: &[f64], rate: u32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 24,
        sample_format: SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for x in samples {
        wav.write_sample((x.clamp(-1.0, 1.0) * 8_388_607.0) as i32)
            .unwrap();
    }
    wav.finalize().unwrap();
}

fn compared(a: &[f64], b: &[f64]) -> Comparison {
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, a, RATE);
    wav(&second, b, RATE);
    let comparison = compare(&first, &second, 1.0).unwrap();
    println!("{comparison}");
    comparison
}

fn offset(a: &[f64], b: &[f64]) -> Offset {
    match compared(a, b).answer {
        Answer::Offset(offset) => offset,
        Answer::Unknown(why) => panic!("{why:?}"),
    }
}

fn unknown(a: &[f64], b: &[f64]) -> Unknown {
    match compared(a, b).answer {
        Answer::Unknown(why) => why,
        Answer::Offset(offset) => panic!("{offset:?}"),
    }
}

#[test]
fn a_known_offset_is_found_to_the_frame_both_ways() {
    let source = speech(1, 60.0);
    for frames in [0, 1, 4321, -777, 15_999] {
        let found = offset(&source, &later(&source, frames));
        assert_eq!(found.frames, frames);
        assert_eq!(
            (found.spread, found.steady, found.inverted),
            (0, true, false)
        );
        assert!(found.agree >= 8, "{found:?}");
    }
}

#[test]
fn other_sources_and_noise_on_top_do_not_hide_it() {
    let source = speech(1, 120.0);
    // Two others as loud as the source, a chord, and noise 30 dB down.
    let others = mix(&speech(2, 120.0), 1.0, &speech(3, 120.0), 1.0);
    let mut noise = Noise(9);
    let hiss: Vec<f64> = source.iter().map(|_| noise.next() * 0.01).collect();
    let bed = mix(&mix(&others, 1.0, &chord(120.0), 0.5), 1.0, &hiss, 1.0);
    // Beside them, and 14 dB under them.
    for level in [1.0, 0.2] {
        let stream = mix(&later(&source, 5003), level, &bed, 0.5);
        let found = offset(&source, &stream);
        assert_eq!((found.frames, found.steady), (5003, true));
        assert!(found.agree >= 12, "{found:?}");
    }
}

#[test]
fn another_level_an_equaliser_and_the_other_polarity_do_not_matter() {
    let source = speech(1, 60.0);
    let quiet: Vec<f64> = later(&source, 2500).iter().map(|x| x * 0.05).collect();
    assert_eq!(offset(&source, &quiet).frames, 2500);
    let coloured = equalised(&later(&source, 2500));
    let found = offset(&source, &coloured);
    assert!(found.frames.abs_diff(2500) <= 1, "{found:?}");
    let down: Vec<f64> = coloured.iter().map(|x| -x * 0.3).collect();
    let found = offset(&source, &down);
    assert!(
        found.inverted && found.frames.abs_diff(2500) <= 1,
        "{found:?}"
    );
}

#[test]
fn an_offset_that_changes_on_the_way_is_told() {
    let source = speech(1, 120.0);
    let (early, late) = (later(&source, 3000), later(&source, 3480));
    let turn = source.len() * 2 / 3;
    let stream = [&early[..turn], &late[turn..]].concat();
    let found = offset(&source, &stream);
    assert_eq!((found.frames, found.steady), (3000, false));
}

#[test]
fn an_offset_that_creeps_does_not_stay_the_same() {
    // Two clocks that run apart: each window is near the next, the last far
    // from the first.
    let windows: Vec<Window> = (0..10)
        .map(|n| Window {
            at: n * 1000,
            frames: 100 + 3 * n as i64,
            over_next: 5.0,
            over_rest: 20.0,
            inverted: false,
        })
        .collect();
    let Answer::Offset(found) = answer(&windows, 4) else {
        panic!("no offset")
    };
    assert_eq!((found.agree, found.spread, found.steady), (10, 27, false));
}

#[test]
fn where_nothing_can_be_told_it_says_so() {
    let source = speech(1, 60.0);
    let silence = vec![0.0; source.len()];
    assert_eq!(unknown(&source, &silence), Unknown::Silent);
    // Something else altogether, and the source beyond the farthest offset.
    assert_eq!(unknown(&source, &speech(2, 60.0)), Unknown::NotFound);
    assert_eq!(unknown(&source, &later(&source, 20_000)), Unknown::NotFound);
    // A steady tone is as much alike a period later.
    let tone: Vec<f64> = (0..source.len())
        .map(|n| (n as f64 * 0.1).sin() * 0.3)
        .collect();
    assert_eq!(unknown(&tone, &later(&tone, 100)), Unknown::NotFound);
    let music = chord(60.0);
    assert_eq!(unknown(&music, &later(&music, 100)), Unknown::NotFound);
}

#[test]
fn windows_that_contradict_each_other_are_no_answer() {
    let window = |frames, over_next| Window {
        at: 0,
        frames,
        over_next,
        over_rest: 20.0,
        inverted: false,
    };
    let told = |offsets: &[i64]| {
        answer(
            &offsets.iter().map(|o| window(*o, 2.0)).collect::<Vec<_>>(),
            4,
        )
    };
    assert_eq!(told(&[1, 1]), Answer::Unknown(Unknown::Silent));
    assert_eq!(
        told(&[10, 10, 10, 500, 900, 1400]),
        Answer::Unknown(Unknown::Contradiction)
    );
    assert_eq!(
        told(&[10, 12, 900, 11, 14]),
        Answer::Offset(Offset {
            frames: 12,
            agree: 4,
            spread: 4,
            steady: true,
            inverted: false
        })
    );
    let few = [window(10, 2.0), window(10, 2.0), window(10, 1.1)];
    assert_eq!(answer(&few, 4), Answer::Unknown(Unknown::NotFound));
}

#[test]
fn files_that_do_not_fit_together_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name);
    wav(&file("a"), &speech(1, 5.0), RATE);
    wav(&file("other rate"), &speech(1, 5.0), 48_000);
    wav(&file("short"), &speech(1, 1.0), RATE);
    let error = |b: &str, far| compare(&file("a"), &file(b), far).unwrap_err();
    assert!(matches!(error("other rate", 1.0), CompareError::Rates(..)));
    assert!(matches!(error("short", 1.0), CompareError::Short(_)));
    assert!(matches!(error("none", 1.0), CompareError::Wav { .. }));
    assert!(matches!(error("a", 0.0), CompareError::Farthest(_)));
    assert!(matches!(error("a", f64::NAN), CompareError::Farthest(_)));
}

#[test]
fn a_short_recording_still_has_an_answer() {
    let source = speech(1, 12.0);
    let found = offset(&source, &later(&source, 1234));
    assert_eq!(found.frames, 1234);
}
