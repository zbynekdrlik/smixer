//! Made-up sound with a known offset. What a mixer does on the way (another
//! level, an equaliser, other sources on top) must not hide it, and where there
//! is nothing to tell, the comparison has to say so.

use super::*;

pub(super) const RATE: u32 = 16_000;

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
pub(super) fn speech(seed: u64, seconds: f64) -> Vec<f64> {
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
pub(super) fn later(samples: &[f64], frames: i64) -> Vec<f64> {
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

pub(super) fn wav(path: &Path, samples: &[f64], rate: u32) {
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
    compared_to(a, b, 1.0)
}

fn compared_to(a: &[f64], b: &[f64], farthest: f64) -> Comparison {
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, a, RATE);
    wav(&second, b, RATE);
    let comparison = compare(&first, &second, farthest).unwrap();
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
    // A few frames are the same offset: an equaliser that moves makes them.
    let near = later(&source, 3003);
    let stream = [&early[..turn], &near[turn..]].concat();
    let found = offset(&source, &stream);
    assert_eq!((found.frames, found.spread, found.steady), (3000, 3, true));
}

#[test]
fn an_offset_longer_than_a_window_is_found_in_every_window() {
    let source = speech(1, 60.0);
    for frames in [120_000, -120_000] {
        let found = compared_to(&source, &later(&source, frames), 8.0);
        let Answer::Offset(offset) = &found.answer else {
            panic!("no offset")
        };
        assert_eq!(offset.frames, frames);
        let parts = cut(source.len() as u64, f64::from(RATE), 8.0).parts;
        assert_eq!((found.windows.len(), found.looked), (parts.len(), 8));
        assert_eq!(found.farthest, 128_000);
        for (window, (from, to)) in found.windows.iter().zip(parts) {
            assert!((from..=to).contains(&window.at), "{window:?}");
            assert!(window.tells(), "{window:?}");
        }
    }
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
fn a_change_near_the_end_that_two_windows_tell_is_a_change() {
    let window = |frames| Window {
        at: 0,
        frames,
        over_next: 5.0,
        over_rest: 20.0,
        inverted: false,
    };
    let steady =
        |offsets: &[i64]| match answer(&offsets.iter().copied().map(window).collect::<Vec<_>>(), 4)
        {
            Answer::Offset(found) => {
                assert_eq!((found.frames, found.agree), (3000, 10));
                found.steady
            }
            Answer::Unknown(why) => panic!("{why:?}"),
        };
    let most = [3000; 10];
    assert!(!steady(&[&most[..], &[3480, 3481]].concat()));
    // Two that agree with nobody are two accidents.
    assert!(steady(&[&most[..], &[3480, 9000]].concat()));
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
fn it_is_upside_down_when_more_than_half_of_the_windows_say_so() {
    for (upside_down, of, told) in [(0, 3, false), (2, 4, false), (3, 5, true)] {
        let windows: Vec<Window> = (0..of)
            .map(|n| Window {
                at: 0,
                frames: 10,
                over_next: 2.0,
                over_rest: 20.0,
                inverted: n < upside_down,
            })
            .collect();
        let Answer::Offset(found) = answer(&windows, 4) else {
            panic!("no offset")
        };
        assert_eq!(found.inverted, told, "{upside_down} of {of}");
    }
}

#[test]
fn files_that_do_not_fit_together_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str| folder.path().join(name);
    wav(&file("a"), &speech(1, 5.0), RATE);
    wav(&file("other rate"), &speech(1, 5.0), 48_000);
    wav(&file("short"), &speech(1, 1.99), RATE);
    wav(&file("long enough"), &speech(1, 2.0), RATE);
    let error = |b: &str, far| compare(&file("a"), &file(b), far).unwrap_err();
    assert!(matches!(error("other rate", 1.0), CompareError::Rates(..)));
    assert_eq!(
        error("short", 1.0).to_string(),
        "the shorter file has 1.99 s; at least 2 s are needed"
    );
    assert!(matches!(error("none", 1.0), CompareError::Wav { .. }));
    assert!(matches!(error("a", 0.0), CompareError::Farthest(_)));
    assert!(matches!(error("a", 60.1), CompareError::Farthest(_)));
    assert!(matches!(error("a", f64::NAN), CompareError::Farthest(_)));
    compare(&file("a"), &file("long enough"), 60.0).unwrap();
}

#[test]
fn a_recording_is_cut_into_windows_over_its_whole_length() {
    // 120 s: 118 s have room for the offset on both sides, 23 windows of 5 s.
    let long = cut(1_920_000, 16_000.0, 1.0);
    assert_eq!(
        (long.far, long.length, long.parts.len()),
        (16_000, 80_000, 23)
    );
    assert_eq!(long.parts[0], (16_000, 16_000 + 82_086 - 80_000));
    assert_eq!(long.parts[22].1, 1_920_000 - 16_000 - 80_000);
    // Hours get no more windows than these, with more to choose from.
    let hours = cut(200_000_000, 16_000.0, 2.0);
    assert_eq!((hours.length, hours.parts.len()), (80_000, 24));
    assert_eq!(hours.parts[1].0, 32_000 + (200_000_000 - 64_000) / 24);
    // Two seconds are enough for three short ones and half a second of offset.
    let short = cut(32_000, 16_000.0, 2.0);
    assert_eq!(
        short,
        Cut {
            far: 8000,
            length: 5333,
            parts: vec![(8000, 8000), (13_333, 13_333), (18_666, 18_667)],
        }
    );
}

#[test]
fn the_loudest_place_of_a_part_is_taken() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.wav");
    // Half a second of sound in ten of near silence.
    let sound: Vec<f64> = (0..160_000)
        .map(|n| {
            let x = if n % 2 == 0 { 0.5 } else { -0.5 };
            if (80_000..88_000).contains(&n) {
                x
            } else {
                x * 0.01
            }
        })
        .collect();
    wav(&path, &sound, RATE);
    let mut channel = Channel::open(&path).unwrap();
    // The places are 8000 frames apart, and a window is probed at four.
    assert_eq!(channel.loudest(8000, 128_000, 8000).unwrap(), 80_000);
    assert_eq!(channel.loudest(8000, 128_000, 32_000).unwrap(), 56_000);
    assert_eq!(channel.loudest(8000, 8000, 8000).unwrap(), 8000);
}

#[test]
fn samples_are_read_as_they_are_in_every_format() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.wav");
    let written = |bits_per_sample, sample_format, channels| {
        let spec = hound::WavSpec {
            channels,
            sample_rate: RATE,
            bits_per_sample,
            sample_format,
        };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for x in [0.0, 0.25, -0.5, 0.75] {
            match sample_format {
                SampleFormat::Float => wav.write_sample(x).unwrap(),
                SampleFormat::Int => wav
                    .write_sample((x * f32::from(i16::MAX)).round() as i32)
                    .unwrap(),
            }
        }
        wav.finalize().unwrap();
        Channel::open(&path)
    };
    let read = |mut channel: Channel| channel.read(1, 2).unwrap();
    assert_eq!(
        read(written(32, SampleFormat::Float, 1).unwrap()),
        [0.25, -0.5]
    );
    assert_eq!(
        read(written(16, SampleFormat::Int, 1).unwrap()),
        [0.25, -0.5]
    );
    let mut short = written(16, SampleFormat::Int, 1).unwrap();
    assert!(short.read(2, 3).is_err(), "past the end");
    let stereo = written(16, SampleFormat::Int, 2).map(|_| ());
    assert!(matches!(
        stereo,
        Err(CompareError::NotMono { channels: 2, .. })
    ));
}

