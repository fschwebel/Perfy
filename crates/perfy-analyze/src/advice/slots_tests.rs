use super::*;
use crate::advice::Cost;
use crate::advice::facts::{Fact, PlatformFacts, SlotPreference};
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

fn today() -> Date {
    Date::of(Timestamp::from_secs(NOW))
}

const BOARD: &str = "MPG X870E CARBON WIFI (MS-7E49)";
const AGESA: [(&str, &str); 4] = [
    ("DIMMA1", "P0 CHANNEL A"),
    ("DIMMA2", "P0 CHANNEL A"),
    ("DIMMB1", "P0 CHANNEL B"),
    ("DIMMB2", "P0 CHANNEL B"),
];

/// A snapshot of `board` with the slots of `layout` (locator, bank) and modules in the slots named in
/// `populated`, at 4800 MT/s.
fn machine(board: &str, layout: &[(&str, &str)], populated: &[&str]) -> Snapshot {
    let mut pairs: Vec<(String, String)> = vec![
        ("board.product".to_owned(), board.to_owned()),
        ("memory.slots".to_owned(), layout.len().to_string()),
        ("memory.count".to_owned(), populated.len().to_string()),
    ];
    let mut i = 0usize;
    for (j, (locator, bank)) in layout.iter().enumerate() {
        let used = populated.contains(locator);
        pairs.push((format!("memory.slot.{j}.locator"), (*locator).to_owned()));
        pairs.push((format!("memory.slot.{j}.bank"), (*bank).to_owned()));
        pairs.push((
            format!("memory.slot.{j}.populated"),
            if used { "yes" } else { "no" }.to_owned(),
        ));
        if used {
            pairs.push((format!("memory.{i}.locator"), (*locator).to_owned()));
            pairs.push((format!("memory.{i}.bank"), (*bank).to_owned()));
            pairs.push((
                format!("memory.{i}.configured_speed"),
                "4800 MT/s".to_owned(),
            ));
            i = i.saturating_add(1);
        }
    }
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn d9_of(s: &Snapshot) -> Item {
    d9(Inv(Some(s)), &PlatformFacts::builtin(), today())
}

// --- Locator forms ---

#[test]
fn bank_locators_name_a_channel_only_in_known_forms() {
    let ch = |b: &str| channel_from_bank(b).map(|p| (p.channel, p.measured));
    assert_eq!(ch("P0 CHANNEL A"), Some(("A".to_owned(), true)), "measured");
    assert_eq!(ch("p1 channel b"), Some(("B".to_owned(), true)));
    assert_eq!(ch("CHANNEL C"), Some(("C".to_owned(), false)));
    assert_eq!(ch("Node0_ChannelD"), Some(("D".to_owned(), false)));
    for none in [
        "BANK 0",
        "BANK 1",
        "",
        "CHANNEL",
        "CHANNEL Z",
        "CHANNEL AB",
        "P0 CHANNEL A CHANNEL B",
    ] {
        assert_eq!(ch(none), None, "{none:?}");
    }
}

#[test]
fn device_locators_name_a_channel_only_in_known_forms() {
    let ch = |l: &str| channel_from_locator(l).map(|p| (p.channel, p.measured));
    assert_eq!(ch("DIMMA2"), Some(("A".to_owned(), true)), "measured");
    assert_eq!(ch("DIMMB1"), Some(("B".to_owned(), true)));
    assert_eq!(ch("DIMM_A1"), Some(("A".to_owned(), false)));
    assert_eq!(ch("DDR5_B2"), Some(("B".to_owned(), false)));
    assert_eq!(ch("ChannelA-DIMM0"), Some(("A".to_owned(), false)));
    // Item 383 (T2-23): the texts write "channel A of controller 1", not "channel controller 1 channel A".
    assert_eq!(
        ch("Controller1-ChannelA-DIMM0"),
        Some(("A of controller 1".to_owned(), false))
    );
    for none in [
        "DIMM 0",
        "DIMM1",
        "DIMM",
        "ChannelA",
        "A1",
        "SLOT1",
        "DIMMZ1",
        "DIMMA",
        "P1-DIMMA1",
        "",
        // The Intel forms need a numbered DIMM and a numbered controller.
        "ChannelA-DIMM",
        "ChannelA-Slot0",
        "Controller0-ChannelA-Slot1",
        "Bank0-ChannelA-DIMM1",
    ] {
        assert_eq!(ch(none), None, "{none:?}");
    }
}

#[test]
fn the_bank_locator_comes_first_and_a_disagreement_is_unknown() {
    assert_eq!(
        channel_of(Some("P0 CHANNEL A"), Some("DIMM 0")),
        Channel::Known(Position {
            channel: "A".to_owned(),
            measured: true
        })
    );
    assert_eq!(
        channel_of(Some("BANK 0"), Some("ChannelB-DIMM0")),
        Channel::Known(Position {
            channel: "B".to_owned(),
            measured: false
        })
    );
    // Agreeing locators: measured when either form is.
    assert_eq!(
        channel_of(Some("CHANNEL A"), Some("DIMMA2")),
        Channel::Known(Position {
            channel: "A".to_owned(),
            measured: true
        })
    );
    assert!(matches!(
        channel_of(Some("P0 CHANNEL A"), Some("DIMMB2")),
        Channel::Unknown(why) if why.contains("names channel A") && why.contains("channel B")
    ));
    assert!(matches!(
        channel_of(Some("BANK 0"), None),
        Channel::Unknown(why) if why.contains("(\"BANK 0\")") && why.contains("(absent)")
    ));
}

// --- Verdicts ---

#[test]
fn d9_is_ok_for_dual_channel_in_the_preferred_slots() {
    // The reference desktop: DIMMA2 and DIMMB2 populated of 4 slots.
    let item = d9_of(&machine(BOARD, &AGESA, &["DIMMA2", "DIMMB2"]));
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "The two modules run dual channel (channels A and B) in the slots the board prefers for two modules \
         (DIMMA2 and DIMMB2)."
    );
    assert_eq!(
        item.confidence,
        Some(ConfidenceClass::Medium),
        "the preference is partially verified"
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("a fact marked \"partially verified"))
    );
}

