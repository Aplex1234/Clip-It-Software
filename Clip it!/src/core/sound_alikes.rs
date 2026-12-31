//! Everyday phrases that sound close to a voice command ("click that" for "clip that").
//! Light voice mode listens for them as decoys, so near misses compete with the real
//! command instead of being pulled towards it. Works for custom phrases too.

use std::sync::OnceLock;

/// Short, common spoken words used to build near misses.
const WORDS: &str =
    "a about after again all alone and any are arm ask at away back bad bag ball bang bank bar \
    base bat be beat bed bell best bet big bike bit bite black blast bless block blood blow blue \
    board boat body bomb bone book boost boss both bow box boy brain brake brave bread break \
    bridge bright bring broke brown buck bug build bump burn bus but buy cab cake call came camp \
    can cap car card care cart case cash cast cat catch chain chair change charge chase chat \
    check chest chip choke chop clap class clean clear click cliff climb clock close cloud club \
    coat cold come cook cool cop corn cost count cover crab crack craft crash crazy cream creep \
    crew cross crouch crowd cry cup cut dad damn dance dark day dead deal deep did die dig dip \
    dirt dish do dog done door dot down drag draw dream dress drink drip drive drop dry duck \
    dude dump dust each ear eat edge egg end even face fact fail fair fall far farm fast fat \
    feel feet fell few fight fill find fine fire fish fit five fix flag flank flash flat flick \
    flip float floor flow fly fold food foot for force four free fresh friend from front fuel \
    full fun game gap gas gate gear get ghost gift girl give glass go goal gold gone good got \
    grab grade grass great green grenade grip ground group grow guard guess guide gun guy had \
    hair half hall hand hang hard has hat have he head heal hear heart heat heavy hell help her \
    here hey hide high hill him hip his hit hold hole home hook hope horse hot hour house how \
    huge hunt hurt ice in is it jail job join joke jump just keep key kick kid kill kind king \
    kit knee knife knock know lag lake land lane lap last late laugh lead leaf lean leap learn \
    leave left leg less let let's level lick lid lie life lift light like line link lip list \
    live load lock log long look loot lose lost lot loud love low luck mad made mail main make \
    man map mark mask mass match mate may me mean meat meet men mess mid might mile milk mind \
    mine miss mix mode moon more most mouse mouth move much mud music must my name near neck \
    need net new next nice night no noise north nose not note now nuts off old on one open or \
    our out over own pack page paid pain pants park part pass past path pay peak peek people \
    pick piece pin pipe pit place plan plane plant play please plus point pole pool pop port \
    post pot power press price prize pull pump punch push put quest quick quit race rage rain \
    ran range rank rap rat reach read real red rest rich ride right ring rip rise risk road rob \
    rock role roll roof room rope round row run rush sad safe said sail same sand save saw say \
    scan scope score scout screen sea seat see seed sell send set shake shape share shark sharp \
    she shield shift ship shirt shoe shoot shop short shot should shout show shut sick side \
    sight sign sing sit six size skill skin skip sky slap sleep slide slip slot slow small smart \
    smash smoke snack snake snap sneak sniper snow so soap soft some song soon sort sound soup \
    south space spawn speak speed spell spin split spot spray squad stab stack staff stage stair \
    stand star start stay steal step stick still stock stone stop store storm straight street \
    strike strong stuck stuff such sun sure swap sweet swim swing switch take talk tall tank tap \
    tape tax tea teach team tell ten test than that the their them then there these they thick \
    thin thing think this those three throw tight time tip to toe too took tool top toss touch \
    tough tower town track trade trail train trap trash tree trick trip truck true trust try tub \
    turn twist two type under up us use van very vote wait walk wall want war warm was wash \
    watch water wave way we weak wear week weight well went were west wet what wheel when where \
    which while white who whole why wide wife wild will win wind wing wipe wise wish with woman \
    wood word work world worse would wrap wreck wrong yard yeah year yell yes yet you young your \
    zip zone zoom ";

/// Words that carry little sound of their own, so swapping them makes poor decoys.
const FILLER: &[&str] = &[
    "a", "an", "the", "that", "this", "it", "is", "to", "of", "on", "in", "my", "me", "im", "lets",
    "dont", "i", "and",
];

/// Consonants that are easy to confuse on a noisy microphone. C, S and T stand for ch, sh and th.
const CONFUSABLE: &[&str] = &["kgtp", "fsvz", "pbtk", "mn", "lrw", "dtg", "sjz"];

/// Words spelled differently that sound the same. A decoy like this could block the real command.
const HOMOPHONES: &[&str] = &[
    "here hear",
    "there their they're",
    "for four",
    "to too two toe tow",
    "role roll",
    "whole hole",
    "our hour",
    "red read",
    "brake break",
    "by buy bye",
    "son sun",
    "hi high",
    "sale sail",
    "wood would",
    "plain plane",
    "won one",
    "write right",
    "no know",
    "way weigh",
    "wait weight",
    "see sea",
    "meet meat",
    "week weak",
    "wear where",
    "steel steal",
    "piece peace",
    "blue blew",
    "new knew",
    "night knight",
    "not knot",
    "peak peek",
    "male mail",
    "made maid",
    "road rode",
    "tail tale",
    "be bee",
    "eight ate",
    "great grate",
    "wrap rap",
    "heal heel he'll",
    "deer dear",
    "flour flower",
    "fair fare",
    "hey hay",
    "past passed",
    "pour poor pore",
    "rain reign",
    "sight site cite",
    "war wore",
    "wave waive",
    "which witch",
    "your you're",
];

