//! Prefab item semaphore selector and item guard byte (format-unknowns.md D.1, D.2).
//!
//! Source (public): SCS modding wiki map format pages for the Prefab item layout; the bit 63
//! flag and guard byte rules: wts-re/specs/format-unknowns.md D.1, D.2 (behavior spec).
//! Behavior only, no game code.

use crate::primitives::Token;

/// Bit 63 of a stored 64-bit token. Names of at most 12 characters never use it.
pub const TOKEN_FLAG_BIT: u64 = 1 << 63;

/// What a prefab item's `semaphore_profile` token means (D.1 step 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemaphoreSelector {
    /// Flag clear: a profile override (empty token: no override).
    Profile(Token),
    /// Flag set: the token without bit 63 is a variant tag; only records with an equal tag are used.
    Tag(Token),
}

impl SemaphoreSelector {
    pub fn from_token(token: Token) -> Self {
        if token.0 & TOKEN_FLAG_BIT != 0 {
            Self::Tag(Token(token.0 & !TOKEN_FLAG_BIT))
        } else {
            Self::Profile(token)
        }
    }

    /// Profile for one descriptor record, or `None` when the record is skipped.
    /// `record_tag` is the record's tag word, `record_profile` its own profile token.
    /// `Some(Token(0))` means "no profile": the record's own type and intervals are used.
    pub fn profile_for(self, record_tag: Token, record_profile: Token) -> Option<Token> {
        match self {
            Self::Profile(item) => {
                if record_tag.0 != 0 {
                    None
                } else if item.0 != 0 {
                    Some(item)
                } else {
                    Some(record_profile)
                }
            }
            Self::Tag(tag) => (record_tag == tag).then_some(record_profile),
        }
    }
}

impl crate::items::Prefab {
    pub fn semaphore_selector(&self) -> SemaphoreSelector {
        SemaphoreSelector::from_token(self.semaphore_profile)
    }
}

/// Profile unit names tried in order (D.1 step 2): `<token>.<suffix>` when the region suffix is
/// not empty, then the plain `<token>`.
pub fn profile_lookup_names(token: &str, region_suffix: &str) -> Vec<String> {
    let mut names = Vec::new();
    if !region_suffix.is_empty() {
        names.push(format!("{token}.{region_suffix}"));
    }
    names.push(token.to_string());
    names
}

/// Guard id of an item flag word: byte 1 (bits 8-15), the whole byte; 0 means no guard (D.2).
/// Applies to company, prefab, buildings, curve, cutscene, map area, map overlay and trigger
/// items. Road items use their road flag word instead (gps-complete.md 14.3).
pub fn item_guard_id(flags: u32) -> u8 {
    ((flags >> 8) & 0xff) as u8
}

pub fn item_has_guard(flags: u32) -> bool {
    item_guard_id(flags) != 0
}

/// Whether bit 0 of a descriptor record's word at +80 keeps the record's own intervals (D.1 step 3).
pub fn record_keeps_own_intervals(word80: u32) -> bool {
    word80 & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Token {
        s.parse().unwrap()
    }

    #[test]
    fn d1_flag_set_is_tag() {
        let flagged = Token(t("svar1").0 | TOKEN_FLAG_BIT);
        assert_eq!(SemaphoreSelector::from_token(flagged), SemaphoreSelector::Tag(t("svar1")));
        assert_eq!(SemaphoreSelector::from_token(t("svar1")), SemaphoreSelector::Profile(t("svar1")));
    }

    #[test]
    fn d1_flag_bit_is_literal_bit_63() {
        assert_eq!(TOKEN_FLAG_BIT, 0x8000_0000_0000_0000);
        let id = t("svar1").0;
        let flagged = Token(0x8000_0000_0000_0000 | id);
        assert_eq!(SemaphoreSelector::from_token(flagged), SemaphoreSelector::Tag(Token(id)));
    }

    #[test]
    fn d1_untagged_item_uses_only_untagged_records() {
        let s = SemaphoreSelector::from_token(Token(0));
        assert_eq!(s.profile_for(t("svar1"), t("a")), None);
        assert_eq!(s.profile_for(Token(0), t("a")), Some(t("a")));
        let o = SemaphoreSelector::from_token(t("ovr"));
        assert_eq!(o.profile_for(Token(0), t("a")), Some(t("ovr")));
        assert_eq!(o.profile_for(t("svar1"), t("a")), None);
        assert_eq!(s.profile_for(Token(0), Token(0)), Some(Token(0)));
    }

    #[test]
    fn d1_tagged_item_uses_matching_records_with_own_profile() {
        let s = SemaphoreSelector::from_token(Token(t("svar1").0 | TOKEN_FLAG_BIT));
        assert_eq!(s.profile_for(t("svar1"), t("a")), Some(t("a")));
        assert_eq!(s.profile_for(t("svar2"), t("a")), None);
        assert_eq!(s.profile_for(Token(0), t("a")), None);
    }

    #[test]
    fn d1_lookup_names_region_first() {
        assert_eq!(profile_lookup_names("p", "eu"), ["p.eu", "p"]);
        assert_eq!(profile_lookup_names("p", ""), ["p"]);
    }

    #[test]
    fn d1_word80_bit0() {
        assert!(record_keeps_own_intervals(1));
        assert!(!record_keeps_own_intervals(0));
    }

    #[test]
    fn d2_guard_is_whole_byte_one() {
        assert_eq!(item_guard_id(0x0000_ff00), 255);
        assert_eq!(item_guard_id(0xffff_00ff), 0);
        assert_eq!(item_guard_id(0x0000_3a00), 0x3a);
        assert!(item_has_guard(0x4000));
        assert!(!item_has_guard(0xffff_00ff));
    }

    #[test]
    fn d1_prefab_token_bit63_round_trips() {
        use crate::wire::{Reader, Wire, Writer};
        let tok = Token(t("svar1").0 | TOKEN_FLAG_BIT);
        let mut w = Writer::new(907);
        tok.write(&mut w);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        let back: Token = r.read().unwrap();
        assert_eq!(back, tok);
    }
}
