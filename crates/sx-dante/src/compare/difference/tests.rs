use super::super::tests::{RATE, later, speech, wav};
use super::*;

/// A piece at this rate, in frames, and a part of it.
const PIECE: usize = 8192;
const PART: usize = PIECE / PARTS;
const MOMENT: usize = PART / faults::MOMENTS;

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

const NONE: Faults = Faults {
    absent: vec![],
    level: vec![],
    unlike: Unlike::At(vec![]),
};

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
        let Gain { usual, all, most } = is.gain.unwrap();
        let gains = [usual, all[0], all[1], most[0], most[1]];
        assert!(gains.iter().all(|gain| near(*gain, -1.0)));
        // 1 - 0.891 of it.
        assert!(near(is.rest, -19.27), "{}", is.rest);
        assert_eq!(is.octaves.len(), 8, "31 Hz to 4 kHz");
        for octave in &is.octaves {
            let [one, two] = octave.levels;
            assert!(near(two - one, -1.0), "{octave:?}");
        }
        assert_eq!(is.faults, NONE);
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
fn what_is_usual_is_that_of_the_loud_parts() {
    let gain = |parts: &[(f64, f64)]| {
        let mut levels = Levels::default();
        for (one, two) in parts {
            levels.part(&[*one], &[*two]);
        }
        levels.gain()
    };
    // Parts without the sound of both do not count.
    let soft = SOUND.sqrt() * 1.000_001;
    let less = soft * 0.9;
    assert_eq!(gain(&[(soft, less), (less, soft), (0.5, 0.0)]), None);
    let is = gain(&[(soft, soft)]).unwrap();
    assert_eq!((is.usual, is.all), (0.0, [0.0, 0.0]));
    // Three soft parts and a loud one.
    let is = gain(&[(0.01, 0.1), (0.5, 0.5), (0.01, 0.1), (0.01, 0.1)]).unwrap();
    assert!(near(is.usual, 0.0) && near(is.most[1], 20.0), "{is:?}");
    // The louder one of the two counts.
    let is = gain(&[(0.1, 0.5), (0.2, 0.2), (0.2, 0.2)]).unwrap();
    assert!(near(is.usual, 13.98), "{is:?}");
    // Just half of the power is below it.
    let is = gain(&[(0.5, 0.25), (0.5, 0.5)]).unwrap();
    assert!(near(is.usual, -6.02), "{is:?}");
}

