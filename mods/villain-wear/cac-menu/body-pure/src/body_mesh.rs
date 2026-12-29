//! Modular Body-Mesh Swap pure types, catalog parser, persistence codec, and UI/DLL shared state.
//! Swaps adult same-sex `BODY_UPPERS` (`0x3817_131D`) and/or `BODY_LOWERS` (`0x4492_5BFD`) on a lead
//! wearing their own body, leaving head, face, hair, tattoos, and clothing untouched.

use std::sync::{Mutex, MutexGuard};

/// MetaPed slot hashes touched by Body-Mesh Swap.
pub const BODY_UPPER_SLOT: u32 = 0x3817_131D;
pub const BODY_LOWER_SLOT: u32 = 0x4492_5BFD;
/// Default base variation hash (`BASE`).
pub const BASE_VAR: u32 = 0x44E2_1C90;

/// Lead stock upper/lower body hashes (game build 1.0.2.1): never offered as swap entries.
pub const LUCIA_UPPER: u32 = 0x492E_EE75;
pub const LUCIA_LOWER: u32 = 0x07D2_7AF3;
pub const JASON_UPPER: u32 = 0xB9BA_B173;
pub const JASON_LOWER: u32 = 0x2578_9079;

/// Lead indices (`0` = Lucia, `1` = Jason).
pub const LUCIA: usize = 0;
pub const JASON: usize = 1;

/// Catalog filename beside the mod (`data/` or `data_dir`).
pub const CATALOG_FILE: &str = "villain-wear-body-meshes.tsv";
/// Persisted selection filename beside the mod (`data_dir`).
pub const STATE_FILE: &str = "villain-wear-bodymesh.txt";
/// Upper bound on parsed catalog entries.
pub const MAX_ENTRIES: usize = 1024;

pub fn is_stock_lead_body(item: u32) -> bool {
    matches!(item, LUCIA_UPPER | LUCIA_LOWER | JASON_UPPER | JASON_LOWER)
}