#[test]
fn a_window_fades_in_and_out_and_loses_its_mean() {
    let faded = faded([3.0, 1.0].repeat(100));
    // The fades are four samples long.
    let gains = [0.0, 0.5 - 0.125f64.sqrt(), 0.5, 0.5 + 0.125f64.sqrt(), 1.0];
    for (n, gain) in gains.into_iter().enumerate() {
        let sign = if n % 2 == 0 { 1.0 } else { -1.0 };
        assert!((faded[n] - sign * gain).abs() < 1e-12, "{n}: {}", faded[n]);
        assert!(
            (faded[199 - n] + sign * gain).abs() < 1e-12,
            "{n} from the end"
        );
    }
    assert_eq!(faded[100], 1.0);
}

#[test]
fn the_level_is_the_mean_power_s_root() {
    assert_eq!(level(&[0.5, -0.5]), 0.5);
    assert_eq!(level(&[1.0, 0.0, 0.0, 0.0]), 0.5);
    assert_eq!(level(&[]), 0.0);
}

#[test]
fn the_band_around_a_bin_grows_with_it_and_ends_with_the_spectrum() {
    assert_eq!(around(100, 5, 1000), (85, 116));
    assert_eq!(around(3, 5, 1000), (0, 9));
    assert_eq!(around(995, 5, 1000), (891, 1000));
}

#[test]
fn a_window_with_nothing_to_compare_says_nothing() {
    let nothing = |far: usize, first: Vec<f64>| {
        let correlator = Correlator::new(first.len(), far, f64::from(RATE));
        let around = vec![0.0; far];
        let second = [&around[..], &first, &around].concat();
        let window = correlator.window(first, second).unwrap();
        assert_eq!((window.over_rest, window.inverted), (0.0, false));
        assert!(!window.tells(), "{window:?}");
    };
    // Silence, and a sound looked for no farther than its peak is wide.
    nothing(1000, vec![0.0; 8000]);
    nothing(16, speech(1, 0.5));
}

