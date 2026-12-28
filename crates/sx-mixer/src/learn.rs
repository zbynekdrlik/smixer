//! Who of the plug-ins that shall learn does so when, and how loud the sound was
//! that each of them learned from.
//!
//! The chains learn at the same time, the plug-ins of one chain one after the
//! other: each hears what the one before it does. One begins once its sound is
//! there and, where a point is known, on that point. What the hall leads is taken
//! as it comes.

use sx_proto::{
    Change, Fader, InsertId, LessonState, LessonStatus, NO_SOUND, POINT_LUFS, PluginId, SPILL_LU,
};

/// How loud a sound is, is noted so often, in seconds in which it is heard.
const EVERY: f64 = 1.0;
/// Fewer values say nothing.
const LEAST: usize = 4;
/// So near to its point a sound is as it should be, in LU, as for AUTO.
const FINE: f64 = 1.0;
/// So long after a change of its gain the loudness is that of both, the sound
/// before it and the one behind it, in seconds.
const MIXED: f64 = 4.0;
/// So many seconds of sound are enough for every plug-in: the slowest of the
/// stream needed nine (26.12.2026). One that shows nothing then has learned what
/// it knew already.
const ENOUGH: f64 = 20.0;
/// So many seconds a chain waits for sound. While one learns nothing can be
/// saved or compared, so it cannot be for ever.
const PATIENCE: f64 = 300.0;

/// How a sound comes to the first insert of a strip or a submaster.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// In LUFS, without the pauses; nothing in silence.
    pub voice: Option<f64>,
    /// How loud it should be.
    pub point: Option<f64>,
    /// Whoever mixes in the hall sets how strong it is.
    pub led_by_hall: bool,
}

/// What has to be done.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// The gain of the strip's source goes up by so many dB.
    Trim { strip: String, by_db: f64 },
    /// The plug-in begins to learn.
    Begin(PluginId),
    /// The one of this chain has heard enough.
    Enough(InsertId),
}

/// What was heard of one sound lately.
struct Ear {
    of: Fader,
    heard: Vec<f64>,
    /// Until the next value, in seconds.
    wait: f64,
    /// It sounds now, and not only what others spill into its microphone.
    sounds: bool,
    /// It was brought to its point, or was there.
    is_settled: bool,
}

impl Ear {
    fn new(of: Fader) -> Self {
        Self {
            of,
            heard: Vec::new(),
            // Its gain may have been changed just before.
            wait: MIXED,
            sounds: false,
            is_settled: false,
        }
    }

    /// The next value, if it is time for one. What is far under the point is
    /// what others spill into an open microphone.
    fn hear(&mut self, seconds: f64, input: Input) -> Option<f64> {
        let is_own = |voice: &f64| input.point.is_none_or(|point| *voice >= point - SPILL_LU);
        let voice = input.voice.filter(is_own);
        self.sounds = voice.is_some();
        let voice = voice?;
        self.wait -= seconds;
        if self.wait > 0.0 {
            return None;
        }
        self.wait = EVERY;
        self.heard.push(voice);
        Some(voice)
    }

    /// Its gain, or that of a part of it, was changed.
    fn begin_again(&mut self) {
        self.heard.clear();
        self.wait = MIXED;
    }

    /// Whether so much was heard that it can be judged.
    fn is_there(&self) -> bool {
        self.heard.len() >= LEAST
    }
}

/// The value in the middle: a shout or a wrong word does not move it.
fn middle(heard: &[f64]) -> Option<f64> {
    let mut heard = heard.to_vec();
    heard.sort_by(f64::total_cmp);
    let half = heard.len() / 2;
    let above = heard.get(half)?;
    let below = heard.get(half - usize::from(heard.len().is_multiple_of(2)))?;
    Some(f64::midpoint(*above, *below))
}

fn tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// The plug-ins of one chain that learn, in its order.
struct Course {
    /// Whose input comes to them.
    of: Fader,
    /// The strips it is made of.
    strips: Vec<String>,
    lessons: Vec<LessonStatus>,
    /// While one learns: the loudness, and for how many seconds there was sound.
    heard: Vec<f64>,
    sound: f64,
    /// For so many seconds there was none, or none to begin with.
    waited: f64,
}