#[test]
fn moments_with_sound_in_one_of_them_are_told() {
    let mut one = tones(&[(1000.0, 0.1)], 4 * PIECE);
    let mut two = one.clone();
    // Three parts without the second, over the edge of a piece.
    two[6 * PART..9 * PART].fill(0.0);
    // Softer, but not by half: no fault. Softer by more: one of the level.
    two[20 * PART..21 * PART].iter_mut().for_each(|x| *x *= 0.6);
    two[22 * PART..23 * PART].iter_mut().for_each(|x| *x *= 0.4);
    // Without the first for one moment.
    one[26 * PART..26 * PART + MOMENT].fill(0.0);
    // One high sample.
    two[28 * PART] = 0.3;
    // Nothing in both.
    one[30 * PART..].fill(0.0);
    two[30 * PART..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let list = |faults: &[Fault]| -> Vec<_> {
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
    let Faults {
        absent,
        level,
        unlike,
    } = &is.faults;
    assert_eq!(list(absent), expected);
    assert_eq!(list(level), [(22 * part, part, [-23.0, -31.0])]);
    assert!(near(absent[0].rest, -23.01) && near(level[0].rest, -27.45));
    let Unlike::At(unlike) = unlike else {
        panic!("{is:?}");
    };
    assert_eq!(
        unlike.iter().map(|is| is.at).collect::<Vec<_>>(),
        [28 * part]
    );
    let Gain { usual, all, most } = is.gain.unwrap();
    assert!(near(usual, 0.0) && near(most[1], 0.0), "{is:?}");
    assert!(near(all[0], -7.96) && near(most[0], -4.44), "{is:?}");
    // The part with a moment without the first.
    assert!(near(all[1], 0.28), "{is:?}");
    let told = is.to_string();
    for line in [
        "0:00:02.048 compared: ",
        "all between -7.96 and +0.28 dB.\n",
        "\n2 times one is silent or far softer than the other, 0.196 s in all:\n",
        "\n  at 0:00:00.384 of the first, for 0.192 s: -23.0 dB and -120.0 dB, -23.0 dB are left\n",
        "\nOnce the second is at least 6 dB louder or softer than usual, 0.064 s in all:\n",
        "\nOnce it is not the same sound, 0.004 s in all:\n",
    ] {
        assert!(told.contains(line), "{line}");
    }
    for line in ["lighter", "not compared", "Usually"] {
        assert!(!told.contains(line), "{line}");
    }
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
        let Unlike::At(unlike) = &is.faults.unlike else {
            panic!("{is:?}");
        };
        // A loud click makes the other one far softer.
        let faults = is.faults.absent.iter().chain(unlike);
        let (at, frames): (Vec<_>, Vec<_>) = faults.map(|is| (is.at, is.frames)).unzip();
        assert!(at.iter().all(|at| at + part > from as u64), "{is:?}");
        let frames: u64 = frames.iter().sum();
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
    assert!(matches!(half.faults.unlike, Unlike::Unknown(usual) if usual > -3.0));
    let absent = |is: &Difference| -> Vec<_> {
        (is.faults.absent.iter())
            .map(|is| (is.at, is.frames))
            .collect()
    };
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
    assert_eq!(little.faults.unlike, Unlike::At(vec![]));
}

#[test]
fn only_the_heaviest_faults_are_written() {
    let one = tones(&[(1000.0, 0.1)], 6 * PIECE);
    let mut two = one.clone();
    let every = 2 * PART;
    for nth in 0..WRITTEN + 3 {
        two[nth * every..nth * every + (nth % 8 + 1) * MOMENT].fill(0.0);
    }
    let mut is = differ(&one, &two, 0).unwrap();
    assert_eq!(is.faults.absent.len(), WRITTEN + 3);
    let frames = is.faults.absent.iter().map(|fault| fault.frames);
    assert!(frames.is_sorted_by(|one, next| one >= next));
    let told = is.to_string();
    assert_eq!(told.matches(" of the first").count(), WRITTEN);
    assert!(told.contains("\n  and 3 lighter ones\n"), "{told}");
    is.faults.absent.truncate(WRITTEN);
    assert!(!is.to_string().contains("lighter"));
}

#[test]
fn a_long_soft_gap_is_heavier_than_a_short_loud_one() {
    let frames = 8 * PIECE;
    let mut one = tones(&[(1000.0, 0.1)], frames);
    one[3 * PIECE..].iter_mut().for_each(|x| *x *= 0.05);
    let mut two = one.clone();
    two[PIECE..PIECE + PART].fill(0.0);
    two[4 * PIECE..].fill(0.0);
    let is = differ(&one, &two, 0).unwrap();
    let at: Vec<_> = is
        .faults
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
    assert_eq!(is.faults, NONE);
    assert!(near(is.levels[1], -23.01), "{is:?}");
    assert!(
        is.to_string()
            .contains("\n0:00:01.024 are not compared: the recorder lost frames there.\n")
    );
    let without = differ(&one, &two, 100).unwrap();
    assert_eq!(without.left_out, 0);
    assert_eq!(without.faults.absent.len(), 1);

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
    let Gain { usual, all, most } = is.gain.unwrap();
    // Half of the power is in the last six.
    let expected = [(usual, 17.0), (all[0], 0.0), (all[1], 19.5)];
    let expected = expected
        .into_iter()
        .chain([(most[0], 0.5), (most[1], 18.5)]);
    for (is, expected) in expected {
        assert!(near(is, expected), "{is} {expected}");
    }
    let remark = "\nUsually the second is +17.0 dB: what follows is what differs from that.\n";
    assert!(is.to_string().contains(remark));
}

#[test]
fn silence_has_no_gain_and_what_is_too_short_or_of_another_rate_is_refused() {
    let silence = vec![0.0; PIECE];
    let is = differ(&silence, &silence, 0).unwrap();
    assert_eq!((is.gain, &is.faults), (None, &NONE));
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
