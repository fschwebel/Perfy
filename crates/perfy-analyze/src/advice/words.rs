//! Plain-language pieces of the advice texts (advisor.md §12.7, the writing rules): percentages, durations and
//! workload names as the user reads them, expected gains as a range and a bound, and [`problems`], the check that a
//! user-facing text carries no classifier code, rule id, formula or planning marker.
//!
//! Numbers use a decimal point; the window shows a note saying so (UIF-46) until numbers travel as values (UIR-49).

use crate::workload::Workload;

/// A share as the user reads it: whole percents from 10 %, one decimal below ("4.2 %"), "under 0.1 %" for a share
/// that is not zero, "0 %" for none. The form is chosen after rounding (T5-19): 9.96 % reads "10 %", not "10.0 %",
/// and a share that rounds to 100 % without being whole reads "over 99 %". Not finite: "an unknown share".
pub fn pct(x: f64) -> String {
    if !x.is_finite() {
        return "an unknown share".to_owned();
    }
    let p = (x * 100.0).clamp(0.0, 100.0);
    let tenths = format!("{p:.1}");
    let whole = format!("{p:.0}");
    if p == 0.0 {
        "0 %".to_owned()
    } else if p < 0.1 {
        "under 0.1 %".to_owned()
    } else if p < 10.0 && tenths != "10.0" {
        format!("{tenths} %")
    } else if p < 100.0 && whole == "100" {
        "over 99 %".to_owned()
    } else {
        format!("{whole} %")
    }
}

/// A duration as the user reads it: "45 s", "12 min", "4.5 h", "16 h". Minutes are rounded, not cut (119 s is
/// "2 min"), and the form is chosen after rounding (T5-20): 3,570 s reads "1.0 h" and 35,830 s "10 h", not "10.0 h".
pub fn duration(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds} s");
    }
    let minutes = seconds.saturating_add(30) / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let h = seconds as f64 / 3600.0;
    let tenths = format!("{h:.1}");
    if h < 10.0 && tenths != "10.0" {
        format!("{tenths} h")
    } else {
        format!("{h:.0} h")
    }
}

/// 432 (BC-3236): the line a verdict gives when the time observed is shorter than the time its claim covers, with
/// what was observed and what is needed: "waiting for data: 69 s of labelled use (at least 3600 s)".
pub fn waiting_for_data(observed: &str, needed: &str) -> String {
    format!("waiting for data: {observed} (at least {needed})")
}

/// What the user did during a workload's seconds: "gaming", "compiling", "local AI use".
pub fn activity(w: Workload) -> &'static str {
    match w {
        Workload::Game => "gaming",
        Workload::Build => "compiling",
        Workload::Ai => "local AI use",
        Workload::Vr => "VR",
        Workload::Vm => "virtual machine use",
        Workload::Media => "media playback",
        Workload::Other => "general use",
        Workload::Render => "rendering",
    }
}

/// A count of a workload's sessions in its own unit (DEC-172, T5-18): "4 builds" for Compiling, "1 render" for
/// Rendering, "3 sessions" for the others, as the Advice page's Details and the evidence minimum name them.
pub fn sessions(w: Workload, n: usize) -> String {
    match w {
        Workload::Build => count(n, "build", "builds"),
        Workload::Render => count(n, "render", "renders"),
        _ => count(n, "session", "sessions"),
    }
}

/// How to unload a local language model, one wording for every item that names it (T4-25, item 387): Ollama's
/// command and its `keep_alive` setting, LM Studio's Eject and its command line.
pub const UNLOAD_MODELS: &str = "in Ollama, run ollama stop with the model's name or set keep_alive to 0; in LM \
                                 Studio, eject the model or run lms unload";

/// The display name of a workload, as the window names it everywhere the user sees one (DEC-129, DEC-172; `perfy`
/// `ui::glossary::workload`): "Gaming" for `GAME`, "Compiling" for `BUILD`, "General use" for `OTHER`. The texts
/// built here (Compare's warnings, LV-07) use it in place of the code.
pub fn workload_name(w: Workload) -> &'static str {
    match w {
        Workload::Vr => "VR",
        Workload::Game => "Gaming",
        Workload::Build => "Compiling",
        Workload::Ai => "Local AI",
        Workload::Vm => "Virtual machine",
        Workload::Media => "Media",
        Workload::Other => "General use",
        Workload::Render => "Rendering",
    }
}

/// `n` and the singular or plural noun ("1 day", "6 days").
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Item 611: dates as a list, at most [`DATES_SHOWN`] of them and how many more: "2026-10-03, 2026-10-04, 2026-10-05
/// and 2 more"; empty without a date.
pub fn dates(dates: &[super::date::Date]) -> String {
    let shown: Vec<String> = dates
        .iter()
        .take(DATES_SHOWN)
        .map(|d| d.to_string())
        .collect();
    let more = dates.len().saturating_sub(DATES_SHOWN);
    match shown.split_last() {
        None => String::new(),
        Some((last, [])) if more == 0 => last.clone(),
        Some((last, rest)) if more == 0 => format!("{} and {last}", rest.join(", ")),
        Some(_) => format!("{} and {more} more", shown.join(", ")),
    }
}

