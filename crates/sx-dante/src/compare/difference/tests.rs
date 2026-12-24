use super::super::tests::{RATE, later, speech, wav};
use super::*;

/// A piece at this rate, in frames, and a part of it.
const PIECE: usize = 8192;
const PART: usize = PIECE / PARTS;

fn differ(a: &[f64], b: &[f64], by: i64) -> Result<Difference, CompareError> {
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, a, RATE);
    wav(&second, b, RATE);
    let difference = difference(&first, &second, by);
    if let Ok(difference) = &difference {
        println!("{difference}");
    }
    difference
}

/// Tones of these frequencies and levels, `frames` long.
fn tones(of: &[(f64, f64)], frames: usize) -> Vec<f64> {
    (0..frames)
        .map(|n| {
            let turn = std::f64::consts::TAU * n as f64 / f64::from(RATE);
            of.iter().map(|(hz, loud)| loud * (turn * hz).sin()).sum()
        })
        .collect()
}

fn near(is: f64, expected: f64) -> bool {
    (is - expected).abs() < 0.02
}

#[test]
fn a_piece_is_shorter_than_seven_tenths_of_a_second() {
    let pieces = [16_000.0, 44_100.0, 96_000.0].map(piece);
    assert_eq!(pieces, [PIECE, 16_384, 65_536]);
}

#[test]
fn the_same_mix_softer_and_later_differs_by_its_level_only() {
    let mix = speech(5, 6.0);
    let softer: Vec<f64> = mix.iter().map(|x| x * 0.891_250_938).collect();
    for by in [37, -900] {
        let is = differ(&mix, &later(&softer, by), by).unwrap();
        assert_eq!(is.rate, RATE);
        let frames = (mix.len() - by.unsigned_abs() as usize) / PIECE * PIECE;
        assert_eq!(is.frames, frames as u64);
        assert!(near(is.levels[1] - is.levels[0], -1.0), "{is:?}");
        assert!(is.gain.unwrap().iter().all(|gain| near(*gain, -1.0)));
        // 1 - 0.891 of it.
        assert!(near(is.rest, -19.27), "{}", is.rest);
        assert_eq!(is.octaves.len(), 8, "31 Hz to 4 kHz");
        for octave in &is.octaves {
            let [one, two] = octave.levels;
            assert!(near(two - one, -1.0), "{octave:?}");
        }
        assert_eq!(is.faults, []);
    }
    // One frame beside it, much more is left.
    let is = differ(&mix, &later(&mix, 1), 0).unwrap();
    assert!(is.rest > -19.0, "{}", is.rest);
}

#[test]
fn every_octave_has_its_own_level() {
    let frames = 4 * PIECE;
    let one = tones(&[(125.0, 0.1), (1000.0, 0.1), (4000.0, 0.2)], frames);
    let two = tones(&[(125.0, 0.1), (1000.0, 0.05), (4000.0, 0.4)], frames);
    let is = differ(&one, &two, 0).unwrap();
    let of = |hz: f64| is.octaves.iter().find(|o| o.middle == hz).unwrap().levels;
    // A tone's power is half the square of its height.
    for (hz, first, second) in [
        (125.0, -23.01, -23.01),
        (1000.0, -23.01, -29.03),
        (4000.0, -16.99, -10.97),
    ] {
        let [one, two] = of(hz);
        assert!(near(one, first) && near(two, second), "{hz}: {one} {two}");
    }
    assert!(
        of(500.0).iter().all(|level| *level < -80.0),
        "nothing there"
    );
    assert!(near(is.levels[0], -15.23), "{:?}", is.levels);
    let line = "\n     1000 Hz   -23.0 dB   -29.0 dB   -6.02 dB\n";
    assert!(is.to_string().contains(line));
}

#[test]
fn at_a_limit_there_is_sound_and_a_fault() {
    let mut found = Found::default();
    found.part(0, 1, [SOUND; 2]);
    assert_eq!(found.gains, [0.0]);
    found.judge(1, 1, FAR);
    assert_eq!(found.faults.len(), 1);
}

#[test]
fn moments_with_sound_in_one_of_them_are_told() {
    let mut one = tones(&[(1000.0, 0.1)], 4 * PIECE);
    let mut two = one.clone();
    // Three parts without the second, over the edge of a piece.
    two[6 * PART..9 * PART].fill(0.0);
    // And at once after them one without the first.
    one[9 * PART..10 * PART].fill(0.0);
    // Softer, but not far: no fault. Softer by more: one.
    two[20 * PART..21 * PART].iter_mut().for_each(|x| *x *= 0.6);
    two[22 * PART..23 * PART].iter_mut().for_each(|x| *x *= 0.4);
    two[23 * PART..24 * PART].iter_mut().for_each(|x| *x *= 0.2);
    two[24 * PART..25 * PART].iter_mut().for_each(|x| *x *= 0.4);
    // Nothing in both.
    one[30 * PART..].fill(0.0);
    two[30 * PART..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let faults: Vec<_> = (is.faults.iter())
        .map(|fault| (fault.at, fault.frames, fault.gain.round()))
        .collect();
    let part = PART as u64;
    // Silence counts as -120 dB, the tone has -23.
    let expected = [
        (6 * part, 3 * part, -97.0),
        (9 * part, part, 97.0),
        (22 * part, 3 * part, -14.0),
    ];
    assert_eq!(faults, expected);
    let [low, middle, high] = is.gain.unwrap();
    assert!([low, middle, high].iter().all(|gain| near(*gain, 0.0)));
    let told = is.to_string();
    for line in [
        "0:00:02.0 compared: ",
        "  at 0:00:00.3 for 0.19 s the second -97.0 dB\n",
        "  at 0:00:00.5 for 0.06 s the second +97.0 dB\n",
        "3 times they are more than 6 dB apart.",
    ] {
        assert!(told.contains(line), "{line}");
    }
}

#[test]
fn how_the_moments_differ_is_told_without_the_farthest() {
    let one = tones(&[(1000.0, 0.1)], 5 * PIECE);
    let mut two = one.clone();
    // 40 parts, each a little louder than the one before.
    for (nth, part) in two.chunks_mut(PART).enumerate() {
        part.iter_mut()
            .for_each(|x| *x *= 10f64.powf(nth as f64 / 200.0));
    }
    let is = differ(&one, &two, 0).unwrap();
    let [low, middle, high] = is.gain.unwrap();
    assert!(
        near(low, 0.1) && near(middle, 1.9) && near(high, 3.7),
        "{is:?}"
    );
}

#[test]
fn silence_has_no_gain_and_what_is_too_short_or_of_another_rate_is_refused() {
    let silence = vec![0.0; PIECE];
    let is = differ(&silence, &silence, 0).unwrap();
    assert_eq!((is.gain, is.faults.len()), (None, 0));
    assert_eq!(is.levels, [-120.0, -120.0]);
    assert!(
        is.to_string()
            .ends_with("They are never more than 6 dB apart.")
    );

    // With an offset there is less of both.
    for by in [1, -1, i64::MAX, i64::MIN] {
        let refused = differ(&silence, &silence, by);
        assert!(matches!(refused, Err(CompareError::Little(_))), "{by}");
    }
    let refused = differ(&silence, &silence, PIECE as i64 / 2).unwrap_err();
    assert_eq!(refused.to_string(), "only 0.26 s are in both");
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, &silence, RATE);
    wav(&second, &silence, RATE * 2);
    let refused = difference(&first, &second, 0);
    assert!(matches!(refused, Err(CompareError::Rates(RATE, _))));
}