impl Course {
    /// What the first one that is not through is at, and which it is.
    fn at(&self) -> Option<(LessonState, PluginId)> {
        let lesson = self.lessons.iter().find(|lesson| is_open(lesson))?;
        Some((lesson.state, lesson.plugin.clone()))
    }

    /// That one learns.
    fn begin(&mut self) {
        self.waited = 0.0;
        if let Some(lesson) = open(&mut self.lessons) {
            lesson.state = LessonState::Learns;
        }
    }

    /// Its sound did not come for so many more seconds. True: that is too long.
    fn waits(&mut self, seconds: f64) -> bool {
        self.waited += seconds;
        self.waited >= PATIENCE
    }

    /// Nobody of it learns any more.
    fn fail(&mut self, problem: &str) {
        for lesson in self.lessons.iter_mut().filter(|lesson| is_open(lesson)) {
            lesson.state = LessonState::Failed;
            lesson.problem = Some(problem.into());
        }
    }
}

/// The first one of a chain that is not through.
fn open(lessons: &mut [LessonStatus]) -> Option<&mut LessonStatus> {
    lessons.iter_mut().find(|lesson| is_open(lesson))
}

fn is_open(lesson: &LessonStatus) -> bool {
    !matches!(lesson.state, LessonState::Learned | LessonState::Failed)
}

/// A chain that shall learn.
pub struct Wish {
    pub insert: InsertId,
    /// The places of the plug-ins in it.
    pub plugins: Vec<usize>,
    /// Whose input comes to them.
    pub of: Fader,
    /// The strips it is made of: the strip itself, or those of the submaster.
    pub strips: Vec<String>,
}

/// Everything that learns since somebody asked for it.
pub struct Learning {
    courses: Vec<Course>,
    ears: Vec<Ear>,
}

impl Learning {
    pub fn new(wishes: Vec<Wish>) -> Self {
        let mut ears: Vec<Ear> = Vec::new();
        let mut courses = Vec::new();
        for mut wish in wishes {
            let strips = wish.strips.iter().cloned().map(Fader::Strip);
            for of in strips.chain([wish.of.clone()]) {
                if ears.iter().all(|ear| ear.of != of) {
                    ears.push(Ear::new(of));
                }
            }
            wish.plugins.sort_unstable();
            wish.plugins.dedup();
            let lessons = wish.plugins.iter().map(|plugin| LessonStatus {
                plugin: PluginId {
                    insert: wish.insert.clone(),
                    plugin: *plugin,
                },
                state: LessonState::Loads,
                lufs: None,
                problem: None,
                changes: Vec::new(),
            });
            courses.push(Course {
                lessons: lessons.collect(),
                of: wish.of,
                strips: wish.strips,
                heard: Vec::new(),
                sound: 0.0,
                waited: 0.0,
            });
        }
        Self { courses, ears }
    }

    fn course(&mut self, chain: &InsertId) -> Option<&mut Course> {
        let is_its = |course: &&mut Course| {
            let mut lessons = course.lessons.iter();
            lessons.any(|lesson| lesson.plugin.insert == *chain)
        };
        self.courses.iter_mut().find(is_its)
    }

    /// The second plug-ins of this chain are there, or are not going to be.
    pub fn loaded(&mut self, chain: &InsertId, result: Result<(), String>) {
        let Some(course) = self.course(chain) else {
            return;
        };
        match result {
            Ok(()) => {
                let lessons = course.lessons.iter_mut();
                lessons.for_each(|lesson| lesson.state = LessonState::Waits);
            }
            Err(problem) => course.fail(&problem),
        }
    }

    /// The plug-in of this chain that learned has done so, and what it has set
    /// anew, or has not.
    pub fn learned(&mut self, chain: &InsertId, result: Result<Vec<Change>, String>) {
        let Some(course) = self.course(chain) else {
            return;
        };
        let lufs = middle(&std::mem::take(&mut course.heard)).map(tenth);
        course.sound = 0.0;
        let Some(lesson) = open(&mut course.lessons) else {
            return;
        };
        (lesson.state, lesson.lufs, lesson.problem) = match result {
            Ok(changes) => {
                lesson.changes = changes;
                (LessonState::Learned, lufs, None)
            }
            Err(problem) => (LessonState::Failed, None, Some(problem)),
        };
    }

