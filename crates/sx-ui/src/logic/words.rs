//! What the page explains, in Slovak: what is done to a sound and why, for a
//! sound engineer who did not build the mixer. The keys are in English, as in
//! fohmixer.

use sx_proto::{ChainState, ChainStatus, Ended, InsertView, Missed, POINT_LUFS, Place, Unheard};
use wstack_listen::rules::Phase;

use super::input::{Auto, Input, number};
use super::window::Over;
use super::{Way, short};

/// Why the strength at the input matters.
pub const INPUT: [&str; 2] = [
    "Efekty za vstupom sú vyladené na určitú silu. Keď zdroj príde slabší, kompresor nezaberie a hlas sa stratí. Keď príde silnejší, efekt ho pritlačí viac, než má.",
    "Preto sa tu nemieša fadrom, ale vráti sa vstup na jeho bod. Vyváženie medzi zdrojmi robí fohmixer.",
];

/// What holds an input by itself.
pub const AUTO: &str = "Smixer drží vstup na jeho bode sám: pomaly a najviac o 6 dB. V pauzách a pri stlmenom zdroji nerobí nič. Potrebuje určený bod.";

/// Why the sounds wait for each other.
pub const SYNC: [&str; 2] = [
    "Každý zdroj prichádza inokedy: kábel hneď, Wi-Fi neskôr, hotový mix z iného počítača ešte neskôr. Skoršie počkajú na najneskorší, aby v streame zazneli spolu.",
    "Smixer si čakanie počíta sám. Zadáva sa len to, o koľko zdroj mešká.",
];

/// What a plug-in's window in the page is.
pub const WINDOW: &str =
    "Toto je okno pluginu na mixážnom počítači. Čo v ňom zmeníš, počuť hneď a smixer si to uloží.";
pub const WINDOW_COMES: &str = "Okno sa otvára…";
/// Why nothing can be changed in it while the saved tuning is heard.
pub const WINDOW_SAVED: &str =
    "Práve počuješ uložený zvuk, preto sa v okne nič nemení. Zatvor ho a daj BACK TO NOW.";

/// What saving is for.
pub const SAVE: &str = "Zapamätá si, ako je zvuk vyladený teraz: silu vstupov, oneskorenia, efekty a pluginy. \
     S týmto stavom potom COMPARE porovnáva.";
/// What comparing is.
pub const COMPARE: &str = "Prepína stream medzi terajším a uloženým vyladením. Dá sa použiť, keď sa od SAVE niečo zmenilo alebo sa otvorilo okno pluginu.";
pub const COMPARE_COMES: &str = "Uložený zvuk sa pripravuje, pluginy sa načítavajú. Zatiaľ hrá terajší. Ďalšie stlačenie COMPARE to zruší.";

/// A day and a time, as they are written in Slovak.
#[must_use]
pub fn when(day: u32, month: u32, hour: u32, minute: u32) -> String {
    format!("{day}. {month}. o {hour}:{minute:02}")
}

/// What it means that the tuning saved `at` some time is heard.
#[must_use]
pub fn hears_saved(at: &str) -> String {
    format!("V streame hrá zvuk uložený {at}. Fadre a mute fungujú, vyladenie sa teraz meniť nedá.")
}

/// Why the last thing done in the window did nothing.
#[must_use]
pub fn missed(why: Missed) -> &'static str {
    match why {
        Missed::Nothing => "Na tom mieste plugin nič nemá.",
        Missed::NoField => "Plugin nemá kam písať. Najprv v okne ťukni na políčko s hodnotou.",
        Missed::NotNow => {
            "Teraz sa v okne nič nezmení: hrá uložený zvuk, alebo plugin práve nebeží."
        }
        Missed::Held => "V okne práve niečo drží niekto iný. Skús to, keď to pustí.",
    }
}

/// Why the window is not shown any more.
#[must_use]
pub fn over(why: Over) -> &'static str {
    match why {
        Over::Ended(Ended::NotOpened) => {
            "Okno sa nepodarilo otvoriť. Skús RELOAD. Keď to nepomôže, plugin vlastné okno nemá \
             alebo práve nebeží."
        }
        Over::Ended(Ended::Older) => {
            "Engine, ktorý beží, je starší než stránka a okno neukáže. Vymeníš ho v ENGINE."
        }
        Over::Ended(Ended::Gone) => "Okno sa na mixážnom počítači zavrelo. RELOAD ho otvorí znova.",
        Over::Ended(Ended::Other) => {
            "Niekto otvoril iný plugin z tohto miesta a naraz môže byť otvorený len jeden. \
             RELOAD otvorí znova tento a zavrie ten druhý."
        }
        Over::Ended(Ended::NoPicture) => {
            "Plugin hrá ďalej, len obraz jeho okna neprichádza. Skús RELOAD."
        }
        Over::Ended(Ended::LoggedOut) => "Prihlásenie sa skončilo. Prihlás sa znova.",
        Over::Lost => "Spojenie so serverom vypadlo. RELOAD to skúsi znova.",
    }
}

