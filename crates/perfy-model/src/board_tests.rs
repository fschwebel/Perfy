#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::float_cmp)]

use super::*;
use perfy_testkit::check;

fn finite(v: Option<f32>) -> bool {
    v.is_none_or(f32::is_finite)
}

mod nct {
    use super::*;
    use crate::board::nct6687::*;

    #[test]
    fn temperatures_are_whole_degrees_plus_the_half_bit() {
        assert_eq!(temperature(0x2D, 0x80), Some(45.5));
        assert_eq!(temperature(0x2D, 0x7F), Some(45.0));
        assert_eq!(temperature(0xF6, 0x00), Some(-10.0));
        assert_eq!(temperature(0x7F, 0x80), Some(127.5));
        assert_eq!(temperature(0x80, 0x00), None, "-128: an open input");
        assert_eq!(
            temperature(0x80, 0x80),
            None,
            "-127.5: still the open input"
        );
        assert_eq!(
            temperature(0xC8, 0x00),
            Some(-56.0),
            "below the range: kept for the plausibility check (DEC-125)"
        );
    }

    #[test]
    fn voltages_are_sixteen_millivolt_steps_plus_the_low_nibble_times_the_divider() {
        assert_eq!(voltage(0x4B, 0x00, 1.0), 1.2);
        assert_eq!(voltage(0x4B, 0xF0, 1.0), 1.215);
        let v12 = voltage(0x3F, 0xA0, 12.0);
        assert!((v12 - 12.216).abs() < 1e-4, "{v12}");
        assert_eq!(
            voltage(0x4B, 0x0F, 1.0),
            1.2,
            "the low nibble of lo is not data"
        );
        let over = voltage(0xFF, 0xF0, 12.0);
        assert!(
            (over - 49.14).abs() < 1e-3,
            "49.1 V is outside the range, kept for the plausibility check (DEC-125): {over}"
        );
    }

    #[test]
    fn fan_speeds_are_big_endian_rpm_and_duties_a_ratio() {
        assert_eq!(fan_speed(0x04, 0xB0), 1200.0);
        assert_eq!(fan_speed(0, 0), 0.0, "a stopped or absent fan");
        assert_eq!(
            fan_speed(0xFF, 0xF0),
            65_520.0,
            "outside the range, kept (DEC-125); a 0xFF 0xFF pair is absent in `decode`"
        );
        assert_eq!(duty(255), 1.0);
        assert_eq!(duty(0), 0.0);
    }

    #[test]
    fn the_chip_id_and_the_base_address_are_checked() {
        assert!(is_nct6687(0xD592));
        assert!(!is_nct6687(0xD428));
        assert!(valid_base(0x0A20));
        for bad in [0, 0x2E, 0x0A21, 0x0CF8, 0xFFF8, 0x00F8] {
            assert!(!valid_base(bad), "{bad:#x}");
        }
    }