/// What a window of two seconds says that is in the second channel at each of
/// `places` with the level beside it, looked for up to 1000 frames both ways.
fn window_at(places: &[(i64, f64)]) -> Window {
    let far = 1000;
    let first = speech(1, 2.0);
    let around = vec![0.0; far];
    let still = [&around[..], &first, &around].concat();
    let second = (places.iter()).fold(vec![0.0; still.len()], |sum, (frames, level)| {
        mix(&sum, 1.0, &later(&still, *frames), *level)
    });
    let correlator = Correlator::new(first.len(), far, f64::from(RATE));
    correlator.window(first, second).unwrap()
}

#[test]
fn an_offset_as_far_as_is_looked_for_is_found() {
    for frames in [-1000, 1000] {
        let window = window_at(&[(frames, 1.0)]);
        assert_eq!((window.frames, window.tells()), (frames, true));
    }
}

#[test]
fn an_echo_nearly_as_loud_on_either_side_makes_the_best_place_doubtful() {
    for (best, echo) in [(-300, 300), (300, -300)] {
        let window = window_at(&[(best, 1.0), (echo, 0.9)]);
        assert_eq!((window.frames, window.tells()), (best, false));
    }
}

#[test]
fn a_flattened_spectrum_is_equally_loud_where_there_is_sound() {
    let correlator = Correlator::new(16_000, 8000, f64::from(RATE));
    // Noise with less and less towards the high frequencies.
    let mut noise = Noise(5);
    let mut low = 0.0;
    let sound: Vec<f64> = (0..32_000)
        .map(|_| {
            low += 0.05 * (noise.next() - low);
            low
        })
        .collect();
    let flat = correlator.flat(sound).unwrap();
    assert_eq!(flat.len(), 16_385);
    // From 100 Hz on, in bands of 100 Hz and more.
    let power = |from: usize, to: usize| {
        flat[from..to].iter().map(|x| x.norm_sqr()).sum::<f64>() / (to - from) as f64
    };
    for from in (205..16_000).step_by(1000) {
        let there = power(from, (from + 1000).min(16_385));
        assert!((0.8..1.25).contains(&there), "{there} from bin {from}");
    }
    // Nothing is made of what is not there: a tone is still one.
    let tone = (0..32_000).map(|n| (n as f64 * 0.5).sin()).collect();
    let flat = correlator.flat(tone).unwrap();
    let far = flat[8000..16_000].iter().map(|x| x.norm_sqr());
    let loudest = flat.iter().map(|x| x.norm_sqr()).fold(0.0, f64::max);
    assert!(far.fold(0.0, f64::max) < loudest * 1e-3);
}

#[test]
fn what_was_found_is_told_in_words() {
    let window = |at, frames, over_next| Window {
        at,
        frames,
        over_next,
        over_rest: 7.0,
        inverted: false,
    };
    assert!(window(0, 0, OVER_NEXT).tells());
    assert!(!window(0, 0, 1.29).tells());
    let weak = Window {
        over_rest: 6.9,
        ..window(0, 0, 5.0)
    };
    assert!(!weak.tells());

    let offset = Offset {
        frames: -4800,
        agree: 1,
        spread: 2,
        steady: true,
        inverted: false,
    };
    let mut found = Comparison {
        rate: 96_000,
        answer: Answer::Offset(offset),
        windows: vec![window(192_000, -4800, 12.345), window(960_000, 7, 1.0)],
        looked: 3,
        farthest: 192_000,
    };
    let head = "\
\x20       2.0 s      -4800 frames    -50.000 ms  12.35 times the next best
\x20      10.0 s          7 frames      0.073 ms   1.00 times the next best  (says nothing)
3 windows, 2 with sound in both, 1 that say something; offsets looked for up to 2000 ms
";
    let told = |found: &Comparison| {
        let text = found.to_string();
        text.strip_prefix(head).expect(&text).to_string()
    };
    assert_eq!(
        told(&found),
        "The second is 4800 frames = 50.000 ms ahead of the first.\n\
         1 of 1 windows agree, within 2 frames. It stays the same over the recording."
    );
    found.answer = Answer::Offset(Offset {
        frames: 0,
        steady: false,
        inverted: true,
        ..offset
    });
    assert_eq!(
        told(&found),
        "The second is 0 frames = 0.000 ms behind the first, and upside down.\n\
         1 of 1 windows agree, within 2 frames. \
         It does NOT stay the same over the recording, see above."
    );
    for (why, words) in [
        (Unknown::Silent, "too few windows have sound in both"),
        (Unknown::NotFound, "the one is not found in the other"),
        (Unknown::Contradiction, "the windows contradict each other"),
    ] {
        found.answer = Answer::Unknown(why);
        assert_eq!(told(&found), format!("No offset can be told: {words}."));
    }
}

#[test]
fn a_short_recording_still_has_an_answer() {
    let source = speech(1, 12.0);
    let found = offset(&source, &later(&source, 1234));
    assert_eq!(found.frames, 1234);
}
