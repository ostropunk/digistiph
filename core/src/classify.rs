//! Guesses a sound's instrument, genre and type from its name, the names of its folders and how long
//! it is. Where they don't say, no guess is made, and the sound is "Unsorted".
//!
//! The file's own name counts most, then the name of the folder it is in, then of the folder above that, and so on.

/// The instruments, in the order they are shown. (Their names: `instrument.…` in the language files.)
pub const INSTRUMENTS: &[&str] = &[
    "kick",
    "snare",
    "clap",
    "hihat",
    "cymbal",
    "tom",
    "percussion",
    "bass",
    "synth",
    "keys",
    "guitar",
    "strings",
    "brass",
    "vocal",
    "effects",
    "other",
];

/// The instruments that count as drums: such a sound may be longer and still be a one-shot.
const DRUMS: &[&str] = &["kick", "snare", "clap", "hihat", "cymbal", "tom", "percussion"];

/// The types of sounds. (Their names: `kind.…` in the language files.)
pub const KINDS: &[&str] = &["one-shot", "loop", "texture"];

/// The version of these rules. Raise it when you change them: the next scan then guesses again at every sound.
pub const VERSION: i64 = 1;

/// The words that say which instrument a sound is. If a name has words for several, the one that is first in this list
/// decides: "Synth Kick" is a kick, and "Synth Bass" a bass. A longer phrase hides the words in it, so "Bass Drum"
/// isn't a bass. "hi hat" is found in "HiHat" and "Hihat" too, so only the spelling with a space is here.
#[rustfmt::skip]
const INSTRUMENT_WORDS: &[(&str, &[&str])] = &[
    ("kick", &["bass drum", "bass drums", "kick drum", "kick", "kicks", "kik", "bdrum"]),
    ("snare", &["snare", "snares", "snare drum", "snr"]),
    ("clap", &["clap", "claps", "hand clap", "finger snap", "snap", "snaps"]),
    ("hihat", &["hi hat", "hi hats", "hat", "hats", "closed hat", "open hat"]),
    ("cymbal", &["cymbal", "cymbals", "crash", "ride", "splash", "china", "cym", "cyms"]),
    ("tom", &["tom", "toms", "tom tom"]),
    ("percussion", &["percussion", "percussions", "perc", "percs", "conga", "congas", "bongo", "bongos",
        "cowbell", "cowbells", "tambourine", "tamb", "shaker", "shakers", "cabasa", "maracas", "maraca",
        "clave", "claves", "rim", "rims", "rim shot", "side stick", "timbale",
        "timbales", "agogo", "guiro", "wood block", "triangle", "whistle", "djembe", "tabla",
        "quijada", "vibraslap", "cuica"]),
    ("vocal", &["vocal", "vocals", "vox", "voice", "voices", "choir", "acapella", "acappella", "speech"]),
    ("bass", &["bass", "basses", "sub bass", "bass line", "reese"]),
    ("guitar", &["guitar", "guitars", "gtr"]),
    ("strings", &["string", "strings", "violin", "viola", "cello", "harp", "pizzicato"]),
    ("brass", &["brass", "trumpet", "trombone", "sax", "saxophone", "horn", "horns", "tuba"]),
    ("keys", &["piano", "pianos", "e piano", "rhodes", "wurlitzer", "wurli", "organ", "organs",
        "clav", "clavinet", "harpsichord", "celeste", "celesta", "keys", "keyboard", "electric piano"]),
    ("synth", &["synth", "synths", "lead", "leads", "pad", "pads", "arp", "arps", "arpeggio", "pluck",
        "plucks", "stab", "stabs", "chord", "chords", "poly synth", "wavetable", "wavetables"]),
    ("effects", &["fx", "sfx", "effect", "effects", "riser", "risers", "sweep", "sweeps", "impact",
        "impacts", "noise", "noises", "zap", "zaps", "laser", "siren", "downlifter", "uplifter", "whoosh",
        "foley"]),
];

/// The short codes for instruments that drum machines and packs use. They count only as whole words in capitals. (CR,
/// MC and TB aren't here, for they are more often part of a machine's name, as in CR-78, MC-202 and TB-303.)
#[rustfmt::skip]
const INSTRUMENT_CODES: &[(&str, &[&str])] = &[
    ("kick", &["BD", "KD"]),
    ("snare", &["SD", "SN"]),
    ("clap", &["CP", "CLP", "HC"]),
    ("hihat", &["CH", "OH", "HH", "CHH", "OHH", "PH"]),
    ("cymbal", &["CY", "RD"]),
    ("tom", &["LT", "MT", "HT", "TM"]),
    ("percussion", &["RS", "CB", "MA", "CL", "LC", "SHK"]),
];