/// The dates [`dates`] names before "and N more" (BC-820: its line shares the caps of the list it is in).
pub const DATES_SHOWN: usize = 3;

/// Items 611 and 575 (BC-3494, BC-820): the days a read left out of an item's input, for a line of the item itself:
/// "1 day left out (2026-10-05)", "4 days left out (2026-10-03, 2026-10-04, 2026-10-05 and 1 more)"; empty without a
/// day. The Inputs paragraph names the same days, but the reply's cap of 16 Inputs lines may cut that line, so the
/// item that the days change says so itself.
pub fn days_left_out(days: &[super::date::Date]) -> String {
    if days.is_empty() {
        return String::new();
    }
    format!(
        "{} left out ({})",
        count(days.len(), "day", "days"),
        dates(days)
    )
}

/// The denominator of a share: "9.8 h of gaming over 6 days".
pub fn time_of(w: Workload, seconds: u64, days: usize) -> String {
    format!(
        "{} of {} over {}",
        duration(seconds),
        activity(w),
        count(days, "day", "days")
    )
}

/// The whole use of the PC (DEC-213: X.memory and X.commit): "128 h of use over 20 days".
pub fn use_of(seconds: u64, days: usize) -> String {
    format!(
        "{} of use over {}",
        duration(seconds),
        count(days, "day", "days")
    )
}

/// The confidence class as a word.
pub fn confidence(c: crate::label::ConfidenceClass) -> &'static str {
    match c {
        crate::label::ConfidenceClass::Low => "low",
        crate::label::ConfidenceClass::Medium => "medium",
        crate::label::ConfidenceClass::High => "high",
    }
}

/// How sure Perfy is of a telemetry item, and why, as the last sentence of its summary (advisor.md §12.7, rule d):
/// below the evidence minimum, not yet; a limit inferred from other readings, at most fairly; otherwise from the
/// classifier's confidence in the item's seconds. An item whose workload met its minimum but whose finding did not
/// come back on enough days ends with [`NOT_RECURRED`] instead, and one rated fairly sure at most for another reason
/// than an inference, with clear readings, with [`CAPPED`] (`workload_rules::finish_as`).
pub fn certainty(met: bool, inferred: bool, class: crate::label::ConfidenceClass) -> &'static str {
    use crate::label::ConfidenceClass as C;
    match (met, inferred, class) {
        (false, _, _) => "Perfy is not sure yet: there is too little data for advice so far.",
        (true, _, C::Low) => "Perfy is not sure: many of the readings behind this were unclear.",
        (true, true, _) => {
            "Perfy is fairly sure at most: this limit is inferred from other readings, not measured directly."
        }
        (true, false, C::Medium) => {
            "Perfy is fairly sure: some of the readings behind this were unclear."
        }
        (true, false, C::High) => "Perfy is confident: the readings behind this were clear.",
    }
}

/// T5-01: the certainty sentence of an item whose workload has enough data (its evidence minimum is met) but whose
/// finding did not come back on the days its advice needs (DEC-205): the data is not too little, the pattern is not
/// there yet.
pub const NOT_RECURRED: &str =
    "Perfy is not sure yet: this has not come back on enough days for advice so far.";

/// T5-22: the certainty sentence of an item rated fairly sure at most for another reason than an inference (every
/// VR item, a power limit taken from the card model's typical value) whose readings were clear: "some of the
/// readings were unclear" would be false there.
pub const CAPPED: &str = "Perfy is fairly sure at most: the readings behind this were clear, but items of this \
                          kind are rated fairly sure at most.";

/// T5-22, item 387: [`CAPPED`] with the cap's own reason when the rule knows it ("Perfy is fairly sure at most: the
/// power limit it compared with is the card model's typical value, not the graphics driver's reading.").
pub fn capped(reason: &str) -> String {
    format!("Perfy is fairly sure at most: {reason}.")
}

/// An expected speed-up between two ratios (`lo` ≤ `hi`, both ≥ 1) in user terms: "about 12-26 % more frames on
/// average, at most 1.26 ×"; one value when they round alike ("at most about 11 % more tokens per second (1.11 ×)");
/// "no measurable gain in frames" when the bound rounds to 0 % more (T5-21). `None` for a ratio that is not finite:
/// no bound can be given, and the caller leaves the ceiling out (T5-21, item 387: "no bound can be given ..." sat in
/// sentences that went on to call it an upper bound).
pub fn gain(lo: f64, hi: f64, what: &str) -> Option<String> {
    let more = |r: f64| ((r - 1.0).max(0.0) * 100.0).round();
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    Some(if more(hi) == 0.0 {
        format!("no measurable gain in {what}")
    } else if more(lo) == more(hi) {
        format!("at most about {:.0} % more {what} ({hi:.2} ×)", more(hi))
    } else {
        format!(
            "about {:.0}-{:.0} % more {what} on average, at most {hi:.2} ×",
            more(lo),
            more(hi)
        )
    })
}

