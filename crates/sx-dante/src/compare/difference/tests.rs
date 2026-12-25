use super::super::tests::{RATE, later, speech, wav};
use super::*;

/// A piece at this rate, in frames, and a part of it.
const PIECE: usize = 8192;
const PART: usize = PIECE / PARTS;
const MOMENT: usize = PART / MOMENTS;

fn differ(a: &[f64], b: &[f64], by: i64) -> Result<Difference, CompareError> {
    differ_beside(a, b, by, [&[], &[]])
}

/// The same with holes in the first or the second.
fn differ_beside(
    a: &[f64],
    b: &[f64],
    by: i64,
    holes: [&[Range<u64>]; 2],
) -> Result<Difference, CompareError> {
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, a, RATE);
    wav(&second, b, RATE);
    let difference = difference(&first, &second, by, holes);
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

/// What is found in moments of one sample each: the first, the second, and
/// where they are.
fn found(moments: &[(u64, f64, f64)]) -> Vec<(u64, u64)> {
    let mut found = Found::default();
    for (at, one, two) in moments {
        found.moment(*at, 3, [&[*one], &[*two], &[two - one]]);
    }
    let faults = found.faults.iter();
    faults.map(|fault| (fault.at, fault.end)).collect()
}

#[test]
fn at_a_limit_there_is_sound_and_a_fault() {
    let mut parts = Found::default();
    parts.part([SOUND; 2]);
    parts.part([SOUND, SOUND * 0.9]);
    parts.part([SOUND * 0.9, SOUND]);
    assert_eq!(parts.gains, [0.0]);

    let soft = SOUND.sqrt();
    // Half as high, and twice as high; a little less than that.
    assert_eq!(found(&[(0, 0.5, 0.25)]), [(0, 1)]);
    assert_eq!(found(&[(0, 0.25, 0.5)]), [(0, 1)]);
    assert_eq!(found(&[(0, 0.5, 0.26), (1, 0.26, 0.5)]), []);
    // Only one of them has sound, or neither.
    assert_eq!(found(&[(0, 0.0, soft)]), [(0, 1)]);
    assert_eq!(found(&[(0, soft, 0.0)]), [(0, 1)]);
    assert_eq!(found(&[(0, soft * 0.9, 0.0), (1, 0.0, soft * 0.9)]), []);
}

#[test]
fn one_high_sample_is_a_fault_though_it_has_little_power() {
    let one = [0.5; 8];
    for (height, faults) in [(1.0, 1), (0.9, 0)] {
        let (mut two, mut rest) = (one, [0.0; 8]);
        two[3] = height;
        rest[3] = height - 0.5;
        assert!(power(&rest) < 0.1 * power(&two));
        let mut found = Found::default();
        found.moment(0, 1, [&one, &two, &rest]);
        assert_eq!(found.faults.len(), faults, "{height}");
    }
}

#[test]
fn faults_near_each_other_are_one() {
    let at = |at: u64| (at, 1.0, 0.0);
    assert_eq!(found(&[at(10), at(11), at(14)]), [(10, 15)]);
    assert_eq!(found(&[at(10), at(14)]), [(10, 11), (14, 15)]);
}

