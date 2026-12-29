//! Modular Body-Mesh Swap runtime state, catalog loader, donor pack pinning,
//! outfit overlay/beneath helpers, persistence, and bounded post-load late-apply retry.
//!
//! Swaps ONLY `BODY_UPPERS` (`0x3817_131D`) and/or `BODY_LOWERS` (`0x4492_5BFD`) with curated
//! adult same-sex body meshes on a lead wearing their own body (never on a Protagonist-Swap full
//! model), leaving head, face, hair, brows, lashes, makeup, tattoos, and clothes untouched.

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::Mutex;

use cac_body_pure::body_mesh::{
    self as bm, is_stock_lead_body, stock_lead_body, BodyMeshCatalog, BodyMeshChange, BodyMeshResidency,
    BodyMeshSelection, BodyMeshSlot, BASE_VAR, BODY_LOWER_SLOT, BODY_UPPER_SLOT, JASON, JASON_LOWER, JASON_UPPER,
    LUCIA, LUCIA_LOWER, LUCIA_UPPER,
};
use cac_core::minor_facts::{CHILD_ITEMS, CHILD_MODELS};
use cac_core::people_facts::{BODY_LOWER, BODY_UPPER};

use crate::live::ProcMem;
use crate::preview_copy::{base, now_ms, player};
use crate::probe_logic as pl;

/// Embedded curated adult body-mesh catalog fallback.
pub const BUILTIN_TSV: &str = include_str!("../data/villain-wear-body-meshes.tsv");

/// Maximum bounded late-apply retries per `(ped, who, load_gen, body_gen)` tuple.
pub const LATE_APPLY_MAX: u8 = 3;
/// Cooldown between late-apply retries (ms).
const LATE_APPLY_GAP_MS: u64 = 1_500;
/// Sustained `already_worn` hold required before resetting `LateApplyState.tries`.
const LATE_APPLY_STABLE_MS: u64 = 8_000;

/// Bumped on every Body-Mesh Swap change so `pswap::wears` and `skin_tone` react immediately.
pub static BODY_MESH_GEN: AtomicU64 = AtomicU64::new(0);

static LOAD_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_TICK_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LateApplyState {
    key: (usize, usize, u64, u64),
    tries: u8,
    next_ms: u64,
    stable_since: Option<u64>,
}

