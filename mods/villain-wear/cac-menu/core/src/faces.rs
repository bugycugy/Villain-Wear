//! Face-Swap data types, catalog parsing, gender/adult filtering, and Saved Looks spec.
//! Pure (no game memory or hooks) so host tests verify parsing, safety guards, and round-trips.

use std::collections::HashMap;

use crate::catalog::Gender;
use crate::minor_facts::{CHILD_ITEMS, CHILD_MODELS};

/// Shipped/data catalog filename for swappable adult heads.
pub const FILE: &str = "catalog-faces.tsv";
/// Upper bound on parsed entries to guard against malformed/hostile files.
pub const MAX_ENTRIES: usize = 4096;

/// Lead stock head / face / teeth hashes (game build 1.0.2.1).
pub const LUCIA_HEAD: u32 = 0x144E_6EE3;
pub const LUCIA_FACE: u32 = 0x9B09_8D4E;
pub const LUCIA_TEETH: u32 = 0x9A20_772D;
pub const JASON_HEAD: u32 = 0x1FFA_54DC;
pub const JASON_FACE: u32 = 0x9035_5D25;
pub const JASON_TEETH: u32 = 0x9BB2_92B4;
/// Default base variation hash (`BASE`).
pub const BASE_VAR: u32 = 0x44E2_1C90;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceSource {
    Story,
    Ambient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceResidency {
    /// Resident in loaded MetaPed base tables — previews/applies instantly with no pack hold.
    Base,
    /// Lives inside a donor model's wardrobe pack — requires pinning `owner_model_key` via `pack_hold`.
    Pack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceFilter {
    All,
    Story,
    Ambient,
}

/// One catalogued swappable adult face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceEntry {
    pub head_hash: u32,
    pub head_var: u32,
    pub name: String,
    /// Strictly `Gender::Female` (`fr1`) or `Gender::Male` (`mr1`).
    pub gender: Gender,
    pub source: FaceSource,
    pub residency: FaceResidency,
    /// Donor ped model hash (`0` for base-resident ambient heads with no single owner model).
    pub owner_model_key: u64,
    pub face_part: Option<(u32, u32)>,
    pub teeth: Option<(u32, u32)>,
    pub skintone: Option<u32>,
    /// Measured head/owner skin brightness (`0..=255`) for immediate `skin_tone::match_leads`.
    pub brightness: Option<u8>,
    /// Measured skin RGB swatch (`[r, g, b]`) for card UI fallback.
    pub rgb: Option<[u8; 3]>,
    pub preview_key: String,
}

impl FaceEntry {
    pub fn to_spec(&self) -> FaceSwapSpec {
        FaceSwapSpec {
            owner_model: self.owner_model_key,
            head: (self.head_hash, self.head_var),
            face_part: self.face_part,
            teeth: self.teeth,
            name: self.name.clone(),
            brightness: self.brightness,
        }
    }

    pub fn fits_body(&self, body: Gender) -> bool {
        matches!((self.gender, body), (Gender::Female, Gender::Female) | (Gender::Male, Gender::Male))
    }
}

/// Active or persisted Face Swap selection (carried in `Appearance`, `store.rs`, `impex.rs`, and runtime).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FaceSwapSpec {
    pub owner_model: u64,
    pub head: (u32, u32),
    pub face_part: Option<(u32, u32)>,
    pub teeth: Option<(u32, u32)>,
    pub name: String,
    pub brightness: Option<u8>,
}

impl FaceSwapSpec {
    pub fn clean_name(s: &str) -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .trim()
            .chars()
            .take(80)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    /// Serializes payload after `faceswap<sep>`:
    /// `<owner:016x> <head:08x>:<var:08x> <face_or_-> <teeth_or_-> <bright_or_-> [name]`
    pub fn to_payload(&self) -> String {
        let pair = |p: Option<(u32, u32)>| match p {
            Some((h, v)) => format!("{h:08x}:{v:08x}"),
            None => "-".to_owned(),
        };
        let bright = match self.brightness {
            Some(b) => b.to_string(),
            None => "-".to_owned(),
        };
        let name = Self::clean_name(&self.name);
        if name.is_empty() {
            format!(
                "{:016x} {:08x}:{:08x} {} {} {}",
                self.owner_model, self.head.0, self.head.1, pair(self.face_part), pair(self.teeth), bright
            )
        } else {
            format!(
                "{:016x} {:08x}:{:08x} {} {} {} {}",
                self.owner_model, self.head.0, self.head.1, pair(self.face_part), pair(self.teeth), bright, name
            )
        }
    }

    /// Parses payload produced by [`to_payload`]. Rejects child items/models and stock lead heads.
    pub fn parse_payload(payload: &str) -> Option<Self> {
        let mut parts = payload.trim().splitn(6, ' ');
        let owner_model = parse_hex_u64(parts.next()?)?;
        let head = parse_pair(parts.next()?)?;
        let face_part = parse_opt_pair(parts.next()?)?;
        let teeth = parse_opt_pair(parts.next()?)?;
        let brightness = match parts.next()? {
            "-" => None,
            s => Some(s.parse::<u8>().ok()?),
        };
        let name = parts.next().map(Self::clean_name).unwrap_or_default();
        if !is_safe_face_pieces(owner_model, head.0, face_part.map(|p| p.0), teeth.map(|p| p.0)) {
            return None;
        }
        Some(Self {
            owner_model,
            head,
            face_part,
            teeth,
            name,
            brightness,
        })
    }