pub fn stock_lead_body(female: bool) -> (u32, u32) {
    if female {
        (LUCIA_UPPER, LUCIA_LOWER)
    } else {
        (JASON_UPPER, JASON_LOWER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyMeshSlot {
    Upper,
    Lower,
}

impl BodyMeshSlot {
    pub fn metaped_slot(self) -> u32 {
        match self {
            BodyMeshSlot::Upper => BODY_UPPER_SLOT,
            BodyMeshSlot::Lower => BODY_LOWER_SLOT,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            BodyMeshSlot::Upper => "upper",
            BodyMeshSlot::Lower => "lower",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyMeshResidency {
    Base,
    Pack,
}

/// One curated adult same-sex body-mesh entry from `villain-wear-body-meshes.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyMeshEntry {
    pub item_hash: u32,
    pub slot: BodyMeshSlot,
    /// `true` = Female (`F`), `false` = Male (`M`).
    pub female: bool,
    pub resident: BodyMeshResidency,
    /// Donor model key for pack-resident meshes (`0` when base-resident with no single pack owner).
    pub owner_model_key: u64,
    /// Measured skin brightness (`0..=255`), when available.
    pub brightness: Option<u8>,
    pub label: String,
}

impl BodyMeshEntry {
    pub fn matches(&self, slot: BodyMeshSlot, female: bool) -> bool {
        self.slot == slot && self.female == female
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BodyMeshCatalog {
    entries: Vec<BodyMeshEntry>,
}

impl BodyMeshCatalog {
    pub const fn empty() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn entries(&self) -> &[BodyMeshEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn by_item(&self, item_hash: u32) -> Option<&BodyMeshEntry> {
        self.entries.iter().find(|e| e.item_hash == item_hash)
    }

    pub fn for_slot_and_sex(&self, slot: BodyMeshSlot, female: bool) -> Vec<&BodyMeshEntry> {
        self.entries.iter().filter(|e| e.matches(slot, female)).collect()
    }

    pub fn count_for_sex(&self, female: bool) -> (usize, usize) {
        let up = self.entries.iter().filter(|e| e.matches(BodyMeshSlot::Upper, female)).count();
        let lo = self.entries.iter().filter(|e| e.matches(BodyMeshSlot::Lower, female)).count();
        (up, lo)
    }

    /// Parses `villain-wear-body-meshes.tsv`:
    /// `item_hash\tslot(upper|lower)\tsex(F|M)\tresident(base|pack)\towner_model_key\tbrightness\tlabel`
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
            if cols.len() < 7 {
                continue;
            }
            let Some(item_hash) = parse_hex_u32(cols[0].trim()).filter(|&h| h != 0 && !is_stock_lead_body(h)) else {
                continue;
            };
            let slot = match cols[1].trim().to_ascii_lowercase().as_str() {
                "upper" => BodyMeshSlot::Upper,
                "lower" => BodyMeshSlot::Lower,
                _ => continue,
            };
            let female = match cols[2].trim() {
                "F" | "f" => true,
                "M" | "m" => false,
                _ => continue,
            };
            let resident = match cols[3].trim().to_ascii_lowercase().as_str() {
                "base" => BodyMeshResidency::Base,
                "pack" => BodyMeshResidency::Pack,
                _ => continue,
            };
            let owner_model_key = parse_opt_hex_u64(cols[4].trim()).unwrap_or(0);
            let brightness = match cols[5].trim() {
                "" | "-" => None,
                s => s.parse::<u8>().ok(),
            };
            let label = clean_label(cols[6]);
            if label.is_empty() {
                continue;
            }
            if entries.iter().any(|e: &BodyMeshEntry| e.item_hash == item_hash) {
                continue;
            }
            entries.push(BodyMeshEntry {
                item_hash,
                slot,
                female,
                resident,
                owner_model_key,
                brightness,
                label,
            });
        }
        Self { entries }
    }
}

/// Active deliberate body-mesh swap for one lead (`(item_hash, owner_model_key)` per slot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BodyMeshSelection {
    pub upper: Option<(u32, u64)>,
    pub lower: Option<(u32, u64)>,
}

impl BodyMeshSelection {
    pub const fn stock() -> Self {
        Self { upper: None, lower: None }
    }

    pub fn is_empty(&self) -> bool {
        self.upper.is_none() && self.lower.is_none()
    }

    pub fn get(&self, slot: BodyMeshSlot) -> Option<(u32, u64)> {
        match slot {
            BodyMeshSlot::Upper => self.upper,
            BodyMeshSlot::Lower => self.lower,
        }
    }

    pub fn set(&mut self, slot: BodyMeshSlot, val: Option<(u32, u64)>) {
        match slot {
            BodyMeshSlot::Upper => self.upper = val,
            BodyMeshSlot::Lower => self.lower = val,
        }
    }

    pub fn contains_item(&self, item: u32) -> bool {
        item != 0
            && (self.upper.is_some_and(|(h, _)| h == item) || self.lower.is_some_and(|(h, _)| h == item))
    }

    pub fn item_hashes(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(2);
        if let Some((u, _)) = self.upper {
            if u != 0 {
                out.push(u);
            }
        }
        if let Some((l, _)) = self.lower {
            if l != 0 && !out.contains(&l) {
                out.push(l);
            }
        }
        out
    }
}

/// Change requested by the UI (`body_panel.rs`) for the DLL tick (`src/body_mesh.rs`) to commit and apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyMeshChange {
    Set {
        lead: usize,
        slot: BodyMeshSlot,
        item: Option<(u32, u64)>,
    },
    ResetStock {
        lead: usize,
    },
}

/// Shared state between `cac-ui` (`body_panel.rs`) and `villain-wear` (`src/body_mesh.rs`).
pub struct SharedBodyMesh {
    pub catalog: BodyMeshCatalog,
    pub selected: [BodyMeshSelection; 2],
    pub pending_change: Option<BodyMeshChange>,
    pub rev: u64,
}

static SHARED: Mutex<SharedBodyMesh> = Mutex::new(SharedBodyMesh {
    catalog: BodyMeshCatalog::empty(),
    selected: [BodyMeshSelection::stock(), BodyMeshSelection::stock()],
    pending_change: None,
    rev: 0,
});

/// Locks the shared Body-Mesh Swap state.
pub fn lock() -> MutexGuard<'static, SharedBodyMesh> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

/// True when the Body Mesh catalog has at least one entry for `female`.
pub fn available_for_sex(female: bool) -> bool {
    let g = lock();
    let (up, lo) = g.catalog.count_for_sex(female);
    up > 0 || lo > 0
}

/// Resolves the display label for lead `lead`'s selected `slot` (`"Stock"` when none is active).
pub fn selected_label(g: &SharedBodyMesh, lead: usize, slot: BodyMeshSlot) -> String {
    let Some(sel) = g.selected.get(lead).and_then(|s| s.get(slot)) else {
        return "Stock".to_string();
    };
    g.catalog
        .by_item(sel.0)
        .map(|e| e.label.clone())
        .unwrap_or_else(|| format!("{:08x}", sel.0))
}

/// UI: sets `lead`'s `slot` to `item` (strictly validating same-sex catalog membership if `Some`).
pub fn ui_set(lead: usize, slot: BodyMeshSlot, item: Option<(u32, u64)>) -> bool {
    if lead >= 2 {
        return false;
    }
    let female = lead == LUCIA;
    let mut g = lock();
    if let Some((h, _)) = item {
        let Some(entry) = g.catalog.by_item(h) else {
            return false;
        };
        if !entry.matches(slot, female) {
            return false;
        }
    }
    if g.selected[lead].get(slot) == item {
        return false;
    }
    g.selected[lead].set(slot, item);
    g.pending_change = Some(BodyMeshChange::Set { lead, slot, item });
    g.rev = g.rev.wrapping_add(1);
    true
}

/// UI: steps `lead`'s `slot` picker by `dir` (`+1` next, `-1` prev) across `[Stock, ...same-sex entries]`.
pub fn ui_cycle(lead: usize, slot: BodyMeshSlot, dir: i32) -> bool {
    if lead >= 2 || dir == 0 {
        return false;
    }
    let female = lead == LUCIA;
    let mut g = lock();
    let list: Vec<(u32, u64)> = g
        .catalog
        .for_slot_and_sex(slot, female)
        .into_iter()
        .map(|e| (e.item_hash, e.owner_model_key))
        .collect();
    if list.is_empty() {
        return false;
    }
    let cur = g.selected[lead].get(slot);
    // Index 0 = Stock (`None`); indices 1..=list.len() = catalog entries.
    let total = list.len() + 1;
    let cur_idx = match cur {
        None => 0usize,
        Some((h, _)) => list.iter().position(|&(ih, _)| ih == h).map_or(0, |i| i + 1),
    };
    let next_idx = if dir > 0 {
        (cur_idx + 1) % total
    } else {
        (cur_idx + total - 1) % total
    };
    let next = if next_idx == 0 { None } else { Some(list[next_idx - 1]) };
    if cur == next {
        return false;
    }
    g.selected[lead].set(slot, next);
    g.pending_change = Some(BodyMeshChange::Set { lead, slot, item: next });
    g.rev = g.rev.wrapping_add(1);
    true
}

/// UI: resets both `upper` and `lower` of `lead` back to Stock Body.
pub fn ui_reset_stock(lead: usize) -> bool {
    if lead >= 2 {
        return false;
    }
    let mut g = lock();
    let had = !g.selected[lead].is_empty();
    g.selected[lead] = BodyMeshSelection::stock();
    g.pending_change = Some(BodyMeshChange::ResetStock { lead });
    g.rev = g.rev.wrapping_add(1);
    had
}

// ------------------------------------------------------------------------------------------ persistence

pub fn encode_state(leads: &[BodyMeshSelection; 2]) -> String {
    let mut out = String::from("# Villain Wear Body-Mesh Swap\n");
    for (idx, tag) in [(LUCIA, "lucia"), (JASON, "jason")] {
        if let Some((item, owner)) = leads[idx].upper {
            out.push_str(&format!("{tag}_upper = {item:08x} {owner:016x}\n"));
        }
        if let Some((item, owner)) = leads[idx].lower {
            out.push_str(&format!("{tag}_lower = {item:08x} {owner:016x}\n"));
        }
    }
    out
}

pub fn parse_state(text: &str) -> [BodyMeshSelection; 2] {
    let mut out = [BodyMeshSelection::stock(), BodyMeshSelection::stock()];
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let mut parts = v.split_whitespace();
        let Some(item) = parts.next().and_then(parse_hex_u32).filter(|&h| h != 0 && !is_stock_lead_body(h)) else {
            continue;
        };
        let owner = parts.next().and_then(parse_opt_hex_u64).unwrap_or(0);
        match k.as_str() {
            "lucia_upper" => out[LUCIA].upper = Some((item, owner)),
            "lucia_lower" => out[LUCIA].lower = Some((item, owner)),
            "jason_upper" => out[JASON].upper = Some((item, owner)),
            "jason_lower" => out[JASON].lower = Some((item, owner)),
            _ => {}
        }
    }
    out
}

fn clean_label(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    (!s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(s, 16).ok())
        .flatten()
}

fn parse_opt_hex_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s == "-" || s == "0" {
        return None;
    }
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    (!s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u64::from_str_radix(s, 16).ok())
        .flatten()
        .filter(|&v| v != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TSV: &str = "\
# comment
733367a8\tupper\tM\tpack\t78b26fde46360cd8\t148\tCal (Smooth Male)
3799c88d\tupper\tM\tbase\t0000000000000000\t140\tSmooth Male (Base)
53a75c53\tlower\tM\tpack\t78b26fde46360cd8\t146\tCal Legs
806b7d17\tupper\tF\tpack\t95460bfdb3907738\t149\tMandy (Slim)
2d338191\tlower\tF\tpack\t95460bfdb3907738\t146\tMandy Legs
492eee75\tupper\tF\tbase\t0000000000000000\t129\tStock Lucia Ignored
b9bab173\tupper\tM\tbase\t0000000000000000\t141\tStock Jason Ignored
";

    #[test]
    fn parse_filters_stock_leads_and_separates_sex_and_slot() {
        let cat = BodyMeshCatalog::parse(SAMPLE_TSV);
        assert_eq!(cat.len(), 5, "stock lead upper/lower hashes are rejected");
        assert_eq!(cat.count_for_sex(true), (1, 1));
        assert_eq!(cat.count_for_sex(false), (2, 1));
        let cal = cat.by_item(0x7333_67a8).expect("Cal upper present");
        assert_eq!(cal.slot, BodyMeshSlot::Upper);
        assert!(!cal.female);
        assert_eq!(cal.resident, BodyMeshResidency::Pack);
        assert_eq!(cal.owner_model_key, 0x78b2_6fde_4636_0cd8);
        assert_eq!(cal.brightness, Some(148));
    }

    #[test]
    fn ui_cycle_and_reset_respect_same_sex_filtering() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut s = lock();
            s.catalog = BodyMeshCatalog::parse(SAMPLE_TSV);
            s.selected = [BodyMeshSelection::stock(), BodyMeshSelection::stock()];
            s.pending_change = None;
        }
        // Cross-sex set is refused (Cal male torso on Lucia).
        assert!(!ui_set(LUCIA, BodyMeshSlot::Upper, Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8))));
        // Same-sex cycle on Jason steps through Stock -> Cal -> Smooth Male -> Stock.
        assert!(ui_cycle(JASON, BodyMeshSlot::Upper, 1));
        assert_eq!(lock().selected[JASON].upper, Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8)));
        assert!(ui_cycle(JASON, BodyMeshSlot::Upper, 1));
        assert_eq!(lock().selected[JASON].upper, Some((0x3799_c88d, 0)));
        assert!(ui_cycle(JASON, BodyMeshSlot::Upper, 1));
        assert_eq!(lock().selected[JASON].upper, None);
        // Step backwards wraps to last male upper.
        assert!(ui_cycle(JASON, BodyMeshSlot::Upper, -1));
        assert_eq!(lock().selected[JASON].upper, Some((0x3799_c88d, 0)));
        // Reset Stock clears selection and queues ResetStock.
        assert!(ui_reset_stock(JASON));
        assert!(lock().selected[JASON].is_empty());
        assert_eq!(lock().pending_change, Some(BodyMeshChange::ResetStock { lead: JASON }));
    }

    #[test]
    fn persistence_round_trips_and_drops_stock_lead_hashes() {
        let mut leads = [BodyMeshSelection::stock(), BodyMeshSelection::stock()];
        leads[LUCIA].upper = Some((0x806b_7d17, 0x9546_0bfd_b390_7738));
        leads[JASON].upper = Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8));
        leads[JASON].lower = Some((0x53a7_5c53, 0x78b2_6fde_4636_0cd8));
        let text = encode_state(&leads);
        assert_eq!(parse_state(&text), leads);
        let with_stock = "lucia_upper = 492eee75 0000000000000000\njason_lower = 25789079 0000000000000000\n";
        assert_eq!(parse_state(with_stock), [BodyMeshSelection::stock(), BodyMeshSelection::stock()]);
    }
}
