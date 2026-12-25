use super::*;

/// The frames of a part here; a moment is one frame.
const PART: usize = MOMENTS;
const RATE: f64 = 1000.0;

/// Searches so many `parts` of frames that are all alike but for those `given`
/// by where they are, the first and the second.
fn among(parts: usize, gain: f64, given: &[(u64, f64, f64)]) -> Faults {
    let mut search = Search::new(PART, RATE, gain);
    let scale = 10f64.powf(gain / 20.0);
    let (mut one, mut two) = (vec![0.5; parts * PART], vec![0.5 * scale; parts * PART]);
    for (at, first, second) in given {
        one[*at as usize] = *first;
        two[*at as usize] = *second;
    }
    search.piece(0, &one, &two);
    search.found()
}

/// The same among so many that those given are not usual.
fn found(gain: f64, given: &[(u64, f64, f64)]) -> Faults {
    among(600, gain, given)
}

fn at(faults: &[Fault]) -> Vec<(u64, u64)> {
    let mut at: Vec<_> = faults.iter().map(|is| (is.at, is.frames)).collect();
    at.sort_unstable();
    at
}

/// Where they are not the same sound.
fn unlike(faults: &Faults) -> Vec<(u64, u64)> {
    match &faults.unlike {
        Unlike::At(faults) => at(faults),
        Unlike::Unknown(usual) => panic!("{usual}"),
    }
}

/// The same for `at` and so many frames after it.
fn several(at: u64, frames: usize, first: f64, second: f64) -> Vec<(u64, f64, f64)> {
    let frames = (at..).take(frames);
    frames.map(|at| (at, first, second)).collect()
}

#[test]
fn at_a_limit_there_is_a_fault() {
    // Half as high, and twice as high; a little less than that.
    for (one, two, fault) in [
        (0.5, 0.25, true),
        (0.25, 0.5, true),
        (0.5, 0.26, false),
        (0.26, 0.5, false),
    ] {
        let is = found(0.0, &[(30, one, two)]);
        assert_eq!(unlike(&is), [(30, 1)][..usize::from(fault)], "{one} {two}");
        assert_eq!((is.absent.len(), is.level.len()), (0, 0));
    }
    // A quarter as high.
    for (one, two, fault) in [(0.5, 0.125, true), (0.125, 0.5, true), (0.126, 0.5, false)] {
        let is = found(0.0, &[(30, one, two)]);
        assert_eq!(at(&is.absent).len(), usize::from(fault), "{one} {two}");
        assert_eq!(unlike(&is).len(), usize::from(!fault), "{one} {two}");
    }
    // Only one of them has sound, or neither.
    let soft = SOUND.sqrt() * 1.000_001;
    for (one, two, fault) in [
        (0.0, soft, true),
        (soft, 0.0, true),
        (0.0, soft * 0.9, false),
        (soft * 0.9, 0.0, false),
    ] {
        let is = found(0.0, &[(30, one, two)]);
        assert_eq!(is.absent.len(), usize::from(fault), "{one} {two}");
        assert_eq!(unlike(&is), []);
    }
}

#[test]
fn faults_near_each_other_are_one() {
    let part = PART as u64;
    let two = |next: u64| unlike(&found(0.0, &[(30, 0.5, 0.25), (30 + next, 0.5, 0.25)]));
    assert_eq!(two(part - 1), [(30, part)]);
    assert_eq!(two(part), [(30, 1), (30 + part, 1)]);
}

#[test]
fn one_that_is_absent_stays_so_in_a_pause() {
    // One of them away, silence for so long, and one of them away again.
    let absent = |silence: usize, again: (f64, f64)| {
        let mut given = several(30, 1 + silence, 0.0, 0.0);
        given.push((30, 0.5, 0.0));
        given.push((31 + silence as u64, again.0, again.1));
        at(&found(0.0, &given).absent)
    };
    let two_seconds = 2 * RATE as usize;
    assert_eq!(absent(two_seconds - 1, (0.5, 0.0)), [(30, 2001)]);
    assert_eq!(absent(two_seconds, (0.5, 0.0)), [(30, 1), (2031, 1)]);
    // The other one is absent.
    assert_eq!(absent(5, (0.0, 0.5)), [(30, 1), (36, 1)]);
    // Both had sound between them, for long and for a moment.
    let away = |at: u64| (at, 0.5, 0.0);
    let is = found(0.0, &[away(30), away(30 + PART as u64)]);
    assert_eq!(at(&is.absent).len(), 2);
    assert_eq!(at(&found(0.0, &[away(30), away(33)]).absent), [(30, 4)]);
}

#[test]
fn frames_that_are_left_out_end_a_fault() {
    let mut search = Search::new(PART, RATE, 0.0);
    let (sound, silence) = ([0.5; PART], [0.0; PART]);
    for (at, one) in [(0, &sound), (16, &silence), (32, &sound), (64, &sound)] {
        search.piece(at, one, &silence);
    }
    assert_eq!(at(&search.found().absent), [(0, 48), (64, 16)]);
}