/// The built-in genres, and the phrases that they are found by. The first that fits counts. (Genres that the user has
/// typed are looked for before these.)
#[rustfmt::skip]
const GENRES: &[(&str, &[&str])] = &[
    ("Drum & Bass", &["drum and bass", "drum bass", "drum n bass", "dnb", "neurofunk", "liquid dnb"]),
    ("Hip-Hop", &["hip hop", "boom bap"]),
    ("Lo-Fi", &["lo fi"]),
    ("Trap", &["trap"]),
    ("Drill", &["drill"]),
    ("Techno", &["techno"]),
    ("House", &["house", "deep house", "tech house", "acid house"]),
    ("Trance", &["trance", "psytrance"]),
    ("Dubstep", &["dubstep"]),
    ("Jungle", &["jungle"]),
    ("Garage", &["uk garage", "ukg", "2 step", "garage"]),
    ("Breakbeat", &["breakbeat", "breakbeats", "big beat"]),
    ("Synthwave", &["synth wave", "retrowave", "vaporwave"]),
    ("Electro", &["electro"]),
    ("Acid", &["acid"]),
    ("Ambient", &["ambient"]),
    ("Dub", &["dub"]),
    ("IDM", &["idm"]),
    ("Industrial", &["industrial", "ebm"]),
    ("Disco", &["disco", "italo"]),
    ("Funk", &["funk", "funky"]),
    ("Soul", &["soul", "rnb", "r b"]),
    ("Jazz", &["jazz"]),
    ("Reggae", &["reggae", "dancehall", "reggaeton"]),
    ("Rock", &["rock", "heavy metal"]),
    ("Pop", &["pop", "synth pop"]),
];

const LOOP_WORDS: &[&str] = &["loop", "loops", "break", "breaks", "drum loop", "groove", "grooves"];
const ONE_SHOT_WORDS: &[&str] =
    &["one shot", "one shots", "hit", "hits", "individual hits", "single", "singles"];
const TEXTURE_WORDS: &[&str] = &[
    "texture",
    "textures",
    "drone",
    "drones",
    "atmos",
    "atmosphere",
    "atmospheres",
    "ambience",
    "ambiences",
    "soundscape",
    "soundscapes",
    "field recording",
    "field recordings",
    "noise",
    "pad",
    "pads",
];

/// A sound shorter than this that isn't called a loop is a one-shot.
const ONE_SHOT_SECS: f64 = 2.0;
/// The same for a drum, which may ring for longer.
const DRUM_SECS: f64 = 10.0;
/// A sound with one of `TEXTURE_WORDS` in its name, such as "pad", is a texture only if it is at least this long.
const TEXTURE_SECS: f64 = 4.0;

/// What a sound seems to be. "" where that isn't clear.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guess {
    pub instrument: String,
    pub genre: String,
    pub kind: String,
}

/// Splits a name into words. It is split at everything that isn't a letter or digit, between a small letter and a
/// capital ("SynthBass"), and between letters and digits ("Kick2"). The words keep their capitals.
pub fn words(name: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = None;
    let mut before: Option<char> = None;
    for (i, c) in name.char_indices() {
        let parts = !c.is_alphanumeric()
            || before.is_some_and(|b| {
                (b.is_lowercase() && c.is_uppercase())
                    || (b.is_alphanumeric() && b.is_numeric() != c.is_numeric())
            });
        if let Some(s) = start.filter(|_| parts) {
            out.push(&name[s..i]);
            start = None;
        }
        if c.is_alphanumeric() && start.is_none() {
            start = Some(i);
        }
        before = Some(c);
    }
    out.extend(start.map(|s| &name[s..]));
    out
}

/// What is left of `phrase` when `word` is taken off its beginning. Spaces in `phrase` don't count, so "hihat" can be
/// taken off "hi hat". None: the phrase doesn't begin with the word.
fn after<'p>(phrase: &'p str, word: &str) -> Option<&'p str> {
    let mut rest = phrase.chars();
    for c in word.chars() {
        rest.by_ref().find(|p| *p != ' ').filter(|p| *p == c)?;
    }
    Some(rest.as_str())
}

