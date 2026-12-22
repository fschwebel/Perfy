//! Codec primitives and framing: canonical varints, markers, floats, caps and frame boundaries.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_testkit::check;
use perfy_wire::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    from_bytes, to_bytes, unzigzag, varint_len, zigzag,
};
use perfy_wire::frame::{
    MAX_REQUEST_PAYLOAD, PREFIX_LEN, frame, payload_len, read_frame, unframe, write_frame,
};

fn varint_bytes(v: u64) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(v);
    w.into_vec()
}

#[test]
fn varints_have_the_documented_encodings() {
    assert_eq!(varint_bytes(0), [0x00]);
    assert_eq!(varint_bytes(127), [0x7f]);
    assert_eq!(varint_bytes(128), [0x80, 0x01]);
    assert_eq!(varint_bytes(300), [0xac, 0x02]);
    assert_eq!(
        varint_bytes(u64::MAX),
        [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]
    );
}

/// Item 539: `varint_len` is the length `Writer::varint` writes, at every boundary of 7 bits and for random values.
#[test]
fn varint_len_is_the_written_length() {
    let boundaries = (0..64).flat_map(|b| {
        let p = 1u64 << b;
        [p - 1, p, p + 1]
    });
    let wrong: Vec<u64> = boundaries
        .chain([u64::MAX])
        .filter(|&v| varint_len(v) != varint_bytes(v).len())
        .collect();
    assert_eq!(wrong, Vec::<u64>::new());
    check("wire-varint-len", 10_000, |rng, _| {
        let v = rng.edgy_i64() as u64;
        (varint_len(v) == varint_bytes(v).len())
            .then_some(())
            .ok_or_else(|| format!("{v}: {} bytes counted", varint_len(v)))
    });
}

#[test]
fn malformed_varints_are_refused() {
    let read = |b: &[u8]| Reader::new(b).varint();
    assert_eq!(read(&[]), Err(DecodeError::Truncated));
    assert_eq!(read(&[0x80]), Err(DecodeError::Truncated));
    assert_eq!(read(&[0x80, 0x00]), Err(DecodeError::OverlongVarint));
    assert_eq!(read(&[0xff, 0x80, 0x00]), Err(DecodeError::OverlongVarint));
    let mut too_big = vec![0xff; 9];
    too_big.push(0x02);
    assert_eq!(read(&too_big), Err(DecodeError::VarintOverflow));
    let mut eleven = vec![0xff; 9];
    eleven.extend([0x81, 0x00]);
    assert_eq!(read(&eleven), Err(DecodeError::VarintOverflow));
}

#[test]
fn varints_round_trip() {
    check("wire-varint-round-trip", 50_000, |rng, _| {
        let v = rng.edgy_i64();
        let mut w = Writer::new();
        w.varint(v as u64);
        w.varint(zigzag(v));
        let bytes = w.into_vec();
        let mut r = Reader::new(&bytes);
        let a = r.varint().map_err(|e| e.to_string())?;
        let b = r.varint().map_err(|e| e.to_string())?;
        r.finish().map_err(|e| e.to_string())?;
        if a == v as u64 && unzigzag(b) == v {
            Ok(())
        } else {
            Err(format!("{v}: got {a} and {b}"))
        }
    });
}

#[test]
fn accepted_varints_are_in_shortest_form() {
    check("wire-varint-canonical", 50_000, |rng, _| {
        let len = 1 + rng.below(11) as usize;
        let bytes = rng.bytes(len);
        let mut r = Reader::new(&bytes);
        if let Ok(v) = r.varint() {
            let consumed = bytes.len() - r.remaining();
            if varint_bytes(v) != bytes[..consumed] {
                return Err(format!("non-canonical varint accepted: {bytes:02x?}"));
            }
        }
        Ok(())
    });
}

#[test]
fn zigzag_maps_small_magnitudes_to_small_codes() {
    assert_eq!([0, -1, 1, -2, 2].map(zigzag), [0, 1, 2, 3, 4]);
    assert_eq!(zigzag(i64::MIN), u64::MAX);
    assert_eq!(unzigzag(u64::MAX), i64::MIN);
}

