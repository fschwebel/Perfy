//! `CustomActionData`, the only input of Perfy's deferred custom actions (architecture.md §7.4, SG2-33).
//!
//! The type-51 setters of the package write `key=value` pairs separated by `;`, for example
//! `v=1;root=C:\ProgramData\Perfy;install=C:\Program Files\Perfy\;reader=S-1-5-21-...`. The parser is strict:
//! at most [`MAX_CHARS`] characters, keys from the action's own list only, each exactly once, `v=1` first,
//! values of at most [`MAX_VALUE`] characters drawn from letters, digits, space and `\ : . _ - ( )`. Anything
//! else refuses the whole text, so a value can never smuggle a second key or a formatting sequence. Actions
//! that take no data accept only the empty text.

/// Largest `CustomActionData` accepted (UTF-16 units read from the session are capped at this too).
pub const MAX_CHARS: usize = 1024;
/// Largest value.
pub const MAX_VALUE: usize = 260;

/// The parsed pairs, in their order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Data {
    pairs: Vec<(String, String)>,
}

impl Data {
    /// The value of `key` (a key the action declared, so it is always present).
    pub fn get(&self, key: &str) -> &str {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.as_str())
    }
}

fn value_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ' ' | '\\' | ':' | '.' | '_' | '-' | '(' | ')')
}