impl LateApplyState {
    fn step(
        &mut self,
        ped: usize,
        who: usize,
        load_gen: u64,
        body_gen: u64,
        already_worn: bool,
        now: u64,
    ) -> bool {
        let key = (ped, who, load_gen, body_gen);
        if self.key != key {
            self.key = key;
            self.tries = 0;
            self.next_ms = 0;
            self.stable_since = None;
        }
        if already_worn {
            let since = *self.stable_since.get_or_insert(now);
            if now.saturating_sub(since) >= LATE_APPLY_STABLE_MS {
                self.tries = 0;
            }
            return false;
        }
        self.stable_since = None;
        if self.tries >= LATE_APPLY_MAX || now < self.next_ms {
            return false;
        }
        self.tries += 1;
        self.next_ms = now.saturating_add(LATE_APPLY_GAP_MS);
        true
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

struct LeadBodyState {
    committed: BodyMeshSelection,
    /// Recently cleared/replaced items so `overlay_body_mesh` scrubs stale swapped pieces back to stock.
    last_cleared: BodyMeshSelection,
    pending_pack: [Option<u64>; 2],
    pack_ready: bool,
    late: LateApplyState,
}

impl LeadBodyState {
    const fn new() -> Self {
        Self {
            committed: BodyMeshSelection::stock(),
            last_cleared: BodyMeshSelection::stock(),
            pending_pack: [None, None],
            pack_ready: true,
            late: LateApplyState { key: (0, 0, 0, 0), tries: 0, next_ms: 0, stable_since: None },
        }
    }
}

struct State {
    loaded: bool,
    leads: [LeadBodyState; 2],
}

impl State {
    const fn new() -> Self {
        Self {
            loaded: false,
            leads: [LeadBodyState::new(), LeadBodyState::new()],
        }
    }
}

static ST: Mutex<State> = Mutex::new(State::new());

/// Resolves a lead index (`0` = Lucia, `1` = Jason) from a protagonist model key.
pub fn lead_of_model(model: u64) -> Option<usize> {
    match model {
        cac_core::LUCIA_KEY => Some(LUCIA),
        cac_core::JASON_KEY => Some(JASON),
        _ => None,
    }
}

/// True when lead `who` is on their own body (NOT Protagonist Swap full model, NOT `model_swap`,
/// and NOT external Protagonist Swap).
pub fn lead_on_own_body(who: usize) -> bool {
    if who >= 2 {
        return false;
    }
    if crate::data_files::external_swap() || crate::model_swap::playing_other() {
        return false;
    }
    if crate::pswap::wears::lead_wears_other(who) {
        return false;
    }
    if crate::pswap::settings::character(who).key != 0 && !crate::pswap::settings::restore() {
        return false;
    }
    true
}

/// Hard safety gate: rejects children, stock lead upper/lower hashes, zero hashes, and cross-sex entries.
pub fn is_safe_item_for_lead(who: usize, slot: BodyMeshSlot, item: u32, owner_model: u64) -> bool {
    if who >= 2 || item == 0 || is_stock_lead_body(item) {
        return false;
    }
    if CHILD_ITEMS.binary_search(&item).is_ok() {
        return false;
    }
    if owner_model != 0 && CHILD_MODELS.binary_search(&owner_model).is_ok() {
        return false;
    }
    let female = who == LUCIA;
    let shared = bm::lock();
    if !shared.catalog.is_empty() {
        match shared.catalog.by_item(item) {
            Some(entry) => entry.matches(slot, female),
            None => false,
        }
    } else {
        true
    }
}

fn load_catalog_text() -> String {
    crate::beside_read(bm::CATALOG_FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .filter(|t| !t.trim().is_empty() && t.len() <= 512 * 1024)
        .unwrap_or_else(|| BUILTIN_TSV.to_owned())
}

fn ensure_catalog_loaded() {
    let mut shared = bm::lock();
    if !shared.catalog.is_empty() {
        return;
    }
    let text = load_catalog_text();
    let cat = BodyMeshCatalog::parse(&text);
    let (fu, fl) = cat.count_for_sex(true);
    let (mu, ml) = cat.count_for_sex(false);
    crate::log(&format!(
        "body_mesh: loaded {} entries (F: {fu} upper / {fl} lower, M: {mu} upper / {ml} lower)",
        cat.len()
    ));
    shared.catalog = cat;
}

fn ensure_loaded_locked(st: &mut State) {
    if st.loaded {
        return;
    }
    st.loaded = true;
    ensure_catalog_loaded();
    let Some(text) = crate::beside(bm::STATE_FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .filter(|t| t.len() <= 64 * 1024)
    else {
        return;
    };
    let parsed = bm::parse_state(&text);
    for who in 0..2 {
        let mut clean = BodyMeshSelection::stock();
        if let Some((u, owner)) = parsed[who].upper {
            if is_safe_item_for_lead(who, BodyMeshSlot::Upper, u, owner) {
                let eff_owner = bm::lock().catalog.by_item(u).map_or(owner, |e| e.owner_model_key);
                clean.upper = Some((u, eff_owner));
            }
        }
        if let Some((l, owner)) = parsed[who].lower {
            if is_safe_item_for_lead(who, BodyMeshSlot::Lower, l, owner) {
                let eff_owner = bm::lock().catalog.by_item(l).map_or(owner, |e| e.owner_model_key);
                clean.lower = Some((l, eff_owner));
            }
        }
        st.leads[who].committed = clean;
        st.leads[who].pending_pack = [
            clean.upper.and_then(|(_, o)| (o != 0).then_some(o)),
            clean.lower.and_then(|(_, o)| (o != 0).then_some(o)),
        ];
    }
    {
        let mut shared = bm::lock();
        shared.selected = [st.leads[LUCIA].committed, st.leads[JASON].committed];
    }
    crate::log(&format!(
        "body_mesh: loaded state (lucia={:?}, jason={:?})",
        st.leads[LUCIA].committed, st.leads[JASON].committed
    ));
}

pub fn ensure_loaded() {
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
}

fn save_locked(st: &State) {
    if crate::beside(bm::STATE_FILE).is_none() {
        return;
    }
    let text = bm::encode_state(&[st.leads[LUCIA].committed, st.leads[JASON].committed]);
    let ok = crate::write_beside_atomic(bm::STATE_FILE, &text);
    crate::log(&format!("body_mesh: saved {} (ok={ok})", bm::STATE_FILE));
}

// ------------------------------------------------------------------------------------------ pack residency & pinning

fn item_known_in_metaped(b: usize, item: u32) -> bool {
    if b == 0 || item == 0 {
        return false;
    }
    (0..2u8).any(|t| pl::metaped_lookup(&ProcMem, b, t, item).is_ok_and(|l| l.fits()))
}

fn entry_needs_pack(item: u32, owner: u64) -> bool {
    if owner == 0 {
        return false;
    }
    bm::lock()
        .catalog
        .by_item(item)
        .is_none_or(|e| e.resident == BodyMeshResidency::Pack)
}

fn register_pack_owner_if_needed(item: u32, owner: u64) {
    let b = base();
    if owner == 0 || b == 0 {
        return;
    }
    let owners = crate::pack_hold::owners();
    if !owners.contains_key(&item) {
        let label = bm::lock()
            .catalog
            .by_item(item)
            .map(|e| e.label.clone())
            .unwrap_or_else(|| format!("body_{item:08x}"));
        crate::pack_hold::learn(owner, &label, [item], |_| false);
    }
}

fn sync_pack_pins(st: &mut State, who: usize) {
    let sel = st.leads[who].committed;
    for (slot_idx, pair) in [sel.upper, sel.lower].into_iter().enumerate() {
        let desired = pair.and_then(|(item, owner)| {
            if !entry_needs_pack(item, owner) {
                return None;
            }
            register_pack_owner_if_needed(item, owner);
            crate::pack_hold::note_needed([item]);
            Some(owner)
        });
        st.leads[who].pending_pack[slot_idx] = desired;
    }
    st.leads[who].pack_ready = base() == 0 || is_selection_pack_ready(sel);
}

fn is_selection_pack_ready(sel: BodyMeshSelection) -> bool {
    let b = base();
    if b == 0 {
        return true;
    }
    for pair in [sel.upper, sel.lower].into_iter().flatten() {
        let (item, owner) = pair;
        if item_known_in_metaped(b, item) {
            continue;
        }
        if !entry_needs_pack(item, owner) {
            return false;
        }
        if crate::pack_hold::any_loading(&[item]) || !item_known_in_metaped(b, item) {
            return false;
        }
    }
    true
}

fn bump_gen_and_notify() {
    BODY_MESH_GEN.fetch_add(1, AcqRel);
    crate::pswap::wears::invalidate_face_caches();
    crate::skin_tone::notify_face_swap();
    crate::probe_logic::MAT_OVERRIDE_DIRTY.store(true, Relaxed);
    if crate::preview_copy::WANT.load(Relaxed) {
        crate::probe_logic::push_takeover_cmd(crate::probe_logic::TakeoverCmd::Rebase);
    }
}

/// Drains any pending UI selection change from `cac_body_pure::body_mesh` and applies it immediately
/// (updating `ST`, persisting, pinning packs, bumping `BODY_MESH_GEN`, and pushing `TakeoverCmd::Rebase`).
/// Returns `true` when a change was drained and applied.
pub fn apply_pending_ui_change() -> bool {
    let pending = bm::lock().pending_change.take();
    let Some(change) = pending else { return false };
    match change {
        BodyMeshChange::Set { lead, slot, item } => set_slot(lead, slot, item),
        BodyMeshChange::ResetStock { lead } => reset_stock(lead),
    }
    true
}

/// Persists the current committed Body-Mesh selections to `villain-wear-bodymesh.txt`.
pub fn save_now() {
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    save_locked(&st);
}

// ------------------------------------------------------------------------------------------ public API

pub fn active_for(who: usize) -> BodyMeshSelection {
    if who >= 2 {
        return BodyMeshSelection::stock();
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.leads[who].committed
}

pub fn active_for_nonblocking(who: usize) -> BodyMeshSelection {
    if who >= 2 {
        return BodyMeshSelection::stock();
    }
    let Ok(st) = ST.try_lock() else {
        return BodyMeshSelection::stock();
    };
    st.leads[who].committed
}

pub fn set_slot(who: usize, slot: BodyMeshSlot, val: Option<(u32, u64)>) {
    if who >= 2 {
        return;
    }
    ensure_catalog_loaded();
    let clean = val.filter(|&(item, owner)| is_safe_item_for_lead(who, slot, item, owner));
    if val.is_some() && clean.is_none() {
        return;
    }
    let changed = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let prev = st.leads[who].committed.get(slot);
        if prev == clean {
            false
        } else {
            if prev.is_some() {
                st.leads[who].last_cleared.set(slot, prev);
            }
            st.leads[who].committed.set(slot, clean);
            st.leads[who].late.reset();
            sync_pack_pins(&mut st, who);
            save_locked(&st);
            let mut shared = bm::lock();
            shared.selected[who] = st.leads[who].committed;
            true
        }
    };
    if changed {
        crate::preview_copy::invalidate_parked();
        bump_gen_and_notify();
    }
}

pub fn reset_stock(who: usize) {
    if who >= 2 {
        return;
    }
    let changed = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let prev = st.leads[who].committed;
        if prev.is_empty() {
            false
        } else {
            if prev.upper.is_some() {
                st.leads[who].last_cleared.upper = prev.upper;
            }
            if prev.lower.is_some() {
                st.leads[who].last_cleared.lower = prev.lower;
            }
            st.leads[who].committed = BodyMeshSelection::stock();
            st.leads[who].late.reset();
            sync_pack_pins(&mut st, who);
            save_locked(&st);
            let mut shared = bm::lock();
            shared.selected[who] = BodyMeshSelection::stock();
            true
        }
    };
    if changed {
        crate::preview_copy::invalidate_parked();
        bump_gen_and_notify();
    }
}

// ------------------------------------------------------------------------------------------ overlay & beneath

fn default_slot_of(item: u32) -> Option<u32> {
    crate::story_body_logic::part_slot(item)
        .or_else(|| pl::known_slot(item))
        .or_else(|| crate::pswap::registry::slot_of(item))
}

fn replace_slot_pair(items: &mut Vec<(u32, u32)>, new_pair: (u32, u32), matches_slot: impl Fn(u32) -> bool) {
    let mut replaced = false;
    let mut out = Vec::with_capacity(items.len() + 1);
    for &(id, var) in items.iter() {
        if matches_slot(id) {
            if !replaced {
                out.push(new_pair);
                replaced = true;
            }
        } else {
            out.push((id, var));
        }
    }
    if !replaced {
        out.push(new_pair);
    }
    *items = out;
}

/// Pure beneath transform on `(item, var)` pairs: swaps active deliberate upper/lower body meshes back
/// to the lead's stock `(upper, lower)` so body-health guardrails see a healthy lead body.
pub fn beneath_with(who: usize, sel: BodyMeshSelection, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    if who >= 2 || sel.is_empty() {
        return items.to_vec();
    }
    let (stock_upper, stock_lower) = stock_lead_body(who == LUCIA);
    let mut out = Vec::with_capacity(items.len());
    for &(id, var) in items {
        let mapped = if sel.upper.is_some_and(|(u, _)| u == id) {
            (stock_upper, BASE_VAR)
        } else if sel.lower.is_some_and(|(l, _)| l == id) {
            (stock_lower, BASE_VAR)
        } else {
            (id, var)
        };
        if !out.iter().any(|(i, _)| *i == mapped.0) {
            out.push(mapped);
        }
    }
    out
}

/// Pure beneath transform on item IDs.
pub fn beneath_ids_with(who: usize, sel: BodyMeshSelection, ids: &[u32]) -> Vec<u32> {
    if who >= 2 || sel.is_empty() {
        return ids.to_vec();
    }
    let (stock_upper, stock_lower) = stock_lead_body(who == LUCIA);
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        let mapped = if sel.upper.is_some_and(|(u, _)| u == id) {
            stock_upper
        } else if sel.lower.is_some_and(|(l, _)| l == id) {
            stock_lower
        } else {
            id
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

pub fn beneath(who: usize, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let sel = active_for_nonblocking(who);
    if sel.is_empty() {
        return items.to_vec();
    }
    beneath_with(who, sel, items)
}

pub fn beneath_ids(who: usize, ids: &[u32]) -> Vec<u32> {
    let sel = active_for_nonblocking(who);
    if sel.is_empty() {
        return ids.to_vec();
    }
    beneath_ids_with(who, sel, ids)
}

/// Pure body-mesh overlay: scrubs cleared stale pieces back to stock, then replaces `BODY_UPPERS` and/or
/// `BODY_LOWERS` when active in `sel`, leaving head, face, hair, tattoos, and clothing untouched.
pub fn overlay_body_mesh_with(
    who: usize,
    active: BodyMeshSelection,
    last_cleared: BodyMeshSelection,
    items: &mut Vec<(u32, u32)>,
    slot_of: &dyn Fn(u32) -> Option<u32>,
) {
    if who >= 2 {
        return;
    }
    // Scrub any recently cleared/replaced swapped piece back to stock first.
    let mut scrub = BodyMeshSelection::stock();
    if last_cleared.upper.is_some() && last_cleared.upper != active.upper {
        scrub.upper = last_cleared.upper;
    }
    if last_cleared.lower.is_some() && last_cleared.lower != active.lower {
        scrub.lower = last_cleared.lower;
    }
    if !scrub.is_empty() {
        *items = beneath_with(who, scrub, items);
    }
    let (stock_upper, stock_lower) = stock_lead_body(who == LUCIA);
    if let Some((u, _)) = active.upper {
        replace_slot_pair(items, (u, BASE_VAR), |id| {
            id == stock_upper
                || id == LUCIA_UPPER
                || id == JASON_UPPER
                || BODY_UPPER.binary_search(&id).is_ok()
                || slot_of(id) == Some(BODY_UPPER_SLOT)
        });
    }
    if let Some((l, _)) = active.lower {
        replace_slot_pair(items, (l, BASE_VAR), |id| {
            id == stock_lower
                || id == LUCIA_LOWER
                || id == JASON_LOWER
                || BODY_LOWER.binary_search(&id).is_ok()
                || slot_of(id) == Some(BODY_LOWER_SLOT)
        });
    }
}

fn overlay_state_for(who: usize, blocking: bool) -> (BodyMeshSelection, BodyMeshSelection) {
    if who >= 2 {
        return (BodyMeshSelection::stock(), BodyMeshSelection::stock());
    }
    if blocking {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        (st.leads[who].committed, st.leads[who].last_cleared)
    } else {
        let Ok(st) = ST.try_lock() else {
            return (BodyMeshSelection::stock(), BodyMeshSelection::stock());
        };
        (st.leads[who].committed, st.leads[who].last_cleared)
    }
}

pub fn overlay_body_mesh(who: usize, items: &mut Vec<(u32, u32)>) {
    let (active, cleared) = overlay_state_for(who, true);
    if active.is_empty() && cleared.is_empty() {
        return;
    }
    overlay_body_mesh_with(who, active, cleared, items, &default_slot_of);
}

pub fn overlay_body_mesh_nonblocking(who: usize, items: &mut Vec<(u32, u32)>) {
    let (active, cleared) = overlay_state_for(who, false);
    if active.is_empty() && cleared.is_empty() {
        return;
    }
    overlay_body_mesh_with(who, active, cleared, items, &default_slot_of);
}

pub fn overlay_body_mesh_ids(who: usize, items: &mut Vec<u32>, vars: &mut Vec<(u32, u32)>) {
    let (active, cleared) = overlay_state_for(who, false);
    if active.is_empty() && cleared.is_empty() {
        return;
    }
    let mut pairs: Vec<(u32, u32)> = items
        .iter()
        .map(|&id| {
            let var = vars.iter().find(|(i, _)| *i == id).map_or(BASE_VAR, |(_, v)| *v);
            (id, var)
        })
        .collect();
    overlay_body_mesh_with(who, active, cleared, &mut pairs, &default_slot_of);
    *items = pairs.iter().map(|p| p.0).collect();
    vars.retain(|(i, _)| items.contains(i));
    let (stock_upper, stock_lower) = stock_lead_body(who == LUCIA);
    for &(id, var) in &pairs {
        let write_var = active.contains_item(id)
            || (!cleared.is_empty() && (id == stock_upper || id == stock_lower));
        if write_var && var != 0 {
            if let Some(slot) = vars.iter_mut().find(|(i, _)| *i == id) {
                slot.1 = var;
            } else {
                vars.push((id, var));
            }
        }
    }
}

pub fn is_active_body_item(who: usize, item: u32) -> bool {
    if who >= 2 || item == 0 {
        return false;
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.leads[who].committed.contains_item(item)
}

pub fn is_active_body_item_nonblocking(who: usize, item: u32) -> bool {
    if who >= 2 || item == 0 {
        return false;
    }
    let Ok(st) = ST.try_lock() else { return false };
    st.leads[who].committed.contains_item(item)
}

pub fn is_any_active_body_item(item: u32) -> bool {
    is_active_body_item_nonblocking(LUCIA, item) || is_active_body_item_nonblocking(JASON, item)
}

pub fn is_last_cleared_item_nonblocking(item: u32) -> bool {
    if item == 0 {
        return false;
    }
    let Ok(st) = ST.try_lock() else { return false };
    st.leads.iter().any(|l| l.last_cleared.contains_item(item))
}

// ------------------------------------------------------------------------------------------ save-load & script tick

pub fn on_save_load() {
    LOAD_GEN.fetch_add(1, AcqRel);
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    for who in 0..2 {
        st.leads[who].late.reset();
        st.leads[who].pending_pack = [None, None];
    }
}

/// Script-thread tick: loads catalog + state, drains UI `pending_change` from `cac_body_pure::body_mesh`,
/// pins pack owners via `pack_hold`, and runs bounded post-load late-apply on the live player ped.
pub fn tick() {
    let seq = crate::script_host::tick_seq();
    if seq != 0 && LAST_TICK_SEQ.swap(seq, AcqRel) == seq {
        return;
    }
    ensure_loaded();

    // Drain any UI selection change from `body_panel.rs`.
    let _ = apply_pending_ui_change();

    let b = base();
    if b == 0 || crate::vise_link::save_loading(b) {
        return;
    }

    let (committed, cleared, waiting_ready) = {
        let st = ST.lock().unwrap_or_else(|e| e.into_inner());
        (
            [st.leads[LUCIA].committed, st.leads[JASON].committed],
            [st.leads[LUCIA].last_cleared, st.leads[JASON].last_cleared],
            [!st.leads[LUCIA].pack_ready, !st.leads[JASON].pack_ready],
        )
    };

    // Unconditionally keep pack-resident active body meshes pinned via `pack_hold` even after
    // `item_known_in_metaped` becomes true so `DROP_MS` (30 s) never evicts the donor pack.
    for sel in &committed {
        for (item, owner) in [sel.upper, sel.lower].into_iter().flatten() {
            if entry_needs_pack(item, owner) {
                register_pack_owner_if_needed(item, owner);
                crate::pack_hold::note_needed([item]);
            }
        }
    }

    // Re-trigger Studio refresh the moment a pending donor body-mesh pack finishes streaming in.
    let mut became_ready = false;
    for who in 0..2 {
        if waiting_ready[who] && is_selection_pack_ready(committed[who]) {
            if let Ok(mut st) = ST.try_lock() {
                if st.leads[who].committed == committed[who] && !st.leads[who].pack_ready {
                    st.leads[who].pack_ready = true;
                    became_ready = true;
                }
            }
        }
    }
    if became_ready {
        BODY_MESH_GEN.fetch_add(1, AcqRel);
        crate::pswap::wears::invalidate_face_caches();
        crate::skin_tone::notify_face_swap();
        crate::probe_logic::MAT_OVERRIDE_DIRTY.store(true, Relaxed);
    }

    // Bounded late-apply on the live player ped outside Studio / cutscenes / loads.
    if crate::preview_copy::WANT.load(Relaxed)
        || crate::vise_link::cutscene_playing()
        || crate::player_wear::busy()
        || crate::story_body::busy()
        || crate::model_swap::busy()
    {
        return;
    }
    let Some(me) = player() else { return };
    if crate::player_wear::blocked(me).is_some() {
        return;
    }
    let pr = pl::read_player(&ProcMem, b);
    if pr.ped == 0 {
        return;
    }
    let Some(model) = pr.model_key else { return };
    let Some(who) = lead_of_model(model) else { return };
    if !lead_on_own_body(who) {
        return;
    }
    let Some(meta) = pr.meta else { return };
    let Ok((worn, _)) = pl::read_worn(&ProcMem, meta) else { return };
    if worn.len() < 8 {
        return;
    }

    let sel = committed[who];
    let old = cleared[who];
    let (already_worn, label) = if !sel.is_empty() {
        if !is_selection_pack_ready(sel) {
            return;
        }
        let up_ok = sel.upper.is_none_or(|(u, _)| worn.iter().any(|w| w.item == u));
        let lo_ok = sel.lower.is_none_or(|(l, _)| worn.iter().any(|w| w.item == l));
        (up_ok && lo_ok, format!("upper={:?} lower={:?}", sel.upper.map(|x| x.0), sel.lower.map(|x| x.0)))
    } else if !old.is_empty() {
        let stale_on = worn.iter().any(|w| old.contains_item(w.item));
        if !stale_on {
            if let Ok(mut st) = ST.try_lock() {
                st.leads[who].last_cleared = BodyMeshSelection::stock();
            }
            return;
        }
        (false, "stock body (clearing previous body mesh)".to_string())
    } else {
        return;
    };

    let load_gen = LOAD_GEN.load(Acquire);
    let body_gen = BODY_MESH_GEN.load(Acquire);
    let now = now_ms();
    let should_apply = {
        let Ok(mut st) = ST.try_lock() else { return };
        if already_worn {
            st.leads[who].last_cleared = BodyMeshSelection::stock();
        }
        st.leads[who].late.step(pr.ped, who, load_gen, body_gen, already_worn, now)
    };
    if should_apply {
        crate::log(&format!("body_mesh: late-applying {label} on lead {who}"));
        crate::player_wear::request_face_swap_reapply();
    }
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_test_state() {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        *st = State::new();
        st.loaded = true;
        drop(st);
        let mut shared = bm::lock();
        shared.catalog = BodyMeshCatalog::parse(BUILTIN_TSV);
        shared.selected = [BodyMeshSelection::stock(), BodyMeshSelection::stock()];
        shared.pending_change = None;
    }

    #[test]
    fn builtin_tsv_is_valid_adults_only_and_contains_expected_builds() {
        let cat = BodyMeshCatalog::parse(BUILTIN_TSV);
        assert!(!cat.is_empty(), "builtin catalog must be non-empty");
        let (fu, fl) = cat.count_for_sex(true);
        let (mu, ml) = cat.count_for_sex(false);
        assert!(fu >= 10 && fl >= 10, "curated female upper/lower builds present: {fu}/{fl}");
        assert!(mu >= 10 && ml >= 10, "curated male upper/lower builds present: {mu}/{ml}");
        for e in cat.entries() {
            assert!(CHILD_ITEMS.binary_search(&e.item_hash).is_err(), "no child item {:08x}", e.item_hash);
            assert!(
                e.owner_model_key == 0 || CHILD_MODELS.binary_search(&e.owner_model_key).is_err(),
                "no child model {:016x}",
                e.owner_model_key
            );
            assert!(!is_stock_lead_body(e.item_hash), "no stock lead body {:08x}", e.item_hash);
        }
        // Key builds specifically verified in packs.rpf
        assert!(cat.by_item(0x7333_67a8).is_some(), "Cal clean smooth male torso present");
        assert!(cat.by_item(0xee1d_ee1c).is_some(), "Cal alt smooth male torso present");
        assert!(cat.by_item(0x3799_c88d).is_some(), "Smooth male base torso present");
        assert!(cat.by_item(0x806b_7d17).is_some(), "Mandy female torso present");
        assert!(cat.by_item(0x0e90_6361).is_some(), "Vicki female torso present");
    }

    #[test]
    fn overlay_and_beneath_swap_only_upper_and_lower_and_preserve_everything_else() {
        const JASON_HEAD: u32 = 0x1ffa_54dc;
        const JASON_EYES: u32 = 0x9035_5d25;
        const CAL_UPPER: u32 = 0x7333_67a8;
        const CAL_LOWER: u32 = 0x53a7_5c53;
        const SHIRT: u32 = 0x1234_5678;

        let sel = BodyMeshSelection {
            upper: Some((CAL_UPPER, 0x78b2_6fde_4636_0cd8)),
            lower: Some((CAL_LOWER, 0x78b2_6fde_4636_0cd8)),
        };
        let slot_of = |i: u32| crate::story_body_logic::part_slot(i);
        let original = vec![
            (JASON_HEAD, BASE_VAR),
            (JASON_EYES, BASE_VAR),
            (JASON_UPPER, BASE_VAR),
            (JASON_LOWER, BASE_VAR),
            (SHIRT, 0xaaaa_bbbb),
        ];
        let mut dressed = original.clone();
        overlay_body_mesh_with(JASON, sel, BodyMeshSelection::stock(), &mut dressed, &slot_of);
        assert!(dressed.contains(&(CAL_UPPER, BASE_VAR)));
        assert!(dressed.contains(&(CAL_LOWER, BASE_VAR)));
        assert!(!dressed.iter().any(|p| p.0 == JASON_UPPER || p.0 == JASON_LOWER));
        assert!(dressed.contains(&(JASON_HEAD, BASE_VAR)));
        assert!(dressed.contains(&(JASON_EYES, BASE_VAR)));
        assert!(dressed.contains(&(SHIRT, 0xaaaa_bbbb)));

        // Beneath restores stock Jason upper/lower cleanly.
        assert_eq!(beneath_with(JASON, sel, &dressed), original);
        let ids: Vec<u32> = dressed.iter().map(|p| p.0).collect();
        let orig_ids: Vec<u32> = original.iter().map(|p| p.0).collect();
        assert_eq!(beneath_ids_with(JASON, sel, &ids), orig_ids);

        // Clearing back to stock scrubs CAL_UPPER/CAL_LOWER back to JASON_UPPER/JASON_LOWER.
        overlay_body_mesh_with(JASON, BodyMeshSelection::stock(), sel, &mut dressed, &slot_of);
        assert_eq!(dressed, original);
    }

    #[test]
    fn set_slot_rejects_cross_sex_and_reset_stock_clears() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_test_state();

        // Cal's male torso is rejected on Lucia, accepted on Jason.
        set_slot(LUCIA, BodyMeshSlot::Upper, Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8)));
        assert!(active_for(LUCIA).is_empty(), "cross-sex mesh rejected");

        set_slot(JASON, BodyMeshSlot::Upper, Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8)));
        assert_eq!(active_for(JASON).upper, Some((0x7333_67a8, 0x78b2_6fde_4636_0cd8)));
        assert!(is_active_body_item(JASON, 0x7333_67a8));
        assert!(!is_active_body_item(LUCIA, 0x7333_67a8));

        reset_stock(JASON);
        assert!(active_for(JASON).is_empty());
        assert!(is_last_cleared_item_nonblocking(0x7333_67a8));

        reset_test_state();
    }
}
