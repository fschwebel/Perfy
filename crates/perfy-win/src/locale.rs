//! The user's display language (`GetUserDefaultUILanguage`), for the window's font fallback: the window's bundled
//! fonts cover Latin, Greek and Cyrillic, so on a Chinese, Japanese or Korean display language it appends one
//! system font with those scripts (PG-09, ui.md fonts note). Read-only; the language comes as a `LANGID` and is
//! classified by [`Cjk::of`], which is pure.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

/// The East Asian writing systems the bundled fonts lack, as the display language names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cjk {
    /// Chinese in simplified characters: China (`zh-CN`), Singapore (`zh-SG`), neutral `zh-Hans`.
    SimplifiedChinese,
    /// Chinese in traditional characters: Taiwan (`zh-TW`), Hong Kong SAR (`zh-HK`), Macao SAR (`zh-MO`), neutral
    /// `zh-Hant`.
    TraditionalChinese,
    /// Japanese (`ja-JP`).
    Japanese,
    /// Korean (`ko-KR`).
    Korean,
}

/// `LANG_CHINESE`, `LANG_JAPANESE` and `LANG_KOREAN`: primary language identifiers (winnt.h).
const LANG_CHINESE: u16 = 0x04;
const LANG_JAPANESE: u16 = 0x11;
const LANG_KOREAN: u16 = 0x12;

/// The sublanguages of `LANG_CHINESE` written in traditional characters (winnt.h): `SUBLANG_CHINESE_TRADITIONAL`
/// (Taiwan, 0x01), `SUBLANG_CHINESE_HONGKONG` (0x03), `SUBLANG_CHINESE_MACAU` (0x05), and 0x1F, the sublanguage of
/// the neutral `zh-Hant` (`LANG_CHINESE_TRADITIONAL`, LANGID 0x7C04). Every other sublanguage, the neutral
/// `zh-Hans` (0x0004) and China (0x0804) and Singapore (0x1004) among them, is written in simplified characters.
const TRADITIONAL_SUBLANGUAGES: [u16; 4] = [0x01, 0x03, 0x05, 0x1F];

impl Cjk {
    /// The writing system of the language `langid` (primary language in bits 0-9, sublanguage in bits 10-15), or
    /// `None` for a language the bundled fonts cover or one this table does not name.
    pub fn of(langid: u16) -> Option<Cjk> {
        let primary = langid & 0x3FF;
        let sublanguage = langid >> 10;
        match primary {
            LANG_CHINESE if TRADITIONAL_SUBLANGUAGES.contains(&sublanguage) => {
                Some(Cjk::TraditionalChinese)
            }
            LANG_CHINESE => Some(Cjk::SimplifiedChinese),
            LANG_JAPANESE => Some(Cjk::Japanese),
            LANG_KOREAN => Some(Cjk::Korean),
            _ => None,
        }
    }
}

/// The user's display language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiLanguage {
    /// The `LANGID` Windows returns (`0x0409` for `en-US`).
    pub langid: u16,
}

impl UiLanguage {
    /// The East Asian writing system the window needs a system font for, if any ([`Cjk::of`]).
    pub fn cjk(self) -> Option<Cjk> {
        Cjk::of(self.langid)
    }
}