#[test]
fn d9_gives_information_for_dual_channel_outside_the_preferred_slots() {
    let item = d9_of(&machine(BOARD, &AGESA, &["DIMMA1", "DIMMB1"]));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Info);
    assert!(
        item.actions
            .get(1)
            .is_some_and(|a| a.contains("move the modules to DIMMA2 and DIMMB2"))
    );
}

#[test]
fn d9_warns_about_two_modules_on_one_channel_and_names_the_slots() {
    let item = d9_of(&machine(BOARD, &AGESA, &["DIMMA1", "DIMMA2"]));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(item.cost, Some(Cost::Free));
    assert!(item.summary.contains("half the memory bandwidth"));
    assert!(
        item.actions
            .get(1)
            .is_some_and(|a| a.contains("move the modules to DIMMA2 and DIMMB2"))
    );
    assert_eq!(
        item.ceiling
            .as_deref()
            .map(|c| c.contains("38.4 GB/s") && c.contains("76.8 GB/s")),
        Some(true)
    );
}

#[test]
fn d9_without_a_slot_fact_names_the_empty_slots_of_the_other_channel() {
    let item = d9_of(&machine("OTHER BOARD", &AGESA, &["DIMMA1", "DIMMA2"]));
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(
        item.confidence,
        Some(ConfidenceClass::High),
        "no unverified fact used"
    );
    // Item 383 (T2-22): one module goes to one of the empty slots.
    assert_eq!(
        item.actions.get(1).map(String::as_str),
        Some(
            "Shut down, switch off the power supply and move 1 module to an empty slot of channel B (DIMMB1 or \
             DIMMB2), so that each channel holds one module."
        )
    );
}