/// Settings whose values Perfy never gives (cpu-support.md §7.1): PBO and its limits, Curve Optimizer, undervolting,
/// core voltages and their offsets, the power limits (PL1, PL2, their names, PPT, TDC, EDC), Tau and ICCmax are the
/// user's decisions. Lower case, matched as whole words; "voltage" except the SoC voltage, whose safety bound D2
/// states.
const SETTINGS: [&str; 21] = [
    "pl1",
    "pl2",
    "tau",
    "iccmax",
    "pbo",
    "precision boost overdrive",
    "curve optimizer",
    "boost override",
    "voltage offset",
    "offset",
    "vcore",
    "core voltage",
    "voltage",
    "undervolt",
    "power limit",
    "long-term limit",
    "short-term limit",
    "power allowance",
    "ppt",
    "tdc",
    "edc",
];
/// Verbs that make a clause an instruction about a setting ("Set the long-term limit (PL1) to 125 W"): whole words
/// that open the clause or follow one of [`VERB_LEADS`] ("If the speed matters, set ...", "Enable PBO and add ...").
const SETTING_VERBS: [&str; 16] = [
    "set",
    "raise",
    "lower",
    "increase",
    "decrease",
    "reduce",
    "change",
    "use",
    "try",
    "apply",
    "enable",
    "add",
    "configure",
    "adjust",
    "undervolt",
    "drop",
];
/// N3V-F01: the gerunds of [`SETTING_VERBS`] ("Raising the long-term limit to 253 W helps", "Consider setting ..."),
/// an instruction in the same places.
const SETTING_GERUNDS: [&str; 16] = [
    "setting",
    "raising",
    "lowering",
    "increasing",
    "decreasing",
    "reducing",
    "changing",
    "using",
    "trying",
    "applying",
    "enabling",
    "adding",
    "configuring",
    "adjusting",
    "undervolting",
    "dropping",
];
/// What may stand right before an imperative verb inside a clause.
const VERB_LEADS: [&str; 6] = [", ", "and ", "or ", "then ", "first ", "also "];
/// N3V-F01: what makes the verb after it an instruction whatever the clause opens with: a modal addressed to the
/// reader ("You may raise PL1 to 300 W"), a consequence ("..., so raise PL1 to 300 W") or a suggestion ("Consider
/// setting PL1 to 253 W").
const STRONG_LEADS: [&str; 11] = [
    "so ",
    "you may ",
    "you can ",
    "you could ",
    "you should ",
    "you might ",
    "please ",
    "consider ",
    "we suggest ",
    "we recommend ",
    "perfy suggests ",
];
/// Clause openings that make it a description of what is, not an instruction ("The board sets PL1 to 4095 W", "Intel's
/// default profile ... is 253 W", "the power limit, not the cooling, set the clock").
const DESCRIPTIONS: [&str; 13] = [
    "the ", "a ", "an ", "its ", "this ", "these ", "those ", "intel's", "amd's", "perfy", "it ",
    "they ", "windows ",
];
/// N3V-F01: the reviewed verbs of a description ("The board sets PL1 and PL2 to 4095 W", "Tau is 56 s", "Perfy does
/// not change PL1 (125 W now)"): a clause that holds one states what is, so a setting with a value right after its
/// name ("a PL1 of 300 W") is not an instruction there.
const DESCRIPTION_VERBS: [&str; 13] = [
    "is", "are", "was", "were", "sets", "held", "holds", "reported", "reached", "ran", "stayed",
    "does not", "did not",
];
/// N3V-F01: the words that attach a value to the setting named right before them ("a PL1 of 300 W", "PL1 to 253 W").
const VALUE_LINKS: [&str; 5] = [" of ", " to ", " at ", " by ", " = "];
/// Settings that take a value right after their name ("Curve Optimizer -20"), with or without a verb.
const VALUE_AFTER: [&str; 3] = ["curve optimizer", "pbo", "voltage offset"];
/// Units of a setting value, lower case, after the number and an optional space.
const VALUE_UNITS: [&str; 9] = ["mhz", "ghz", "mv", "°c", "w", "a", "v", "s", "%"];

/// The clauses of a lower-cased text: split at `.`, `;`, `:`, `?` and `!` when a space or the end follows, so that
/// "1.25 v" and "1:1" stay whole.
fn clauses(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let last = chars.peek().is_none_or(|(_, n)| n.is_whitespace());
        if matches!(c, '.' | ';' | ':' | '?' | '!') && last {
            out.push(text.get(start..i).unwrap_or(""));
            start = i.saturating_add(c.len_utf8());
        }
    }
    out.push(text.get(start..).unwrap_or(""));
    out
}

/// The byte offsets at which `word` starts as a whole word (or words) of `clause`.
fn word_at(clause: &str, word: &str) -> Vec<usize> {
    clause
        .match_indices(word)
        .map(|(at, _)| at)
        .filter(|at| {
            let before = clause
                .get(..*at)
                .and_then(|b| b.chars().next_back())
                .is_none_or(|c| !c.is_alphanumeric());
            let after = clause
                .get(at.saturating_add(word.len())..)
                .and_then(|a| a.chars().next())
                .is_none_or(|c| !c.is_alphanumeric());
            before && after
        })
        .collect()
}

