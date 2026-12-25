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
        assert_eq!((is.absent, is.unlike), (vec![], Unlike::At(vec![])));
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

/// Where the sound of one is missing and where it is not the same, in moments
/// of one sample each, given as where they are, the first and the second.
fn found(moments: &[(u64, f64, f64)]) -> [Vec<(u64, u64)>; 2] {
    let mut faults = Faults::new(1, 0.0);
    // Most of it is the same.
    for at in 0..20 {
        faults.moment(at, &[0.5], &[0.5]);
    }
    for (at, one, two) in moments {
        faults.moment(*at, &[*one], &[*two]);
    }
    let (absent, unlike) = faults.found(3);
    let Unlike::At(unlike) = unlike else {
        panic!("{unlike:?}");
    };
    [absent, unlike].map(|faults| faults.iter().map(|is| (is.at, is.frames)).collect())
}

#[test]
fn at_a_limit_there_is_sound_and_a_fault() {
    let mut parts = Levels::default();
    let soft = SOUND.sqrt();
    let less = soft * 0.9;
    for (one, two) in [(soft, soft), (soft, less), (less, soft)] {
        parts.part(&[one * 1.000_001], &[two * 1.000_001]);
    }
    assert_eq!(parts.gains, [0.0]);

    // Half as high, and twice as high; a little less than that.
    assert_eq!(found(&[(30, 0.5, 0.25)]), [vec![], vec![(30, 1)]]);
    assert_eq!(found(&[(30, 0.25, 0.5)]), [vec![], vec![(30, 1)]]);
    assert_eq!(found(&[(30, 0.5, 0.26), (31, 0.26, 0.5)]), [vec![], vec![]]);
    // A quarter as high.
    assert_eq!(found(&[(30, 0.5, 0.125)]), [vec![(30, 1)], vec![]]);
    assert_eq!(found(&[(30, 0.125, 0.5)]), [vec![(30, 1)], vec![]]);
    assert_eq!(found(&[(30, 0.126, 0.5)]), [vec![], vec![(30, 1)]]);
    // Only one of them has sound, or neither.
    let soft = soft * 1.000_001;
    assert_eq!(found(&[(30, 0.0, soft)]), [vec![(30, 1)], vec![]]);
    assert_eq!(found(&[(30, soft, 0.0)]), [vec![(30, 1)], vec![]]);
    assert_eq!(found(&[(30, less, 0.0), (31, 0.0, less)]), [vec![], vec![]]);
}

#[test]
fn faults_near_each_other_are_one() {
    let unlike = |at: u64| (at, 0.5, 0.25);
    let [none, near] = found(&[unlike(30), unlike(31), unlike(33)]);
    assert_eq!((none.len(), near), (0, vec![(30, 4)]));
    let [_, apart] = found(&[unlike(30), unlike(33)]);
    assert_eq!(apart, [(30, 1), (33, 1)]);

    let absent = |at: u64| (at, 0.5, 0.0);
    let well = |at: u64| (at, 0.5, 0.5);
    // Silence between them ends nothing, sound does, but not when it is short.
    assert_eq!(found(&[absent(30), absent(90)])[0], [(30, 61)]);
    let [ended, _] = found(&[absent(30), well(31), absent(33)]);
    assert_eq!(ended, [(30, 1), (33, 1)]);
    assert_eq!(found(&[absent(30), well(31), absent(32)])[0], [(30, 3)]);
}

#[test]
fn the_moment_in_which_the_sound_goes_or_comes_back_is_no_fault_of_its_own() {
    let [absent, unlike] = found(&[
        (28, 0.5, 0.25),
        (39, 0.5, 0.25),
        (40, 0.5, 0.0),
        (41, 0.5, 0.0),
        (42, 0.5, 0.25),
        (43, 0.5, 0.5),
        (46, 0.5, 0.25),
    ]);
    assert_eq!(absent, [(40, 2)]);
    assert_eq!(unlike, [(28, 1), (46, 1)]);
}

#[test]
fn the_usual_difference_is_taken_off() {
    // The second is half as high all the time: 6 dB.
    let mut faults = Faults::new(1, -20.0 * 2f64.log10());
    for at in 0..9 {
        faults.moment(at, &[0.5], &[0.25]);
    }
    faults.moment(9, &[0.5], &[0.5]);
    faults.moment(20, &[0.5], &[0.06]);
    let (absent, unlike) = faults.found(3);
    let Unlike::At(unlike) = unlike else {
        panic!("{unlike:?}");
    };
    let at = |faults: &[Fault]| faults.iter().map(|fault| fault.at).collect::<Vec<_>>();
    assert_eq!((at(&absent), at(&unlike)), (vec![20], vec![9]));
    // The levels are told as they are.
    assert!(near(unlike[0].levels[1], -6.02) && near(unlike[0].rest, -6.02));
}

