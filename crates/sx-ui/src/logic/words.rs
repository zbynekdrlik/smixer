//! What the page explains, in Slovak: what is done to a sound and why, for a
//! sound engineer who did not build the mixer. The keys are in English, as in
//! fohmixer.

use sx_proto::{
    ChainState, ChainStatus, Ended, HallKind, InsertView, LessonState, LessonStatus, Missed,
    NO_SOUND, POINT_LUFS, Place, PluginStatus, Service, Silenced, Unheard,
};
use wstack_listen::rules::Phase;

use super::input::{Auto, FINE, Input, number, signed};
use super::lag::Compared;
use super::master::{Kind, NEAR};
use super::mix::Hold;
use super::window::Over;
use super::{Way, short};

/// Before it is known who is there.
pub const LOADS: &str = "Stránka sa načítava…";
/// The same when the server does not say it.
pub const NO_SERVER: &str =
    "Server smixera neodpovedá, stránka ho hľadá. Skontroluj sieť. Zvuk od stránky nezávisí.";

/// Why the strength at the input matters.
pub const INPUT: [&str; 2] = [
    "Efekty za vstupom sú vyladené na určitú silu. Keď zdroj príde slabší, kompresor nezaberie a hlas sa stratí. Keď príde silnejší, efekt ho pritlačí viac, než má.",
    "Preto sa slabý vstup nedoháňa fadrom, ale vráti sa na svoj bod. Fader je až za efektmi zdroja a vyvažuje zdroje medzi sebou.",
];

/// What holds an input by itself.
pub const AUTO: &str = "Smixer drží vstup na jeho bode sám: pomaly a najviac o 6 dB. Keď zo sály vie, že hovorí len tento mikrofón, dorovná aj 20 dB. V pauzách a pri stlmenom zdroji nerobí nič. Potrebuje určený bod.";

/// Why there is no such thing where the hall sets the strength.
pub const LED_BY_HALL: &str = "Silu tu nastavuje zvukár v sále svojím fadrom, podľa toho, čo sa deje. Smixer mu do nej nezasahuje: HOLD drží len priemer reči, pre všetky mikrofóny naraz.";

/// Why a strip is silent in the stream that nobody muted.
#[must_use]
pub fn kept_silent(service: &Service, why: Silenced) -> String {
    match why {
        Silenced::Runs => service.says.clone(),
        Silenced::Unknown => format!("nevie sa, či {}", service.says),
    }
}

/// The same as a sentence of its own.
#[must_use]
pub fn silent_in_stream(why: &str) -> String {
    format!("V streame ticho: {why}")
}

/// Why the sounds wait for each other.
pub const SYNC: [&str; 2] = [
    "Každý zdroj prichádza inokedy: kábel hneď, Wi-Fi neskôr, hotový mix z iného počítača ešte neskôr. Skoršie počkajú na najneskorší, aby v streame zazneli spolu.",
    "Smixer si čakanie počíta sám. Zadáva sa len to, o koľko zdroj mešká.",
];

/// How the lateness of a source is measured, before that is done.
pub const LAG: &str = "Smixer to vie zmerať. Ťukni na zdroj, v ktorom práve počuť to isté ako v \
    tomto, napríklad toho istého rečníka. Zvuk v streame sa tým nezmení.";

/// What a plug-in's window in the page is.
pub const WINDOW: &str =
    "Toto je okno pluginu na mixážnom počítači. Čo v ňom zmeníš, počuť hneď a smixer si to uloží.";
pub const WINDOW_COMES: &str = "Okno sa otvára…";
/// While the plug-in cannot have one: it loads, or the mixer does not run.
pub const WINDOW_WAITS: &str = "Okno sa otvorí, keď jeho plugin pobeží.";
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

/// What it means that the tuning saved `at` some time is heard; or what plug-ins
/// have learned.
#[must_use]
pub fn hears_saved(at: &str, is_learned: bool) -> String {
    if is_learned {
        "V streame hrá to, čo sa pluginy naučili. Fadre a mute fungujú, vyladenie sa teraz meniť nedá."
            .into()
    } else {
        format!(
            "V streame hrá zvuk uložený {at}. Fadre a mute fungujú, vyladenie sa teraz meniť nedá."
        )
    }
}
/// What becomes of the two when the saved one is used.
pub const USE: &str = "Bude platiť to, čo teraz počuješ. Predošlé sa uloží namiesto neho, takže \
     COMPARE a druhé stlačenie ho vrátia.";

