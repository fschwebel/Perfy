//! Process column codec tests: round trips of every codec, the choice of the smallest, hostile bytes.

use super::*;
use crate::for64::tests::shaped;
use perfy_testkit::{Rng, check};

fn round_trip(values: &[i64]) -> std::result::Result<u8, String> {
    let mut w = Writer::new();
    put(&mut w, values);
    let bytes = w.into_vec();
    let mut r = Reader::new(&bytes);
    let back = get(&mut r, values.len()).map_err(|e| format!("codec {}: {e}", bytes[0]))?;
    r.finish().map_err(|e| format!("codec {}: {e}", bytes[0]))?;
    if back == values {
        Ok(bytes[0])
    } else {
        Err(format!(
            "codec {} round trip differs for {} values",
            bytes[0],
            values.len()
        ))
    }
}

/// Values of one process after another: mostly small or 0, with spikes, as the instance-major columns.
fn spiky(rng: &mut Rng, n: usize) -> Vec<i64> {
    let mut v = 0i64;
    (0..n)
        .map(|_| match rng.below(10) {
            0 => rng.range_i64(0, 1 << 40),
            1..=5 => 0,
            6 => {
                v = rng.range_i64(0, 1 << 16);
                v
            }
            _ => v,
        })
        .collect()
}

#[test]
fn shaped_and_spiky_sequences_round_trip() {
    let mut used = [0u32; 6];
    check("pcol-round-trip", 20_000, |rng, _| {
        let n = rng.below(600) as usize;
        let values = if rng.chance(0.5) {
            shaped(rng, n)
        } else {
            spiky(rng, n)
        };
        let codec = round_trip(&values)?;
        used[usize::from(codec)] += 1;
        Ok(())
    });
    // BC-3412: one replayed case uses one codec.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(used.iter().all(|&n| n > 0), "every codec is used: {used:?}");
    }
}

/// Every PFOR and SPARSE form decodes, not only the smallest one.
#[test]
fn each_codec_round_trips_on_its_own() {
    check("pcol-each-codec", 5_000, |rng, _| {
        let n = 1 + rng.below(400) as usize;
        let values = if rng.chance(0.5) {
            shaped(rng, n)
        } else {
            spiky(rng, n)
        };
        for order in [0, 1] {
            let res = residuals(&values, order);
            for (codec, bytes) in [
                (PFOR, encode_pfor(&res, order)),
                (SPARSE, encode_sparse(&res, order)),
            ] {
                let mut r = Reader::new(&bytes);
                let back = match codec {
                    PFOR => decode_pfor(n, &mut r),
                    _ => decode_sparse(n, &mut r),
                }
                .map_err(|e| format!("codec {codec} order {order}: {e}"))?;
                r.finish().map_err(|e| format!("codec {codec}: {e}"))?;
                if back != values {
                    return Err(format!("codec {codec} order {order} differs"));
                }
            }
        }
        Ok(())
    });
}

#[test]
fn edge_values_round_trip() {
    for values in [
        vec![i64::MIN, i64::MAX],
        vec![i64::MAX, i64::MIN, i64::MAX, i64::MIN],
        vec![0, i64::MIN, 0, i64::MAX, -1],
        vec![u64::MAX as i64; 3],
        (0..300)
            .map(|i| if i % 50 == 0 { i64::MIN } else { 0 })
            .collect(),
        (0..300)
            .map(|i| if i % 7 == 0 { 1 << 62 } else { i % 3 })
            .collect(),
        vec![7],
        vec![],
    ] {
        round_trip(&values).expect("round trip");
    }
}

/// The columns PROC-CODEC targets: a few spikes no longer widen a frame, mostly zero values cost little more
/// than their positions (PFOR or SPARSE), and the choice is never larger than the FOR64 codecs.
#[test]
fn spikes_and_zeros_cost_less_than_with_for64() {
    let mut rng = Rng::new(0x5046_4f52);
    let small_with_spikes: Vec<i64> = (0..1024)
        .map(|i| {
            if i % 100 == 0 {
                1 << 30
            } else {
                rng.range_i64(1, 8)
            }
        })
        .collect();
    let mostly_zero: Vec<i64> = (0..1024)
        .map(|i| {
            if i % 37 == 0 {
                rng.range_i64(1, 256)
            } else {
                0
            }
        })
        .collect();
    for (values, at_most) in [(&small_with_spikes, 0.6), (&mostly_zero, 0.8)] {
        let (chosen, bytes) = encode(values, true);
        let (_, old) = for64::encode(values);
        assert!(chosen == PFOR || chosen == SPARSE, "codec {chosen}");
        assert!(
            (bytes.len() as f64) < at_most * old.len() as f64,
            "{} bytes against {} with FOR64",
            bytes.len(),
            old.len()
        );
    }
    check("pcol-never-larger", 2_000, |rng, _| {
        let n = rng.below(500) as usize;
        let values = if rng.chance(0.5) {
            shaped(rng, n)
        } else {
            spiky(rng, n)
        };
        if encode(&values, true).1.len() > for64::encode(&values).1.len() {
            return Err("larger than the FOR64 codecs".into());
        }
        Ok(())
    });
}