#[test]
fn one_high_sample_is_a_fault_though_it_has_little_power() {
    let one = [0.5; 8];
    for (height, faults) in [(1.0, 1), (0.9, 0)] {
        let mut two = one;
        two[3] = height;
        for (one, two) in [(one, two), (two, one)] {
            let mut found = Faults::new(8, 0.0);
            found.moment(0, &one, &two);
            assert_eq!(found.unlike.len(), faults, "{height}");
            assert!(found.left[0] < 0.1);
        }
    }
}

#[test]
fn moments_with_sound_in_one_of_them_are_told() {
    let mut one = tones(&[(1000.0, 0.1)], 4 * PIECE);
    let mut two = one.clone();
    // Three parts without the second, over the edge of a piece.
    two[6 * PART..9 * PART].fill(0.0);
    // Softer, but not by half: no fault. Softer by more: not the same sound.
    two[20 * PART..21 * PART].iter_mut().for_each(|x| *x *= 0.6);
    two[22 * PART..23 * PART].iter_mut().for_each(|x| *x *= 0.4);
    // Without the first for one moment.
    one[26 * PART..26 * PART + MOMENT].fill(0.0);
    // Nothing in both.
    one[30 * PART..].fill(0.0);
    two[30 * PART..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let told = |faults: &[Fault]| -> Vec<_> {
        (faults.iter())
            .map(|fault| (fault.at, fault.frames, fault.levels.map(f64::round)))
            .collect()
    };
    let part = PART as u64;
    // Silence counts as -120 dB, the tone has -23.
    let expected = [
        (6 * part, 3 * part, [-23.0, -120.0]),
        (26 * part, MOMENT as u64, [-120.0, -23.0]),
    ];
    assert_eq!(told(&is.absent), expected);
    let Unlike::At(unlike) = &is.unlike else {
        panic!("{is:?}");
    };
    assert_eq!(told(unlike), [(22 * part, part, [-23.0, -31.0])]);
    assert!(near(is.absent[0].rest, -23.01) && near(unlike[0].rest, -27.45));
    let [least, low, middle, high, most] = is.gain.unwrap();
    assert!([middle, high].iter().all(|gain| near(*gain, 0.0)), "{is:?}");
    assert!(near(least, -7.96) && near(low, -4.44), "{is:?}");
    // The part with a moment without the first.
    assert!(near(most, 0.28), "{is:?}");
    let told = is.to_string();
    for line in [
        "0:00:02.048 compared: ",
        "all between -7.96 and +0.28 dB.\n",
        "\n2 times one is silent or far softer than the other, 0.196 s in all:\n",
        "\n  at 0:00:00.384 of the first, for 0.192 s: -23.0 dB and -120.0 dB, -23.0 dB are left\n",
        "\nOnce it is not the same sound, 0.064 s in all:\n",
    ] {
        assert!(told.contains(line), "{line}");
    }
    assert!(!told.contains("lighter") && !told.contains("not compared"));
}

#[test]
fn what_leaves_the_level_as_it_is_is_a_fault_too() {
    let mix = speech(5, 6.0);
    // Near the end: a jump of 20 ms in time, upside down, one high sample.
    let from = mix.len() * 2 / 3;
    let mut jumps = mix.clone();
    jumps[from..].copy_from_slice(&mix[from - 320..mix.len() - 320]);
    let mut turned = mix.clone();
    turned[from..].iter_mut().for_each(|x| *x = -*x);
    let mut click = mix.clone();
    click[from] = 0.9;
    let part = PART as u64;
    for (two, at_least) in [(jumps, 8_000), (turned, 8_000), (click, 1)] {
        let is = differ(&mix, &two, 0).unwrap();
        let Unlike::At(unlike) = &is.unlike else {
            panic!("{is:?}");
        };
        let mut faults = is.absent.iter().chain(unlike);
        assert!(faults.all(|fault| fault.at + part > from as u64), "{is:?}");
        // A loud click makes the other one far softer.
        let faults = is.absent.iter().chain(unlike);
        let frames: u64 = faults.map(|fault| fault.frames).sum();
        assert!(frames >= at_least, "{frames}");
    }
}

#[test]
fn where_they_are_never_alike_only_missing_sound_is_told() {
    let one = tones(&[(200.0, 0.1), (500.0, 0.1)], 6 * PIECE);
    let left = |turn: usize| -> Difference {
        // The second tone is `turn` of the 32 frames of its period ahead.
        let ahead = tones(&[(500.0, 0.1)], 6 * PIECE + turn);
        let low = tones(&[(200.0, 0.1)], 6 * PIECE);
        let mut two: Vec<f64> = (low.iter().zip(&ahead[turn..]))
            .map(|(a, b)| a + b)
            .collect();
        two[8 * PART..10 * PART].fill(0.0);
        differ(&one, &two, 0).unwrap()
    };
    let half = left(16);
    assert!(matches!(half.unlike, Unlike::Unknown(usual) if usual > -3.0));
    let absent =
        |is: &Difference| -> Vec<_> { is.absent.iter().map(|is| (is.at, is.frames)).collect() };
    let expected = [(8 * PART as u64, 2 * PART as u64)];
    assert_eq!(absent(&half), expected);
    let told = half.to_string();
    let last = " are usually left.";
    assert!(
        told.contains("cannot be told") && told.ends_with(last),
        "{told}"
    );
    let little = left(1);
    assert_eq!(absent(&little), expected);
    assert_eq!(little.unlike, Unlike::At(vec![]));
}

#[test]
fn only_the_heaviest_faults_are_written() {
    let one = tones(&[(1000.0, 0.1)], 6 * PIECE);
    let mut two = one.clone();
    let every = 2 * PART;
    for nth in 0..WRITTEN + 3 {
        two[nth * every..nth * every + (nth % 8 + 1) * MOMENT].fill(0.0);
    }
    let is = differ(&one, &two, 0).unwrap();
    assert_eq!(is.absent.len(), WRITTEN + 3);
    let frames = is.absent.iter().map(|fault| fault.frames);
    assert!(frames.is_sorted_by(|one, next| one >= next));
    let told = is.to_string();
    assert_eq!(told.matches(" of the first").count(), WRITTEN);
    assert!(told.contains("\n  and 3 lighter ones\n"), "{told}");
    let absent = is.absent[..WRITTEN].to_vec();
    assert!(!Difference { absent, ..is }.to_string().contains("lighter"));
}

#[test]
fn a_long_soft_gap_is_heavier_than_a_short_loud_one() {
    let frames = 6 * PIECE;
    let mut one = tones(&[(1000.0, 0.1)], frames);
    one[3 * PIECE..].iter_mut().for_each(|x| *x *= 0.05);
    let mut two = one.clone();
    two[PIECE..PIECE + PART].fill(0.0);
    two[4 * PIECE..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let at: Vec<_> = is
        .absent
        .iter()
        .map(|fault| fault.at / PIECE as u64)
        .collect();
    assert_eq!(at, [4, 1]);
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
    assert_eq!((is.frames, is.left_out), (2 * piece, 2 * piece));
    assert_eq!(is.unlike, Unlike::At(vec![]));
    assert!(near(is.levels[1], -23.01), "{is:?}");
    assert!(
        is.to_string()
            .contains("\n0:00:01.024 are not compared: the recorder lost frames there.\n")
    );
    let without = differ(&one, &two, 100).unwrap();
    assert_eq!(without.left_out, 0);
    assert_eq!(without.absent.len(), 1);

    // With nothing left there is no answer.
    let all = [0..2 * piece, 2 * piece..5 * piece];
    let refused = differ_beside(&one, &one, 0, [&[], &all]).unwrap_err();
    assert_eq!(refused.to_string(), "only 0.00 s can be compared");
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
    assert_eq!((is.gain, is.absent.len()), (None, 0));
    assert_eq!(is.levels, [-120.0, -120.0]);
    let nothing = "\nNowhere is one silent or far softer than the other.\nEverywhere else it is the same sound.";
    assert!(is.to_string().ends_with(nothing));

    // With an offset there is less of both.
    for by in [1, -1, i64::MAX, i64::MIN] {
        let refused = differ(&silence, &silence, by);
        assert!(matches!(refused, Err(CompareError::Little(_))), "{by}");
    }
    let refused = differ(&silence, &silence, PIECE as i64 / 2).unwrap_err();
    assert_eq!(refused.to_string(), "only 0.26 s can be compared");
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a.wav"), folder.path().join("b.wav"));
    wav(&first, &silence, RATE);
    wav(&second, &silence, RATE * 2);
    let refused = difference(&first, &second, 0, [&[], &[]]);
    assert!(matches!(refused, Err(CompareError::Rates(RATE, _))));
}