/// Parses `text` for an action whose keys are `keys` (`v` excluded; every key required, possibly empty).
pub fn parse(text: &str, keys: &[&str]) -> Result<Data, String> {
    if text.chars().count() > MAX_CHARS {
        return Err(format!(
            "CustomActionData longer than {MAX_CHARS} characters"
        ));
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (i, item) in text.split(';').enumerate() {
        let Some((key, value)) = item.split_once('=') else {
            return Err(format!("CustomActionData item {} has no '='", i + 1));
        };
        if i == 0 {
            if key != "v" || value != "1" {
                return Err("CustomActionData must start with v=1".to_owned());
            }
            continue;
        }
        if !keys.contains(&key) {
            return Err(format!("CustomActionData key {key:?} is not expected"));
        }
        if pairs.iter().any(|(k, _)| k == key) {
            return Err(format!("CustomActionData key {key} appears twice"));
        }
        if value.chars().count() > MAX_VALUE || !value.chars().all(value_char) {
            return Err(format!("CustomActionData value of {key} is not allowed"));
        }
        pairs.push((key.to_owned(), value.to_owned()));
    }
    if let Some(missing) = keys.iter().find(|k| !pairs.iter().any(|(p, _)| p == *k)) {
        return Err(format!("CustomActionData lacks {missing}"));
    }
    Ok(Data { pairs })
}

/// For actions that take no data: only the empty text.
pub fn expect_empty(text: &str) -> Result<(), String> {
    if text.is_empty() {
        Ok(())
    } else {
        Err("this action takes no CustomActionData".to_owned())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;

    const KEYS: &[&str] = &["root", "install", "reader"];

    #[test]
    fn the_setter_text_parses() {
        let d = parse(
            r"v=1;root=C:\ProgramData\Perfy;install=C:\Program Files\Perfy\;reader=S-1-5-21-1-2-3-1001",
            KEYS,
        )
        .expect("parses");
        assert_eq!(d.get("root"), r"C:\ProgramData\Perfy");
        assert_eq!(d.get("install"), r"C:\Program Files\Perfy\");
        assert_eq!(d.get("reader"), "S-1-5-21-1-2-3-1001");
    }

    #[test]
    fn an_empty_reader_is_kept_as_empty() {
        let d = parse(r"v=1;root=C:\x;install=C:\y\;reader=", KEYS).expect("parses");
        assert_eq!(d.get("reader"), "");
    }

    #[test]
    fn malformed_texts_are_refused() {
        for bad in [
            "",
            "v=2;root=a;install=b;reader=c",
            "root=a;v=1;install=b;reader=c",
            "v=1;root=a;install=b",
            "v=1;root=a;install=b;reader=c;reader=d",
            "v=1;root=a;install=b;reader=c;extra=1",
            "v=1;root=a;install=b;reader=[ProductCode]",
            "v=1;root=a;install=b;reader=%TEMP%",
            "v=1;root=a;install=b;reader=x\"y",
            "v=1;root=a;install=b;reader",
            "v=1;root=a=b;install=b;reader=c",
            "v=1;root=a;install=b;reader=c;",
            "v=1;root=C:\\Users\\x\u{202E};install=b;reader=c",
        ] {
            assert!(parse(bad, KEYS).is_err(), "{bad:?}");
        }
        let long = format!("v=1;root={};install=b;reader=c", "a".repeat(MAX_VALUE + 1));
        assert!(parse(&long, KEYS).is_err());
        assert!(parse(&"v=1;".repeat(300), KEYS).is_err());
    }

    #[test]
    fn data_less_actions_accept_only_nothing() {
        assert!(expect_empty("").is_ok());
        assert!(expect_empty("v=1").is_err());
    }

    /// SplitMix64: a seeded, reproducible generator (this package has no dev-dependency, so no testkit).
    pub(crate) struct Rng(u64);

    impl Rng {
        pub(crate) fn new(seed: u64) -> Rng {
            Rng(seed)
        }

        pub(crate) fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % n.max(1)
        }
    }

    const ALPHABET: &[char] = &[
        'v', '=', '1', ';', 'r', 'o', 't', 'i', 'n', 's', 'a', 'l', 'e', 'd', '\\', ':', 'C', ' ',
        '[', ']', '%', '{', '\u{0}', '\u{202E}', 'S', '-', '5',
    ];

    /// Random texts over a separator-heavy alphabet: no panic, and whatever parses holds only declared keys
    /// with values from the allowed characters. Each case has its own seed; a failure names its case.
    fn campaign(cases: u64) {
        for case in 0..cases {
            let mut rng = Rng::new(0x5E7A_0000_0000_0000 ^ case);
            let len = rng.below(80);
            let mut text = String::from(if rng.below(2) == 0 { "v=1;" } else { "" });
            for _ in 0..len {
                text.push(ALPHABET[rng.below(ALPHABET.len() as u64) as usize]);
            }
            if let Ok(d) = parse(&text, KEYS) {
                for (k, v) in &d.pairs {
                    assert!(
                        KEYS.contains(&k.as_str()) && v.chars().all(value_char),
                        "case {case}: accepted {k}={v:?} from {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn random_texts_never_panic_and_accepted_ones_are_clean() {
        campaign(100_000);
    }

    /// The SG2-33 campaign: 10^6 cases (slow tier).
    #[test]
    fn slow_customactiondata_campaign_of_a_million_cases() {
        campaign(1_000_000);
    }

    /// The setter's text as the package formats it on a first install.
    const VALID: &str = r"v=1;root=C:\ProgramData\Perfy;install=C:\Program Files\Perfy\;reader=S-1-5-21-1111111111-2222222222-3333333333-1001";

    /// Characters a mutation inserts or substitutes: the separators, value characters and refused ones.
    const MUTATIONS: &[char] = &[
        ';', '=', ';', '=', 'v', '1', 'r', 'e', 'a', 'd', '\\', ':', ' ', '-', '.', '(', '[', ']',
        '%', '"', '\u{0}', '\u{202E}', '\u{FF1B}',
    ];

    /// Mutations of the valid setter text (C2-F07): one to four characters inserted, deleted or replaced,
    /// half of them next to a `;` or `=`. Whatever parses holds exactly the declared keys once each, with
    /// clean values, and rebuilds to the input text, so nothing in the text was skipped or reinterpreted.
    fn mutation_campaign(cases: u64) -> u64 {
        let base: Vec<char> = VALID.chars().collect();
        let mut accepted = 0;
        for case in 0..cases {
            let mut rng = Rng::new(0x3A7E_0000_0000_0000 ^ case);
            let mut text = base.clone();
            for _ in 0..=rng.below(4) {
                let seps: Vec<usize> = (0..text.len())
                    .filter(|&i| text[i] == ';' || text[i] == '=')
                    .collect();
                let at = if rng.below(2) == 0 && !seps.is_empty() {
                    let s = seps[rng.below(seps.len() as u64) as usize];
                    (s + rng.below(3) as usize)
                        .saturating_sub(1)
                        .min(text.len())
                } else {
                    rng.below(text.len() as u64 + 1) as usize
                };
                let c = MUTATIONS[rng.below(MUTATIONS.len() as u64) as usize];
                match rng.below(3) {
                    0 => text.insert(at, c),
                    1 if at < text.len() => {
                        text.remove(at);
                    }
                    _ if at < text.len() => text[at] = c,
                    _ => text.push(c),
                }
            }
            let text: String = text.into_iter().collect();
            if let Ok(d) = parse(&text, KEYS) {
                accepted += 1;
                let mut keys: Vec<&str> = d.pairs.iter().map(|(k, _)| k.as_str()).collect();
                keys.sort_unstable();
                assert_eq!(keys, ["install", "reader", "root"], "case {case}: {text:?}");
                assert!(
                    d.pairs.iter().all(|(_, v)| v.chars().all(value_char)),
                    "case {case}: {text:?}"
                );
                let rebuilt: Vec<String> =
                    d.pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
                assert_eq!(format!("v=1;{}", rebuilt.join(";")), text, "case {case}");
            }
        }
        accepted
    }

    /// Regression (C2-F07): the campaign of random texts rarely forms a valid text; this one starts from
    /// the valid setter text, so acceptance is exercised too.
    #[test]
    fn mutated_setter_texts_parse_exactly_or_not_at_all() {
        let accepted = mutation_campaign(100_000);
        assert!(accepted > 1_000, "only {accepted} accepted");
    }

    /// The SG2-33 mutation campaign: 10^6 cases (slow tier).
    #[test]
    fn slow_customactiondata_mutation_campaign_of_a_million_cases() {
        assert!(mutation_campaign(1_000_000) > 10_000);
    }
}