/// What the key does that has the browser sound.
pub const LISTEN: &str = "V tomto prehliadači počuješ to isté, čo hrá v slúchadlách pri mixéri, \
    len o niekoľko desatín sekundy neskôr.";
/// What is heard while it plays.
const LISTENS: &str = "Počuješ to isté, čo hrá v slúchadlách pri mixéri, o niekoľko desatín \
    sekundy neskôr. Iné miesto vyberieš tak, že otvoríš zvuk a ťukneš na slúchadlá medzi jeho \
    krokmi. Zmení sa to všetkým, ktorí počúvajú.";

/// What the stream's number and its bars say.
pub const TARGET: &str = "Pri programe má byť hlasitosť pri cieli, vtedy je číslo zelené. \
    Stĺpce ukazujú špičky: tie smú ísť až k vrchu.";
/// What the safety limiter is for.
pub const LIMITER: &str = "Zachytí to, čo by bolo priveľmi hlasné. V bežnej prevádzke nerobí nič.";

/// How it stands with the sound in the browser, and whether that is well;
/// nothing when it is not wanted.
#[must_use]
pub fn listening(phase: &Phase) -> Option<(bool, String)> {
    let said = match phase {
        Phase::Off => return None,
        Phase::Playing => return Some((true, LISTENS.into())),
        Phase::Opening => return Some((true, "Pripája sa…".into())),
        Phase::Silent(why) => {
            let why = match serde_json::from_str(why) {
                Ok(Unheard::NoEngine) => "engine nebeží",
                Ok(Unheard::Off) => "mixér je vypnutý",
                Ok(Unheard::Starts) => "mixér sa spúšťa",
                Ok(Unheard::Older) => "engine je starší než stránka, vymeníš ho v ENGINE",
                Ok(Unheard::Silent) | Err(_) => "engine ho neposiela",
            };
            format!("Zvuk teraz neprichádza: {why}.")
        }
        Phase::Lost => "Spojenie vypadlo, skúša sa znova.".into(),
        Phase::Stopped => "Prehliadač zvuk zastavil. Ťukni kamkoľvek na stránku.".into(),
        Phase::Fault => "Prehliadač zvuk neprehral. Vypni IN BROWSER a zapni ho znova.".into(),
        Phase::TooOld => "Tento prehliadač je na počúvanie starý. Skús novší.".into(),
        Phase::NotSecure => {
            "Prehliadač dovolí zvuk len na stránke, ktorej adresa sa začína https://.".into()
        }
        Phase::NoServer => "Server zvuk nedáva. Skús to znova o chvíľu.".into(),
        Phase::Ended(_) => "Počúvanie sa skončilo. Zapni IN BROWSER znova.".into(),
    };
    Some((false, said))
}

/// How far the sound at the input is from its point, in a sentence.
#[must_use]
pub fn strength(input: &Input) -> String {
    if input.untold {
        return "Engine, ktorý beží, je starší než stránka a silu na vstupe neposiela. Vymeníš ho v ENGINE."
            .into();
    }
    let Some(point) = input.point else {
        return "LUFS. Bod ešte nie je určený: keď efekty hrajú dobre, stlač THIS IS THE POINT."
            .into();
    };
    let point = number(point);
    match input.off() {
        None => format!(
            "LUFS, vyladené na {point}. Teraz tu nie je nič silnejšie než {}.",
            number(POINT_LUFS.0)
        ),
        Some(_) if !input.is_off() => {
            let held = input.auto.map_or("", |_| " AUTO ho tu drží.");
            format!("LUFS, na vyladenom bode {point}. Efekty dostávajú, čo majú.{held}")
        }
        Some(off) => {
            let how = if off.is_sign_negative() {
                "slabšie"
            } else {
                "silnejšie"
            };
            let by = number(off.abs());
            let auto = match input.auto_does() {
                None => "",
                Some(Auto::Goes) => " AUTO ho pomaly vracia na bod.",
                Some(Auto::AtEnd) => " AUTO už robí najviac, čo môže. Zvyšok nastav ručne.",
                Some(Auto::Rests) => {
                    " Taký slabý zvuk AUTO nedvíha: môže to byť len to, čo do mikrofónu preniká od iných."
                }
            };
            format!(
                "LUFS, vyladené na {point}. Do efektov ide o {by} dB {how}, než majú dostať.{auto}"
            )
        }
    }
}