/// A name split into words, as written and in small letters.
struct Name<'a> {
    words: Vec<&'a str>,
    small: Vec<String>,
}

impl<'a> Name<'a> {
    fn new(name: &'a str) -> Name<'a> {
        let words = words(name);
        let small = words.iter().map(|w| w.to_lowercase()).collect();
        Name { words, small }
    }

    /// Every place where `phrase` is in the name: the index of its first word, and how many words it takes. The phrase
    /// is in small letters. It is found even if the name has it without spaces: "hi hat" in "Hihat", and "2 step" in
    /// "2Step".
    fn find(&self, phrase: &str) -> impl Iterator<Item = (usize, usize)> {
        (0..self.small.len()).filter_map(move |i| {
            let mut rest = phrase;
            for (n, w) in self.small[i..].iter().enumerate() {
                rest = after(rest, w)?;
                if rest.is_empty() {
                    return Some((i, n + 1));
                }
            }
            None
        })
    }

    /// The first entry in `table` that has one of its phrases in this name. A phrase that is part of a longer one that
    /// was found doesn't count.
    fn pick<'t, P: AsRef<str>>(&self, table: &'t [(&str, &[P])]) -> Option<&'t str> {
        let mut found: Vec<(usize, usize, usize)> = vec![];
        for (nr, (_, phrases)) in table.iter().enumerate() {
            found.extend(phrases.iter().flat_map(|p| self.find(p.as_ref())).map(|(at, n)| (at, n, nr)));
        }
        let is_within = |(at, n, _): &(usize, usize, usize)| {
            found.iter().any(|(a, m, _)| a <= at && at + n <= a + m && m > n)
        };
        found.iter().filter(|f| !is_within(f)).map(|f| f.2).min().map(|nr| table[nr].0)
    }

    /// Whether any of the phrases is in the name.
    fn has(&self, phrases: &[&str]) -> bool {
        phrases.iter().any(|p| self.find(p).next().is_some())
    }

    /// The instrument of the first code in the name, such as "BD".
    fn code(&self) -> Option<&'static str> {
        let of = |w: &&str| INSTRUMENT_CODES.iter().find(|(_, codes)| codes.contains(w)).map(|(i, _)| *i);
        self.words.iter().find_map(of)
    }

    /// Whether the name has a tempo in it, such as "120 bpm" or "120BPM".
    fn has_tempo(&self) -> bool {
        self.small.windows(2).any(|w| {
            let is_number = |s: &str| s.parse::<u32>().is_ok_and(|n| (40..=300).contains(&n));
            (is_number(&w[0]) && w[1] == "bpm") || (w[0] == "bpm" && is_number(&w[1]))
        })
    }
}

/// What the name of one file or folder says about a sound.
#[derive(Clone, Debug, Default)]
pub struct Said {
    /// The instrument that a word in the name says (`INSTRUMENT_WORDS`), and the one that a code says
    /// (`INSTRUMENT_CODES`).
    instrument: Option<&'static str>,
    code: Option<&'static str>,
    genre: Option<String>,
    is_loop: bool,
    is_one_shot: bool,
    is_texture: bool,
}

/// The genres to look for, each with its phrases. Those that the user has typed come first.
pub struct Genres(Vec<(String, Vec<String>)>);

impl Genres {
    pub fn new(own: &[String]) -> Genres {
        let own = own.iter().map(|g| (g.clone(), vec![Name::new(g).small.join(" ")]));
        let known =
            GENRES.iter().map(|(g, words)| (g.to_string(), words.iter().map(|w| w.to_string()).collect()));
        Genres(own.filter(|(_, p)| !p[0].is_empty()).chain(known).collect())
    }
}

pub fn read_name(name: &str, genres: &Genres) -> Said {
    let name = Name::new(name);
    let table: Vec<(&str, &[String])> = genres.0.iter().map(|(g, words)| (g.as_str(), &words[..])).collect();
    Said {
        instrument: name.pick(INSTRUMENT_WORDS),
        code: name.code(),
        genre: name.pick(&table).map(str::to_owned),
        is_loop: name.has_tempo() || name.has(LOOP_WORDS),
        is_one_shot: name.has(ONE_SHOT_WORDS),
        is_texture: name.has(TEXTURE_WORDS),
    }
}