#[test]
fn moments_with_sound_in_one_of_them_are_told() {
    let mut one = tones(&[(1000.0, 0.1)], 4 * PIECE);
    let mut two = one.clone();
    // Three parts without the second, over the edge of a piece.
    two[6 * PART..9 * PART].fill(0.0);
    // Softer, but not by half: no fault. Softer by more: one.
    two[20 * PART..21 * PART].iter_mut().for_each(|x| *x *= 0.6);
    two[22 * PART..23 * PART].iter_mut().for_each(|x| *x *= 0.4);
    // Without the first for one moment.
    one[26 * PART..26 * PART + MOMENT].fill(0.0);
    // Nothing in both.
    one[30 * PART..].fill(0.0);
    two[30 * PART..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let faults: Vec<_> = (is.faults.iter())
        .map(|fault| (fault.at, fault.frames, fault.levels.map(f64::round)))
        .collect();
    let part = PART as u64;
    // The heaviest first. Silence counts as -120 dB, the tone has -23.
    let expected = [
        (6 * part, 3 * part, [-23.0, -120.0]),
        (22 * part, part, [-23.0, -31.0]),
        (26 * part, MOMENT as u64, [-120.0, -23.0]),
    ];
    assert_eq!(faults, expected);
    let rests: Vec<_> = is.faults.iter().map(|fault| fault.rest).collect();
    assert!(
        near(rests[0], -23.01) && near(rests[1], -27.45),
        "{rests:?}"
    );
    let [least, low, middle, high, most] = is.gain.unwrap();
    assert!([middle, high].iter().all(|gain| near(*gain, 0.0)), "{is:?}");
    assert!(near(least, -7.96) && near(low, -4.44), "{is:?}");
    // The part with a moment without the first.
    assert!(near(most, 0.28), "{is:?}");
    let told = is.to_string();
    for line in [
        "0:00:02.048 compared: ",
        "\n3 faults, 0.260 s in all, where they differ by half or more:\n",
        "\n  at 0:00:00.384 of the first, for 0.192 s: -23.0 dB and -120.0 dB, -23.0 dB are left\n",
        "all between -7.96 and +0.28 dB.\n",
    ] {
        assert!(told.contains(line), "{line}");
    }
    assert!(!told.contains("lighter") && !told.contains("not compared"));
}

#[test]
fn what_leaves_the_level_as_it_is_is_a_fault_too() {
    let mix = speech(5, 6.0);
    // From the middle on, 20 ms later: a jump in time.
    let middle = mix.len() / 2;
    let mut jumps = mix.clone();
    jumps[middle..].copy_from_slice(&mix[middle - 320..mix.len() - 320]);
    // Upside down from there on.
    let mut turned = mix.clone();
    turned[middle..].iter_mut().for_each(|x| *x = -*x);
    // One sample.
    let mut click = mix.clone();
    click[middle] = 0.9;
    let part = PART as u64;
    for (two, at_least) in [(jumps, 16_000), (turned, 16_000), (click, 1)] {
        let is = differ(&mix, &two, 0).unwrap();
        assert!(
            is.faults
                .iter()
                .all(|fault| fault.at + part > middle as u64)
        );
        let frames: u64 = is.faults.iter().map(|fault| fault.frames).sum();
        assert!(frames >= at_least, "{frames}");
    }
}

#[test]
fn only_the_heaviest_faults_are_written() {
    let one = tones(&[(1000.0, 0.1)], 6 * PIECE);
    let mut two = one.clone();
    let every = 2 * PART;
    for nth in 0..WRITTEN + 3 {
        // Each is a moment longer than the one before.
        two[nth * every..nth * every + (nth % 8 + 1) * MOMENT].fill(0.0);
    }
    let is = differ(&one, &two, 0).unwrap();
    assert_eq!(is.faults.len(), WRITTEN + 3);
    let rests = is.faults.iter().map(|fault| fault.frames);
    assert!(rests.is_sorted_by(|one, next| one >= next));
    let told = is.to_string();
    assert_eq!(told.matches(" of the first").count(), WRITTEN);
    assert!(told.ends_with("\n  and 3 lighter ones"), "{told}");
    let faults = is.faults[..WRITTEN].to_vec();
    let all_written = Difference { faults, ..is };
    assert!(all_written.to_string().ends_with(" dB are left"));
}

#[test]
fn around_a_hole_nothing_is_compared() {
    let one = tones(&[(1000.0, 0.1)], 5 * PIECE);
    let mut two = later(&one, 100);
    // The recorder lost the last frames of one piece, and in the first one the
    // first frame of another.
    let piece = PIECE as u64;
    two[2 * PIECE + 80..2 * PIECE + 100].fill(0.9);
    // Before the first piece and after the last, holes do not matter.
    let first = [3 * piece..3 * piece + 1, 4 * piece..5 * piece];
    let second = [0..100, 2 * piece + 80..2 * piece + 100];
    let is = differ_beside(&one, &two, 100, [&first, &second]).unwrap();
    // The pieces 1 and 3 of the four that both have.
    assert_eq!((is.frames, is.missing), (2 * piece, 2 * piece));
    assert_eq!(is.faults, []);
    assert!(near(is.levels[1], -23.01), "{is:?}");
    assert!(
        is.to_string()
            .contains("\n0:00:01.024 are not compared: the recorder lost frames there.\n")
    );
    let without = differ(&one, &two, 100).unwrap();
    assert_eq!((without.faults.len(), without.missing), (1, 0));

    // With nothing left there is no answer.
    let all = [0..2 * piece, 2 * piece..5 * piece];
    let refused = differ_beside(&one, &one, 0, [&[], &all]).unwrap_err();
    assert_eq!(refused.to_string(), "only 0.00 s are in both");
}

#[test]
fn how_the_moments_differ_is_told_with_the_farthest() {
    let one = tones(&[(1000.0, 0.1)], 5 * PIECE);
    let mut two = one.clone();
    // 40 parts, each a little louder than the one before.
    for (nth, part) in two.chunks_mut(PART).enumerate() {
        part.iter_mut()
            .for_each(|x| *x *= 10f64.powf(nth as f64 / 40.0));
    }
    let is = differ(&one, &two, 0).unwrap();
    let expected = [0.0, 0.5, 9.5, 18.5, 19.5];
    let gain = is.gain.unwrap();
    assert!(
        gain.iter().zip(expected).all(|(is, was)| near(*is, was)),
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
            .ends_with("No faults: nowhere do they differ by half or more.")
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
    let refused = difference(&first, &second, 0, [&[], &[]]);
    assert!(matches!(refused, Err(CompareError::Rates(RATE, _))));
}