#[test]
fn hostile_forms_are_refused() {
    let bad = |n: usize, bytes: &[u8]| get(&mut Reader::new(bytes), n).is_err();
    assert!(bad(0, &[PFOR, 0]), "PFOR without values");
    assert!(bad(1, &[PFOR, 2, 0, 0, 0]), "order 2");
    assert!(bad(1, &[PFOR, 0, 0, 64, 0]), "width 64");
    assert!(bad(2, &[PFOR, 0, 0, 0, 3]), "more exceptions than values");
    assert!(
        bad(2, &[PFOR, 0, 0, 0, 1, 2, 1]),
        "exception position outside the frame"
    );
    assert!(
        bad(2, &[PFOR, 0, 0, 0, 1, 0, 0]),
        "exception without a high part"
    );
    assert!(
        bad(
            1,
            &[
                PFOR, 0, 0, 1, 1, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01
            ]
        ),
        "high part above 64 bits"
    );
    assert!(
        bad(2, &[SPARSE, 0, 0, 1, 0]),
        "a zero among the sparse values"
    );
    assert!(
        bad(2, &[SPARSE, 0, 0, SPARSE, 0, 0, 1, 2]),
        "SPARSE inside SPARSE"
    );
    assert!(bad(1, &[9]), "unknown codec");
}

/// Short arbitrary inputs behind a valid codec byte and order: no panic, whatever `n` is asked for.
fn arbitrary_bytes_campaign(name: &str, cases: u64) {
    check(name, cases, |rng, _| {
        let n = rng.below(300) as usize;
        let len = rng.below(48) as usize;
        let mut bytes = rng.bytes(len);
        if let Some(b) = bytes.first_mut() {
            *b %= 6;
        }
        if let Some(b) = bytes.get_mut(1)
            && rng.chance(0.7)
        {
            *b %= 2;
        }
        let r = std::panic::catch_unwind(|| {
            let _ = get(&mut Reader::new(&bytes), n);
        });
        r.map_err(|_| "the decoder panicked".to_owned())
    });
}

#[test]
fn arbitrary_bytes_never_panic() {
    arbitrary_bytes_campaign("pcol-arbitrary-bytes", 100_000);
}

/// T4-F03, TM-15: the slow tier's 10^6 cases for the pcol parser.
#[test]
fn slow_pcol_arbitrary_bytes_never_panic_in_a_million_cases() {
    arbitrary_bytes_campaign("pcol-arbitrary-bytes-slow", 1_000_000);
}

/// Valid encoded columns of 129 to 2 000 values (several 128-value frames, so PFOR exceptions fall in later
/// frames), each with its value count, in every codec the encoder picks.
fn long_column_pool() -> Vec<(usize, Vec<u8>)> {
    let mut rng = Rng::new(0x7063_6f6c);
    let mut used = [0u32; 6];
    let pool: Vec<(usize, Vec<u8>)> = (0..256)
        .map(|_| {
            let n = 129 + rng.below(1_872) as usize;
            let values = if rng.chance(0.5) {
                shaped(&mut rng, n)
            } else {
                spiky(&mut rng, n)
            };
            let mut w = Writer::new();
            put(&mut w, &values);
            let bytes = w.into_vec();
            used[usize::from(bytes[0] % 6)] += 1;
            (n, bytes)
        })
        .collect();
    assert!(
        used[usize::from(PFOR)] > 0 && used[usize::from(SPARSE)] > 0,
        "the pool holds PFOR and SPARSE columns: {used:?}"
    );
    pool
}

/// Mutates long valid columns `cases` times (bit flips, set bytes, extreme varints, truncation, and a wrong
/// value count); returns the decoded and refused counts. A panic fails the case with its replay seed.
fn long_column_campaign(name: &str, cases: u64) -> (u64, u64) {
    let pool = long_column_pool();
    let (mut decoded, mut refused) = (0u64, 0u64);
    check(name, cases, |rng, _| {
        let (n, bytes) = &pool[rng.below(pool.len() as u64) as usize];
        let mutated = crate::procs::tests::mutate(rng, bytes);
        let n = match rng.below(8) {
            0 => rng.below(4_000) as usize,
            1 => n.saturating_sub(1 + rng.below(128) as usize),
            2 => n + 1 + rng.below(128) as usize,
            _ => *n,
        };
        let out = std::panic::catch_unwind(|| {
            let mut r = Reader::new(&mutated);
            get(&mut r, n).and_then(|v| r.finish().map(|()| v))
        });
        match out {
            Ok(Ok(_)) => decoded += 1,
            Ok(Err(_)) => refused += 1,
            Err(_) => return Err("the decoder panicked".to_owned()),
        }
        Ok(())
    });
    (decoded, refused)
}

#[test]
fn mutated_long_columns_never_panic() {
    let (decoded, refused) = long_column_campaign("pcol-long-mutation", 50_000);
    // BC-3412: one replayed case is decoded or refused once.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(decoded > 1_000 && refused > 10_000, "{decoded} {refused}");
    }
}

/// T4-F03: the slow tier's 10^6 mutations of long columns.
#[test]
fn slow_mutated_long_columns_never_panic_in_a_million_cases() {
    let (decoded, refused) = long_column_campaign("pcol-long-mutation-slow", 1_000_000);
    if perfy_testkit::prop::whole_campaigns() {
        assert!(decoded > 20_000 && refused > 200_000, "{decoded} {refused}");
    }
}