#[test]
fn integers_above_their_type_are_refused() {
    let bytes = varint_bytes(u64::from(u16::MAX) + 1);
    assert!(matches!(
        from_bytes::<u16>(&bytes),
        Err(DecodeError::TooLarge { .. })
    ));
    assert_eq!(from_bytes::<u16>(&varint_bytes(65_535)), Ok(u16::MAX));
}

#[test]
fn booleans_and_option_markers_other_than_0_or_1_are_refused() {
    assert_eq!(from_bytes::<bool>(&[1]), Ok(true));
    assert!(matches!(
        from_bytes::<bool>(&[2]),
        Err(DecodeError::UnknownTag { .. })
    ));
    assert!(matches!(
        from_bytes::<Option<u8>>(&[2, 0]),
        Err(DecodeError::UnknownTag { .. })
    ));
}

#[test]
fn non_finite_floats_are_refused_both_ways() {
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(to_bytes(&v), Err(EncodeError::Invalid("non-finite float")));
        assert_eq!(
            from_bytes::<f64>(&v.to_le_bytes()),
            Err(DecodeError::Invalid("non-finite float"))
        );
    }
    assert_eq!(
        from_bytes::<f32>(&f32::NAN.to_le_bytes()),
        Err(DecodeError::Invalid("non-finite float"))
    );
    let negative_zero = to_bytes(&-0.0f64).expect("finite");
    assert_eq!(negative_zero, (-0.0f64).to_le_bytes());
}

#[test]
fn list_counts_are_capped_before_reading_elements() {
    // A huge count with no elements behind it: refused on the count alone.
    let bytes = varint_bytes(u64::MAX);
    assert!(matches!(
        decode_list::<u8>(&mut Reader::new(&bytes), "items", 10),
        Err(DecodeError::TooLarge { max: 10, .. })
    ));
    // Within the cap but larger than the remaining input: refused before allocation.
    let bytes = varint_bytes(5);
    assert_eq!(
        decode_list::<u8>(&mut Reader::new(&bytes), "items", 10),
        Err(DecodeError::Truncated)
    );
}

#[test]
fn lists_above_their_cap_are_refused_by_the_encoder() {
    let mut w = Writer::new();
    assert!(matches!(
        encode_list(&mut w, &[1u8, 2, 3], "items", 2),
        Err(EncodeError::TooLarge { max: 2, .. })
    ));
}

#[test]
fn text_must_be_utf8() {
    let mut bytes = varint_bytes(2);
    bytes.extend([0xc3, 0x28]);
    assert_eq!(
        decode_text(&mut Reader::new(&bytes), "text", 10),
        Err(DecodeError::Invalid("text is not UTF-8"))
    );
}

#[test]
fn trailing_bytes_are_refused() {
    assert_eq!(from_bytes::<u8>(&[1, 2]), Err(DecodeError::TrailingBytes));
}

#[test]
fn frame_lengths_outside_one_to_the_cap_are_refused() {
    assert_eq!(
        payload_len(0u32.to_le_bytes(), 16),
        Err(DecodeError::Invalid("empty frame"))
    );
    assert!(matches!(
        payload_len(17u32.to_le_bytes(), 16),
        Err(DecodeError::TooLarge { max: 16, .. })
    ));
    assert_eq!(payload_len(16u32.to_le_bytes(), 16), Ok(16));
    assert_eq!(payload_len([0x01, 0x02, 0x00, 0x00], 1 << 20), Ok(0x0201));
}