/// Why the last thing done in the window did nothing.
#[must_use]
pub fn missed(why: Missed) -> &'static str {
    match why {
        Missed::Nothing => "Na tom mieste plugin nič nemá.",
        Missed::NoField => "Plugin nemá kam písať. Najprv v okne ťukni na políčko s hodnotou.",
        Missed::NotNow => {
            "Teraz sa v okne nič nezmení: hrá uložený zvuk, alebo plugin práve nemá čas. Skús to o chvíľu."
        }
        Missed::Held => "Práve niečo drží niekto iný. Skús to, keď to pustí.",
        Missed::NoKey => {
            "Tento znak sa do okna napísať nedá. Na slovenskej klávesnici sú číslice so Shiftom."
        }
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

/// The same where its picture would be, small: it is tried again by itself.
#[must_use]
pub fn over_small(why: Over) -> &'static str {
    match why {
        Over::Ended(Ended::Other) => "Z tohto miesta je práve otvorené okno iného pluginu.",
        Over::Ended(Ended::Older) => "Engine je starší než stránka a okno neukáže.",
        Over::Ended(Ended::NotOpened) => "Okno sa neotvorilo. Skúša sa znova.",
        Over::Ended(Ended::Gone | Ended::NoPicture | Ended::LoggedOut) | Over::Lost => {
            "Obrázok okna neprichádza. Skúša sa znova."
        }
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
/// Which of the two aims it is held to now.
pub const AIM: &str = "Cieľ hlasitosti streamu: pri reči \u{2212}19, pri hudbe \u{2212}14 LUFS. Mení len to, čo stránka ukazuje. Keď je počuť, čo sa deje v hale, prepne sa podľa toho sám.";

/// The stream is far from its aim for long: by so many dB it should be louder,
/// or softer; `hold` is what HOLD does with speech.
#[must_use]
pub fn far_off(kind: HallKind, off_db: i32, hold: Option<Hold>) -> String {
    let (what, who) = match (kind, hold) {
        // One of them alone is its engineer's in the hall.
        (HallKind::Speech, None | Some(Hold::AtEnd)) => {
            ("Reč", "celej skupine mikrofónov, nie jednému z nich")
        }
        (HallKind::Speech, Some(Hold::Off)) => {
            ("Reč", "celej skupine mikrofónov, alebo zapni HOLD SPEECH")
        }
        // HOLD leads what comes through the group, up to the group's fader.
        (HallKind::Speech, Some(Hold::On)) => {
            ("Reč", "faderom skupiny, alebo tam, kadiaľ reč naozaj ide")
        }
        (HallKind::Music, _) => ("Hudba", "kapele"),
    };
    let db = off_db.abs();
    if off_db.is_negative() {
        format!("{what} je v streame už dlhšie príliš hlasná: uber asi {db} dB {who}.")
    } else {
        format!("{what} je v streame už dlhšie príliš tichá: pridaj asi {db} dB {who}.")
    }
}

/// The key that keeps speech at its loudness.
pub const HOLD: &str = "Drží reč v streame v priemere pri \u{2212}19 LUFS, nech hovorí ktokoľvek: \
    pomaly pridáva alebo uberá všetkým hand mikrofónom spolu, ešte pred ich efektmi. Číslo je \
    to, čo práve pridáva. Pohyb faderom jedného mikrofónu časom dorovná, fader celej skupiny \
    nechá na tebe. Pri hudbe a v pauze stojí, desať minút po poslednom slove sa vráti na nulu. \
    Stlačenie to vypne a pridané sa pomaly stratí.";
/// The same while it is off.
pub const HOLD_OFF: &str = "Reč teraz nedrží nikto, len ruka na fadri. Stlačenie zapne HOLD: \
    reč sa pomaly vráti k \u{2212}19 LUFS. Keď sa v sále hodinu nič nedeje, zapne sa sám.";

/// What the strength at a strip of the desk says.
pub const STRENGTH: &str =
    "Sila na vstupe oproti bodu, na ktorý sú vyladené efekty. Keď je mimo, stlačenie ju opraví.";
/// What a group's devices add.
pub const CHANGE: &str = "O koľko je skupina za svojimi efektmi hlasnejšia než pred nimi.";
/// UNDO leaves alone what somebody else has set since.
pub const NOT_UNDONE: &str = "Nevrátené: medzitým to zmenil niekto iný.";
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
        Phase::NotPlayable => "Tento prehliadač zvuk zo smixera prehrať nevie. Skús iný.".into(),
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
    let mut said = against_the_point(input);
    if let Some(by) = input.changed_by() {
        said += &format!(
            " AUTO pridáva {} dB: mikrofón je zrejme iný alebo má inak nastavený zisk, pozri sa naň.",
            signed(by)
        );
    }
    if input.cut {
        said +=
            " Zvuk sem prichádza prebudený a orezaný: stíš ho pri zdroji, tu sa to opraviť nedá.";
    }
    said
}

fn weaker(off: f64) -> &'static str {
    if off.is_sign_negative() {
        "slabšie"
    } else {
        "silnejšie"
    }
}