/// Whether `clause` holds a value: a number followed by a unit of [`VALUE_UNITS`] ("125 w", "1.25 v", "50 mv"), or a
/// signed number ("-20", "+200", "negative 20", "minus 15"; not the hyphen of "ddr5-6000").
fn holds_value(clause: &str) -> bool {
    let chars: Vec<(usize, char)> = clause.char_indices().collect();
    let at = |k: Option<usize>| k.and_then(|k| chars.get(k)).map(|(_, c)| *c);
    let mut k = 0usize;
    while let Some(&(start, c)) = chars.get(k) {
        if !c.is_ascii_digit() {
            k = k.saturating_add(1);
            continue;
        }
        // The number: digits, with a decimal point or comma between digits.
        let mut end = k;
        while let Some(d) = at(Some(end.saturating_add(1))) {
            let between = (d == '.' || d == ',')
                && at(Some(end.saturating_add(2))).is_some_and(|n| n.is_ascii_digit());
            if !(d.is_ascii_digit() || between) {
                break;
            }
            end = end.saturating_add(1);
        }
        let sign = matches!(at(k.checked_sub(1)), Some('-' | '+' | '−'))
            && at(k.checked_sub(2)).is_none_or(|b| !b.is_alphanumeric());
        let head = clause.get(..start).unwrap_or("");
        // N3V-F01: "Negative, 20" as Curve Optimizer menus write it, too.
        let worded = ["negative ", "negative, ", "minus ", "minus, "]
            .iter()
            .any(|w| head.ends_with(w));
        let tail = chars
            .get(end.saturating_add(1))
            .map_or(clause.len(), |(i, _)| *i);
        let rest = clause.get(tail..).unwrap_or("");
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        let unit = VALUE_UNITS.iter().any(|u| {
            rest.strip_prefix(u)
                .is_some_and(|a| a.chars().next().is_none_or(|x| !x.is_alphanumeric()))
        });
        if sign || worded || unit {
            return true;
        }
        k = end.saturating_add(1);
    }
    false
}

/// The instructions of `text` that give a value to a setting of [`SETTINGS`] (CS-C6, N3A-F06, N3V-F01): a clause with
/// a setting and a value ([`holds_value`]) and a verb of [`SETTING_VERBS`] or its gerund ([`SETTING_GERUNDS`]) that
/// opens the clause or follows one of [`VERB_LEADS`] (unless the clause opens as a description, [`DESCRIPTIONS`]), or
/// follows one of [`STRONG_LEADS`] (whatever it opens with); a setting whose name a value follows through one of
/// [`VALUE_LINKS`] ("a PL1 of 300 W would help") in a clause without a reviewed description verb
/// ([`DESCRIPTION_VERBS`]); or a setting of [`VALUE_AFTER`] followed by a number within a few characters. A
/// description ("The board sets PL1 and PL2 to 4095 W", "253 W for PL1") is not an instruction.
fn setting_values(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    for clause in clauses(&lower) {
        let opening = clause.trim_start();
        let description = DESCRIPTIONS.iter().any(|d| opening.starts_with(d));
        let described = DESCRIPTION_VERBS
            .iter()
            .any(|v| !word_at(clause, v).is_empty());
        let directive = SETTING_VERBS
            .iter()
            .chain(SETTING_GERUNDS.iter())
            .any(|verb| {
                word_at(clause, verb).into_iter().any(|at| {
                    let head = clause.get(..at).unwrap_or("");
                    let weak =
                        head.trim().is_empty() || VERB_LEADS.iter().any(|l| head.ends_with(l));
                    // A strong lead as whole words ("so ", not the end of "also ").
                    let strong = STRONG_LEADS.iter().any(|l| {
                        head.strip_suffix(l).is_some_and(|b| {
                            b.chars().next_back().is_none_or(|c| !c.is_alphanumeric())
                        })
                    });
                    strong || (weak && !description)
                })
            });
        let instruction = directive && holds_value(clause);
        for setting in SETTINGS {
            let places: Vec<usize> = word_at(clause, setting)
                .into_iter()
                .filter(|at| {
                    setting != "voltage" || !clause.get(..*at).unwrap_or("").ends_with("soc ")
                })
                .collect();
            let mut found = instruction && !places.is_empty();
            // N3V-F01: a value linked to the setting's name outside a description.
            if !described {
                for at in &places {
                    let rest = clause.get(at.saturating_add(setting.len())..).unwrap_or("");
                    let linked = VALUE_LINKS.iter().any(|link| {
                        rest.strip_prefix(link).is_some_and(|after| {
                            holds_value(&after.chars().take(16).collect::<String>())
                        })
                    });
                    found |= linked;
                }
            }
            if VALUE_AFTER.contains(&setting) {
                for at in word_at(clause, setting) {
                    let rest: String = clause
                        .get(at.saturating_add(setting.len())..)
                        .unwrap_or("")
                        .chars()
                        .take(6)
                        .collect();
                    if rest.chars().any(|c| c.is_ascii_digit()) {
                        found = true;
                    }
                }
            }
            if found {
                out.push(format!("setting value {setting}"));
            }
        }
    }
    out
}