    /// Somebody has changed how a sound comes. Whose it is part of is not known
    /// here: all are heard anew.
    pub fn begin_again(&mut self) {
        self.ears.iter_mut().for_each(Ear::begin_again);
    }

    /// Another source sounds on this strip from now on, and is brought to its
    /// point too.
    pub fn other(&mut self, strip: &str) {
        self.begin_again();
        for ear in &mut self.ears {
            ear.is_settled &= !matches!(&ear.of, Fader::Strip(id) if id == strip);
        }
    }

    /// Goes on by `seconds`, in which the sounds came like that.
    pub fn hear(&mut self, seconds: f64, input: impl Fn(&Fader) -> Input) -> Vec<Act> {
        let mut acts = Vec::new();
        let mut values = Vec::new();
        for ear in &mut self.ears {
            values.push(ear.hear(seconds, input(&ear.of)));
        }
        // The strips that somebody learns from just now.
        let learns = |course: &&Course| course.at().is_some_and(|it| it.0 == LessonState::Learns);
        let learning = self.courses.iter().filter(learns);
        let mut held: Vec<String> = learning.flat_map(|it| it.strips.clone()).collect();
        for course in &mut self.courses {
            let ear = self.ears.iter().position(|ear| ear.of == course.of);
            let Some(ear) = ear else { continue };
            let Some((state, plugin)) = course.at() else {
                continue;
            };
            match state {
                LessonState::Waits if !self.ears[ear].sounds => {
                    if course.waits(seconds) {
                        course.fail(NO_SOUND);
                    }
                }
                LessonState::Waits => {
                    course.waited = 0.0;
                    if !self.ears[ear].is_there() {
                        continue;
                    }
                    match mend(&mut self.ears, &course.strips, &held, &input) {
                        None => {}
                        Some(trims) if trims.is_empty() => {
                            course.begin();
                            held.extend(course.strips.iter().cloned());
                            acts.push(Act::Begin(plugin));
                        }
                        Some(trims) => {
                            // Whose sound it is part of is not known here: all
                            // wait.
                            self.ears.iter_mut().for_each(Ear::begin_again);
                            acts.extend(trims);
                        }
                    }
                }
                LessonState::Learns if self.ears[ear].sounds => {
                    course.heard.extend(values[ear]);
                    course.waited = 0.0;
                    let before = course.sound;
                    course.sound += seconds;
                    if before < ENOUGH && course.sound >= ENOUGH {
                        acts.push(Act::Enough(plugin.insert));
                    }
                }
                LessonState::Learns => {
                    let before = course.waited;
                    if course.waits(seconds) && before < PATIENCE {
                        // What it has heard by then has to be enough.
                        acts.push(Act::Enough(plugin.insert));
                    }
                }
                _ => {}
            }
        }
        acts
    }

    /// Whether nobody learns any more.
    pub fn is_over(&self) -> bool {
        let mut lessons = self.courses.iter().flat_map(|course| &course.lessons);
        lessons.all(|lesson| !is_open(lesson))
    }

    /// Ends it early: who has not learned yet does not count.
    pub fn end(&mut self) {
        let is_learned = |lesson: &LessonStatus| lesson.state == LessonState::Learned;
        for course in &mut self.courses {
            course.lessons.retain(is_learned);
        }
    }

    /// What was learned could not be kept.
    pub fn lose(&mut self, problem: &str) {
        for lesson in self.courses.iter_mut().flat_map(|it| &mut it.lessons) {
            if lesson.state == LessonState::Learned {
                lesson.state = LessonState::Failed;
                lesson.problem = Some(problem.into());
            }
        }
    }

    pub fn lessons(&self) -> Vec<LessonStatus> {
        let lessons = self.courses.iter().flat_map(|course| &course.lessons);
        lessons.cloned().collect()
    }

    /// How loud it was for those who learned: their points, where there are none
    /// yet.
    pub fn points(&self) -> Vec<(Fader, f64)> {
        let points = self.courses.iter().filter_map(|course| {
            let heard: Vec<f64> = (course.lessons.iter())
                .filter_map(|lesson| lesson.lufs)
                .collect();
            let point = tenth(middle(&heard)?).clamp(POINT_LUFS.0, POINT_LUFS.1);
            Some((course.of.clone(), point))
        });
        points.collect()
    }
}