/// When a source comes and how long it waits.
#[must_use]
pub fn sync(way: &Way) -> String {
    let comes = if way.late.abs() < 0.05 {
        "Tento zdroj prichádza načas".to_owned()
    } else {
        let how = if way.late.is_sign_negative() {
            "skôr"
        } else {
            "neskôr"
        };
        let by = number(way.late.abs());
        format!("Tento zdroj prichádza o {by} ms {how}, než je bežné")
    };
    if way.is_too_late() {
        let by = number(-way.before);
        format!("{comes}, a to je o {by} ms priveľa: v streame zaznie neskôr než ostatné.")
    } else {
        format!(
            "{comes}. Pred efektmi preto čaká {} ms.",
            number(way.before)
        )
    }
}

/// What an insert does and why it is there. `key` are the names of the groups
/// that steer it.
#[must_use]
pub fn purpose(insert: &InsertView, key: &[&str]) -> Vec<String> {
    match insert {
        InsertView::Plugins { names } => {
            let mut said: Vec<_> = names.iter().map(|name| plugin(&short(name)).into()).collect();
            // Two of the same kind are explained once.
            said.dedup();
            said
        }
        InsertView::Gate { keyed: false, .. } => vec![
            "Keď nikto nehovorí, stíši mikrofón, aby do streamu nešiel ruch z pódia. Keď zaznie hlas, otvorí sa."
                .into(),
        ],
        InsertView::Gate { keyed: true, .. } => {
            let (plays, stops) = match key {
                [] => ("iná skupina".to_owned(), "iná skupina"),
                [one] => ((*one).to_owned(), *one),
                [first @ .., last] => (format!("{} alebo {last}", first.join(", ")), "všetko"),
            };
            vec![format!(
                "Keď hrá {plays}, táto skupina ustúpi, aby bolo rozumieť. Keď {stops} stíchne, vráti sa."
            )]
        }
        InsertView::Compressor { .. } => vec![
            "Nad prahom zvuk pritlačí, aby rozdiel medzi tichým a hlasným nebol taký veľký.".into(),
        ],
        InsertView::BrickWall { .. } => vec![
            "Strop, nad ktorý sa zvuk nedostane: zachytí tlesknutie alebo výkrik tesne pri mikrofóne."
                .into(),
        ],
        InsertView::Equaliser { .. } => {
            vec!["Pevne nastavená farba zvuku: uberie alebo pridá v daných pásmach.".into()]
        }
    }
}

/// What a plug-in does that the stream is known to use.
fn plugin(name: &str) -> &'static str {
    let name = name.to_lowercase();
    if name.contains("deess") {
        "Uberá ostré sykavky, len keď zaznejú."
    } else if name.contains("limit") {
        "Dotiahne hlasitosť a zachytí špičky, aby nič nebolo priveľmi hlasné."
    } else if name.contains("comp") {
        "Vyrovnáva hlasitosť: silné miesta pritlačí v tých pásmach, kde vyčnievajú."
    } else if name.contains("eq") {
        "Priebežne vyrovnáva farbu zvuku podľa naučeného profilu."
    } else {
        "Plugin v ceste zvuku."
    }
}

/// Whom a change concerns.
#[must_use]
pub fn whose(at: &Place, name: &str) -> String {
    match at {
        Place::Submaster(_) => {
            format!("Je spoločný pre celú skupinu {name}. Zmena platí pre všetky jej zdroje.")
        }
        Place::Source { .. } | Place::Strip(_) => format!("Má ho {name} len pre seba."),
    }
}

/// What a device costs in time.
#[must_use]
pub fn takes(ms: Option<f64>) -> String {
    match ms {
        Some(ms) if ms > 0.05 => format!(
            "Potrebuje na prácu {} ms. Ostatné zdroje o to dlhšie čakajú, takže súlad ostáva aj po vypnutí.",
            number(ms)
        ),
        Some(_) => "Nepotrebuje žiadny čas navyše.".into(),
        None => "Koľko času potrebuje, sa ukáže, keď beží.".into(),
    }
}

/// How every chain of plug-ins is when the engine has none.
pub const RESTS: &str = "Mixér je vypnutý. Pluginy sa spustia s ním.";