/// Short words that a sentence never repeats back to back: a text fragment that brings its own article into a
/// sentence that has one already ("Enable the the rated profile", N3A-F09, BC-1660).
const NEVER_DOUBLED: [&str; 11] = [
    "the", "a", "an", "of", "to", "in", "on", "at", "for", "and", "is",
];

/// The words of [`NEVER_DOUBLED`] that `text` repeats back to back in one clause, ignoring case and the punctuation
/// or brackets around them ("the (the", "to, to", N3V-F02); a first word that ends a clause ("in. In") is two
/// sentences.
fn doubled_words(text: &str) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let bare = |w: &str| {
        w.trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase()
    };
    words
        .windows(2)
        .filter_map(|pair| match pair {
            [a, b] if !a.ends_with(['.', ';', ':', '?', '!']) => {
                let (a, b) = (bare(a), bare(b));
                (a == b && NEVER_DOUBLED.contains(&a.as_str())).then(|| format!("doubled word {a}"))
            }
            _ => None,
        })
        .collect()
}

/// Words of a user-facing text that the advice must not show (H1-13, H1-14, H1-16): classifier states and resource
/// codes, ON/OFF, tag names (`snake_case`), rule ids (`D4`, `GAME.vram`), milestone and decision ids, the planning
/// marker `[P]`, design-document references, inventory key templates, formulas, values for the settings Perfy
/// leaves to the user (CS-C6), an article or a short word written twice (N3A-F09), and a time "over 0 days" (days
/// taken from other records than the time, N4-DSR-D-04, BC-2641). Returns one line per problem.
pub fn problems(text: &str) -> Vec<String> {
    const CODES: [&str; 17] = [
        "CPU_1T",
        "CPU_ALL",
        "MEM_BW",
        "CAPPED",
        "LIMITED",
        "UNCONSTRAINED",
        "IDLE",
        "GAME",
        "BUILD",
        "MEDIA",
        "OTHER",
        "VM",
        "ON",
        "OFF",
        "COMMIT",
        "MEM",
        "DISK",
    ];
    // Settings and encoder names the user types (advisor.md §12.7); item 387 (BC-3116): Ollama's parameters and
    // environment variables, and the ffmpeg hardware encoders RENDER.cpu names.
    const ALLOWED_UNDERSCORE: [&str; 11] = [
        "keep_alive",
        "q8_0",
        "WD_BLACK",
        "num_ctx",
        "num_gpu",
        "num_thread",
        "OLLAMA_FLASH_ATTENTION",
        "OLLAMA_KV_CACHE_TYPE",
        "h264_amf",
        "h264_nvenc",
        "h264_qsv",
    ];
    const MARKERS: [&str; 8] = ["[P]", "§", ".md", "<i>", "x (", "× (", " = ", "≤"];
    let mut out = setting_values(text);
    out.extend(doubled_words(text));
    if text.contains("over 0 days") {
        out.push("a time over 0 days".to_owned());
    }
    for m in MARKERS {
        // TC-N1 (item 410, BC-3170): "x (" is a multiplication only where the x stands alone ("1.25 x (peak"), not at
        // the end of a word ("Intel VT-x (Intel)", "max (").
        let found = if m == "x (" {
            text.match_indices(m).any(|(at, _)| {
                text.get(..at)
                    .and_then(|head| head.chars().next_back())
                    .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
            })
        } else {
            text.contains(m)
        };
        if found {
            out.push(format!("marker {m:?}"));
        }
    }
    let words = text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'));
    for raw in words {
        let w = raw.trim_matches('.');
        if w.is_empty() {
            continue;
        }
        if CODES.contains(&w) {
            out.push(format!("code {w}"));
        }
        if w.contains('_') && !ALLOWED_UNDERSCORE.contains(&w) {
            out.push(format!("tag {w}"));
        }
        let mut chars = w.chars();
        let first = chars.next();
        let rest: String = chars.collect();
        // Rule ids D1-D10, milestone ids (M7b, M3b, M7a.13) and decision ids (DD3, DEC-1).
        if matches!(first, Some('D' | 'M'))
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
            && rest.len() <= 6
        {
            out.push(format!("id {w}"));
        }
        if w.starts_with("DD") && w.len() > 2 && w[2..].chars().all(|c| c.is_ascii_digit()) {
            out.push(format!("id {w}"));
        }
        // Telemetry rule ids (GAME.vram, X.memory, AI.membw, VR.gpu, BUILD.link).
        if let Some((head, tail)) = w.split_once('.')
            && ["GAME", "BUILD", "AI", "VR", "X"].contains(&head)
            && tail.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        {
            out.push(format!("rule id {w}"));
        }
        // Inventory key templates and series names (gpu.0.kind, mem.commit, label.role.gpu). TC-N2 (item 410,
        // BC-3170): the consoles and Control Panel applets the user types (services.msc, ncpa.cpl) are file names,
        // and so is the service settings file the window names (config.toml, item 496).
        if w.contains('.')
            && w.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
            && w.split('.').count() >= 2
            && w.split('.').all(|p| !p.is_empty())
            && ![
                ".exe", ".ps1", ".dll", ".sys", ".msi", ".msc", ".cpl", ".toml",
            ]
            .iter()
            .any(|x| w.ends_with(x))
            && !w
                .split('.')
                .next()
                .is_some_and(|p| p.chars().all(|c| c.is_ascii_digit()))
        {
            out.push(format!("key {w}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LV-07 (BC-2882): every stored workload code, RENDER (8) included, has the window's display name, never its
    /// code.
    #[test]
    fn every_workload_code_has_the_windows_display_name() {
        let names: Vec<(u8, &str)> = (1..=8)
            .filter_map(Workload::from_code)
            .map(|w| (w.code(), workload_name(w)))
            .collect();
        assert_eq!(
            names,
            [
                (1, "VR"),
                (2, "Gaming"),
                (3, "Compiling"),
                (4, "Local AI"),
                (5, "Virtual machine"),
                (6, "Media"),
                (7, "General use"),
                (8, "Rendering"),
            ]
        );
    }

    /// Item 611 (BC-820): the days a read left out are named up to three, then counted, so that the line that names
    /// them stays short.
    #[test]
    fn the_days_left_out_are_named_up_to_three() {
        use super::super::date::Date;
        let day = |n: i64| {
            Date::of(perfy_model::time::Timestamp::from_secs(
                1_790_000_000 + n * 86_400,
            ))
        };
        let text = |n: i64| days_left_out(&(0..n).map(day).collect::<Vec<_>>());
        let named = [text(0), text(1), text(2), text(3), text(5)];
        let (d0, d1, d2) = (day(0), day(1), day(2));
        assert_eq!(
            named,
            [
                String::new(),
                format!("1 day left out ({d0})"),
                format!("2 days left out ({d0} and {d1})"),
                format!("3 days left out ({d0}, {d1} and {d2})"),
                format!("5 days left out ({d0}, {d1}, {d2} and 2 more)"),
            ]
        );
    }

    /// DEC-172 (T5-18): builds and renders are counted in their own unit, the others in sessions.
    #[test]
    fn sessions_are_counted_in_the_unit_of_their_workload() {
        assert_eq!(sessions(Workload::Render, 1), "1 render");
        assert_eq!(sessions(Workload::Render, 3), "3 renders");
        assert_eq!(sessions(Workload::Game, 3), "3 sessions");
    }

    #[test]
    fn shares_and_durations_read_with_their_precision() {
        assert_eq!(pct(0.324), "32 %");
        assert_eq!(pct(0.0421), "4.2 %");
        assert_eq!(pct(0.0004), "under 0.1 %");
        assert_eq!(pct(0.0), "0 %");
        assert_eq!(duration(45), "45 s");
        assert_eq!(duration(25 * 60), "25 min");
        assert_eq!(duration(35_280), "9.8 h");
        assert_eq!(duration(16 * 3600), "16 h");
        assert_eq!(
            time_of(Workload::Game, 35_280, 6),
            "9.8 h of gaming over 6 days"
        );
    }

    /// T5-19 (BC-3120): the form of a share is chosen after rounding; a share that rounds to 100 % without being all
    /// of the time, and one that is not known, are not printed as a measured value.
    #[test]
    fn a_share_takes_its_form_after_rounding() {
        assert_eq!(pct(0.0996), "10 %");
        assert_eq!(pct(0.09949), "9.9 %");
        assert_eq!(pct(0.001), "0.1 %");
        assert_eq!(pct(0.996), "over 99 %");
        assert_eq!(pct(0.9999), "over 99 %");
        assert_eq!(pct(0.994), "99 %");
        assert_eq!(pct(1.0), "100 %");
        assert_eq!(pct(1.5), "100 %");
        assert_eq!(pct(-0.2), "0 %");
        assert_eq!(pct(f64::NAN), "an unknown share");
        assert_eq!(pct(f64::INFINITY), "an unknown share");
    }

    /// T5-20 (BC-3120): minutes are rounded, not cut, and the hour form is chosen after rounding.
    #[test]
    fn a_duration_takes_its_form_after_rounding() {
        assert_eq!(duration(0), "0 s");
        assert_eq!(duration(59), "59 s");
        assert_eq!(duration(60), "1 min");
        assert_eq!(duration(89), "1 min");
        assert_eq!(duration(90), "2 min");
        assert_eq!(duration(119), "2 min");
        assert_eq!(duration(3_569), "59 min");
        assert_eq!(duration(3_570), "1.0 h");
        assert_eq!(duration(3_600), "1.0 h");
        assert_eq!(duration(35_819), "9.9 h");
        assert_eq!(duration(35_830), "10 h");
        assert_eq!(duration(35_999), "10 h");
        assert_eq!(duration(36_000), "10 h");
        assert!(duration(u64::MAX).ends_with(" h"));
    }

    #[test]
    fn a_gain_is_a_range_with_its_bound() {
        assert_eq!(
            gain(1.12, 1.26, "frames").as_deref(),
            Some("about 12-26 % more frames on average, at most 1.26 ×")
        );
        assert_eq!(
            gain(1.11, 1.11, "tokens per second").as_deref(),
            Some("at most about 11 % more tokens per second (1.11 ×)")
        );
    }

    /// T5-21: a bound under 0.5 % more is no gain, not "at most about 0 % more".
    #[test]
    fn a_bound_under_half_a_percent_is_no_gain() {
        assert_eq!(
            gain(1.0, 1.0, "frames per second").as_deref(),
            Some("no measurable gain in frames per second")
        );
        assert_eq!(
            gain(1.0, 1.004, "frames per second").as_deref(),
            Some("no measurable gain in frames per second")
        );
        assert_eq!(
            gain(1.0, 1.006, "frames per second").as_deref(),
            Some("about 0-1 % more frames per second on average, at most 1.01 ×")
        );
    }

    /// T5-21, item 387: a ratio that is not finite gives no gain text, so the caller leaves its ceiling out instead
    /// of writing "no bound can be given" inside a sentence that calls it an upper bound.
    #[test]
    fn a_ratio_that_is_not_finite_gives_no_gain_text() {
        for r in [f64::INFINITY, f64::NAN] {
            assert_eq!(gain(r, r, "frames per second"), None, "{r}");
            assert_eq!(gain(1.1, r, "frames per second"), None, "{r}");
        }
    }

    /// Item 387 (BC-3116): the settings and encoder names the steps tell the user to type pass the wording check.
    #[test]
    fn the_names_the_user_types_pass_the_wording_check() {
        for good in [
            "llama-server: -c; Ollama: num_ctx",
            "Ollama: OLLAMA_FLASH_ATTENTION=1 and OLLAMA_KV_CACHE_TYPE=q8_0",
            "Ollama: num_gpu; Ollama: num_thread",
            "encode with ffmpeg (h264_amf, h264_nvenc, h264_qsv and their HEVC and AV1 forms)",
            UNLOAD_MODELS,
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
        assert!(!problems("tagged vram_full").is_empty());
    }

    #[test]
    fn codes_formulas_and_markers_are_found_and_plain_text_passes() {
        for bad in [
            "One thread limited 30 % of GAME seconds (CPU_1T).",
            "VRAM was ON in 6 % of the time.",
            "Apply the free fixes of D4.",
            "sized as in AI.vram",
            "for a GPU 1.5 × faster [P]",
            "need 1.15 × 18.0 GiB = 20.7 GiB",
            "(advisor.md §6.2)",
            "the RAM rule (M7b)",
            "decided with DD3",
            "tagged wifi_degraded",
            "gpu.<i>.kind is not in the inventory",
            "change event on gpu.0.bar_max",
            "the series mem.commit",
            "the milestone M7a.13",
        ] {
            assert!(!problems(bad).is_empty(), "{bad}");
        }
        for good in [
            "One CPU thread limited the game in 32 % of 9.8 h of gaming over 6 days.",
            "Unload the model in Ollama (keep_alive 0) or LM Studio.",
            "Use a smaller KV cache type (for example q8_0).",
            "Check the M.2 heatsink of WD_BLACK SN850X 2000GB.",
            "Defender (MsMpEng.exe) used 12 % of the CPU time.",
            "Graphics memory (VRAM) was full; DDR5-6000 at 1.25 ×; BIOS 1.A50.",
            "Fix the ACL with the staged fix-path-acl.ps1.",
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
    }

    #[test]
    fn values_for_the_settings_the_user_decides_are_found_and_descriptions_pass() {
        for bad in [
            "Set PL1 to 253 W in the BIOS.",
            "Raise the PL2 to 320 W.",
            "Use a Curve Optimizer of -20 on every core.",
            "Set the Curve Optimizer to -15.",
            "Lower Vcore by 50 mV.",
            "Try PBO with a +200 MHz offset.",
            "A Curve Optimizer -10 is stable on most parts.",
            "Apply a negative voltage offset of 30 mV.",
            // N3A-F06: the phrasings the check missed before.
            "Set the long-term limit (PL1) to 125 W.",
            "Set the power limit to 125 W.",
            "Undervolt the processor by 50 mV.",
            "Enable PBO and add 200 MHz.",
            "Configure Curve Optimizer at negative 20.",
            "Lower the core voltage to 1.25 V.",
            "If the speed matters, raise the power allowance to 230 W.",
            "Then reduce the voltage by 0.05 V.",
            // N3V-F01: modals, gerunds, a clause that opens as a description, and a value without a verb.
            "You may raise PL1 to 300 W.",
            "Consider setting PL1 to 253 W.",
            "Raising the long-term limit to 253 W helps.",
            "The processor is held at its limit, so raise PL1 to 300 W.",
            "A PL1 of 300 W would help.",
            "Perfy suggests a PL1 of 300 W.",
            "You can set the power limit to 125 W.",
            "Set Precision Boost Overdrive to Enabled and Curve Optimizer to All Cores, Negative, 20.",
            // "is" inside "this" is no description verb.
            "A PL1 of 300 W fixes this.",
        ] {
            assert!(
                problems(bad).iter().any(|p| p.starts_with("setting value")),
                "{bad}"
            );
        }
        for good in [
            "The board sets PL1 and PL2 to 4095 W, no effective power limit.",
            "A higher PL1 would let long all-core work run up to the clock of its first seconds.",
            "PL1 and PL2 are BIOS settings: Intel's default profile for the Core i9-13900K (253 W for PL1, 253 W \
             for PL2) is the upper bound Perfy describes.",
            "Precision Boost Overdrive raises this allowance; Perfy does not change it.",
            "Set the memory speed to 6000 MT/s in the BIOS.",
            "The time window of PL1 (Tau) is 56 s.",
            "Reset Tau? 56 s.",
            // Descriptions with a value, D2's SoC voltage bound, and numbers that are not values.
            "In 26 % of 3.1 h, the processor held its package power at 125 W, its long-term limit (PL1): the power \
             limit, not the cooling, set the clock (4.9 GHz against 5.5 GHz at the start).",
            "Intel's default for the Core i9-13900K is 253 W for both (Performance profile, Intel, 2024).",
            "Lower the SoC voltage in the BIOS, or set the memory to JEDEC or the CPU's official speed, until the \
             peak stays at or below 1.30 V.",
            "Perfy does not change PL1 (125 W now).",
            "Use DDR5-6000 memory with the power limit the board sets.",
            "Confirm in the BIOS that the memory controller runs at the memory clock (UCLK equal to MEMCLK, 1:1).",
            // N3V-F01: a value linked to a setting in a description.
            "The board held PL1 at 4095 W for 3 h.",
            "Its long-term limit (PL1) is 125 W, so the clock stays below 5 GHz.",
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
    }

    /// TC-N1, TC-N2 (item 410, BC-3170): a setting name that ends in x before a bracket ("Intel VT-x (Intel)") is no
    /// formula, and a console file the user types ("services.msc", "ncpa.cpl") is no inventory key; a multiplication
    /// written with an x, and a key, are still found.
    #[test]
    fn a_setting_name_ending_in_x_and_a_console_file_pass_the_wording_check() {
        for good in [
            "Turn SVM Mode (AMD) or Intel VT-x (Intel) on again in the BIOS.",
            "Set the amd3dvcacheSvc service to Automatic in Services (services.msc), then start it.",
            "Open the network connections (ncpa.cpl) and the Device Manager (devmgmt.msc).",
            "The largest value is the max (the highest reading).",
            r"It is turned off in Perfy's service settings, the file C:\ProgramData\Perfy\config.toml.",
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
        for bad in [
            "a page file of 1.25 x (peak - RAM)",
            "x (the share) of the time",
            "the size is P x (1 - H)",
            "change event on gpu.0.bar_max",
        ] {
            assert!(!problems(bad).is_empty(), "{bad}");
        }
    }

    /// N3A-F09 (BC-1660): a fragment that brings its own article into a sentence that has one.
    #[test]
    fn an_article_written_twice_is_found_and_two_sentences_pass() {
        for bad in [
            "Enable the the rated (EXPO or XMP) profile in the BIOS.",
            "Put Perfy on a a second screen.",
            "Check the airflow of The the case.",
            // N3V-F02: punctuation or a bracket between the two.
            "Enable the (the rated) profile.",
            "Set it to, to the rated speed.",
        ] {
            assert!(
                problems(bad).iter().any(|p| p.starts_with("doubled word")),
                "{bad}"
            );
        }
        for good in [
            "Enable the modules' rated profile (XMP) in the BIOS.",
            "Set it in. In the BIOS, the option is under Memory.",
            "The option to to-do lists is not a doubled word.",
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
    }

    /// N4-DSR-D-04 (BC-2641): a time is spread over at least one day; a count of days that meet a condition may be 0.
    #[test]
    fn a_time_over_no_day_is_found_and_a_count_of_no_day_passes() {
        let bad =
            "Windows' commit limit was nearly reached in 50 % of 40 min of gaming over 0 days.";
        assert_eq!(problems(bad), ["a time over 0 days"]);
        for good in [
            "Confidence low: 0 days with at least 10 min near the limit, fewer than the 3 needed.",
            "One CPU thread limited the game in 32 % of 9.8 h of gaming over 10 days.",
        ] {
            assert_eq!(problems(good), Vec::<String>::new(), "{good}");
        }
    }

    #[test]
    fn the_certainty_says_why() {
        use crate::label::ConfidenceClass as C;
        assert!(certainty(false, false, C::High).contains("too little data"));
        assert!(certainty(true, true, C::Medium).contains("inferred"));
        assert!(certainty(true, true, C::Low).starts_with("Perfy is not sure:"));
        assert!(certainty(true, false, C::High).starts_with("Perfy is confident:"));
        assert!(certainty(true, false, C::Medium).contains("some of the readings"));
    }
}