/// The gains of those of `strips` that are off their points, once for each.
/// Nothing: one of them is `held`, because somebody learns from it as it is.
fn mend(
    ears: &mut [Ear],
    strips: &[String],
    held: &[String],
    input: &impl Fn(&Fader) -> Input,
) -> Option<Vec<Act>> {
    let judged = ears.iter().enumerate().filter_map(|(nth, ear)| {
        let Fader::Strip(strip) = &ear.of else {
            return None;
        };
        if ear.is_settled || !strips.contains(strip) || !ear.is_there() {
            return None;
        }
        let is = input(&ear.of);
        if is.led_by_hall {
            return None;
        }
        let by_db = tenth(is.point? - middle(&ear.heard)?);
        Some((nth, strip.clone(), by_db))
    });
    let judged: Vec<_> = judged.collect();
    let is_off = |by_db: f64| by_db.abs() > FINE;
    if (judged.iter()).any(|(_, strip, by_db)| is_off(*by_db) && held.contains(strip)) {
        return None;
    }
    for (nth, ..) in &judged {
        ears[*nth].is_settled = true;
    }
    let off = judged.into_iter().filter(|(.., by_db)| is_off(*by_db));
    let trims = off.map(|(_, strip, by_db)| Act::Trim { strip, by_db });
    Some(trims.collect())
}

#[cfg(test)]
mod tests {
    use sx_proto::Place;

    use super::*;

    /// A round of the mixer, here.
    const ROUND: f64 = 0.5;

    fn strip(id: &str) -> Fader {
        Fader::Strip(id.into())
    }

    fn chain(at: &Fader) -> InsertId {
        let at = match at.clone() {
            Fader::Strip(id) => Place::Strip(id),
            Fader::Submaster(id) => Place::Submaster(id),
        };
        InsertId { at, nth: 0 }
    }

    fn plugin(of: &Fader, plugin: usize) -> PluginId {
        PluginId {
            insert: chain(of),
            plugin,
        }
    }

    fn wish(of: Fader, plugins: &[usize], strips: &[&str]) -> Wish {
        Wish {
            insert: chain(&of),
            plugins: plugins.to_vec(),
            of,
            strips: strips.iter().map(|&strip| strip.into()).collect(),
        }
    }

    fn heard(voice: f64, point: Option<f64>) -> Input {
        Input {
            voice: Some(voice),
            point,
            led_by_hall: false,
        }
    }

    /// Goes on for so many rounds at the longest, until something has to be
    /// done; says after how many it had.
    fn next(
        learning: &mut Learning,
        rounds: usize,
        input: impl Fn(&Fader) -> Input,
    ) -> (usize, Vec<Act>) {
        for round in 1..=rounds {
            let acts = learning.hear(ROUND, &input);
            if !acts.is_empty() {
                return (round, acts);
            }
        }
        (rounds, Vec::new())
    }

    fn states(learning: &Learning) -> Vec<(usize, LessonState, Option<f64>)> {
        let lessons = learning.lessons().into_iter();
        let states = lessons.map(|it| (it.plugin.plugin, it.state, it.lufs));
        states.collect()
    }