/// How a chain of plug-ins is.
#[must_use]
pub fn health(chain: &ChainStatus) -> String {
    let state = match chain.state {
        ChainState::Running => "Beží.",
        ChainState::Off => "Je vypnutý, zvuk ide popri ňom.",
        ChainState::Starting => "Štartuje, zvuk ide zatiaľ popri ňom.",
        ChainState::Failed => "Nedá sa spustiť, zvuk ide popri ňom.",
    };
    let mut said = state.to_owned();
    if chain.missed > 0 {
        said += &format!(" Nestihol {}×.", chain.missed);
    }
    if chain.restarts > 0 {
        said += &format!(" Reštartovaný {}×.", chain.restarts);
    }
    if let Some(problem) = &chain.problem {
        said += &format!(" Naposledy: {problem}");
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::InsertId;

    #[test]
    fn how_it_stands_with_the_sound_in_the_browser_is_said() {
        assert_eq!(listening(&Phase::Off), None);
        let well = |phase| listening(&phase).unwrap().0;
        assert!(well(Phase::Opening) && well(Phase::Playing));
        let mut said = Vec::new();
        for phase in [
            Phase::Lost,
            Phase::Stopped,
            Phase::Fault,
            Phase::TooOld,
            Phase::NotSecure,
            Phase::NoServer,
            Phase::Ended("else".into()),
        ] {
            let (well, this) = listening(&phase).unwrap();
            assert!(!well && !said.contains(&this), "{phase:?}: {this}");
            said.push(this);
        }
        assert!(said[4].contains("https://"));
        said.clear();
        for why in ["no-engine", "off", "starts", "older", "silent"] {
            let (well, this) = listening(&Phase::Silent(format!("\"{why}\""))).unwrap();
            assert!(!well && !said.contains(&this), "{why}: {this}");
            said.push(this);
        }
        assert!(said[1].contains("vypnutý"));
        // A newer server may know more.
        let other = listening(&Phase::Silent("else".into())).unwrap();
        assert_eq!(other.1, said[4]);
    }

    #[test]
    fn every_end_of_a_window_and_all_that_was_not_done_has_its_words() {
        let ends = [
            Ended::NotOpened,
            Ended::Older,
            Ended::Gone,
            Ended::Other,
            Ended::NoPicture,
            Ended::LoggedOut,
        ];
        let ends = ends.map(Over::Ended).into_iter().chain([Over::Lost]);
        let missed = [Missed::Nothing, Missed::NoField, Missed::Held].map(super::missed);
        let mut said: Vec<_> = ends.map(over).chain(missed).collect();
        let all = said.len();
        said.sort_unstable();
        said.dedup();
        assert_eq!(said.len(), all);
        assert!(said.iter().all(|said| said.ends_with('.')));
    }

    fn input(lately: Option<f64>, point: Option<f64>) -> String {
        strength(&Input {
            now: None,
            lately,
            point,
            auto: None,
            untold: false,
        })
    }

    #[test]
    fn the_strength_is_a_sentence() {
        let minus = '\u{2212}';
        assert_eq!(
            input(Some(-29.4), Some(-23.0)),
            format!(
                "LUFS, vyladené na {minus}23.0. Do efektov ide o 6.4 dB slabšie, než majú dostať."
            )
        );
        assert!(input(Some(-19.0), Some(-23.0)).contains("4.0 dB silnejšie"));
        assert!(input(Some(-23.5), Some(-23.0)).contains("na vyladenom bode"));
        let pause = format!("Teraz tu nie je nič silnejšie než {minus}40.0.");
        assert!(input(None, Some(-23.0)).ends_with(&pause));
        let older = Input {
            untold: true,
            ..Input::default()
        };
        assert!(strength(&older).contains("starší než stránka"));
        assert!(input(Some(-23.0), None).contains("nie je určený"));
    }

    #[test]
    fn what_auto_does_is_told_too() {
        let with = |lately, auto| {
            strength(&Input {
                lately: Some(lately),
                point: Some(-23.0),
                auto: Some(auto),
                ..Input::default()
            })
        };
        for (lately, auto, said) in [
            (-23.0, 2.0, "AUTO ho tu drží."),
            (-26.0, 1.0, "AUTO ho pomaly vracia na bod."),
            (-26.0, 6.0, "Zvyšok nastav ručne."),
            (-36.0, 0.0, "preniká od iných."),
        ] {
            let told = with(lately, auto);
            assert!(told.ends_with(said), "{told}");
        }
        assert!(!input(Some(-26.0), Some(-23.0)).contains("AUTO"));
        assert!(!input(Some(-23.0), Some(-23.0)).contains("AUTO"));
    }

    #[test]
    fn a_moment_is_told_as_in_slovak() {
        let said = hears_saved(&when(25, 12, 9, 5));
        assert!(said.contains("uložený 25. 12. o 9:05."), "{said}");
    }

    #[test]
    fn a_late_source_is_told_as_such() {
        let way = |late, before| Way {
            late,
            before,
            ..Way::default()
        };
        assert_eq!(
            sync(&way(0.0, 401.25)),
            "Tento zdroj prichádza načas. Pred efektmi preto čaká 401.3 ms."
        );
        assert_eq!(
            sync(&way(199.0, 0.0)),
            "Tento zdroj prichádza o 199.0 ms neskôr, než je bežné. Pred efektmi preto čaká 0.0 ms."
        );
        assert!(sync(&way(600.0, -12.0)).contains("o 12.0 ms priveľa"));
        assert!(sync(&way(-5.0, 1.0)).contains("o 5.0 ms skôr, než"));
        assert!(sync(&way(0.04, 1.0)).contains("načas"));
        assert!(sync(&way(0.05, 1.0)).contains("o 0.1 ms neskôr"));
    }

    #[test]
    fn everything_in_the_way_says_why_it_is_there() {
        let plugins = |names: &[&str]| InsertView::Plugins {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        };
        let of = |name| purpose(&plugins(&[name]), &[]).remove(0);
        for (name, word) in [
            ("smart:comp 2", "Vyrovnáva hlasitosť"),
            ("smart:limit", "špičky"),
            ("smart:EQ 4", "profilu"),
            ("smart:deess", "sykavky"),
            ("sx-testplug", "Plugin"),
        ] {
            assert!(of(name).contains(word), "{name}");
        }
        assert_eq!(purpose(&plugins(&["a:comp", "a:limit"]), &[]).len(), 2);
        let gate = |keyed| InsertView::Gate { keyed, site: None };
        assert!(purpose(&gate(false), &[])[0].contains("nikto nehovorí"));
        let steered = |by: &[&str]| purpose(&gate(true), by).remove(0);
        assert_eq!(
            steered(&["HANDS"]),
            "Keď hrá HANDS, táto skupina ustúpi, aby bolo rozumieť. Keď HANDS stíchne, vráti sa."
        );
        assert_eq!(
            steered(&["HANDS", "BANDS", "CG"]),
            "Keď hrá HANDS, BANDS alebo CG, táto skupina ustúpi, aby bolo rozumieť. Keď všetko stíchne, vráti sa."
        );
        assert!(steered(&[]).starts_with("Keď hrá iná skupina, "));
        for (ours, word) in [
            (InsertView::Compressor { site: None }, "pritlačí"),
            (InsertView::BrickWall { site: None }, "Strop"),
            (InsertView::Equaliser { site: None }, "farba"),
        ] {
            assert!(purpose(&ours, &[])[0].contains(word));
        }
    }

    #[test]
    fn whom_it_concerns_and_what_it_takes() {
        let group = Place::Submaster("speech".into());
        assert!(whose(&group, "SPEECH").contains("celú skupinu SPEECH"));
        let strip = Place::Strip("voice".into());
        assert_eq!(whose(&strip, "VOICE"), "Má ho VOICE len pre seba.");
        assert!(takes(Some(142.7)).contains("142.7 ms"));
        assert!(takes(Some(0.06)).contains("0.1 ms"));
        assert!(takes(Some(0.05)).contains("žiadny"));
        assert!(takes(None).contains("keď beží"));
    }

    #[test]
    fn a_chain_says_how_it_is() {
        let mut chain = ChainStatus {
            insert: InsertId {
                at: Place::Strip("voice".into()),
                nth: 0,
            },
            state: ChainState::Running,
            latency_ms: 50.0,
            problem: None,
            restarts: 0,
            missed: 0,
            window: None,
            plugins: Vec::new(),
        };
        assert_eq!(health(&chain), "Beží.");
        (chain.missed, chain.restarts) = (3, 1);
        chain.problem = Some("it crashed".into());
        let said = "Beží. Nestihol 3×. Reštartovaný 1×. Naposledy: it crashed";
        assert_eq!(health(&chain), said);
        for (state, word) in [
            (ChainState::Off, "vypnutý"),
            (ChainState::Starting, "Štartuje"),
            (ChainState::Failed, "Nedá sa spustiť"),
        ] {
            chain.state = state;
            assert!(health(&chain).contains(word));
        }
    }
}