fn against_the_point(input: &Input) -> String {
    let Some(point) = input.point else {
        return "LUFS. Bod ešte nie je určený: keď efekty hrajú dobre, stlač THIS IS THE POINT."
            .into();
    };
    let point = number(point);
    match input.off() {
        None => {
            let tuned = if input.led_by_hall {
                "nastavený bod"
            } else {
                "vyladené na"
            };
            let least = number(POINT_LUFS.0);
            format!("LUFS, {tuned} {point}. Teraz tu nie je nič silnejšie než {least}.")
        }
        // What its plug-ins learned from may have been another strength.
        Some(off) if input.led_by_hall && off.abs() > FINE => {
            let how = weaker(off);
            let by = number(off.abs());
            format!("LUFS, o {by} dB {how} než nastavený bod ({point}).")
        }
        Some(_) if input.led_by_hall => format!("LUFS, na nastavenom bode ({point})."),
        Some(_) if !input.is_off() => {
            let held = input.auto.map_or("", |_| " AUTO ho tu drží.");
            format!("LUFS, na vyladenom bode {point}. Efekty dostávajú, čo majú.{held}")
        }
        Some(off) => {
            let how = weaker(off);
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

/// What the comparison with another source has come to.
#[must_use]
pub fn lag(told: &Compared) -> String {
    let name = &told.name;
    let Some(found) = told.found else {
        return if told.is_over {
            format!(
                "Za dve minúty sa nenašlo nič, čo by bolo počuť tu aj v {name}. Skús to, keď v \
                 oboch znie to isté."
            )
        } else {
            format!(
                "Počúvam tento zdroj aj {name}, {} s. Treba aspoň 17 s, v ktorých v oboch znie \
                 to isté.",
                told.seconds
            )
        };
    };
    let by = number(found.later_ms.abs());
    let comes = if by == "0.0" {
        format!("To isté sem prichádza naraz s {name}")
    } else {
        let how = if found.later_ms.is_sign_negative() {
            "skôr"
        } else {
            "neskôr"
        };
        format!("To isté sem prichádza o {by} ms {how} než do {name}")
    };
    if found.agree == 0 {
        return format!("{comes}, ale potom sa to prestalo zhodovať. Zmeraj to ešte raz.");
    }
    let [after, right, set] = [found.after_ms, found.right_ms, found.set_ms].map(number);
    let mut said = if found.is_set() {
        format!("{comes}, a tak sú aj nastavené ({name} {after} ms, tento zdroj {right} ms).")
    } else {
        format!(
            "{comes}. Ak je {after} ms pre {name} správne, tento zdroj má mať {right} ms; \
             nastavené je {set} ms."
        )
    };
    if !told.is_over {
        said += &format!(" Ešte to overujem: zhodli sa {} z 5 úsekov.", found.agree);
    }
    said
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
    match Kind::of(name) {
        Kind::Sibilants => "Uberá ostré sykavky, len keď zaznejú.",
        Kind::Limiter => "Dotiahne hlasitosť a zachytí špičky, aby nič nebolo priveľmi hlasné.",
        Kind::Compressor => {
            "Vyrovnáva hlasitosť: silné miesta pritlačí v tých pásmach, kde vyčnievajú."
        }
        Kind::Equaliser => "Priebežne vyrovnáva farbu zvuku podľa naučeného profilu.",
        Kind::Other => "Plugin v ceste zvuku.",
    }
}

/// What a plug-in is, in a word or two.
#[must_use]
pub fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Sibilants => "Sykavky",
        Kind::Limiter => "Limiter",
        Kind::Compressor => "Kompresor",
        Kind::Equaliser => "Ekvalizér",
        Kind::Other => "Plugin",
    }
}

/// What LEARN ALL does.
pub const LEARN_ALL: &str = "Pluginy tejto skupiny sa naučia zo zvuku, ktorý práve ide. Učia sa \
     vedľa streamu a výsledok si najprv vypočuješ. V streame počuť len to, že vstupy, ktoré sú \
     mimo svojho bodu, naň najprv dorovná. Tie, ktorým silu nastavuje sála, nechá tak.";
/// What LEARN does.
pub const LEARN: &str = "Naučí sa zo zvuku, ktorý práve ide. Učí sa vedľa streamu a výsledok si \
     najprv vypočuješ. V streame počuť len to, že vstup, ktorý je mimo svojho bodu, naň najprv \
     dorovná. Ak mu silu nastavuje sála, nechá ho tak.";
/// What CANCEL does with those who learn.
pub const CANCEL: &str = "Učenie skončí bez výsledku a vstupy sa vrátia na silu, akú mali predtým.";
/// What becomes of what they learned when nobody takes it.
pub const LEAVE: &str = "V streame ostane pôvodný zvuk a vstupy sa vrátia na silu, akú mali \
     predtým. Naučené zostane uložené pod COMPARE.";
/// The same when nobody has learned anything.
pub const NOTHING_LEARNED: &str = "Zatvorí túto správu. Vstupy už majú silu, akú mali predtým, a pod \
     COMPARE sa nič nezmenilo.";
/// Beside the other views, while plug-ins learn.
pub const LEARNS_NOW: &str = "Pluginy sa práve učia. SAVE a COMPARE pôjdu, keď skončia.";
/// Of a plug-in without a switch for it.
pub const LEARNS_INSIDE: &str = "Učí sa tlačidlom vo svojom okne.";
/// Of one whose window an older engine opens only for work in it.
pub const NO_PICTURE: &str = "Ťuknutím otvoríš jeho okno";
/// What stands where the picture of a window will be.
pub const PICTURE_COMES: &str = "Obrázok okna sa pripravuje…";
/// Over the picture while the saved tuning, or what was learned, is heard.
pub const PICTURE_OF_NOW: &str = "Obrázok je z pôvodného vyladenia";
/// What the headphones compare.
pub const ALIKE: &str = "Len v slúchadlách a v prehliadači, stream sa nemení. Hlasnejší z oboch sa \
     stíši, aby rozhodovala kvalita, nie hlasitosť.";
/// Of what the page shows, in a sentence.
pub const MASTER: &str = "Zvuk ide kartami zľava doprava. Prúžok ukazuje, o koľko je vstup vedľa \
     sily, pri ktorej sa plugin učil; vyznačený stred je v poriadku. Koľko plugin stišuje, počíta \
     mixér zo zvuku pred ním a za ním.";
/// Of a sound without a point.
pub const NO_POINT: &str = "bod ešte nemá";
/// While nothing is on the way of any group.
pub const NO_PLUGINS: &str = "Tento mixér nemá v ceste zvuku žiadny plugin.";

/// What comes of a sound that is weaker, or stronger, than the one the plug-in
/// learned from.
fn aside(kind: Kind, is_weak: bool) -> &'static str {
    match kind {
        Kind::Equaliser => "tvar ostáva, na silu reaguje málo",
        Kind::Sibilants => "môže zasahovať inak, než má",
        Kind::Compressor if is_weak => "kompresuje málo",
        Kind::Compressor => "stišuje priveľa",
        Kind::Limiter if is_weak => "zvuk bude tichší, než má byť",
        Kind::Limiter => "limituje priveľa",
        Kind::Other => "pracuje inak, než sa naučil",
    }
}