/// The display language of the signed-in user (`GetUserDefaultUILanguage`: the language of the Windows display,
/// not the regional format). It cannot fail; a language Windows does not name gives `LANGID` 0, which needs no
/// font.
pub fn ui_language() -> UiLanguage {
    // SAFETY: GetUserDefaultUILanguage takes no argument and only returns a value.
    let langid = unsafe { GetUserDefaultUILanguage() };
    UiLanguage { langid }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The LANGIDs of winnt.h and the language identifiers of [MS-LCID] for the CJK languages and their neighbours.
    #[test]
    fn the_cjk_display_languages_are_classified_by_their_langid() {
        use Cjk::*;
        for (langid, want) in [
            (0x0004, Some(SimplifiedChinese)),  // zh-Hans
            (0x0804, Some(SimplifiedChinese)),  // zh-CN
            (0x1004, Some(SimplifiedChinese)),  // zh-SG
            (0x7C04, Some(TraditionalChinese)), // zh-Hant
            (0x0404, Some(TraditionalChinese)), // zh-TW
            (0x0C04, Some(TraditionalChinese)), // zh-HK
            (0x1404, Some(TraditionalChinese)), // zh-MO
            (0x0011, Some(Japanese)),           // ja
            (0x0411, Some(Japanese)),           // ja-JP
            (0x0012, Some(Korean)),             // ko
            (0x0412, Some(Korean)),             // ko-KR
            (0x0409, None),                     // en-US
            (0x0407, None),                     // de-DE
            (0x0419, None),                     // ru-RU
            (0x0408, None),                     // el-GR
            (0x042A, None),                     // vi-VN
            (0x041E, None),                     // th-TH
            (0x0401, None),                     // ar-SA
            (0x0000, None),                     // LANG_NEUTRAL
            (0x0400, None),                     // LANG_NEUTRAL, SUBLANG_DEFAULT
            (0x0450, None),                     // mn-MN (Cyrillic)
            (0x0850, None),                     // mn-Mong-CN (traditional Mongolian)
        ] {
            assert_eq!(Cjk::of(langid), want, "{langid:#06x}");
        }
    }

    /// Every LANGID is classified without a panic; only the three primary languages give a writing system.
    #[test]
    fn every_langid_is_classified_by_its_primary_language_only() {
        for langid in 0..=u16::MAX {
            let primary = langid & 0x3FF;
            let cjk = Cjk::of(langid);
            assert_eq!(
                cjk.is_some(),
                [LANG_CHINESE, LANG_JAPANESE, LANG_KOREAN].contains(&primary),
                "{langid:#06x}"
            );
            if primary == LANG_CHINESE {
                assert_ne!(cjk, Some(Cjk::Japanese));
                assert_ne!(cjk, Some(Cjk::Korean));
            }
        }
    }

    /// Windows' own name of a LANGID (`LCIDToLocaleName`; the LANGID is the LCID of the default sort).
    fn locale_name(langid: u16) -> String {
        use windows_sys::Win32::Globalization::LCIDToLocaleName;
        let mut buf = [0u16; 85];
        // SAFETY: `buf` is writable for its length in UTF-16 units; no flags.
        let n = unsafe { LCIDToLocaleName(u32::from(langid), buf.as_mut_ptr(), 85, 0) };
        let n = usize::try_from(n).unwrap_or(0);
        String::from_utf16_lossy(buf.get(..n.saturating_sub(1)).unwrap_or(&[]))
    }

    /// On this PC: the display language reads as a LANGID that Windows names, and the classification agrees with
    /// that name: a writing system exactly for `zh`, `ja` and `ko`, traditional Chinese exactly for `zh-TW`,
    /// `zh-HK`, `zh-MO` and `zh-Hant`.
    #[test]
    fn os_the_display_language_agrees_with_windows_name_for_it() {
        let lang = ui_language();
        let name = locale_name(lang.langid);
        assert!(!name.is_empty(), "{:#06x} has no name", lang.langid);
        let primary = name.split('-').next().unwrap_or_default();
        assert_eq!(
            lang.cjk().is_some(),
            ["zh", "ja", "ko"].contains(&primary),
            "{name}"
        );
        let traditional = ["zh-TW", "zh-HK", "zh-MO", "zh-Hant"].contains(&name.as_str());
        assert_eq!(
            lang.cjk() == Some(Cjk::TraditionalChinese),
            traditional,
            "{name}"
        );
    }

    /// The names Windows gives the LANGIDs of the table agree with the classification (the table is Windows' own).
    #[test]
    fn os_windows_names_the_cjk_langids_as_the_table_does() {
        for (langid, name) in [
            (0x0804, "zh-CN"),
            (0x1004, "zh-SG"),
            (0x0404, "zh-TW"),
            (0x0C04, "zh-HK"),
            (0x1404, "zh-MO"),
            (0x0411, "ja-JP"),
            (0x0412, "ko-KR"),
            (0x0409, "en-US"),
        ] {
            assert_eq!(locale_name(langid), name, "{langid:#06x}");
        }
    }
}