/// Item 383 (T2-21): one module and no preferred slot: the second module goes in one of the empty slots ("or"), and
/// a board that names no empty slot gives no empty parentheses.
#[test]
fn d9_names_one_empty_slot_for_a_second_module() {
    let item = d9_of(&machine("OTHER BOARD", &AGESA, &["DIMMA1"]));
    assert_eq!(
        item.actions.first().map(String::as_str),
        Some(
            "Dual channel needs a second module: add one of the same model and size in DIMMB1 or DIMMB2 (channel \
             B). This is a purchase: the ceiling says which work gains from it."
        )
    );
    // The population of the board's slots is not known.
    let items: Vec<InvItem> = machine("OTHER BOARD", &AGESA, &["DIMMA1"])
        .items()
        .iter()
        .filter(|i| !i.key.ends_with(".populated"))
        .cloned()
        .collect();
    let s = Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot");
    let item = d9_of(&s);
    assert!(
        item.actions.first().is_some_and(|a| a.contains(
            "add one of the same model and size in an empty slot of channel B. This is a purchase"
        )),
        "{:?}",
        item.actions
    );
}

/// Item 383 (T2-20): the ceiling has no formula and the D2 ceiling's words.
#[test]
fn d9_ceiling_has_no_formula() {
    let item = d9_of(&machine("OTHER BOARD", &AGESA, &["DIMMA1", "DIMMA2"]));
    assert_eq!(
        item.ceiling.as_deref(),
        Some(
            "Dual-channel memory moves at most 76.8 GB/s at 4800 MT/s, against 38.4 GB/s on one channel: up to \
             twice as much (100 % more), an upper bound from the memory's theoretical speed; programs that wait on \
             memory gain at most that, local language models that run from system memory and integrated graphics \
             the most, games and builds less."
        )
    );
}

#[test]
fn d9_warns_about_a_single_module_and_calls_the_fix_a_purchase() {
    let item = d9_of(&machine(BOARD, &AGESA, &["DIMMA2"]));
    assert_eq!(item.severity, Severity::Warning);
    assert_eq!(item.cost, None, "a second module is a purchase");
    assert!(item.actions.first().is_some_and(|a| {
        a.contains("in DIMMB2 (the board's preferred slot)") && a.contains("purchase")
    }));
}

#[test]
fn d9_never_guesses_an_unknown_channel() {
    let layout = [("DIMM1", "BANK 0"), ("DIMM2", "BANK 1")];
    let item = d9_of(&machine("OTHER BOARD", &layout, &["DIMM1", "DIMM2"]));
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(item.confidence, None);
    assert!(item.missing.iter().any(|m| m.contains(
        "the channel of memory.0: neither the bank locator (\"BANK 0\") nor the device locator (\"DIMM1\") names \
         a channel"
    )));
}

#[test]
fn d9_on_one_channel_without_the_board_slots_is_not_checked() {
    let mut s = machine(BOARD, &AGESA, &["DIMMA1", "DIMMA2"]);
    let items = s
        .items()
        .iter()
        .filter(|i| !i.key.starts_with("memory.slot."))
        .cloned()
        .collect();
    s = Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot");
    let item = d9_of(&s);
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("absent from an older collector"))
    );
}

#[test]
fn d9_does_not_apply_to_a_board_with_one_channel() {
    let layout = [("DIMMA1", "P0 CHANNEL A"), ("DIMMA2", "P0 CHANNEL A")];
    let item = d9_of(&machine("OTHER BOARD", &layout, &["DIMMA1", "DIMMA2"]));
    assert_eq!(item.state, State::NotApplicable);
}

#[test]
fn d9_without_a_preference_fact_does_not_judge_the_slots_of_two_modules() {
    let item = d9_of(&machine("OTHER BOARD", &AGESA, &["DIMMA1", "DIMMB1"]));
    assert_eq!(item.state, State::Ok);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("no documented slot preference"))
    );
}