/// What a plug-in has learned, `at` that time, and whether it fits the sound
/// that comes, which is `now` so loud. True: all is well with it.
#[must_use]
pub fn learned(
    kind: Kind,
    known: Option<&PluginStatus>,
    at: Option<&str>,
    now: Option<f64>,
) -> (bool, String) {
    let Some(known) = known else {
        return (true, "Či sa učil, sa ukáže, keď beží.".into());
    };
    let (Some(learned), Some(at)) = (&known.learned, at) else {
        return match known.has_learned {
            Some(false) => (
                false,
                "Ešte sa neučil. Zapnutý je, ale zvuk takmer nemení.".into(),
            ),
            Some(true) => (
                true,
                "Naučený je. Kedy a pri akej sile, sa nevie, nové učenie to doplní.".into(),
            ),
            None => (true, "Či sa už učil, sa nevie.".into()),
        };
    };
    let Some(lufs) = learned.lufs else {
        return (true, format!("Učil sa {at}."));
    };
    let from = format!("Učil sa {at} pri {} LUFS.", number(lufs));
    match now.map(|now| now - lufs) {
        None => (true, format!("{from} Teraz sem nič nejde.")),
        Some(off) if off.abs() <= NEAR => (true, format!("{from} Vstup sedí.")),
        Some(off) => {
            let is_weak = off.is_sign_negative();
            let how = if is_weak { "slabší" } else { "silnejší" };
            let (by, aside) = (number(off.abs()), aside(kind, is_weak));
            (
                false,
                format!("{from} Vstup je teraz o {by} dB {how}: {aside}."),
            )
        }
    }
}