#[test]
fn a_part_with_another_level_is_a_fault_of_its_own() {
    let part = PART as u64;
    // Two parts at half the level, one next to them that is twice as high.
    let mut given = several(2 * part, 2 * PART, 0.5, 0.25);
    given.extend(several(4 * part, PART, 0.25, 0.5));
    given.extend(several(6 * part, PART, 0.5, 0.26));
    let is = found(0.0, &given);
    assert_eq!(at(&is.level), [(2 * part, 2 * part), (4 * part, part)]);
    assert_eq!((is.absent.len(), unlike(&is)), (0, vec![]));
    let level = is.level.iter().find(|fault| fault.at == 2 * part).unwrap();
    assert_eq!(level.levels.map(f64::round), [-6.0, -12.0]);
}

#[test]
fn what_is_a_fault_of_one_kind_is_none_of_the_next() {
    let part = PART as u64;
    // Away for most of a part, and going and coming back at its ends.
    let mut given = several(33, PART - 3, 0.5, 0.0);
    given.push((32, 0.5, 0.25));
    given.push((46, 0.5, 0.25));
    // Not next to it.
    given.push((29, 0.5, 0.25));
    given.push((49, 0.5, 0.25));
    let is = found(0.0, &given);
    assert_eq!(at(&is.absent), [(33, part - 3)]);
    assert_eq!(is.level, []);
    assert_eq!(unlike(&is), [(29, 1), (49, 1)]);
}

#[test]
fn the_usual_difference_is_taken_off() {
    for gain in [-7.0, 7.0] {
        let scale = 10f64.powf(gain / 20.0);
        let is = found(gain, &[(30, 0.5, 0.5 * scale / 2.0), (60, 0.5, 0.0)]);
        assert_eq!(
            (at(&is.absent), unlike(&is)),
            (vec![(60, 1)], vec![(30, 1)])
        );
        assert_eq!(is.level, []);
        // The levels are told as they are.
        assert!((is.absent[0].levels[0] + 6.02).abs() < 0.01);
        assert_eq!(found(gain, &[]).unlike, Unlike::At(vec![]));
    }
}

#[test]
fn one_high_sample_is_a_fault_though_it_has_little_power() {
    // Eight frames in a moment.
    let one = [0.5; 8 * PART];
    for (height, faults) in [(1.0, 1), (0.9, 0)] {
        let mut two = one;
        two[3] = height;
        for (one, two) in [(one, two), (two, one)] {
            let mut search = Search::new(8 * PART, RATE, 0.0);
            search.piece(0, &one, &two);
            assert!(search.left[0] < 0.1);
            assert_eq!(unlike(&search.found()).len(), faults, "{height}");
        }
    }
    // The second one is usually half as high.
    let mut two = [0.25; 8 * PART];
    two[3] = 0.45;
    let mut search = Search::new(8 * PART, RATE, -20.0 * 2f64.log10());
    search.piece(0, &one, &two);
    assert_eq!(unlike(&search.found()), []);
}

#[test]
fn when_much_is_usually_left_more_of_it_tells_nothing() {
    // The second one lower by so much: a quarter leaves -12 dB.
    let usually = |less: f64| {
        let mut search = Search::new(PART, RATE, 0.0);
        search.piece(0, &[0.5; PART], &[0.5 * (1.0 - less); PART]);
        search.found().unlike
    };
    assert_eq!(usually(0.24), Unlike::At(vec![]));
    for less in [0.25, 0.3] {
        let Unlike::Unknown(left) = usually(less) else {
            panic!("{less}");
        };
        assert!((left - 20.0 * less.log10()).abs() < 0.01, "{left}");
    }
    // What half of the moments have is usual.
    for (moments, known) in [(7, true), (8, false)] {
        let is = among(1, 0.0, &several(0, moments, 0.5, 0.25));
        assert_eq!(matches!(is.unlike, Unlike::At(_)), known, "{moments}");
    }
}

#[test]
fn much_that_is_left_is_a_fault_though_none_of_it_is_high() {
    // One high sample in both; all others are turned over.
    let mut one = [0.2; 8 * PART];
    let mut two = [0.2; 8 * PART];
    (one[0], two[0]) = (1.0, 1.0);
    two[1..8].fill(-0.2);
    let mut search = Search::new(8 * PART, RATE, 0.0);
    search.piece(0, &one, &two);
    assert_eq!(unlike(&search.found()), [(0, 8)]);
}

#[test]
fn the_higher_and_the_longer_is_the_heavier() {
    let mut given = several(30, 2, 0.5, 0.0);
    given.extend(several(100, 40, 0.05, 0.0));
    given.extend(several(200, 10, 0.05, 0.0));
    let is = found(0.0, &given);
    let at: Vec<_> = is.absent.iter().map(|fault| fault.at).collect();
    assert_eq!(at, [100, 30, 200]);
}