/// Guesses what a sound is. `file_clues`: what the file's name says. `folder_clues`: what the names of its folders say,
/// the nearest first. `seconds`: how long the sound is, if that is known.
pub fn guess<'a>(
    file: &'a Said,
    folders: impl Iterator<Item = &'a Said> + Clone,
    seconds: Option<f64>,
) -> Guess {
    let instrument = file
        .instrument
        // ("BD 808 Noise" is a kick with noise, not an effect: here the code says more than the word.)
        .filter(|i| *i != "effects" || file.code.is_none())
        .or(file.code)
        .or_else(|| folders.clone().find_map(|f| f.instrument.or(f.code)))
        .unwrap_or_default();
    let all = std::iter::once(file).chain(folders);
    let genre = all.clone().find_map(|n| n.genre.clone()).unwrap_or_default();

    // (A long kick with noise in it is a kick.)
    let is_drum = DRUMS.contains(&instrument);
    let is_long = !is_drum && seconds.is_some_and(|s| s >= TEXTURE_SECS);
    let longest = if is_drum { DRUM_SECS } else { ONE_SHOT_SECS };
    let said = all.clone().find_map(|n| match n {
        n if n.is_loop => Some("loop"),
        n if n.is_one_shot => Some("one-shot"),
        n if is_long && n.is_texture => Some("texture"),
        _ => None,
    });
    let kind = said.unwrap_or(if seconds.is_some_and(|s| s < longest) { "one-shot" } else { "" });
    Guess { instrument: instrument.into(), genre, kind: kind.into() }
}

/// A way to write a machine's name, ready to be looked for in names of files and folders. "909" is found in "TR-909",
/// "TR909" and "BD 909 02" but not in "1909", and "SH-101" is found in "SH101".
#[derive(Clone, Debug)]
pub struct Spelling {
    /// The spelling in small letters, without spaces and signs: "sh101".
    want: String,
    /// Whether the spelling is a number up to 127, such as "101". A number like that at the beginning of a file's name
    /// ("101_FuzzClav_DX100") is more likely a MIDI note or the number of the file, so it isn't taken for the machine.
    is_like_a_note: bool,
}

impl Spelling {
    pub fn new(word: &str) -> Spelling {
        let want = words(word).concat().to_lowercase();
        let is_like_a_note =
            want.chars().all(|c| c.is_ascii_digit()) && want.parse::<u32>().is_ok_and(|n| n <= 127);
        Spelling { want, is_like_a_note }
    }
}