    #[test]
    fn the_plug_ins_of_a_chain_learn_one_after_the_other() {
        let voice = strip("voice");
        let mut learning = Learning::new(vec![wish(voice.clone(), &[1, 0, 1], &["voice"])]);
        // Not before they are there, however long there is sound.
        let loud = |_: &Fader| heard(-20.0, None);
        assert_eq!(next(&mut learning, 100, loud).1, []);
        assert!(!learning.is_over());
        learning.loaded(&chain(&strip("other")), Err("not this one".into()));
        learning.loaded(&chain(&voice), Ok(()));
        assert_eq!(learning.lessons()[1].state, LessonState::Waits);
        let begin = |nth| vec![Act::Begin(plugin(&voice, nth))];
        assert_eq!(next(&mut learning, 1, loud), (1, begin(0)));
        assert_eq!(
            states(&learning),
            [
                (0, LessonState::Learns, None),
                (1, LessonState::Waits, None)
            ]
        );
        // What was heard while it learned: -30, -30, -20 and -10.
        for voice in [-30.0, -30.0, -20.0, -10.04] {
            assert_eq!(next(&mut learning, 2, |_| heard(voice, None)).1, []);
        }
        learning.learned(&chain(&strip("other")), Ok(Vec::new()));
        learning.learned(&chain(&voice), Ok(Vec::new()));
        assert_eq!(states(&learning)[0], (0, LessonState::Learned, Some(-25.0)));
        assert_eq!(next(&mut learning, 1, loud), (1, begin(1)));
        // The next one goes by what it heard itself.
        assert_eq!(next(&mut learning, 3, loud).1, []);
        learning.learned(&chain(&voice), Ok(Vec::new()));
        let done = states(&learning);
        assert_eq!(done[1], (1, LessonState::Learned, Some(-20.0)));
        assert!(learning.is_over());
        learning.learned(&chain(&voice), Err("there is nobody any more".into()));
        assert_eq!(states(&learning), done);
        assert_eq!(learning.points(), [(voice, -22.5)]);
    }

    #[test]
    fn a_plug_in_waits_for_its_own_sound() {
        let voice = strip("voice");
        let mut learning = Learning::new(vec![wish(voice.clone(), &[0], &["voice"])]);
        learning.loaded(&chain(&voice), Ok(()));
        let silent = |_: &Fader| Input::default();
        assert_eq!(next(&mut learning, 100, silent).1, []);
        // What others spill into its microphone.
        let spill = -23.0 - SPILL_LU - 0.1;
        let spills = |_: &Fader| heard(spill, Some(-23.0));
        assert_eq!(next(&mut learning, 100, spills).1, []);
        let speaks = |_: &Fader| heard(-23.0 - SPILL_LU, Some(-23.0 - SPILL_LU));
        // At once, and then once a second.
        let begin = vec![Act::Begin(plugin(&voice, 0))];
        assert_eq!(next(&mut learning, 100, speaks), (14, begin));
        // Twenty seconds of sound are enough, whatever the pauses.
        for _ in 0..5 {
            assert_eq!(next(&mut learning, 7, speaks).1, []);
            assert_eq!(next(&mut learning, 50, silent).1, []);
        }
        let enough = vec![Act::Enough(chain(&voice))];
        assert_eq!(next(&mut learning, 100, speaks), (5, enough));
        // It is told once.
        assert_eq!(next(&mut learning, 100, speaks).1, []);
    }

    #[test]
    fn a_sound_is_brought_to_its_point_first() {
        let speech = Fader::Submaster("speech".into());
        let wishes = vec![
            wish(speech.clone(), &[0], &["voice", "radio", "quiet"]),
            wish(strip("band"), &[0], &["band"]),
        ];
        let mut learning = Learning::new(wishes);
        learning.loaded(&chain(&speech), Ok(()));
        learning.loaded(&chain(&strip("band")), Ok(()));
        let is = |id: &str, of: &Fader| *of == strip(id);
        let sounds = |of: &Fader| match of {
            of if is("voice", of) => heard(-26.04, Some(-23.0)),
            of if is("radio", of) => heard(-22.0, Some(-23.0)),
            of if is("band", of) => heard(-15.0, Some(-18.0)),
            of if is("quiet", of) => Input {
                voice: None,
                ..heard(0.0, Some(-23.0))
            },
            // Submasters have no trim.
            _ => heard(-10.0, Some(-20.0)),
        };
        let trim = |id: &str, by_db| Act::Trim {
            strip: id.into(),
            by_db,
        };
        assert_eq!(
            next(&mut learning, 100, sounds),
            (14, vec![trim("voice", 3.0)])
        );
        // Then for as long as both levels are in the measurement, and as before.
        assert_eq!(
            next(&mut learning, 100, sounds),
            (14, vec![Act::Begin(plugin(&speech, 0)), trim("band", -3.0)])
        );
        // Once: where it is then, it stays.
        assert_eq!(
            next(&mut learning, 100, sounds),
            (14, vec![Act::Begin(plugin(&strip("band"), 0))])
        );
    }