/// How it goes with a plug-in that learns.
#[must_use]
pub fn lesson(lesson: &LessonStatus) -> String {
    match lesson.state {
        LessonState::Loads => "Pripravuje sa vedľa zvuku…".into(),
        LessonState::Waits => "Čaká na zvuk, a kde treba, aj na jeho správnu silu…".into(),
        LessonState::Learns => "Učí sa, počúva zvuk…".into(),
        LessonState::Learned => {
            let from = lesson
                .lufs
                .map_or(String::new(), |lufs| format!(" pri {} LUFS", number(lufs)));
            let more = if lesson.changes.is_empty() {
                " V nastaveniach, ktoré plugin prezradí, sa nič nezmenilo; tvar ukáže jeho okno."
            } else {
                ""
            };
            format!("Nanovo naučený{from}.{more}")
        }
        LessonState::Failed => match lesson.problem.as_deref() {
            Some(NO_SOUND) => "Nenaučil sa: zvuk, z ktorého by sa učil, tak dlho neprišiel.".into(),
            problem => format!("Nenaučil sa: {}", problem.unwrap_or("dôvod nepovedal")),
        },
    }
}

/// How it goes with all of them: while somebody still learns, and after. `loses`
/// says that a tuning is saved that is not the one of now.
#[must_use]
pub fn lessons(all: &[LessonStatus], loses: bool) -> String {
    let count = |state| all.iter().filter(|it| it.state == state).count();
    if super::master::learns(all) {
        let more = if loses {
            " Čo sa naučia, sa uloží namiesto toho, čo je teraz pod COMPARE."
        } else {
            ""
        };
        return format!(
            "Pluginy sa učia zo zvuku, ktorý práve ide. V streame sa mení len sila vstupov, ktoré \
             boli mimo svojho bodu a nenastavuje ju sála.{more}"
        );
    }
    match (count(LessonState::Learned), count(LessonState::Failed)) {
        (0, _) => "Nenaučil sa žiadny plugin. V streame hrá pôvodné vyladenie.".into(),
        (_, 0) => "Naučené. V streame zatiaľ hrá pôvodné: vypočuj si nové a potom rozhodni.".into(),
        (learned, failed) => format!(
            "Naučené: {learned}, nenaučené: {failed}. V streame zatiaľ hrá pôvodné: vypočuj si nové a potom rozhodni."
        ),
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
    use sx_proto::{InsertId, SourceId};

    use super::super::lag::Found;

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
            Phase::NotPlayable,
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
        let missed = [
            Missed::Nothing,
            Missed::NoField,
            Missed::NotNow,
            Missed::Held,
            Missed::NoKey,
        ];
        let missed = missed.map(super::missed);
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
            ..Input::default()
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
    fn what_the_hall_leads_is_told_without_a_must() {
        let led = |lately: Option<f64>| {
            strength(&Input {
                lately,
                point: Some(-23.0),
                led_by_hall: true,
                ..Input::default()
            })
        };
        let minus = '\u{2212}';
        assert_eq!(
            led(Some(-29.4)),
            format!("LUFS, o 6.4 dB slabšie než nastavený bod ({minus}23.0).")
        );
        assert!(led(Some(-19.0)).contains("o 4.0 dB silnejšie než"));
        assert_eq!(
            led(Some(-23.0 - FINE)),
            format!("LUFS, na nastavenom bode ({minus}23.0).")
        );
        // Whoever is not heard now is not held against it either.
        let silent = led(None);
        assert!(silent.starts_with(&format!("LUFS, nastavený bod {minus}23.0. Teraz")));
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
    fn a_microphone_that_needs_a_look_is_told() {
        let on_point = Input {
            lately: Some(-23.0),
            point: Some(-23.0),
            auto: Some(12.3),
            ..Input::default()
        };
        let told = strength(&on_point);
        assert!(told.contains("AUTO pridáva +12.3 dB"), "{told}");
        assert!(!told.contains("prebudený"), "{told}");
        // Also where nobody has said yet what is right.
        let cut = Input {
            cut: true,
            ..Input::default()
        };
        assert!(strength(&cut).contains("stíš ho pri zdroji"));
    }

    #[test]
    fn a_moment_is_told_as_in_slovak() {
        let at = when(25, 12, 9, 5);
        assert!(hears_saved(&at, true).contains("naučili"));
        let said = hears_saved(&at, false);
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
    fn what_was_measured_is_said_beside_what_is_set() {
        let told = |found: Option<(f64, f64, f64)>, agree, is_over| {
            lag(&Compared {
                after: SourceId {
                    strip: "voice".into(),
                    source: "radio".into(),
                },
                name: "VOICE".into(),
                seconds: 9,
                is_over,
                found: found.map(|(later_ms, right_ms, set_ms)| Found {
                    later_ms,
                    after_ms: right_ms - later_ms,
                    right_ms,
                    set_ms,
                    agree,
                }),
            })
        };
        assert!(told(None, 0, false).starts_with("Počúvam tento zdroj aj VOICE, 9 s."));
        assert!(told(None, 0, true).starts_with("Za dve minúty sa nenašlo nič"));
        let right = "To isté sem prichádza o 5.4 ms neskôr než do VOICE. Ak je 200.0 ms pre VOICE \
                     správne, tento zdroj má mať 205.4 ms; nastavené je 0.0 ms.";
        let found = Some((5.4, 205.4, 0.0));
        assert_eq!(told(found, 5, true), right);
        assert_eq!(
            told(found, 3, false),
            format!("{right} Ešte to overujem: zhodli sa 3 z 5 úsekov.")
        );
        assert_eq!(
            told(found, 0, true),
            "To isté sem prichádza o 5.4 ms neskôr než do VOICE, ale potom sa to prestalo \
             zhodovať. Zmeraj to ešte raz."
        );
        assert_eq!(
            told(Some((-5.4, 24.6, 24.6)), 5, true),
            "To isté sem prichádza o 5.4 ms skôr než do VOICE, a tak sú aj nastavené (VOICE 30.0 \
             ms, tento zdroj 24.6 ms)."
        );
        let same = told(Some((-0.04, 0.0, 1.0)), 5, true);
        assert!(same.starts_with("To isté sem prichádza naraz s VOICE."));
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
            ("astack-testplug", "Plugin"),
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
            dry: 0,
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

    #[test]
    fn why_there_is_no_small_picture_is_said() {
        let said = [
            Over::Ended(Ended::Other),
            Over::Ended(Ended::Older),
            Over::Ended(Ended::NotOpened),
            Over::Lost,
        ]
        .map(over_small);
        assert!((1..4).all(|nth| !said[..nth].contains(&said[nth])));
    }

    #[test]
    fn whether_a_plug_in_fits_its_sound_is_said() {
        let of = |has_learned, lufs: Option<Option<f64>>| PluginStatus {
            can_learn: true,
            has_learned,
            learned: lufs.map(|lufs| sx_proto::Learned {
                plugin: sx_proto::PluginId {
                    insert: InsertId {
                        at: Place::Strip("voice".into()),
                        nth: 0,
                    },
                    plugin: 0,
                },
                from: "one".into(),
                at: 5,
                lufs,
            }),
        };
        let told = |kind, known: &PluginStatus, now| learned(kind, Some(known), Some("dnes"), now);
        let (well, said) = told(Kind::Compressor, &of(Some(false), None), None);
        assert!(!well && said.starts_with("Ešte sa neučil"));
        for has_learned in [Some(true), None] {
            let (well, said) = told(Kind::Compressor, &of(has_learned, None), None);
            assert!(well && said.contains("nevie"), "{said}");
        }
        assert!(learned(Kind::Other, None, None, None).0);
        let knows = of(Some(true), Some(Some(-20.0)));
        let from = "Učil sa dnes pri \u{2212}20.0 LUFS.";
        for (kind, now, well, rest) in [
            (Kind::Compressor, None, true, "Teraz sem nič nejde."),
            (Kind::Compressor, Some(-22.0), true, "Vstup sedí."),
            (Kind::Compressor, Some(-18.0), true, "Vstup sedí."),
            (
                Kind::Compressor,
                Some(-26.0),
                false,
                "Vstup je teraz o 6.0 dB slabší: kompresuje málo.",
            ),
            (
                Kind::Limiter,
                Some(-17.0),
                false,
                "Vstup je teraz o 3.0 dB silnejší: limituje priveľa.",
            ),
        ] {
            assert_eq!(told(kind, &knows, now), (well, format!("{from} {rest}")));
        }
        let when_only = told(Kind::Other, &of(None, Some(None)), Some(-9.0));
        assert_eq!(when_only, (true, "Učil sa dnes.".into()));
        // Each kind has its own word for a sound that is too weak or too strong.
        let mut said: Vec<_> = [Kind::Compressor, Kind::Limiter]
            .into_iter()
            .flat_map(|kind| [aside(kind, true), aside(kind, false)])
            .collect();
        said.extend([Kind::Equaliser, Kind::Sibilants, Kind::Other].map(|it| aside(it, false)));
        said.sort_unstable();
        said.dedup();
        assert_eq!(said.len(), 7);
        assert_eq!(super::kind(Kind::Compressor), "Kompresor");
        assert_eq!(super::kind(Kind::Sibilants), "Sykavky");
    }

    #[test]
    fn how_it_goes_with_the_lessons_is_said() {
        let one = |state, lufs, changes: usize| LessonStatus {
            plugin: sx_proto::PluginId {
                insert: InsertId {
                    at: Place::Strip("voice".into()),
                    nth: 0,
                },
                plugin: 0,
            },
            state,
            lufs,
            problem: (state == LessonState::Failed).then(|| "it is gone".into()),
            changes: vec![
                sx_proto::Change {
                    title: "Ratio".into(),
                    from: "2".into(),
                    to: "3".into(),
                };
                changes
            ],
        };
        let learned = one(LessonState::Learned, Some(-20.0), 1);
        assert_eq!(lesson(&learned), "Nanovo naučený pri \u{2212}20.0 LUFS.");
        let hidden = lesson(&one(LessonState::Learned, None, 0));
        assert!(hidden.starts_with("Nanovo naučený. ") && hidden.contains("okno"));
        let failed = one(LessonState::Failed, None, 0);
        assert_eq!(lesson(&failed), "Nenaučil sa: it is gone");
        let on_the_way = [LessonState::Loads, LessonState::Waits, LessonState::Learns];
        let said = on_the_way.map(|state| lesson(&one(state, None, 0)));
        assert!(said[0] != said[1] && said[1] != said[2]);
        let waits = one(LessonState::Waits, None, 0);
        let learn = [learned.clone(), waits];
        let said = [false, true].map(|loses| lessons(&learn, loses));
        assert!(said[0].contains("učia") && !said[0].contains("COMPARE"));
        assert!(said[1].starts_with(&said[0]) && said[1].ends_with("pod COMPARE."));
        assert!(lessons(std::slice::from_ref(&learned), true).starts_with("Naučené. "));
        let both = lessons(&[learned, failed.clone()], false);
        assert!(both.starts_with("Naučené: 1, nenaučené: 1."), "{both}");
        let mut silent = failed.clone();
        silent.problem = Some(NO_SOUND.into());
        assert!(lesson(&silent).ends_with("neprišiel."));
        assert!(lessons(&[failed], false).starts_with("Nenaučil sa žiadny"));
    }
}