#[test]
fn d9_does_not_use_an_expired_preference() {
    let mut facts = PlatformFacts::none();
    facts.slots.push(Fact::new(
        SlotPreference {
            board: "MPG X870E CARBON WIFI".to_owned(),
            two_modules: ["DIMMA2".to_owned(), "DIMMB2".to_owned()],
        },
        today().add_days(-200),
        "board manual",
        None,
    ));
    let s = machine(BOARD, &AGESA, &["DIMMA1", "DIMMB1"]);
    let item = d9(Inv(Some(&s)), &facts, today());
    assert_eq!(item.state, State::Ok);
    assert!(item.notes.iter().any(|n| n.contains("expired")));
}

#[test]
fn d9_with_four_or_three_modules_is_ok_and_notes_an_unbalanced_population() {
    let four = d9_of(&machine(
        BOARD,
        &AGESA,
        &["DIMMA1", "DIMMA2", "DIMMB1", "DIMMB2"],
    ));
    assert_eq!(four.state, State::Ok);
    assert_eq!(
        four.confidence,
        Some(ConfidenceClass::High),
        "the two-module preference is neither used nor cited"
    );
    assert!(four.notes.iter().all(|n| !n.contains("different numbers")));
    let three = d9_of(&machine(BOARD, &AGESA, &["DIMMA1", "DIMMA2", "DIMMB2"]));
    assert_eq!(three.state, State::Ok);
    assert!(three.notes.iter().any(|n| n.contains("A: 2, B: 1")));
}

#[test]
fn d9_without_modules_has_insufficient_evidence() {
    let item = d9(Inv(None), &PlatformFacts::builtin(), today());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(!item.missing.is_empty());
}

/// A single module outside the board's preferred slots is moved there first.
#[test]
fn d9_moves_a_single_module_outside_the_preferred_slots() {
    let item = d9_of(&machine(BOARD, &AGESA, &["DIMMA1"]));
    assert!(
        item.actions.iter().any(|a| a.starts_with(
            "Shut down, switch off the power supply and move the present module to DIMMA2"
        )),
        "{:?}",
        item.actions
    );
}

/// The note on an undocumented slot preference is for two modules without a board fact only.
#[test]
fn d9_says_the_slot_preference_is_undocumented_only_for_two_modules_without_a_fact() {
    let undocumented = |item: &Item| {
        item.notes
            .iter()
            .any(|n| n.contains("no documented slot preference"))
    };
    assert!(undocumented(&d9_of(&machine(
        "OTHER BOARD",
        &AGESA,
        &["DIMMA2", "DIMMB2"]
    ))));
    assert!(!undocumented(&d9_of(&machine(
        BOARD,
        &AGESA,
        &["DIMMA2", "DIMMB2"]
    ))));
    let four = ["DIMMA1", "DIMMA2", "DIMMB1", "DIMMB2"];
    assert!(!undocumented(&d9_of(&machine(
        "OTHER BOARD",
        &AGESA,
        &four
    ))));
}

/// Every module on one channel while a slot of the board names no channel: the other channels are not known.
#[test]
fn d9_on_one_channel_with_a_slot_of_unknown_channel_is_not_checked() {
    let mut layout = AGESA.to_vec();
    layout.truncate(2);
    layout.push(("SLOT3", "BANK 2"));
    let item = d9_of(&machine(BOARD, &layout, &["DIMMA1", "DIMMA2"]));
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(
        item.missing
            .iter()
            .any(|m| m == "the channel of 1 slot of the board")
    );
}

/// Item 383 (T2-22): two modules on one channel of a four-channel board are spread as evenly as the channels allow,
/// not "one per channel".
#[test]
fn d9_spreads_two_modules_over_a_four_channel_board_as_evenly_as_it_can() {
    let layout = [
        ("DIMMA1", "P0 CHANNEL A"),
        ("DIMMA2", "P0 CHANNEL A"),
        ("DIMMB1", "P0 CHANNEL B"),
        ("DIMMC1", "P0 CHANNEL C"),
        ("DIMMD1", "P0 CHANNEL D"),
    ];
    let item = d9_of(&machine("OTHER BOARD", &layout, &["DIMMA1", "DIMMA2"]));
    assert!(
        item.actions
            .iter()
            .any(|a| a.ends_with("so that the modules are spread as evenly as the channels allow.")),
        "{:?}",
        item.actions
    );
}