    #[test]
    fn the_msi_profile_is_well_formed_and_its_read_list_is_sorted_and_unique() {
        assert!(MSI.is_valid());
        let regs = MSI.registers();
        assert!(regs.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(regs.first(), Some(&0x100));
        assert_eq!(regs.last(), Some(&0x161));
        let duties = MSI
            .fans
            .iter()
            .flatten()
            .filter(|f| f.duty.is_some())
            .count();
        assert_eq!(regs.len(), 2 * MSI.pairs().count() + duties);
        assert_eq!(
            regs.len(),
            70,
            "11 temperatures, 15 voltages, 8 fans, 2 duties"
        );
    }

    /// Item 309, ING-01: the inputs that read 0 in the batch of 2026-10-06 and in nine days of stored data are not
    /// read: temperatures 11-15 (0x116-0x11E) and voltage 13 (0x13C), which stays a gap so that voltages 14 and 15
    /// keep their numbers (`chip/nct6687d-r.vin14` is still 0x132). Failed before: 82 registers, 0x13C read.
    #[test]
    fn the_inputs_that_read_0_are_not_read_and_the_others_keep_their_numbers() {
        let regs = MSI.registers();
        for gone in [0x116u16, 0x118, 0x11A, 0x11C, 0x11E, 0x13C] {
            assert!(!regs.contains(&gone), "{gone:#x} is read");
        }
        assert_eq!(MSI.temperatures.len(), 11);
        assert_eq!(MSI.voltages.len(), 16);
        assert_eq!(MSI.voltages[13], None, "vin13 is a gap");
        assert_eq!(MSI.voltages[14].map(|v| v.register), Some(0x132));
        assert_eq!(MSI.voltages[15].map(|v| v.register), Some(0x134));
        assert_eq!(MSI.voltages[12].and_then(|v| v.label), Some("VBAT"));
    }

    /// Item 309, ING-01: an input without a name whose bytes read 0x00 0x00 (nothing connected) is absent, not
    /// 0 °C or 0 V; a named input and a fan header keep their 0, and an unnamed input that reads keeps its value.
    /// Failed before: temp4 decoded to 0 °C and vin5 to 0 V.
    #[test]
    fn an_unnamed_input_that_reads_0x00_0x00_is_absent() {
        let mut image = std::collections::BTreeMap::new();
        for r in MSI.registers() {
            image.insert(r, 0u8);
        }
        // vin0 (+12 V) reads, so that the rails are not all at 0 V; temp5 (unnamed) reads 30 °C.
        image.extend([(0x120, 0x3F), (0x121, 0x00), (0x10A, 30), (0x10B, 0)]);
        let r = decode(&MSI, |a| image.get(&a).copied());
        assert_eq!(r.temperatures[4], None, "temp4: unnamed, 0x00 0x00");
        assert_eq!(r.temperatures[5], Some(30.0), "temp5: unnamed, reads");
        assert_eq!(r.temperatures[0], Some(0.0), "temp0 (CPU): named, kept");
        assert_eq!(r.voltages[5], None, "vin5: unnamed, 0x00 0x00");
        assert_eq!(r.voltages[1], Some(0.0), "vin1 (+5 V): named, kept");
        assert_eq!(r.voltages[13], None, "vin13: a gap");
        assert_eq!(r.fan_speeds[0], Some(0.0), "a stopped fan is a reading");
        assert_eq!(r.fan_duties[0], Some(0.0));
        // An unnamed voltage of 0 mV with data in the low nibble of its second byte is not 0x00 0x00: kept.
        image.extend([(0x12A, 0x00), (0x12B, 0x05)]);
        assert_eq!(
            decode(&MSI, |a| image.get(&a).copied()).voltages[5],
            Some(0.0)
        );
    }

    /// Item 309, ING-05: an image whose ATX rails (+12 V, +5 V, +3.3 V: vin0, vin1, vin8) all read 0 V is not a
    /// reading, whether every byte is 0 or the rails alone are; one rail at 0 V among rails that read, an image
    /// without one of the rails read, and a profile without rails are not judged. Failed before: no such rule.
    #[test]
    fn an_image_whose_atx_rails_all_read_0_v_is_refused() {
        let rails: Vec<usize> = MSI
            .voltages
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                v.and_then(|v| v.label)
                    .is_some_and(|l| ATX_RAILS.contains(&l))
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(rails, [0, 1, 8], "+12 V, +5 V, +3.3 V");
        let zeros = |_: u16| Some(0u8);
        assert!(rails_at_zero(&MSI, zeros), "every byte 0");
        let image = msi800_batch_image();
        let rails_only = |a: u16| {
            if matches!(a, 0x120 | 0x121 | 0x122 | 0x123 | 0x130 | 0x131) {
                Some(0)
            } else {
                image.get(&a).copied()
            }
        };
        assert!(rails_at_zero(&MSI, rails_only), "the rails alone at 0 V");
        assert!(
            !rails_at_zero(&MSI, |a| image.get(&a).copied()),
            "the batch image"
        );
        let one_rail = |a: u16| {
            if matches!(a, 0x122 | 0x123) {
                Some(0)
            } else {
                image.get(&a).copied()
            }
        };
        assert!(!rails_at_zero(&MSI, one_rail), "+5 V alone at 0 V: kept");
        assert_eq!(decode(&MSI, one_rail).voltages[1], Some(0.0));
        let cut_short = |a: u16| (a < 0x130).then_some(0u8);
        assert!(
            !rails_at_zero(&MSI, cut_short),
            "+3.3 V not read: not judged"
        );
        assert!(!rails_at_zero(&MSI, |_| None), "nothing read");
        let low_nibble = |a: u16| Some(if a == 0x121 { 0x10 } else { 0 });
        assert!(
            !rails_at_zero(&MSI, low_nibble),
            "+12 V reads 12 mV: not 0 V"
        );
        let no_rails = Profile {
            name: "test",
            layout: "test",
            temperatures: &[],
            voltages: &[],
            fans: &[],
        };
        assert!(!rails_at_zero(&no_rails, zeros), "a profile without rails");
    }

    /// A synthesised register image of the MSI profile decodes input by input; a byte that was not read leaves
    /// only its own input absent.
    #[test]
    fn a_register_image_decodes_in_profile_order() {
        let mut image = std::collections::BTreeMap::new();
        image.insert(0x100u16, 0x2Du8);
        image.insert(0x101, 0x80);
        image.insert(0x120, 0x3F);
        image.insert(0x121, 0xA0);
        image.insert(0x140, 0x04);
        image.insert(0x141, 0xB0);
        image.insert(0x160, 255);
        let r = decode(&MSI, |a| image.get(&a).copied());
        assert_eq!(r.temperatures[0], Some(45.5));
        assert!(r.temperatures[1..].iter().all(Option::is_none));
        assert!((r.voltages[0].unwrap() - 12.216).abs() < 1e-4);
        assert_eq!(r.fan_speeds[0], Some(1200.0));
        assert_eq!(r.fan_duties[0], Some(1.0));
        assert_eq!(r.temperatures.len(), MSI.temperatures.len());
        assert_eq!(r.fan_duties.len(), MSI.fans.len());
    }

    /// SG5-F05: an image whose bytes all read 0xFF (a monitor that stopped answering) is not a reading: nothing
    /// decodes, although each 0xFF pair alone would give plausible values; one byte that is not 0xFF, or no byte
    /// at all, is not floating.
    #[test]
    fn an_all_ones_image_is_refused_not_decoded() {
        let ones = |_: u16| Some(0xFFu8);
        assert_eq!(temperature(0xFF, 0xFF), Some(-0.5), "plausible alone");
        assert_eq!(duty(0xFF), 1.0, "plausible alone");
        assert!(is_floating(&MSI, ones));
        let r = decode(&MSI, ones);
        for values in [&r.temperatures, &r.voltages, &r.fan_speeds, &r.fan_duties] {
            assert!(values.iter().all(Option::is_none), "{r:?}");
        }
        assert_eq!(r.voltages.len(), MSI.voltages.len());
        let partial = |a: u16| (a < 0x104).then_some(0xFFu8);
        assert!(is_floating(&MSI, partial), "the bytes read are all 0xFF");
        let one_real = |a: u16| Some(if a == 0x100 { 0x2D } else { 0xFF });
        assert!(!is_floating(&MSI, one_real));
        assert_eq!(decode(&MSI, one_real).temperatures[0], Some(45.5));
        assert!(!is_floating(&MSI, |_| None), "nothing read");
    }

    /// R3-F01: a monitor that stops answering part-way through a cycle (0xFF from register 0x120 on). The inputs
    /// read before keep their values; the inputs whose bytes read all ones and the duties of 0xFF are absent,
    /// although each would decode to a value within its range (-0.5 °C, 4.095 V or 8.19 V, 100 %).
    #[test]
    fn inputs_that_turn_to_all_ones_mid_cycle_are_absent() {
        let image = |a: u16| {
            Some(if a >= 0x120 {
                0xFF
            } else if a.is_multiple_of(2) {
                0x2D
            } else {
                0x80
            })
        };
        assert!(!is_floating(&MSI, image), "the lower registers answered");
        let r = decode(&MSI, image);
        assert!(r.temperatures.iter().all(|t| *t == Some(45.5)), "{r:?}");
        for values in [&r.voltages, &r.fan_speeds, &r.fan_duties] {
            assert!(values.iter().all(Option::is_none), "{r:?}");
        }
    }

    /// One input that reads all ones in a cycle that otherwise answered (an unused header, for example) is absent;
    /// with it only the duties of exactly 0xFF are dropped (they cannot be told from a floating byte), the other
    /// duties are readings.
    #[test]
    fn one_all_ones_input_leaves_only_itself_and_the_full_duties_out() {
        let image = |a: u16| {
            Some(match a {
                0x154 | 0x155 | 0x160 => 0xFF,
                0x161 => 0x80,
                _ => 0x10,
            })
        };
        let r = decode(&MSI, image);
        assert_eq!(
            (
                r.fan_speeds[7],
                r.fan_speeds[0],
                r.fan_duties[0],
                r.fan_duties[1]
            ),
            (None, Some(4112.0), None, Some(128.0 / 255.0))
        );
    }

    /// The register image of the staged PawnIO batch of 2026-10-06 19:48Z on the MPG X870E CARBON WIFI (MS-7E49),
    /// reconstructed from the batch's last values and the factors that run applied (raw millivolts = value /
    /// factor; temperatures and fan speeds as read). The registers that run did not read are absent.
    fn msi800_batch_image() -> std::collections::BTreeMap<u16, u8> {
        [
            // Temperatures: 95, 38.5, 46.5, 39 °C; channels 4 to 10 read 0.
            (0x100, 0x5F),
            (0x101, 0x00),
            (0x102, 0x26),
            (0x103, 0x80),
            (0x104, 0x2E),
            (0x105, 0x80),
            (0x106, 0x27),
            (0x107, 0x00),
            // Voltages (mV): 1008, 1014, 1026, 560, 1298, 354, 764, 1542, 3332, 0x13A 1828, 0x13E 744,
            // 0x136 2044, 0x138 3132, 0x13C 0.
            (0x120, 0x3F),
            (0x121, 0x00),
            (0x122, 0x3F),
            (0x123, 0x60),
            (0x124, 0x40),
            (0x125, 0x20),
            (0x126, 0x23),
            (0x127, 0x00),
            (0x128, 0x51),
            (0x129, 0x20),
            (0x12A, 0x16),
            (0x12B, 0x20),
            (0x12C, 0x2F),
            (0x12D, 0xC0),
            (0x12E, 0x60),
            (0x12F, 0x60),
            (0x130, 0xD0),
            (0x131, 0x40),
            (0x136, 0x7F),
            (0x137, 0xC0),
            (0x138, 0xC3),
            (0x139, 0xC0),
            (0x13A, 0x72),
            (0x13B, 0x40),
            (0x13C, 0x00),
            (0x13D, 0x00),
            (0x13E, 0x2E),
            (0x13F, 0x80),
            // Fan speeds 0x140-0x14E: only 0x142 turns (1558 rpm); duties 0x160, 0x161, 0x163 at 100 %.
            (0x142, 0x06),
            (0x143, 0x16),
            (0x160, 0xFF),
            (0x161, 0xFF),
            (0x163, 0xFF),
        ]
        .into_iter()
        .chain((0x108u16..=0x115).map(|r| (r, 0)))
        .chain(
            [0x140u16, 0x144, 0x146, 0x148, 0x14A, 0x14C, 0x14E]
                .into_iter()
                .flat_map(|r| [(r, 0), (r + 1, 0)]),
        )
        .chain([0x162u16, 0x164, 0x165, 0x166, 0x167].map(|r| (r, 0)))
        .collect()
    }

    /// The batch image decodes to what HWiNFO's "MSI MPG X870E CARBON WIFI (MS-7E49) (Nuvoton NCT6687D)"
    /// section showed at the same time, under the profile's names: stable rails within 2 %, temperatures within
    /// 2 °C; the CPU temperature, Vcore and the pump, which follow the load and were read minutes apart, only
    /// roughly (8 °C, 5 %, 10 %). Failed before BC-276 on CPU VDDIO, Vcore, +3.3 V, VTT and VBAT.
    #[test]
    fn the_msi800_batch_image_decodes_to_the_hwinfo_values() {
        let image = msi800_batch_image();
        let r = decode(&MSI, |a| image.get(&a).copied());
        let close = |got: Option<f32>, want: f32, tolerance: f32| {
            got.is_some_and(|g| (g - want).abs() <= tolerance)
        };
        let mut wrong = Vec::new();
        for (i, label, want, tolerance) in [
            (0, "CPU", 89.0, 8.0),
            (1, "System", 38.5, 2.0),
            (2, "VRM MOS", 48.0, 2.0),
            (3, "Chipset", 39.0, 2.0),
        ] {
            let name = MSI.temperatures[i].and_then(|t| t.label);
            if name != Some(label) || !close(r.temperatures[i], want, tolerance) {
                wrong.push(format!(
                    "temp{i} {name:?} {:?}, HWiNFO {label} {want}",
                    r.temperatures[i]
                ));
            }
        }
        for (i, label, want, rough) in [
            (0, "+12 V", 12.096, false),
            (1, "+5 V", 5.070, false),
            (2, "CPU SoC", 1.024, false),
            (3, "CPU VDDIO", 1.120, false),
            (4, "Vcore", 1.318, true),
            (8, "+3.3 V", 3.332, false),
            (9, "VREF", 1.828, false),
            (11, "VTT", 2.044, false),
            (12, "VBAT", 3.128, false),
        ] {
            let tolerance = want * if rough { 0.05 } else { 0.02 };
            let name = MSI.voltages[i].and_then(|v| v.label);
            if name != Some(label) || !close(r.voltages[i], want, tolerance) {
                wrong.push(format!(
                    "vin{i} {name:?} {:?}, HWiNFO {label} {want}",
                    r.voltages[i]
                ));
            }
        }
        if MSI.fans[1].and_then(|f| f.label) != Some("PUMP_SYS1")
            || !close(r.fan_speeds[1], 1678.0, 1678.0 * 0.1)
        {
            wrong.push(format!("fan1 {:?}, HWiNFO PUMP SYS1 1678", r.fan_speeds[1]));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The whole decode of the batch image, input by input with its register, factor and name (golden file
    /// `tests/golden/nct6687-msi800-batch.txt`): a change of the table shows as a reviewed diff.
    #[test]
    fn the_msi800_batch_decode_is_golden() {
        let image = msi800_batch_image();
        let r = decode(&MSI, |a| image.get(&a).copied());
        let show = |v: Option<f32>| v.map_or_else(|| "-".to_owned(), |v| format!("{v:.3}"));
        let name = |l: Option<&str>| l.unwrap_or("-").to_owned();
        let mut out = String::new();
        for (i, (t, v)) in MSI.temperatures.iter().zip(&r.temperatures).enumerate() {
            out += &match t {
                Some(t) => format!(
                    "temp{i} {:#05x} {} = {}\n",
                    t.register,
                    name(t.label),
                    show(*v)
                ),
                None => format!("temp{i} not read\n"),
            };
        }
        for (i, (input, v)) in MSI.voltages.iter().zip(&r.voltages).enumerate() {
            out += &match input {
                Some(input) => format!(
                    "vin{i} {:#05x} x{} {} = {}\n",
                    input.register,
                    input.factor,
                    name(input.label),
                    show(*v)
                ),
                None => format!("vin{i} not read\n"),
            };
        }
        for (i, fan) in MSI.fans.iter().enumerate() {
            out += &match fan {
                Some(fan) => format!(
                    "fan{i} {:#05x} {} = {} rpm, duty {} {}\n",
                    fan.register,
                    name(fan.label),
                    show(r.fan_speeds[i]),
                    fan.duty
                        .map_or_else(|| "-".to_owned(), |d| format!("{d:#05x}")),
                    show(r.fan_duties[i])
                ),
                None => format!("fan{i} not read\n"),
            };
        }
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/nct6687-msi800-batch.txt");
        perfy_testkit::golden::assert_text(&golden, &out);
    }

    /// Every byte pair: the decoders never panic and give finite values (inside the ranges or not, DEC-125).
    #[test]
    fn every_byte_pair_decodes_to_a_finite_value() {
        for hi in 0..=255u8 {
            for lo in 0..=255u8 {
                assert!(finite(temperature(hi, lo)));
                assert!(voltage(hi, lo, 12.0).is_finite());
                assert!(fan_speed(hi, lo).is_finite());
            }
            assert!(plausible(duty(hi), range::DUTY));
        }
    }

    /// BC-287: the MSI 800-series boards, by the chipset in their SMBIOS product, alone or with the form-factor
    /// letter, follow the checked layout.
    #[test]
    fn the_800_series_boards_are_in_the_checked_family() {
        let family = [
            "MPG X870E CARBON WIFI (MS-7E49)",
            "PRO X870-P WIFI (MS-7E47)",
            "PRO B850M-A WIFI (MS-7E70)",
            "MAG B840 GAMING (MS-7E99)",
            "MEG Z890 ACE (MS-7E22)",
            "MPG Z890I EDGE TI WIFI (MS-7E30)",
            "PRO B860M-A WIFI (MS-7E40)",
            "pro h810m-b (ms-7e41)",
        ];
        let outside: Vec<&str> = family.into_iter().filter(|p| !msi_800_series(p)).collect();
        assert_eq!(outside, Vec::<&str>::new());
    }

    /// Item 309, ING-04: the profile follows the SMBIOS board product: MSI 800-series boards (an MS code and an
    /// 800-series chipset) read [`MSI`]; another board reads [`GENERIC`]; a product that names an 800-series chipset
    /// without an MS code (security review of item 309, N2) and an unknown product (L2) read [`COMMON`]. Failed
    /// before: every NCT6687D board was read with the 800-series table; before N2, an 800-series product without an
    /// MS code read [`GENERIC`] (its system fans at 0x144-0x14E, 0 rpm on a DR board).
    #[test]
    fn the_profile_follows_the_board() {
        let msi = |p: Option<&str>| profile_for(p) == &MSI;
        assert!(msi(Some("MPG X870E CARBON WIFI (MS-7E49)")));
        assert!(msi(Some("pro b850m-a wifi ( ms-7e70 )")), "case and spaces");
        for other in [
            Some("MAG B650 TOMAHAWK WIFI (MS-7D75)"),
            Some("PRO Z790-A WIFI (MS-7E07)"),
            Some("B650 AORUS ELITE AX"),
            Some(""),
        ] {
            assert!(profile_for(other) == &GENERIC, "{other:?}");
        }
        for chipset_without_code in [
            Some("X870 AORUS ELITE WIFI7"),
            Some("MPG X870E CARBON WIFI (MS-7E4)"),
            Some("MPG X870E CARBON WIFI MS-7E49"),
            Some("PRO B850M-A WIFI"),
        ] {
            assert!(
                profile_for(chipset_without_code) == &COMMON,
                "{chipset_without_code:?}"
            );
        }
        assert!(
            profile_for(None) == &COMMON,
            "an unknown board: the common inputs (L2)"
        );
        assert!(has_ms_code("MPG X870E CARBON WIFI (MS-7E49)"));
        assert!(!has_ms_code("MPG X870E CARBON WIFI (MS-7E49"));
        assert!(!has_ms_code("(MS-7E4!)"));
    }

    /// Item 309, ING-04: the generic layout reads only what the chip defines, under the numbers and names of
    /// [`MSI`] (so a series keeps its entity whatever the layout): the eleven temperatures, +12 V and +5 V with the
    /// chip's factors, and the fans with SYS_FAN1-6 at 0x144-0x14E; none of the 800-series board registers
    /// (0x124-0x13F, 0x154-0x15F).
    #[test]
    fn the_generic_profile_reads_the_chip_inputs_under_the_msi_numbers() {
        assert!(GENERIC.is_valid());
        let regs = GENERIC.registers();
        assert!(
            regs.iter()
                .all(|r| !(0x124..=0x13F).contains(r) && !(0x150..=0x15F).contains(r))
        );
        assert_eq!(
            regs.len(),
            44,
            "11 temperatures, 2 voltages, 8 fans, 2 duties"
        );
        assert_eq!(GENERIC.temperatures, MSI.temperatures);
        for (i, v) in GENERIC.voltages.iter().enumerate() {
            assert_eq!(*v, MSI.voltages[i], "vin{i}");
        }
        for (i, (g, m)) in GENERIC.fans.iter().zip(MSI.fans).enumerate() {
            let (g, m) = (g.unwrap(), m.unwrap());
            assert_eq!((g.label, g.duty), (m.label, m.duty), "fan{i}");
        }
        let sys: Vec<u16> = GENERIC.fans[2..]
            .iter()
            .map(|f| f.unwrap().register)
            .collect();
        assert_eq!(sys, [0x144, 0x146, 0x148, 0x14A, 0x14C, 0x14E]);
        // An image of the generic layout: SYS_FAN1 at 0x144 turns, +12 V and +5 V read.
        let image = |a: u16| {
            Some(match a {
                0x120 => 0x3F,
                0x122 => 0x3F,
                0x123 => 0x60,
                0x144 => 0x05,
                0x145 => 0xDC,
                _ => 0,
            })
        };
        let r = decode(&GENERIC, image);
        assert_eq!(r.fan_speeds[2], Some(1500.0));
        assert_eq!(r.voltages.len(), 2);
        assert!((r.voltages[1].unwrap() - 5.070).abs() < 1e-3);
        assert!(!rails_at_zero(&GENERIC, image));
        assert!(
            rails_at_zero(&GENERIC, |_| Some(0)),
            "+12 V and +5 V at 0 V"
        );
        assert_eq!(
            decode(&MSI, image).fan_speeds[2],
            Some(0.0),
            "the MSI layout misses it"
        );
    }

    /// Security review of item 309, L2: a board whose product cannot be read is read with the inputs both layouts
    /// read alike: no system fan (0x144-0x14E read 0 on an 800-series board while its fans turn), no board voltage
    /// channel; each input under its number and name in [`MSI`] and [`GENERIC`]. Failed before: an unknown board was
    /// read with [`GENERIC`], system fans included.
    #[test]
    fn an_unknown_board_reads_only_the_inputs_both_layouts_share() {
        assert!(COMMON.is_valid());
        let regs = COMMON.registers();
        assert_eq!(
            regs.len(),
            32,
            "11 temperatures, 2 voltages, 2 fans, 2 duties"
        );
        assert!(
            regs.iter()
                .all(|r| !(0x124..=0x13F).contains(r) && !(0x144..=0x15F).contains(r))
        );
        for other in [&MSI, &GENERIC] {
            assert_eq!(COMMON.temperatures, other.temperatures);
            for (i, v) in COMMON.voltages.iter().enumerate() {
                assert_eq!(*v, other.voltages[i], "vin{i}");
            }
            for (i, f) in COMMON.fans.iter().enumerate() {
                assert_eq!(*f, other.fans[i], "fan{i}");
            }
        }
        // An 800-series board read without its product: its system fans (0x15E) are not read as 0 rpm at 0x144.
        let dr_board = |a: u16| Some(if a == 0x15E { 0x05 } else { 0x10 });
        let r = decode(&COMMON, dr_board);
        assert_eq!(r.fan_speeds.len(), 2, "no SYS_FAN series");
        assert!(r.fan_speeds.iter().all(Option::is_some));
    }

    /// Item 309, ING-10: a cycle reads each two-byte input's high byte, its low byte and its high byte again, in
    /// ascending register order, then the duties: 104 reads on the MSI profile (70 registers and 34 second reads),
    /// 65 on the generic one.
    #[test]
    fn each_high_byte_is_read_again_after_its_low_byte() {
        let reads = MSI.reads();
        assert_eq!(reads.len(), 104);
        assert_eq!(GENERIC.reads().len(), 65);
        let first: Vec<(u16, bool)> = reads
            .iter()
            .take(4)
            .map(|r| (r.register, r.again))
            .collect();
        assert_eq!(
            first,
            [
                (0x100, false),
                (0x101, false),
                (0x100, true),
                (0x102, false)
            ]
        );
        let once: Vec<u16> = reads
            .iter()
            .filter(|r| !r.again)
            .map(|r| r.register)
            .collect();
        assert_eq!(once, MSI.registers(), "every register once, in order");
        let again: Vec<u16> = reads
            .iter()
            .filter(|r| r.again)
            .map(|r| r.register)
            .collect();
        let mut pairs: Vec<u16> = MSI.pairs().collect();
        pairs.sort_unstable();
        assert_eq!(again, pairs);
    }

    /// Item 309, ING-10: the torn reads of the audit. +12 V (x12) crossing 1 008 mV: the high byte of 1 007 mV
    /// (0x3E) read before the EC updated, the low byte of 1 008 mV (0x00) after, decodes to 11.904 V; the second
    /// read of the high byte (0x3F) leaves the input out. Going down (1 008 to 1 006 mV) the torn value is 12.264 V.
    /// A fan crossing 256 rpm tears the same way. An input whose high byte read the same twice is kept, and so are
    /// the inputs read whole beside a torn one. Failed before: no second read, 11.904 V and 12.264 V decoded.
    #[test]
    fn a_torn_two_byte_read_is_left_out() {
        use std::collections::BTreeMap;
        let base: BTreeMap<u16, u8> =
            [(0x100, 0x2D), (0x101, 0x80), (0x122, 0x3F), (0x123, 0x60)].into();
        for (hi, lo, hi_again, torn) in [(0x3E, 0x00, 0x3F, 11.904), (0x3F, 0xE0, 0x3E, 12.264)] {
            let mut first = base.clone();
            first.extend([(0x120, hi), (0x121, lo)]);
            let again: BTreeMap<u16, u8> = [(0x100, 0x2D), (0x122, 0x3F), (0x120, hi_again)].into();
            let as_read = decode(&MSI, |a| first.get(&a).copied());
            assert!(
                (as_read.voltages[0].unwrap() - torn).abs() < 1e-3,
                "the torn value"
            );
            let kept = untorn(&MSI, &first, &again);
            let r = decode(&MSI, |a| kept.get(&a).copied());
            assert_eq!(r.voltages[0], None, "{torn} V left out");
            assert_eq!(r.temperatures[0], Some(45.5));
            assert!((r.voltages[1].unwrap() - 5.070).abs() < 1e-3);
        }
        // SYS_FAN1 at 0x15E: 255 rpm (0x00 0xFF) to 256 rpm (0x01 0x00) gives 0 rpm torn.
        let first: BTreeMap<u16, u8> = [(0x15E, 0x00), (0x15F, 0x00)].into();
        let torn: BTreeMap<u16, u8> = [(0x15E, 0x01)].into();
        assert_eq!(
            decode(&MSI, |a| untorn(&MSI, &first, &torn).get(&a).copied()).fan_speeds[2],
            None
        );
        let same: BTreeMap<u16, u8> = [(0x15E, 0x00)].into();
        assert_eq!(
            decode(&MSI, |a| untorn(&MSI, &first, &same).get(&a).copied()).fan_speeds[2],
            Some(0.0)
        );
        let not_again = BTreeMap::new();
        assert_eq!(
            decode(&MSI, |a| untorn(&MSI, &first, &not_again).get(&a).copied()).fan_speeds[2],
            None,
            "a high byte not read again is not confirmed"
        );
        let duty: BTreeMap<u16, u8> = [(0x160, 0x80)].into();
        assert_eq!(
            untorn(&MSI, &duty, &BTreeMap::new()).get(&0x160),
            Some(&0x80),
            "duties are one byte"
        );
    }

    /// BC-287: other chipsets, and a chipset token inside a longer word, are not the checked family.
    #[test]
    fn other_boards_are_not_in_the_checked_family() {
        let others = [
            "MAG B650 TOMAHAWK WIFI (MS-7D75)",
            "MPG X670E CARBON WIFI (MS-7D70)",
            "PRO Z790-A WIFI (MS-7E07)",
            "B8500 (MS-7Z99)",
            "XB850 (MS-7Z98)",
            "X870X (MS-7Z97)",
            "B850MX (MS-7Z96)",
            "",
        ];
        let inside: Vec<&str> = others.into_iter().filter(|p| msi_800_series(p)).collect();
        assert_eq!(inside, Vec::<&str>::new());
    }
}

mod zen {
    use crate::board::zen_thermal::*;

    #[test]
    fn tctl_is_eighth_degrees_with_the_range_offset() {
        assert_eq!(tctl(360 << 21), Some(45.0));
        assert_eq!(
            tctl((752 << 21) | (1 << 19)),
            Some(45.0),
            "range select: -49 °C"
        );
        assert_eq!(
            tctl((752 << 21) | (3 << 16)),
            Some(45.0),
            "both select bits: -49 °C"
        );
        assert_eq!(
            tctl((752 << 21) | (1 << 16)),
            Some(94.0),
            "one select bit: no offset"
        );
        assert_eq!(tctl(1 << 21), Some(0.125), "the lowest reading");
        assert_eq!(
            tctl(0xFFE0_0000),
            Some(255.875),
            "outside the range: kept for the plausibility check (DEC-125)"
        );
        assert_eq!(
            tctl(u32::MAX),
            None,
            "all ones: the SMN read did not answer"
        );
    }

    /// Item 309, ING-06: a Tctl register whose bits 31-21 are all 0 is not a reading (0.000 °C, or -49 °C with
    /// the range-select or temperature-select bits), whatever its lower bits. Failed before: `tctl(0)` was 0 °C.
    #[test]
    fn a_tctl_register_of_zeros_is_not_a_reading() {
        for reg in [0, 1 << 19, 3 << 16, (1 << 21) - 1] {
            assert_eq!(tctl(reg), None, "{reg:#x}");
        }
        assert_eq!(
            tctl((393 << 21) | (1 << 19)),
            Some(0.125),
            "-49 °C offset: kept"
        );
    }

    #[test]
    fn ccd_temperatures_need_the_valid_bit() {
        assert_eq!(ccd_temperature(0x800 | 712), Some(40.0));
        assert_eq!(ccd_temperature(712), None);
        assert_eq!(
            ccd_temperature(0x800 | 0x7FF),
            Some(206.875),
            "above the range: kept for the plausibility check (DEC-125)"
        );
        assert_eq!(
            ccd_temperature(u32::MAX),
            None,
            "all ones: the SMN read did not answer"
        );
    }

    #[test]
    fn ccd_registers_are_known_for_zen5_desktop_only() {
        assert_eq!(ccd_offset(0x1A, 0x44), Some(0x308));
        assert_eq!(ccd_offset(0x19, 0x61), None);
        assert_eq!(ccd_offset(0x19, 0x21), None);
        assert_eq!(ccd_offset(0x17, 0x71), None);
        assert_eq!(ccd_register(0x308, 0), Some(0x0005_9B08));
        assert_eq!(ccd_register(0x308, 1), Some(0x0005_9B0C));
        assert_eq!(ccd_register(0x308, MAX_CCDS), None);
    }
}

mod msr {
    use crate::board::intel_msr::*;

    const TJ100: TemperatureTarget = TemperatureTarget {
        tjmax: 100,
        offset: 0,
    };

    /// cpu-support.md §8.2: 0x19C = 0x8834_0000 is valid, readout 0x34 = 52, 48 °C at TjMax 100.
    #[test]
    fn the_therm_status_readout_counts_down_from_tjmax() {
        let s = therm_status(0x8834_0000).unwrap();
        assert!(s.valid);
        assert_eq!(s.readout, 52);
        assert_eq!(core_temperature(s, TJ100), Some(48.0));
        assert!(!s.thermal && !s.prochot && !s.power_limit && !s.current_limit);
        let invalid = therm_status(0x0834_0000).unwrap();
        assert_eq!(core_temperature(invalid, TJ100), None, "bit 31 clear");
    }

    /// Only the live bits are read: 0, 2, 10 and 12; the sticky logs 1, 3, 5, ... set nothing.
    #[test]
    fn only_the_live_status_bits_are_decoded() {
        let live = therm_status((1 << 31) | 1 | (1 << 2) | (1 << 10) | (1 << 12)).unwrap();
        assert!(live.thermal && live.prochot && live.power_limit && live.current_limit);
        let logs: u64 = [1, 3, 5, 7, 9, 11, 13, 15].iter().map(|b| 1u64 << b).sum();
        let s = therm_status(logs).unwrap();
        assert!(!s.thermal && !s.prochot && !s.power_limit && !s.current_limit);
        assert_eq!(
            throttle_mask(None, &[s], None),
            0,
            "logs never set a reason"
        );
    }

    #[test]
    fn the_package_status_carries_its_readout_and_live_bits() {
        let p = package_therm_status((0x2A << 16) | 1 | (1 << 4)).unwrap();
        assert_eq!(p.readout, 42);
        assert!(p.thermal && p.critical && !p.prochot && !p.power_limit);
        assert_eq!(TJ100.below(p.readout), 58.0);
    }

    /// TjMax in bits 23:16 and the offset in 29:24; the limit is their difference; a TjMax of 0 is no target.
    #[test]
    fn the_temperature_target_gives_tjmax_and_the_limit() {
        let t = temperature_target(0x0564_0000).unwrap();
        assert_eq!((t.tjmax, t.offset), (100, 5));
        assert_eq!(t.limit(), 95.0);
        assert_eq!(
            t.below(60),
            40.0,
            "readouts count from TjMax, not the limit"
        );
        assert_eq!(temperature_target(0x0069_0000).unwrap().tjmax, 105);
        assert_eq!(temperature_target(0), None);
        assert_eq!(temperature_target(u64::MAX), None);
    }

    /// cpu-support.md §8.2: 0x610 = 0x00DC_8FA0_00DC_83E8 with a power unit of 1/8 W and a time unit of 1/1024 s:
    /// PL1 125 W enabled, PL2 500 W enabled, Tau = 2^14 × 1.75 / 1024 s = 28 s, not locked.
    #[test]
    fn the_package_power_limit_decodes_the_worked_example() {
        let unit = power_unit(0x000A_0E03).unwrap();
        assert_eq!((unit.watts, unit.seconds), (0.125, 1.0 / 1024.0));
        let l = pkg_power_limit(0x00DC_8FA0_00DC_83E8, unit).unwrap();
        assert_eq!(l.pl1_w, Some(125.0));
        assert_eq!(l.pl2_w, Some(500.0));
        assert_eq!(l.tau_s, 28.0);
        assert!(!l.locked);
    }

    /// The unlimited board of §8.2: PL1 = PL2 = 4095.875 W (all 15 bits), enabled and locked, kept as read.
    #[test]
    fn an_unlimited_board_reads_the_fifteen_bit_maximum() {
        let unit = power_unit(0x000A_0E03).unwrap();
        let v = (1u64 << 63) | (1 << 47) | (0x7FFF << 32) | (1 << 15) | 0x7FFF;
        let l = pkg_power_limit(v, unit).unwrap();
        assert_eq!((l.pl1_w, l.pl2_w), (Some(4095.875), Some(4095.875)));
        assert!(l.locked);
        let disabled = pkg_power_limit(0x7FFF, unit).unwrap();
        assert_eq!(
            (disabled.pl1_w, disabled.pl2_w),
            (None, None),
            "bits 15 and 47 clear"
        );
    }

    #[test]
    fn the_core_voltage_is_bits_47_to_32_in_8192ths_of_a_volt() {
        assert_eq!(core_voltage(0x2400u64 << 32), Some(1.125));
        assert_eq!(
            core_voltage(0x0000_FFFF_0000_0000).map(|v| v > 7.9),
            Some(true),
            "kept as read"
        );
        assert_eq!(core_voltage(u64::MAX), None);
    }

    /// Each limit reason sets its Perfy bit; the turbo ratio limit has its own bit (not throttling).
    #[test]
    fn limit_reasons_map_to_the_throttle_bits() {
        use throttle::*;
        let one = |b: u32| throttle_mask(None, &[], limit_reasons(1 << b));
        assert_eq!(one(0), PROCHOT);
        assert_eq!(one(1), THERMAL);
        assert_eq!(one(6), VR_THERMAL);
        assert_eq!(one(7), CURRENT);
        assert_eq!(one(8), CURRENT);
        assert_eq!(one(10), PL1);
        assert_eq!(one(11), PL2);
        assert_eq!(one(12), TURBO_RATIO);
        for log in 16..32 {
            assert_eq!(one(log), 0, "log bit {log}");
        }
        let pkg = package_therm_status((1 << 10) | (1 << 2)).unwrap();
        assert_eq!(throttle_mask(Some(pkg), &[], None), POWER | PROCHOT);
        const { assert!(ALL < 1 << 24, "the mask travels as an exact f32 integer") };
    }

    #[test]
    fn all_ones_is_not_a_reading() {
        assert_eq!(therm_status(u64::MAX), None);
        assert_eq!(package_therm_status(u64::MAX), None);
        assert_eq!(power_unit(u64::MAX), None);
        assert_eq!(limit_reasons(u64::MAX), None);
        let unit = power_unit(0x000A_0E03).unwrap();
        assert_eq!(pkg_power_limit(u64::MAX, unit), None);
    }

    #[test]
    fn the_allow_list_holds_seven_distinct_addresses() {
        let mut a = ADDRESSES.to_vec();
        a.sort_unstable();
        a.dedup();
        assert_eq!(a, [0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F]);
    }

    /// N3B-F09: only an exact integer from 0 to 2^24 - 1 is a `cpu.throttle` mask; fractional, negative, huge and
    /// non-finite values are not, and every integer below 2^24 survives the wire's `f32`.
    #[test]
    fn only_exact_integers_below_2_pow_24_are_throttle_masks() {
        use throttle::{ALL, VALUE_LIMIT, from_value};
        for (v, want) in [
            (0.0, Some(0)),
            (-0.0, Some(0)),
            (9.0, Some(9)),
            (f64::from(ALL), Some(ALL)),
            (16_777_215.0, Some(16_777_215)),
            (VALUE_LIMIT, None),
            (2.5, None),
            (0.5, None),
            (-1.0, None),
            (1e30, None),
            (f64::MIN_POSITIVE, None),
            (f64::NAN, None),
            (f64::INFINITY, None),
            (f64::NEG_INFINITY, None),
        ] {
            assert_eq!(from_value(v), want, "{v:e}");
        }
        perfy_testkit::check("throttle_mask_from_value", 20_000, |rng, _| {
            let n = u32::try_from(rng.below(1 << 24)).unwrap();
            #[allow(clippy::cast_precision_loss)]
            let wire = n as f32;
            if from_value(f64::from(wire)) != Some(n) {
                return Err(format!("{n} through f32"));
            }
            let x = f64::from_bits(rng.next_u64());
            let mask = x.is_finite() && (0.0..VALUE_LIMIT).contains(&x) && x.fract() == 0.0;
            if from_value(x).is_some() != mask {
                return Err(format!("{x:e}"));
            }
            for bad in [
                f64::from(n) + 0.5,
                -f64::from(n) - 1.0,
                f64::from(n) + VALUE_LIMIT,
            ] {
                if from_value(bad).is_some() {
                    return Err(format!("{bad:e} is not a mask"));
                }
            }
            Ok(())
        });
    }
}

/// cpu-support.md §3.2 (CS-B5): the Zen 2 to Zen 4 desktop layouts are known but not checked, so none of them is
/// read; only Zen 5 desktop is checked. APUs and Zen 1 have no row.
mod zen_layouts {
    use crate::board::zen_thermal::*;

    #[test]
    fn only_the_checked_layout_gives_an_offset() {
        let row = |f, m| ccd_layout(f, m).map(|l| (l.offset, l.checked));
        assert_eq!(row(0x17, 0x71), Some((0x154, false)), "Zen 2 desktop");
        assert_eq!(row(0x17, 0x31), Some((0x154, false)), "Zen 2 Threadripper");
        assert_eq!(row(0x19, 0x21), Some((0x154, false)), "Zen 3 desktop");
        assert_eq!(row(0x19, 0x61), Some((0x308, false)), "Zen 4 desktop");
        assert_eq!(row(0x1A, 0x40), Some((0x308, true)), "Zen 5 desktop");
        assert_eq!(row(0x1A, 0x4F), Some((0x308, true)));
        for (f, m) in [
            (0x19, 0x75),
            (0x19, 0x50),
            (0x17, 0x60),
            (0x17, 0x08),
            (0x1A, 0x50),
            (0x6, 0xB7),
        ] {
            assert_eq!(row(f, m), None, "{f:#x} {m:#x}");
        }
        let checked: Vec<&str> = CCD_LAYOUTS
            .iter()
            .filter(|l| l.checked)
            .map(|l| l.name)
            .collect();
        assert_eq!(checked, ["Zen 5 desktop (Granite Ridge)"]);
        for l in CCD_LAYOUTS {
            assert_eq!(
                ccd_offset(l.family, l.models.0),
                l.checked.then_some(l.offset)
            );
            assert!(l.models.0 <= l.models.1 && [0x154, 0x308].contains(&l.offset));
        }
    }
}

mod spd {
    use crate::board::spd5118::*;

    #[test]
    fn the_temperature_is_an_eleven_bit_twos_complement_of_quarter_degrees() {
        assert_eq!(temperature(102 << 2), Some(25.5));
        assert_eq!(temperature(0x7EB << 2), Some(-5.25));
        assert_eq!(
            temperature((0x7EB << 2) | 0xE000),
            Some(-5.25),
            "bits 15-13 ignored"
        );
        assert_eq!(
            temperature(0x3FF << 2),
            Some(255.75),
            "outside the range: kept for the plausibility check (DEC-125)"
        );
        assert_eq!(
            temperature(0xFFFF),
            None,
            "all ones: no answer, not -0.25 °C"
        );
        assert_eq!(temperature(0xFFF8), Some(-0.5), "not all ones");
    }

    /// Item 309, ING-06: a temperature word of 0x0000 (0.00 °C) is not a reading; the next step up and down are.
    /// Failed before: 0x0000 decoded to 0 °C.
    #[test]
    fn a_temperature_word_of_zeros_is_not_a_reading() {
        assert_eq!(temperature(0x0000), None);
        assert_eq!(temperature(1 << 2), Some(0.25));
        assert_eq!(temperature(0x7FF << 2), Some(-0.25));
    }

    #[test]
    fn the_device_type_and_the_sensor_switch_are_read() {
        assert!(is_spd5118(0x1851));
        assert!(!is_spd5118(0x5118));
        assert!(sensor_enabled(0));
        assert!(!sensor_enabled(1));
        assert_eq!(ADDRESSES.count(), 8);
    }
}

mod cooler {
    use crate::board::kraken::*;

    fn report() -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x75;
        r[1] = 0x01;
        r[15] = 31;
        r[16] = 4;
        r[17..19].copy_from_slice(&2000u16.to_le_bytes());
        r[19] = 60;
        r[23..25].copy_from_slice(&1200u16.to_le_bytes());
        r[25] = 40;
        r
    }

    #[test]
    fn a_status_report_decodes_field_by_field() {
        let s = status(&report()).unwrap();
        assert_eq!(s.coolant, Some(31.4));
        assert_eq!(s.pump_speed, Some(2000.0));
        assert_eq!(s.pump_duty, Some(0.6));
        assert_eq!(s.fan_speed, Some(1200.0));
        assert_eq!(s.fan_duty, Some(0.4));
    }

    /// The unsolicited report of a Kraken 2023 (header 0x75 0x02; the status fields of a live read,
    /// the undecoded bytes 2-14 zeroed): 38.6 °C, pump 1560 rpm at 35 %, fan 671 rpm at 35 %.
    #[test]
    fn the_unsolicited_report_of_a_kraken_2023_decodes() {
        let mut r = vec![0u8; 64];
        r[..2].copy_from_slice(&[0x75, 0x02]);
        r[15..27].copy_from_slice(&[
            0x26, 0x06, 0x18, 0x06, 0x23, 0x23, 0x01, 0x00, 0x9f, 0x02, 0x23, 0x23,
        ]);
        let s = status(&r).unwrap();
        assert_eq!(s.coolant, Some(38.6));
        assert_eq!((s.pump_speed, s.pump_duty), (Some(1560.0), Some(0.35)));
        assert_eq!((s.fan_speed, s.fan_duty), (Some(671.0), Some(0.35)));
    }

    #[test]
    fn other_messages_and_missing_probes_are_refused() {
        let mut r = report();
        r[0] = 0x11;
        assert_eq!(status(&r), None);
        assert_eq!(status(&report()[..1]), None);
        let mut r = report();
        r[15] = 0xFF;
        r[16] = 0xFF;
        assert_eq!(status(&r).unwrap().coolant, None);
        let short = &report()[..20];
        let s = status(short).unwrap();
        assert_eq!((s.coolant, s.fan_speed), (Some(31.4), None));
        let mut r = report();
        r[19] = 101;
        assert_eq!(
            status(&r).unwrap().pump_duty,
            Some(1.01),
            "outside the range: kept for the plausibility check (DEC-125)"
        );
        let mut r = report();
        r[23..25].copy_from_slice(&40_000u16.to_le_bytes());
        assert_eq!(status(&r).unwrap().fan_speed, Some(40_000.0), "kept");
    }

    /// D32 (DEC-137, BC-08 rule): a speed of 0xFFFF and a duty of 0xFF are the cooler's "no reading" (an
    /// unplugged fan header) and decode as absent, the other fields staying as read.
    #[test]
    fn a_speed_of_0xffff_and_a_duty_of_0xff_are_absent() {
        let mut r = report();
        r[17..19].copy_from_slice(&[0xFF, 0xFF]);
        r[19] = 0xFF;
        r[23..25].copy_from_slice(&[0xFF, 0xFF]);
        r[25] = 0xFF;
        let s = status(&r).unwrap();
        assert_eq!(
            (
                s.coolant,
                s.pump_speed,
                s.pump_duty,
                s.fan_speed,
                s.fan_duty
            ),
            (Some(31.4), None, None, None, None)
        );
    }

    /// Item 309, ING-06: a report with a coolant of 0.0 °C and a pump at 0 rpm is refused whole (a report whose
    /// fields were not filled); a stopped pump with coolant above 0 °C, and a coolant of 0.0 °C with the pump
    /// turning, are kept as read. Failed before: the report of zeros decoded to 0 °C and 0 rpm.
    #[test]
    fn a_report_with_coolant_and_pump_at_0_is_refused_whole() {
        let mut zeros = vec![0u8; 64];
        zeros[..2].copy_from_slice(&[0x75, 0x02]);
        assert_eq!(status(&zeros), None, "every field 0");
        let mut r = report();
        r[15] = 0;
        r[16] = 0;
        r[17..19].copy_from_slice(&[0, 0]);
        assert_eq!(
            status(&r),
            None,
            "coolant 0.0 °C and pump 0 rpm beside a fan that reads"
        );
        let mut stopped = report();
        stopped[17..19].copy_from_slice(&[0, 0]);
        let s = status(&stopped).unwrap();
        assert_eq!(
            (s.coolant, s.pump_speed),
            (Some(31.4), Some(0.0)),
            "a stopped pump"
        );
        let mut cold = report();
        cold[15] = 0;
        cold[16] = 0;
        let s = status(&cold).unwrap();
        assert_eq!(
            (s.coolant, s.pump_speed),
            (Some(0.0), Some(2000.0)),
            "kept (DEC-125)"
        );
        let mut tenth = report();
        tenth[15] = 0;
        tenth[16] = 1;
        tenth[17..19].copy_from_slice(&[0, 0]);
        assert_eq!(
            status(&tenth).unwrap().coolant,
            Some(0.1),
            "0.1 °C is not 0.0 °C"
        );
    }

    #[test]
    fn values_next_to_the_absent_markers_are_kept() {
        let mut r = report();
        r[17..19].copy_from_slice(&0xFFFEu16.to_le_bytes());
        r[19] = 0xFE;
        r[23..25].copy_from_slice(&[0xFF, 0x00]);
        r[25] = 0;
        let s = status(&r).unwrap();
        assert_eq!(
            (s.pump_speed, s.pump_duty, s.fan_speed, s.fan_duty),
            (Some(65_534.0), Some(2.54), Some(255.0), Some(0.0))
        );
    }

    /// Every model of the Kraken 2023 layout is recognised by its product ID and named (sensors.md §11).
    #[test]
    fn each_listed_product_id_is_recognised_and_named() {
        let named: Vec<(u16, Option<&str>)> = [0x300E, 0x300C, 0x3012, 0x3014, 0x3008]
            .into_iter()
            .map(|id| (id, model(id)))
            .collect();
        assert_eq!(
            named,
            [
                (0x300E, Some("NZXT Kraken 2023")),
                (0x300C, Some("NZXT Kraken 2023 Elite")),
                (0x3012, Some("NZXT Kraken 2024 Elite RGB")),
                (0x3014, Some("NZXT Kraken 2024 Plus")),
                (0x3008, Some("NZXT Kraken Z53/Z63/Z73")),
            ]
        );
    }

    /// The X53/X63/X73 (0x2007, 0x2014) stream only after an initialisation command Perfy never sends, and other
    /// NZXT products are not coolers Perfy reads: none of them is a model.
    #[test]
    fn other_nzxt_product_ids_are_not_models() {
        let named: Vec<u16> = [0x2007, 0x2014, 0x0000, 0x300D, 0x3010, 0xFFFF]
            .into_iter()
            .filter(|id| model(*id).is_some())
            .collect();
        assert_eq!(named, Vec::<u16>::new());
    }

    /// A status detail names its model by its prefix, the longest name first; other text names none.
    #[test]
    fn a_detail_names_its_model() {
        let found: Vec<Option<&str>> = [
            "NZXT Kraken 2023 Elite: no status report from the cooler yet",
            "NZXT Kraken 2023: read failed",
            "NZXT Kraken 2023",
            "NZXT Kraken 20231: other",
            "no supported NZXT Kraken",
            "",
        ]
        .into_iter()
        .map(model_in)
        .collect();
        assert_eq!(
            found,
            [
                Some("NZXT Kraken 2023 Elite"),
                Some("NZXT Kraken 2023"),
                Some("NZXT Kraken 2023"),
                None,
                None,
                None
            ]
        );
    }

    /// The models share one decoder: a report sent unsolicited (0x75 0x02) and one answering the status request
    /// (0x75 0x01, the header the sources give for the other models) read alike.
    #[test]
    fn the_status_report_reads_the_same_for_both_headers() {
        let mut solicited = report();
        solicited[1] = 0x01;
        let mut unsolicited = report();
        unsolicited[1] = 0x02;
        assert_eq!(status(&solicited), status(&unsolicited));
    }

    /// SG5-06 (SG5-F07, SG5-F21): the cooler module builds no output report: no query type, no command bytes,
    /// no buffer of report length (a source scan of its production code, so that an encoder cannot come back
    /// unnoticed).
    #[test]
    fn the_cooler_module_has_no_output_encoder() {
        let src = include_str!("board.rs");
        let start = src.find("pub mod kraken").unwrap();
        let kraken = &src[start..];
        for forbidden in ["Query", "=> [0x", "fn report(", "vec![0u8"] {
            assert!(!kraken.contains(forbidden), "{forbidden}");
        }
    }
}

/// Random register images, register words and reports: no decoder panics and every value is finite.
fn campaign(name: &str, cases: u64) {
    use crate::board::{kraken, nct6687, spd5118, zen_thermal};
    check(name, cases, |rng, _| {
        let image: Vec<u8> = rng.bytes(0x80);
        let missing = rng.below(0x80) as usize;
        let r = nct6687::decode(&nct6687::MSI, |a| {
            let i = usize::from(a.checked_sub(0x100)?);
            (i != missing).then(|| image.get(i).copied()).flatten()
        });
        for values in [&r.temperatures, &r.voltages, &r.fan_speeds, &r.fan_duties] {
            if !values.iter().all(|v| finite(*v)) {
                return Err(format!("{values:?} not finite"));
            }
        }
        if !r
            .fan_duties
            .iter()
            .flatten()
            .all(|d| plausible(*d, range::DUTY))
        {
            return Err(format!("{:?} outside the duty range", r.fan_duties));
        }
        let reg = rng.next_u64() as u32;
        if !finite(zen_thermal::tctl(reg))
            || !finite(zen_thermal::ccd_temperature(reg))
            || !finite(spd5118::temperature(reg as u16))
        {
            return Err(format!("register {reg:#x}"));
        }
        let msr = rng.next_u64();
        msr_decoders_hold(msr, rng.next_u64())?;
        let len = rng.below(80) as usize;
        let mut report = rng.bytes(len);
        if rng.chance(0.5) && report.len() >= 2 {
            report[0] = 0x75;
            report[1] = 0x01;
        }
        if let Some(s) = kraken::status(&report) {
            if !kraken::STATUS_HEADERS
                .iter()
                .any(|h| report.get(..2) == Some(&h[..]))
            {
                return Err("a report without the status prefix decoded".to_owned());
            }
            for v in [
                s.coolant,
                s.pump_speed,
                s.fan_speed,
                s.pump_duty,
                s.fan_duty,
            ] {
                if !finite(v) {
                    return Err(format!("{s:?}"));
                }
            }
        }
        Ok(())
    });
}

/// Every 64-bit value decodes without a panic through every IntelMSR decoder, to finite values, with the mask
/// inside the defined bits (DEC-125: values outside the physical range are kept, never clamped).
fn msr_decoders_hold(v: u64, unit_word: u64) -> Result<(), String> {
    use crate::board::intel_msr::*;
    let status = therm_status(v);
    let package = package_therm_status(v);
    let reasons = limit_reasons(v);
    let cores: Vec<ThermStatus> = status.into_iter().collect();
    if throttle_mask(package, &cores, reasons) & !throttle::ALL != 0 {
        return Err(format!("{v:#x}: mask outside the defined bits"));
    }
    if let (Some(s), Some(t)) = (status, temperature_target(v))
        && (!finite(core_temperature(s, t)) || !t.limit().is_finite())
    {
        return Err(format!("{v:#x}: temperature"));
    }
    if !finite(core_voltage(v)) {
        return Err(format!("{v:#x}: voltage"));
    }
    if let Some(unit) = power_unit(unit_word)
        && let Some(l) = pkg_power_limit(v, unit)
        && (!finite(l.pl1_w) || !finite(l.pl2_w) || !l.tau_s.is_finite())
    {
        return Err(format!("{v:#x} with units {unit_word:#x}: {l:?}"));
    }
    Ok(())
}

/// The edges of the IntelMSR value space.
#[test]
fn msr_decoders_hold_at_the_edges() {
    for v in [
        0,
        1,
        u64::MAX,
        u64::MAX - 1,
        1 << 63,
        0xFFFF_FFFF,
        0x8000_0000,
    ] {
        for unit in [0, u64::MAX - 1, 0x000F_000F, 0x000A_0E03] {
            msr_decoders_hold(v, unit).unwrap();
        }
    }
}

/// The default-tier campaign (10^4 cases).
#[test]
fn decoders_survive_random_images_and_reports() {
    campaign("board-decoders", 10_000);
}

/// The slow-tier campaign: 10^6 register images, register words and reports.
#[test]
fn slow_board_decoder_campaign() {
    campaign("board-decoder-campaign", 1_000_000);
}