    #[test]
    fn what_the_hall_leads_is_taken_as_it_comes() {
        let voice = strip("voice");
        let mut learning = Learning::new(vec![wish(voice.clone(), &[0], &["voice"])]);
        learning.loaded(&chain(&voice), Ok(()));
        let soft = |_: &Fader| Input {
            led_by_hall: true,
            ..heard(-29.0, Some(-23.0))
        };
        let begin = vec![Act::Begin(plugin(&voice, 0))];
        assert_eq!(next(&mut learning, 100, soft), (14, begin));
    }

    /// Rounds until nobody waits any longer.
    const LIMIT: usize = (PATIENCE / ROUND) as usize;

    #[test]
    fn nobody_waits_for_a_sound_for_ever() {
        let voice = strip("voice");
        let begin = || {
            let mut learning = Learning::new(vec![wish(voice.clone(), &[0, 1], &["voice"])]);
            learning.loaded(&chain(&voice), Ok(()));
            learning
        };
        let silent = |_: &Fader| Input::default();
        let loud = |_: &Fader| heard(-20.0, None);
        let mut learning = begin();
        next(&mut learning, LIMIT - 1, silent);
        assert!(!learning.is_over());
        assert_eq!(next(&mut learning, 1, silent).1, []);
        assert!(learning.is_over());
        for lesson in learning.lessons() {
            assert_eq!(lesson.state, LessonState::Failed);
            assert_eq!(lesson.problem.as_deref(), Some(NO_SOUND));
        }

        // One that learns has heard enough when no more comes; and pauses that
        // are shorter do not add up.
        let mut learning = begin();
        next(&mut learning, LIMIT - 20, silent);
        assert_eq!(next(&mut learning, 100, loud).0, 14);
        assert_eq!(next(&mut learning, LIMIT - 1, silent).1, []);
        assert_eq!(next(&mut learning, 1, loud).1, []);
        let enough = vec![Act::Enough(chain(&voice))];
        assert_eq!(next(&mut learning, LIMIT, silent), (LIMIT, enough));
        assert_eq!(next(&mut learning, LIMIT, silent).1, []);
        // The next one does not begin with what was heard before, and does not
        // wait as long once more: there is no sound.
        learning.learned(&chain(&voice), Ok(Vec::new()));
        assert_eq!(next(&mut learning, 1, silent).1, []);
        let states: Vec<_> = learning.lessons().iter().map(|it| it.state).collect();
        assert_eq!(states, [LessonState::Learned, LessonState::Failed]);

        // With a sound that comes back it waits as long as the first one.
        let mut learning = begin();
        next(&mut learning, 14, loud);
        learning.learned(&chain(&voice), Ok(Vec::new()));
        assert_eq!(next(&mut learning, LIMIT - 1, silent).1, []);
        assert!(!learning.is_over());
        let second = vec![Act::Begin(plugin(&voice, 1))];
        assert_eq!(next(&mut learning, 1, loud), (1, second));
    }

    #[test]
    fn what_somebody_sets_meanwhile_counts() {
        let (voice, radio) = (strip("voice"), strip("radio"));
        let wishes = vec![
            wish(voice.clone(), &[0, 1], &["voice"]),
            wish(radio.clone(), &[0, 1], &["radio"]),
        ];
        let mut learning = Learning::new(wishes);
        let low = |_: &Fader| heard(-29.0, Some(-23.0));
        let fine = |_: &Fader| heard(-23.0, Some(-23.0));
        // As long as the plug-ins are not there yet it is heard already.
        assert_eq!(next(&mut learning, 100, low).1, []);
        learning.begin_again();
        assert_eq!(next(&mut learning, 7, fine).1, []);
        for of in [&voice, &radio] {
            learning.loaded(&chain(of), Ok(()));
        }
        let begin = |nth| [&voice, &radio].map(|of| Act::Begin(plugin(of, nth)));
        // What was heard before is not made up for once more.
        let (rounds, acts) = next(&mut learning, 100, fine);
        assert_eq!((rounds, &acts[..]), (7, &begin(0)[..]));
        // Then each stays as it is, but another source is another sound.
        learning.other("voice");
        for of in [&voice, &radio] {
            learning.learned(&chain(of), Ok(Vec::new()));
        }
        let trim = Act::Trim {
            strip: "voice".into(),
            by_db: 6.0,
        };
        assert_eq!(next(&mut learning, 100, low), (14, vec![trim]));
        let (rounds, acts) = next(&mut learning, 100, low);
        assert_eq!((rounds, &acts[..]), (14, &begin(1)[..]));
    }