    /// Every item hash belonging to this deliberate face swap (`head`, optional `face_part`, optional `teeth`).
    pub fn item_hashes(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(3);
        out.push(self.head.0);
        if let Some((f, _)) = self.face_part {
            if f != 0 && !out.contains(&f) {
                out.push(f);
            }
        }
        if let Some((t, _)) = self.teeth {
            if t != 0 && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    pub fn contains_item(&self, item: u32) -> bool {
        self.head.0 == item
            || self.face_part.is_some_and(|(f, _)| f == item)
            || self.teeth.is_some_and(|(t, _)| t == item)
    }
}

/// Hard safety gate: never allow child items, child models, zero hashes, or the stock lead heads themselves.
pub fn is_safe_face_pieces(owner_model: u64, head: u32, face_part: Option<u32>, teeth: Option<u32>) -> bool {
    if head == 0 || head == LUCIA_HEAD || head == JASON_HEAD {
        return false;
    }
    if owner_model != 0 && CHILD_MODELS.binary_search(&owner_model).is_ok() {
        return false;
    }
    if CHILD_ITEMS.binary_search(&head).is_ok() {
        return false;
    }
    if face_part.is_some_and(|f| f == 0 || CHILD_ITEMS.binary_search(&f).is_ok()) {
        return false;
    }
    if teeth.is_some_and(|t| t == 0 || CHILD_ITEMS.binary_search(&t).is_ok()) {
        return false;
    }
    true
}

/// Stock lead head/face/teeth tuple for `(is_female)`.
pub fn stock_lead_face(female: bool) -> (u32, u32, u32) {
    if female {
        (LUCIA_HEAD, LUCIA_FACE, LUCIA_TEETH)
    } else {
        (JASON_HEAD, JASON_FACE, JASON_TEETH)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaceCatalog {
    entries: Vec<FaceEntry>,
    by_head: HashMap<u32, usize>,
}

impl FaceCatalog {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[FaceEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn by_head(&self, head_hash: u32) -> Option<&FaceEntry> {
        self.by_head.get(&head_hash).and_then(|&i| self.entries.get(i))
    }

    pub fn for_gender(&self, body: Gender) -> Vec<&FaceEntry> {
        self.entries.iter().filter(|e| e.fits_body(body)).collect()
    }

    pub fn count_for_gender(&self, body: Gender) -> usize {
        self.entries.iter().filter(|e| e.fits_body(body)).count()
    }

    pub fn from_entries(entries: Vec<FaceEntry>) -> Self {
        let mut out = Self::default();
        for e in entries {
            if out.entries.len() >= MAX_ENTRIES {
                break;
            }
            if !matches!(e.gender, Gender::Female | Gender::Male) {
                continue;
            }
            if !is_safe_face_pieces(e.owner_model_key, e.head_hash, e.face_part.map(|p| p.0), e.teeth.map(|p| p.0)) {
                continue;
            }
            if out.by_head.contains_key(&e.head_hash) {
                continue;
            }
            let idx = out.entries.len();
            out.by_head.insert(e.head_hash, idx);
            out.entries.push(e);
        }
        out
    }

    /// Parses `catalog-faces.tsv`:
    /// `head_hash | head_var | name | gender(F|M) | rig(fr1|mr1) | source(story|ambient) | resident(base|pack) | owner_model_key | face_part_hash | face_part_var | teeth_hash | skintone_hash | brightness | rgb | preview_key`
    /// Lines starting with `#` or empty lines are skipped; invalid/unsafe rows are ignored cleanly.
    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        for raw in text.lines() {
            let line = raw.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if entries.len() >= MAX_ENTRIES {
                break;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 15 {
                continue;
            }
            let Some(head_hash) = parse_hex_u32(cols[0].trim()) else { continue };
            let head_var = parse_opt_hex_u32(cols[1].trim()).unwrap_or(BASE_VAR);
            let name = FaceSwapSpec::clean_name(cols[2]);
            if name.is_empty() {
                continue;
            }
            let gender = match cols[3].trim() {
                "F" | "f" => Gender::Female,
                "M" | "m" => Gender::Male,
                _ => continue,
            };
            // Only standard adult rigs (`fr1` for female, `mr1` for male) enter the default catalog.
            let rig = cols[4].trim();
            if (gender == Gender::Female && rig != "fr1") || (gender == Gender::Male && rig != "mr1") {
                continue;
            }
            let source = match cols[5].trim() {
                "story" => FaceSource::Story,
                "ambient" => FaceSource::Ambient,
                _ => continue,
            };
            let residency = match cols[6].trim() {
                "base" => FaceResidency::Base,
                "pack" => FaceResidency::Pack,
                _ => continue,
            };
            let owner_model_key = parse_opt_hex_u64(cols[7].trim()).unwrap_or(0);
            let face_part = parse_opt_hex_u32(cols[8].trim())
                .map(|h| (h, parse_opt_hex_u32(cols[9].trim()).unwrap_or(BASE_VAR)));
            let teeth = parse_opt_hex_u32(cols[10].trim()).map(|h| (h, BASE_VAR));
            let skintone = parse_opt_hex_u32(cols[11].trim());
            let brightness = match cols[12].trim() {
                "" | "-" => None,
                s => s.parse::<u8>().ok(),
            };
            let rgb = parse_opt_rgb(cols[13].trim());
            let preview_key = FaceSwapSpec::clean_name(cols[14]);
            if !is_safe_face_pieces(owner_model_key, head_hash, face_part.map(|p| p.0), teeth.map(|p| p.0)) {
                continue;
            }
            entries.push(FaceEntry {
                head_hash,
                head_var,
                name,
                gender,
                source,
                residency,
                owner_model_key,
                face_part,
                teeth,
                skintone,
                brightness,
                rgb,
                preview_key,
            });
        }
        Self::from_entries(entries)
    }
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    (!s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(s, 16).ok())
        .flatten()
}

fn parse_hex_u64(s: &str) -> Option<u64> {
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    (!s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
}

fn parse_opt_hex_u32(s: &str) -> Option<u32> {
    if s.is_empty() || s == "-" || s == "0" || s == "00000000" {
        return None;
    }
    parse_hex_u32(s).filter(|&v| v != 0)
}

fn parse_opt_hex_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s == "-" || s == "0" {
        return None;
    }
    parse_hex_u64(s).filter(|&v| v != 0)
}

fn parse_pair(s: &str) -> Option<(u32, u32)> {
    if let Some((a, b)) = s.split_once(':') {
        Some((parse_hex_u32(a)?, parse_hex_u32(b)?))
    } else {
        Some((parse_hex_u32(s)?, BASE_VAR))
    }
}

fn parse_opt_pair(s: &str) -> Option<Option<(u32, u32)>> {
    if s == "-" {
        Some(None)
    } else {
        Some(Some(parse_pair(s)?))
    }
}

fn parse_opt_rgb(s: &str) -> Option<[u8; 3]> {
    if s.is_empty() || s == "-" {
        return None;
    }
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some([
        u8::from_str_radix(&s[0..2], 16).ok()?,
        u8::from_str_radix(&s[2..4], 16).ok()?,
        u8::from_str_radix(&s[4..6], 16).ok()?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_filters_children_cross_rig_and_stock_leads() {
        let child_head = CHILD_ITEMS[0];
        let tsv = format!(
            "# comment\n\
             5d788b10\t44e21c90\tMandy\tF\tfr1\tstory\tpack\t12345678\taabbccdd\t44e21c90\t-\t-\t182\td8a98a\tface:5d788b10\n\
             0014ef91\t44e21c90\tAmbient Male 01\tM\tmr1\tambient\tbase\t0\t-\t-\t-\t-\t150\tc19070\tface:0014ef91\n\
             {child_head:08x}\t44e21c90\tChild Bad\tF\tfr1\tambient\tbase\t0\t-\t-\t-\t-\t140\tffffff\tface:bad\n\
             {LUCIA_HEAD:08x}\t44e21c90\tLucia Stock\tF\tfr1\tstory\tbase\t0\t-\t-\t-\t-\t160\tffffff\tface:lucia\n\
             deadbeef\t44e21c90\tWrong Rig\tF\tmr1\tambient\tbase\t0\t-\t-\t-\t-\t160\tffffff\tface:bad\n"
        );
        let cat = FaceCatalog::parse(&tsv);
        assert_eq!(cat.len(), 2);
        assert_eq!(cat.count_for_gender(Gender::Female), 1);
        assert_eq!(cat.count_for_gender(Gender::Male), 1);
        let mandy = cat.by_head(0x5d78_8b10).expect("Mandy present");
        assert_eq!(mandy.source, FaceSource::Story);
        assert_eq!(mandy.residency, FaceResidency::Pack);
        assert_eq!(mandy.brightness, Some(182));
        assert_eq!(mandy.rgb, Some([0xd8, 0xa9, 0x8a]));
        assert_eq!(mandy.face_part, Some((0xaabb_ccdd, BASE_VAR)));
    }

    #[test]
    fn spec_payload_round_trips_and_blocks_unsafe_hashes() {
        let spec = FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (0x5d78_8b10, BASE_VAR),
            face_part: Some((0x1111_2222, BASE_VAR)),
            teeth: None,
            name: "Mandy".to_owned(),
            brightness: Some(182),
        };
        let encoded = spec.to_payload();
        assert_eq!(FaceSwapSpec::parse_payload(&encoded), Some(spec));
        let bad = format!("0000000000000000 {:08x}:44e21c90 - - - Bad", CHILD_ITEMS[0]);
        assert!(FaceSwapSpec::parse_payload(&bad).is_none());
        let bad_lead = format!("0000000000000000 {:08x}:44e21c90 - - - Stock", JASON_HEAD);
        assert!(FaceSwapSpec::parse_payload(&bad_lead).is_none());
    }
}