fn same_sound(a: &str, b: &str) -> bool {
    HOMOPHONES
        .iter()
        .any(|set| set.split(' ').any(|w| w == a) && set.split(' ').any(|w| w == b))
}

const MAX_DISTANCE: f32 = 2.3;

/// Rough pronunciation from spelling. Only used to rank words against each other.
fn sound(word: &str) -> String {
    let mut s = word.replace('\'', "");
    for (from, to) in [
        ("kn", "n"),
        ("wr", "r"),
        ("ck", "k"),
        ("tch", "C"),
        ("ch", "C"),
        ("sh", "S"),
        ("th", "T"),
        ("ph", "f"),
        ("qu", "kw"),
        ("eigh", "ay"),
        ("ai", "ay"),
        ("ey", "ay"),
        ("ow", "o"),
        ("oa", "o"),
        ("ea", "ee"),
        ("c", "k"),
    ] {
        s = s.replace(from, to);
    }
    s
}

/// Opening consonants, first vowel sound, and the rest.
fn parts(sound: &str) -> (&str, &str, &str) {
    let vowel = |c: char, first: bool| "aeiou".contains(c) || (c == 'y' && !first);
    let start = sound
        .char_indices()
        .find(|&(i, c)| vowel(c, i == 0))
        .map_or(sound.len(), |(i, _)| i);
    let rest = &sound[start..];
    let end = start
        + rest
            .find(|c: char| !"aeiouy".contains(c))
            .unwrap_or(rest.len());
    (&sound[..start], &sound[start..end], &sound[end..])
}

fn distance(a: &str, b: &str) -> f32 {
    if a == b {
        return 0.0;
    }
    if a.is_empty() || b.is_empty() {
        return 1.0;
    }
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<f32> = (0..=b.len()).map(|i| i as f32).collect();
    for (i, x) in a.chars().enumerate() {
        let mut row = vec![(i + 1) as f32];
        for (j, &y) in b.iter().enumerate() {
            let swap = if x == y {
                0.0
            } else if CONFUSABLE
                .iter()
                .any(|set| set.contains(x) && set.contains(y))
            {
                0.6
            } else {
                1.0
            };
            row.push((prev[j + 1] + 0.7).min(row[j] + 0.7).min(prev[j] + swap));
        }
        prev = row;
    }
    prev[b.len()]
}

fn near_words(word: &str, limit: usize) -> Vec<&'static str> {
    let target = sound(word);
    let (onset, vowel, coda) = parts(&target);
    static SOUNDS: OnceLock<Vec<(&str, String)>> = OnceLock::new();
    let mut near: Vec<(f32, &str)> = SOUNDS
        .get_or_init(|| WORDS.split_whitespace().map(|w| (w, sound(w))).collect())
        .iter()
        .filter_map(|(w, s)| {
            let w = *w;
            if *s == target || same_sound(w, word) {
                return None; // Same sound, so it could never be told apart.
            }
            let (o, v, c) = parts(s);
            let vowel_cost = if v == vowel {
                0.0
            } else if o == onset {
                0.4
            } else {
                1.6
            };
            let d = distance(onset, o) + distance(coda, c) + vowel_cost;
            (d > 0.0 && d <= MAX_DISTANCE).then_some((d, w))
        })
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
    near.into_iter().take(limit).map(|(_, w)| w).collect()
}

/// Near misses for one lowercase phrase, closest first for each word that is swapped.
pub fn sound_alikes(phrase: &str) -> Vec<String> {
    let words: Vec<&str> = phrase.split_whitespace().collect();
    if words.len() < 2 {
        // Everyday single words would match all the time and drown out the command.
        return Vec::new();
    }
    let content: Vec<usize> = (0..words.len())
        .filter(|&i| !FILLER.contains(&words[i].replace('\'', "").as_str()))
        .collect();
    let (swap, limit) = match content.as_slice() {
        [] => (vec![words.len() - 1], 14),
        [only] => (vec![*only], 14),
        [first, .., last] => (vec![*first, *last], 10),
    };
    let mut out = Vec::new();
    for i in swap {
        for near in near_words(words[i], limit) {
            let mut decoy = words.clone();
            decoy[i] = near;
            let decoy = decoy.join(" ");
            if decoy != phrase && !out.contains(&decoy) {
                out.push(decoy);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_near_misses_for_built_in_and_custom_phrases() {
        for (phrase, expected) in [
            ("clip that", "click that"),
            ("clip that", "flip that"),
            ("clip it", "slip it"),
            ("snap that", "slap that"),
            ("got him", "got hit"),
        ] {
            assert!(
                sound_alikes(phrase).iter().any(|p| p == expected),
                "{phrase} -> {expected}"
            );
        }
    }

    #[test]
    fn never_returns_the_phrase_or_a_homophone() {
        assert!(!sound_alikes("no way")
            .iter()
            .any(|p| p == "no way" || p == "know way"));
        assert!(sound_alikes("").is_empty());
        for (phrase, same) in [
            ("right here", "right hear"),
            ("right there", "right their"),
            ("take two", "take to"),
            ("break it", "brake it"),
            ("hi there", "high there"),
            ("whole thing", "hole thing"),
        ] {
            assert!(!sound_alikes(phrase).iter().any(|p| p == same), "{phrase}");
        }
        assert!(!sound_alikes("lets go").iter().any(|p| p == "let go"));
        assert!(sound_alikes("cheese").is_empty());
        for phrase in ["clip that", "a", "\u{e9}\u{e8}", "let's go", "zzz qqq xxx"] {
            let decoys = sound_alikes(phrase);
            assert!(decoys.len() <= 20 && !decoys.iter().any(|p| p == phrase));
        }
    }
}