/// Finds which of `spellings` are in the name, and gives their indexes. `is_file`: it is the name of a file, not of a
/// folder.
pub fn spelled_in(name: &str, is_file: bool, spellings: &[Spelling]) -> Vec<usize> {
    if spellings.is_empty() {
        return vec![];
    }
    let name = Name::new(name);
    let is_in = |s: &Spelling| {
        !s.want.is_empty() && name.find(&s.want).any(|(at, _)| !(is_file && s.is_like_a_note && at == 0))
    };
    (0..spellings.len()).filter(|i| is_in(&spellings[*i])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_parted_into_words() {
        assert_eq!(words("BD 909 Tube_B-05"), ["BD", "909", "Tube", "B", "05"]);
        assert_eq!(words("SynthBass2"), ["Synth", "Bass", "2"]);
        assert_eq!(words("74_FilthFX_DX100_D4"), ["74", "Filth", "FX", "DX", "100", "D", "4"]);
        assert_eq!(words("Åska é"), ["Åska", "é"]);
        assert!(words(" -_ ").is_empty() && words("").is_empty());
    }

    fn guess(name: &str, folders: &[&str], seconds: Option<f64>, own: &[String]) -> Guess {
        let genres = Genres::new(own);
        let folders: Vec<Said> = folders.iter().map(|f| read_name(f, &genres)).collect();
        super::guess(&read_name(name, &genres), folders.iter(), seconds)
    }

    fn names_machine(name: &str, word: &str, is_file: bool) -> bool {
        !spelled_in(name, is_file, &[Spelling::new(word)]).is_empty()
    }

    fn instrument(name: &str, folders: &[&str]) -> String {
        guess(name, folders, None, &[]).instrument
    }

    /// Names as packs have them.
    #[test]
    fn instruments() {
        for (name, folders, want) in [
            ("BD 909 Tube Short B 05", &["01. Short", "02. Tube", "01. Bass Drum"][..], "kick"),
            ("13-Snare", &["Drill kit 3"], "snare"),
            ("Hat_Closed_Hesher", &["Track3", "5"], "hihat"),
            ("CH 808 SP1200 11", &["06. Electro Kit"], "hihat"),
            ("Rim 909 Var 02", &["909 Test Pack"], "percussion"),
            ("54_HarpsiFM_DX100_F#2_0001", &["Easy Clav"], "keys"),
            ("100_SolidBass_DX100_E6", &["Solid Bass"], "bass"),
            ("Reese21_C", &["reese", "Bread and butter"], "bass"),
            ("Pad_Loaned_C", &["Distance 16 bit mono"], "synth"),
            ("Bass Drum 3", &[], "kick"),
            ("Synth Kick", &["Bass"], "kick"),
            ("Tom", &["Kicks"], "tom"),
            ("HiHat", &[], "hihat"),
            ("Kick_2", &["Hats"], "kick"),
            ("03", &["Hi Hat"], "hihat"),
            ("BD 808 Noise 07", &["Noise"], "kick"),
            ("A 606 03", &["HH OH"], "hihat"),
            ("Color 02", &["02. SD"], "snare"),
            // A machine's name is no code.
            ("CR78 Odd", &[], ""),
            ("TB 303 C2", &["TB-303"], ""),
            // Not a word of its own, not in capitals, or nothing at all.
            ("Hatch", &[], ""),
            ("oh yeah", &[], ""),
            ("CrystalImpactful", &[], ""),
            ("20", &["Snapshots"], ""),
            ("DX100", &["Synthe"], ""),
        ] {
            assert_eq!(instrument(name, folders), want, "{name}");
        }
    }

    #[test]
    fn genres() {
        let genre = |name: &str, folders: &[&str]| guess(name, folders, None, &["Skweee".into()]).genre;
        assert_eq!(genre("35-Perc", &["Drum and Bass Pack 1"]), "Drum & Bass");
        assert_eq!(genre("21-Synth", &["Dark Techno Pack 3"]), "Techno");
        assert_eq!(genre("Hat_2", &["Drums", "House", "Stereo Samples"]), "House");
        assert_eq!(genre("acid house stab", &[]), "House");
        assert_eq!(genre("Beat", &["HipHop"]), "Hip-Hop");
        assert_eq!(genre("lo-fi keys", &["Techno"]), "Lo-Fi");
        assert_eq!(genre("skweee lead", &["Techno"]), "Skweee");
        assert_eq!(genre("Kick", &["Kicks", "Popular"]), "");
    }

    #[test]
    fn kinds() {
        let kind = |name: &str, folders: &[&str], secs: f64| guess(name, folders, Some(secs), &[]).kind;
        assert_eq!(kind("Kick", &[], 0.4), "one-shot");
        assert_eq!(kind("Beat 120bpm", &[], 1.0), "loop");
        assert_eq!(kind("Beat 01", &["WAV", "909 Loops Test Pack"], 1.9), "loop");
        assert_eq!(kind("Hit 3", &["Loops"], 9.0), "one-shot");
        assert_eq!(kind("Drone in C", &[], 20.0), "texture");
        assert_eq!(kind("Pad C", &[], 1.0), "one-shot");
        assert_eq!(kind("Something", &[], 9.0), "");
        assert_eq!(kind("BD 808 Noise", &[], 4.5), "one-shot");
        assert_eq!(kind("Kick", &["Loops"], 4.5), "loop");
        assert_eq!(kind("Drums and Snares", &[], 12.0), "");
        assert_eq!(guess("Something", &[], None, &[]).kind, "");
        // A machine's number is no tempo.
        assert_eq!(kind("101 Something", &[], 9.0), "");
    }

    #[test]
    fn machines() {
        for (name, word, is_there) in [
            ("BD 909 Tube", "909", true),
            ("TR-909 kick", "909", true),
            ("TR909", "tr-909", true),
            ("kick_1909", "909", false),
            ("kick 9091", "909", false),
            ("SH101 bass", "SH-101", true),
            ("SH-101 bass", "sh101", true),
            ("74_FilthFX_DX100_D4", "DX100", true),
            ("74_FilthFX_DX100_D4", "DX 100", true),
            ("DX1000", "DX100", false),
            ("Mini Moog", "Minimoog", true),
            // The number of a note or of the file.
            ("101_FuzzClav", "101", false),
            ("808 Kick", "808", true),
            ("anything", "", false),
            ("anything", " - ", false),
        ] {
            assert_eq!(names_machine(name, word, true), is_there, "{word} in {name}");
        }
        assert!(names_machine("101 Test Pack", "101", false));
    }
}