    #[test]
    fn what_somebody_learns_from_stays_as_loud_as_it_is() {
        let speech = Fader::Submaster("speech".into());
        let wishes = vec![
            wish(speech.clone(), &[0], &["voice", "late"]),
            wish(strip("late"), &[0], &["late"]),
            wish(strip("fine"), &[0], &["fine"]),
        ];
        let mut learning = Learning::new(wishes);
        for of in [speech.clone(), strip("late"), strip("fine")] {
            learning.loaded(&chain(&of), Ok(()));
        }
        let before = |of: &Fader| match of {
            of if *of == strip("late") || *of == strip("fine") => Input::default(),
            _ => heard(-20.0, None),
        };
        let begin = |of: &Fader| Act::Begin(plugin(of, 0));
        assert_eq!(next(&mut learning, 100, before), (14, vec![begin(&speech)]));
        // One that is right does not wait; one that would be made louder does.
        let after = |of: &Fader| match of {
            of if *of == strip("late") => heard(-26.0, Some(-23.0)),
            of if *of == strip("fine") => heard(-22.0, Some(-23.0)),
            _ => heard(-20.0, None),
        };
        assert_eq!(
            next(&mut learning, 100, after),
            (14, vec![begin(&strip("fine"))])
        );
        assert_eq!(next(&mut learning, 20, after).1, []);
        learning.learned(&chain(&speech), Ok(Vec::new()));
        let trim = Act::Trim {
            strip: "late".into(),
            by_db: 3.0,
        };
        assert_eq!(next(&mut learning, 1, after).1, [trim]);
    }

    #[test]
    fn who_fails_says_why_and_what_was_learned_by_then_counts() {
        let (voice, band) = (strip("voice"), strip("band"));
        let wishes = vec![
            wish(voice.clone(), &[0, 1, 2], &["voice"]),
            wish(band.clone(), &[0, 1], &["band"]),
        ];
        let mut learning = Learning::new(wishes);
        let loud = |_: &Fader| heard(-200.0, None);
        learning.loaded(&chain(&band), Err("no such file".into()));
        learning.loaded(&chain(&voice), Ok(()));
        next(&mut learning, 100, loud);
        next(&mut learning, 4, loud);
        learning.learned(&chain(&voice), Ok(Vec::new()));
        next(&mut learning, 100, loud);
        learning.learned(&chain(&voice), Err("it crashed".into()));
        next(&mut learning, 100, loud);
        let lessons = learning.lessons();
        let problems: Vec<_> = lessons.iter().map(|it| it.problem.as_deref()).collect();
        assert_eq!(
            problems,
            [
                None,
                Some("it crashed"),
                None,
                Some("no such file"),
                Some("no such file")
            ]
        );
        assert_eq!(lessons[1].state, LessonState::Failed);
        assert_eq!(lessons[1].lufs, None);
        assert!(!learning.is_over());
        learning.end();
        assert!(learning.is_over());
        assert_eq!(states(&learning), [(0, LessonState::Learned, Some(-200.0))]);
        // As a point it has to be one.
        assert_eq!(learning.points(), [(voice, POINT_LUFS.0)]);
        learning.lose("the disk is full");
        let lost = &learning.lessons()[0];
        assert_eq!(lost.state, LessonState::Failed);
        assert_eq!(lost.problem.as_deref(), Some("the disk is full"));
    }

    #[test]
    fn the_middle_is_between_the_two_in_it() {
        assert_eq!(middle(&[]), None);
        assert_eq!(middle(&[-3.0]), Some(-3.0));
        assert_eq!(middle(&[-3.0, -1.0]), Some(-2.0));
        assert_eq!(middle(&[-1.0, -30.0, -2.0]), Some(-2.0));
        assert_eq!(middle(&[-1.0, -30.0, -2.0, -4.0]), Some(-3.0));
    }
}