#[test]
fn frames_hold_exactly_their_payload() {
    let framed = frame(b"abc", 16).expect("fits");
    assert_eq!(framed, [3, 0, 0, 0, b'a', b'b', b'c']);
    assert_eq!(unframe(&framed, 16), Ok(&b"abc"[..]));
    assert_eq!(
        unframe(&framed[..framed.len() - 1], 16),
        Err(DecodeError::Truncated)
    );
    let mut longer = framed.clone();
    longer.push(0);
    assert_eq!(unframe(&longer, 16), Err(DecodeError::TrailingBytes));
    assert_eq!(
        unframe(&framed[..PREFIX_LEN - 1], 16),
        Err(DecodeError::Truncated)
    );
    assert!(matches!(
        frame(&[0; 17], 16),
        Err(EncodeError::TooLarge { .. })
    ));
    assert_eq!(frame(&[], 16), Err(EncodeError::Invalid("empty frame")));
}

#[test]
fn stream_frames_round_trip() {
    let mut stream = Vec::new();
    write_frame(&mut stream, b"first", MAX_REQUEST_PAYLOAD).expect("write");
    write_frame(&mut stream, b"second", MAX_REQUEST_PAYLOAD).expect("write");
    let mut input = &stream[..];
    assert_eq!(
        read_frame(&mut input, MAX_REQUEST_PAYLOAD).expect("read"),
        b"first"
    );
    assert_eq!(
        read_frame(&mut input, MAX_REQUEST_PAYLOAD).expect("read"),
        b"second"
    );
    assert!(input.is_empty());
}

#[test]
fn an_oversized_stream_frame_is_refused_from_its_prefix() {
    // Only the prefix is present: the error must come from the length check, not from reading.
    let prefix = (MAX_REQUEST_PAYLOAD as u32 + 1).to_le_bytes();
    let mut input = &prefix[..];
    let err = read_frame(&mut input, MAX_REQUEST_PAYLOAD).expect_err("too large");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

fn frame_property(rng: &mut perfy_testkit::rng::Rng) -> Result<(), String> {
    let len = rng.below(24) as usize;
    let mut bytes = rng.bytes(len);
    if rng.chance(0.5) && bytes.len() >= PREFIX_LEN {
        let body = (bytes.len() - PREFIX_LEN) as u32;
        let claimed = body.wrapping_add(rng.range_i64(-1, 1) as u32);
        bytes[..PREFIX_LEN].copy_from_slice(&claimed.to_le_bytes());
    }
    let decoded = std::panic::catch_unwind(|| unframe(&bytes, 16).map(<[u8]>::to_vec))
        .map_err(|_| format!("frame reader panicked on {bytes:02x?}"))?;
    if let Ok(payload) = decoded {
        let rebuilt = frame(&payload, 16).map_err(|e| e.to_string())?;
        if rebuilt != bytes {
            return Err(format!("accepted a non-canonical frame {bytes:02x?}"));
        }
    }
    Ok(())
}

#[test]
fn the_frame_reader_never_panics_and_accepts_only_exact_frames() {
    check("wire-unframe-arbitrary", 100_000, |rng, _| {
        frame_property(rng)
    });
}

#[test]
fn slow_the_frame_reader_survives_a_million_arbitrary_inputs() {
    check("wire-unframe-arbitrary-slow", 1_000_000, |rng, _| {
        frame_property(rng)
    });
}

#[test]
fn wire_values_round_trip() {
    check("wire-scalars-round-trip", 20_000, |rng, _| {
        let v = rng.edgy_i64();
        let o = rng.chance(0.5).then_some(v as u32);
        let bytes = to_bytes(&Pair(v, o)).map_err(|e| e.to_string())?;
        let back: Pair<i64, Option<u32>> = from_bytes(&bytes).map_err(|e| e.to_string())?;
        if back == Pair(v, o) {
            Ok(())
        } else {
            Err(format!("{v} {o:?} came back as {back:?}"))
        }
    });
}

/// A test-only pair, to exercise `Wire` composition.
#[derive(Debug, PartialEq)]
struct Pair<A, B>(A, B);

impl<A: Wire, B: Wire> Wire for Pair<A, B> {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.0.encode(w)?;
        self.1.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Pair(A::decode(r)?, B::decode(r)?))
    }
}
