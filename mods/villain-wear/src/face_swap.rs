//! Face-Swap runtime state, preview/commit/cancel lifecycle, donor pack pinning,
//! outfit overlay/beneath helpers, nearest-NPC face picker, persistence, and bounded
//! post-load late-apply retry.
//!
//! Swaps ONLY `P_HEAD` (`0x378A_D10C`) plus optional `P_FACE` (`0xEA24_B45E`) and
//! optional `P_TEETH` (`0x96ED_AE5C`) on a lead wearing their own body (never on a
//! Protagonist-Swap full model), leaving torso, legs, hair, brows, lashes, makeup,
//! tattoos, and clothes untouched.

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::Mutex;

use cac_core::faces::{
    is_safe_face_pieces, stock_lead_face, FaceEntry, FaceResidency, FaceSwapSpec, BASE_VAR, JASON_FACE, JASON_HEAD,
    JASON_TEETH, LUCIA_FACE, LUCIA_HEAD, LUCIA_TEETH,
};
use cac_core::minor_facts::{CHILD_ITEMS, CHILD_MODELS};
use cac_core::people_facts::HEADS;

use crate::live::ProcMem;
use crate::preview_copy::{base, now_ms, player};
use crate::probe_logic as pl;

/// Persisted Face-Swap config filename beside the mod (`data_dir`).
pub const FILE: &str = "villain-wear-faceswap.txt";

/// MetaPed slot hashes touched by Face Swap.
pub const P_HEAD: u32 = 0x378A_D10C;
pub const P_FACE: u32 = 0xEA24_B45E;
pub const P_TEETH: u32 = 0x96ED_AE5C;

const HEAD_SLOTS: [u32; 3] = [P_HEAD, 0xC43C_D230, 0x6132_6BC9];
const FACE_SLOTS: [u32; 2] = [P_FACE, 0x8C70_6DB5];

/// Lead indices (`0` = Lucia, `1` = Jason).
pub const LUCIA: usize = 0;
pub const JASON: usize = 1;

/// Maximum bounded late-apply retries per `(ped, who, load_gen, face_gen)` tuple.
pub const LATE_APPLY_MAX: u8 = 3;
/// Cooldown between late-apply retries (ms).
const LATE_APPLY_GAP_MS: u64 = 1_500;
/// Sustained `already_worn` hold required before resetting `LateApplyState.tries`, preventing
/// unbounded ping-pong if an external trigger strips the face right after apply.
const LATE_APPLY_STABLE_MS: u64 = 8_000;
/// Maximum search radius for `pick_from_nearest_npc` (metres).
const NEAREST_NPC_RADIUS_M: f32 = 15.0;

/// Bumped on every preview, commit, cancel, or committed change so `face_mesh.rs`,
/// `face_sculpt.rs`, `pswap::wears`, and `skin_tone.rs` react immediately.
pub static FACE_SWAP_GEN: AtomicU64 = AtomicU64::new(0);

/// Bumped on every save load so bounded late-apply re-arms for the new session.
static LOAD_GEN: AtomicU64 = AtomicU64::new(0);
/// Prevents duplicate execution when `tick()` is called more than once in the same script tick.
static LAST_TICK_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LateApplyState {
    key: (usize, usize, u64, u64),
    tries: u8,
    next_ms: u64,
    stable_since: Option<u64>,
}

impl LateApplyState {
    /// Checks whether a bounded late-apply may fire now for `(ped, who, load_gen, face_gen)`.
    /// Resets retry count whenever the identity tuple changes or after `LATE_APPLY_STABLE_MS` of
    /// continuous `already_worn`; returns `true` at most `LATE_APPLY_MAX` times per oscillation.
    pub(crate) fn step(
        &mut self,
        ped: usize,
        who: usize,
        load_gen: u64,
        face_gen: u64,
        already_worn: bool,
        now: u64,
    ) -> bool {
        let key = (ped, who, load_gen, face_gen);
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

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Default)]
struct LeadFaceState {
    committed: Option<FaceSwapSpec>,
    preview: Option<FaceSwapSpec>,
    /// True when the user explicitly staged "Stock Face" in the Studio over a committed swap (pending Wear).
    preview_stock: bool,
    /// True once the staged Studio `preview`'s donor pack is resident in MetaPed (prevents posting unloaded
    /// Story NPC heads to `coll_dress` before `pack_hold in` finishes).
    preview_pack_ready: bool,
    /// Most recently cleared or replaced non-stock spec for this lead so `overlay_face` can scrub
    /// stale donor `head`/`face_part`/`teeth` back to stock when restoring stock or switching donors.
    last_cleared: Option<FaceSwapSpec>,
    pending_pack: Option<u64>,
    late: LateApplyState,
}

struct State {
    loaded: bool,
    auto_skin_match: bool,
    leads: [LeadFaceState; 2],
}

impl State {
    const fn new() -> Self {
        Self {
            loaded: false,
            auto_skin_match: true,
            leads: [
                LeadFaceState {
                    committed: None,
                    preview: None,
                    preview_stock: false,
                    preview_pack_ready: true,
                    last_cleared: None,
                    pending_pack: None,
                    late: LateApplyState { key: (0, 0, 0, 0), tries: 0, next_ms: 0, stable_since: None },
                },
                LeadFaceState {
                    committed: None,
                    preview: None,
                    preview_stock: false,
                    preview_pack_ready: true,
                    last_cleared: None,
                    pending_pack: None,
                    late: LateApplyState { key: (0, 0, 0, 0), tries: 0, next_ms: 0, stable_since: None },
                },
            ],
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

/// Resolves a lead index (`0` = Lucia, `1` = Jason) from a protagonist character hash.
pub fn lead_of_char(char_hash: u32) -> Option<usize> {
    match char_hash {
        crate::story_body_logic::CHAR_LUCIA => Some(LUCIA),
        crate::story_body_logic::CHAR_JASON => Some(JASON),
        _ => None,
    }
}

/// True when lead `who` is currently on their own body (NOT Protagonist Swap full model,
/// NOT `model_swap`, and NOT external Protagonist Swap).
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

/// Validates that `spec` is safe (adult, non-stock-lead, non-zero) and has no cross-lead face/teeth hashes.
pub fn is_safe_spec_for_lead(who: usize, spec: &FaceSwapSpec) -> bool {
    if who >= 2 {
        return false;
    }
    if !is_safe_face_pieces(
        spec.owner_model,
        spec.head.0,
        spec.face_part.map(|p| p.0),
        spec.teeth.map(|p| p.0),
    ) {
        return false;
    }
    let (_, other_face, other_teeth) = stock_lead_face(who != LUCIA);
    if spec.face_part.is_some_and(|(f, _)| f == other_face) {
        return false;
    }
    if spec.teeth.is_some_and(|(t, _)| t == other_teeth) {
        return false;
    }
    true
}

/// Convenience helper for converting a catalog [`FaceEntry`] into a validated [`FaceSwapSpec`].
pub fn spec_from_entry(who: usize, entry: &FaceEntry) -> Option<FaceSwapSpec> {
    let body = if who == LUCIA { cac_core::Gender::Female } else { cac_core::Gender::Male };
    if !entry.fits_body(body) {
        return None;
    }
    let spec = entry.to_spec();
    is_safe_spec_for_lead(who, &spec).then_some(spec)
}

/// Checks if `entry` requires a pack pin (not base-resident and has a non-zero donor model).
pub fn entry_needs_pack(entry: &FaceEntry) -> bool {
    entry.residency == FaceResidency::Pack && entry.owner_model_key != 0
}

// ------------------------------------------------------------------------------------------ persistence

pub(crate) fn encode_state(auto_skin_match: bool, lucia: Option<&FaceSwapSpec>, jason: Option<&FaceSwapSpec>) -> String {
    let mut out = String::from("# Villain Wear Face Swap\n");
    out.push_str(&format!("auto_skin_match = {}\n", if auto_skin_match { "on" } else { "off" }));
    if let Some(spec) = lucia {
        out.push_str(&format!("lucia = {}\n", spec.to_payload()));
    }
    if let Some(spec) = jason {
        out.push_str(&format!("jason = {}\n", spec.to_payload()));
    }
    out
}

pub(crate) fn parse_state(text: &str) -> (bool, [Option<FaceSwapSpec>; 2]) {
    let mut auto_skin_match = true;
    let mut leads: [Option<FaceSwapSpec>; 2] = [None, None];
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let v = v.trim();
        if k.eq_ignore_ascii_case("auto_skin_match") {
            auto_skin_match = !matches!(v.to_ascii_lowercase().as_str(), "off" | "false" | "0" | "no");
        } else if k.eq_ignore_ascii_case("lucia") {
            leads[LUCIA] = FaceSwapSpec::parse_payload(v).filter(|s| is_safe_spec_for_lead(LUCIA, s));
        } else if k.eq_ignore_ascii_case("jason") {
            leads[JASON] = FaceSwapSpec::parse_payload(v).filter(|s| is_safe_spec_for_lead(JASON, s));
        }
    }
    (auto_skin_match, leads)
}

fn ensure_loaded_locked(st: &mut State) {
    if st.loaded {
        return;
    }
    st.loaded = true;
    let Some(text) = crate::beside(FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .filter(|t| t.len() <= 64 * 1024)
    else {
        return;
    };
    let (auto_skin, leads) = parse_state(&text);
    st.auto_skin_match = auto_skin;
    for who in 0..2 {
        st.leads[who].committed = leads[who].clone();
        sync_save_guard(who, st.leads[who].committed.as_ref());
        if let Some(spec) = st.leads[who].committed.as_ref() {
            if spec.owner_model != 0 {
                st.leads[who].pending_pack = Some(spec.owner_model);
            }
        }
    }
    crate::log(&format!(
        "face_swap: loaded (auto_skin_match={}, lucia={}, jason={})",
        st.auto_skin_match,
        st.leads[LUCIA].committed.as_ref().map_or("-", |s| s.name.as_str()),
        st.leads[JASON].committed.as_ref().map_or("-", |s| s.name.as_str()),
    ));
}

/// Preloads persisted Face Swap state from `villain-wear-faceswap.txt` (safe on script thread before hooks run).
pub fn ensure_loaded() {
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
}

fn save_locked(st: &State) {
    if crate::beside(FILE).is_none() {
        return;
    }
    let text = encode_state(
        st.auto_skin_match,
        st.leads[LUCIA].committed.as_ref(),
        st.leads[JASON].committed.as_ref(),
    );
    let ok = crate::write_beside_atomic(FILE, &text);
    crate::log(&format!("face_swap: saved {FILE} (ok={ok})"));
}

fn sync_save_guard(who: usize, spec: Option<&FaceSwapSpec>) {
    match spec {
        Some(s) => crate::eye_save_guard::set_swapped_face(
            who,
            s.head.0,
            s.face_part.map_or(0, |p| p.0),
            s.teeth.map_or(0, |p| p.0),
        ),
        None => crate::eye_save_guard::set_swapped_face(who, 0, 0, 0),
    }
}

// ------------------------------------------------------------------------------------------ pack residency & pinning

fn item_known_in_metaped(b: usize, item: u32) -> bool {
    if b == 0 || item == 0 {
        return false;
    }
    (0..2u8).any(|t| pl::metaped_lookup(&ProcMem, b, t, item).is_ok_and(|l| l.fits()))
}

/// Checks whether a face swap's items are already resident in MetaPed tables or require donor pack streaming.
pub fn is_pack_ready(spec: &FaceSwapSpec) -> bool {
    let b = base();
    if b == 0 {
        return spec.owner_model == 0;
    }
    let head_ok = item_known_in_metaped(b, spec.head.0);
    let face_ok = spec.face_part.is_none_or(|(f, _)| item_known_in_metaped(b, f));
    if head_ok && face_ok {
        return true;
    }
    if spec.owner_model == 0 {
        return head_ok;
    }
    !crate::pack_hold::any_loading(&spec.item_hashes()) && head_ok
}

fn register_pack_owner_if_needed(spec: &FaceSwapSpec) {
    if spec.owner_model == 0 || base() == 0 {
        return;
    }
    let owners = crate::pack_hold::owners();
    let hashes = spec.item_hashes();
    if hashes.iter().any(|h| !owners.contains_key(h)) {
        let label = if spec.name.is_empty() {
            format!("face_{:08x}", spec.head.0)
        } else {
            spec.name.clone()
        };
        crate::pack_hold::learn(spec.owner_model, &label, hashes, |_| false);
    }
}

/// Maintains at most one pinned preview donor model per lead and immediately releases the previous preview pin
/// when switching or cancelling. Always refreshes `pack_hold` for active `owner_model != 0` items even after
/// `item_known_in_metaped` becomes true so `pack_hold` never drops the donor pack after `DROP_MS` (30 s).
fn sync_pack_pin(st: &mut State, who: usize) {
    let preview_spec = st.leads[who].preview.clone();
    let committed_spec = st.leads[who].committed.clone();
    let chosen = preview_spec.as_ref().or(committed_spec.as_ref());
    let desired_owner = chosen.and_then(|s| (s.owner_model != 0).then_some(s.owner_model));
    let prev_owner = st.leads[who].pending_pack;
    st.leads[who].pending_pack = desired_owner;
    st.leads[who].preview_pack_ready = preview_spec
        .as_ref()
        .is_none_or(|p| p.owner_model == 0 || base() == 0 || is_pack_ready(p));

    // Immediately replace or clear hover pin when preview changes so switching never accumulates donor pins.
    if let Some(ref p) = preview_spec {
        if p.owner_model != 0 {
            register_pack_owner_if_needed(p);
            crate::pack_hold::note_hover_many(p.item_hashes());
        } else if prev_owner.is_some() {
            crate::pack_hold::note_hover_many(std::iter::empty());
        }
    } else if prev_owner != desired_owner {
        // Preview ended or switched away: release any hover pin immediately.
        crate::pack_hold::note_hover_many(std::iter::empty());
    }

    if let Some(ref c) = committed_spec {
        if c.owner_model != 0 {
            register_pack_owner_if_needed(c);
            crate::pack_hold::note_needed(c.item_hashes());
        }
    }
}

fn bump_gen_and_notify() {
    FACE_SWAP_GEN.fetch_add(1, AcqRel);
    crate::pswap::wears::invalidate_face_caches();
    crate::skin_tone::notify_face_swap();
    crate::probe_logic::MAT_OVERRIDE_DIRTY.store(true, Relaxed);
}

// ------------------------------------------------------------------------------------------ public API

/// Active Face Swap for lead `who` (`0` = Lucia, `1` = Jason):
/// returns `preview.or(committed)` while the Studio menu is open, else `committed`.
pub fn active_for(who: usize) -> Option<FaceSwapSpec> {
    if who >= 2 {
        return None;
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    let studio = crate::preview_copy::WANT.load(Relaxed);
    if studio {
        if st.leads[who].preview_stock {
            return None;
        }
        st.leads[who].preview.clone().or_else(|| st.leads[who].committed.clone())
    } else {
        st.leads[who].committed.clone()
    }
}

/// Non-blocking variant of [`active_for`] safe inside the `APPLY_OUTFIT` hook (never blocks or touches disk).
pub fn active_for_nonblocking(who: usize) -> Option<FaceSwapSpec> {
    if who >= 2 {
        return None;
    }
    let st = ST.try_lock().ok()?;
    let studio = crate::preview_copy::WANT.load(Relaxed);
    if studio {
        if st.leads[who].preview_stock {
            return None;
        }
        st.leads[who].preview.clone().or_else(|| st.leads[who].committed.clone())
    } else {
        st.leads[who].committed.clone()
    }
}

/// Non-blocking lookup of the active swapped `P_HEAD` hash for lead `who`.
pub fn active_head_nonblocking(who: usize) -> Option<u32> {
    active_for_nonblocking(who).map(|s| s.head.0)
}

/// Committed Face Swap for lead `who` (`0` = Lucia, `1` = Jason).
pub fn committed_for(who: usize) -> Option<FaceSwapSpec> {
    if who >= 2 {
        return None;
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.leads[who].committed.clone()
}

/// Preview Face Swap currently active in the Studio menu for lead `who` (`0` = Lucia, `1` = Jason).
pub fn preview_for(who: usize) -> Option<FaceSwapSpec> {
    if who >= 2 {
        return None;
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.leads[who].preview.clone()
}

/// Whether Auto Skin Match is enabled for Face Swap (default `true`).
pub fn is_auto_skin_match() -> bool {
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.auto_skin_match
}

/// Toggles Auto Skin Match for Face Swap, persists to disk, and immediately triggers `skin_tone::match_leads()`.
pub fn set_auto_skin_match(on: bool) {
    let changed = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        if st.auto_skin_match != on {
            st.auto_skin_match = on;
            save_locked(&st);
            true
        } else {
            false
        }
    };
    if changed {
        crate::skin_tone::notify_face_swap();
    }
}

/// Sets or clears the Studio preview Face Swap for lead `who`.
/// Pins the donor pack if `owner_model != 0` and not base-resident (releasing the previous preview pin immediately),
/// bumps `FACE_SWAP_GEN`, and triggers immediate `skin_tone::notify_face_swap()`.
pub fn set_preview(who: usize, spec: Option<FaceSwapSpec>) {
    if who >= 2 {
        return;
    }
    let clean = spec.filter(|s| is_safe_spec_for_lead(who, s));
    let (changed, ready_now) = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        if st.leads[who].preview == clean && !st.leads[who].preview_stock {
            (false, false)
        } else {
            let prev = st.leads[who].preview.take();
            if prev.is_some() {
                st.leads[who].last_cleared = prev;
            }
            st.leads[who].preview_stock = false;
            st.leads[who].preview = clean;
            sync_pack_pin(&mut st, who);
            (true, st.leads[who].preview_pack_ready)
        }
    };
    // Defer the Studio preview re-dress until `face_swap::tick()` confirms `pack_hold` finished streaming the
    // donor pack into MetaPed, preventing `takeover_coll_worn` drops and untextured/black head meshes.
    if changed && ready_now {
        bump_gen_and_notify();
    }
}

/// Stages a preview of the lead's stock face over any committed Face Swap (pending Wear/Apply).
pub fn set_preview_stock(who: usize) {
    if who >= 2 {
        return;
    }
    let changed = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let was_active = st.leads[who].preview.is_some() || (st.leads[who].committed.is_some() && !st.leads[who].preview_stock);
        let prev = st.leads[who].preview.take().or_else(|| st.leads[who].committed.clone());
        if prev.is_some() {
            st.leads[who].last_cleared = prev;
        }
        st.leads[who].preview_stock = st.leads[who].committed.is_some();
        sync_pack_pin(&mut st, who);
        was_active
    };
    if changed {
        bump_gen_and_notify();
    }
}

/// True when lead `who` has an uncommitted Face Swap preview (either a new donor face or a staged Stock Face reset).
pub fn has_pending_preview(who: usize) -> bool {
    if who >= 2 {
        return false;
    }
    let st = ST.lock().unwrap_or_else(|e| e.into_inner());
    st.leads[who].preview.is_some() || st.leads[who].preview_stock
}

/// Promotes the active preview for lead `who` to committed, persists to disk, invalidates parked preview copies,
/// updates `eye_save_guard`, bumps `FACE_SWAP_GEN`, and triggers immediate `skin_tone::notify_face_swap()`.
pub fn commit_preview(who: usize) -> Option<FaceSwapSpec> {
    if who >= 2 {
        return None;
    }
    let result = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        if st.leads[who].preview_stock {
            st.leads[who].preview_stock = false;
            st.leads[who].preview = None;
            let old = st.leads[who].committed.take();
            if old.is_some() {
                st.leads[who].last_cleared = old;
            }
        } else if let Some(spec) = st.leads[who].preview.take() {
            let old = st.leads[who].committed.replace(spec);
            if old.is_some() && old != st.leads[who].committed {
                st.leads[who].last_cleared = old;
            }
        }
        st.leads[who].late.reset();
        let committed = st.leads[who].committed.clone();
        sync_pack_pin(&mut st, who);
        sync_save_guard(who, committed.as_ref());
        save_locked(&st);
        committed
    };
    crate::preview_copy::invalidate_parked();
    bump_gen_and_notify();
    result
}

/// Drops the active preview for lead `who`, releases any unused pack pin immediately,
/// bumps `FACE_SWAP_GEN`, and restores skin match for the committed face.
pub fn cancel_preview(who: usize) {
    if who >= 2 {
        return;
    }
    let had_preview = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let prev = st.leads[who].preview.take();
        let was_stock = std::mem::replace(&mut st.leads[who].preview_stock, false);
        let had = prev.is_some() || was_stock;
        if had {
            if prev.is_some() {
                st.leads[who].last_cleared = prev;
            }
            sync_pack_pin(&mut st, who);
        }
        had
    };
    if had_preview {
        bump_gen_and_notify();
    }
}

/// Cancels any uncommitted Studio previews across both leads (e.g. when the Studio menu closes).
pub fn cancel_all_previews() {
    let mut any = false;
    {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        if !st.loaded {
            return;
        }
        for who in 0..2 {
            let prev = st.leads[who].preview.take();
            let was_stock = std::mem::replace(&mut st.leads[who].preview_stock, false);
            if prev.is_some() || was_stock {
                if prev.is_some() {
                    st.leads[who].last_cleared = prev;
                }
                sync_pack_pin(&mut st, who);
                any = true;
            }
        }
    }
    if any {
        bump_gen_and_notify();
    }
}

/// Directly sets (or clears to stock when `None`) the committed Face Swap for lead `who`.
/// Used by `TakeoverCmd::ApplyLook` / Saved Looks / Restore Stock / Copy Nearest / Full Reset.
pub fn set_committed(who: usize, spec: Option<FaceSwapSpec>) {
    if who >= 2 {
        return;
    }
    if let Some(ref s) = spec {
        if !is_safe_spec_for_lead(who, s) {
            return;
        }
    }
    let changed = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let diff = st.leads[who].committed != spec || st.leads[who].preview.is_some() || st.leads[who].preview_stock;
        let old_preview = st.leads[who].preview.take();
        st.leads[who].preview_stock = false;
        let old_committed = std::mem::replace(&mut st.leads[who].committed, spec);
        if let Some(old) = old_committed.or(old_preview) {
            if st.leads[who].committed.as_ref() != Some(&old) {
                st.leads[who].last_cleared = Some(old);
            }
        }
        st.leads[who].late.reset();
        let committed = st.leads[who].committed.clone();
        sync_pack_pin(&mut st, who);
        sync_save_guard(who, committed.as_ref());
        if diff {
            save_locked(&st);
        }
        diff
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

/// Pure face overlay: replaces `P_HEAD` (and optional `P_FACE`, optional `P_TEETH` when present in `spec`)
/// while leaving `BODY_UPPERS`, `BODY_LOWERS`, `HAIR`, `EYEBROWS`, `EYELASHES`, makeup, tattoos, and clothes untouched.
pub fn overlay_face_with(
    who: usize,
    spec: &FaceSwapSpec,
    items: &mut Vec<(u32, u32)>,
    slot_of: &dyn Fn(u32) -> Option<u32>,
) {
    if !is_safe_spec_for_lead(who, spec) {
        return;
    }
    let (stock_head, stock_face, stock_teeth) = stock_lead_face(who == LUCIA);
    let head_var = if spec.head.1 == 0 { BASE_VAR } else { spec.head.1 };
    replace_slot_pair(items, (spec.head.0, head_var), |id| {
        id == stock_head
            || id == LUCIA_HEAD
            || id == JASON_HEAD
            || HEADS.binary_search(&id).is_ok()
            || slot_of(id).is_some_and(|s| HEAD_SLOTS.contains(&s))
    });
    if let Some((face_id, raw_var)) = spec.face_part {
        let face_var = if raw_var == 0 { BASE_VAR } else { raw_var };
        replace_slot_pair(items, (face_id, face_var), |id| {
            id == stock_face
                || id == LUCIA_FACE
                || id == JASON_FACE
                || crate::add_items_logic::is_eye_child(id)
                || slot_of(id).is_some_and(|s| FACE_SLOTS.contains(&s))
        });
    }
    if let Some((teeth_id, raw_var)) = spec.teeth {
        let teeth_var = if raw_var == 0 { BASE_VAR } else { raw_var };
        replace_slot_pair(items, (teeth_id, teeth_var), |id| {
            id == stock_teeth || id == LUCIA_TEETH || id == JASON_TEETH || slot_of(id) == Some(P_TEETH)
        });
    }
}

fn overlay_state_for(who: usize, blocking: bool) -> (Option<FaceSwapSpec>, Option<FaceSwapSpec>) {
    if who >= 2 {
        return (None, None);
    }
    let studio = crate::preview_copy::WANT.load(Relaxed);
    let pick_active = |lead: &LeadFaceState| -> Option<FaceSwapSpec> {
        if studio {
            if lead.preview_stock {
                None
            } else if let Some(ref p) = lead.preview {
                if p.owner_model == 0 || base() == 0 || lead.preview_pack_ready {
                    Some(p.clone())
                } else {
                    lead.committed.clone()
                }
            } else {
                lead.committed.clone()
            }
        } else {
            lead.committed.clone()
        }
    };
    if blocking {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        (pick_active(&st.leads[who]), st.leads[who].last_cleared.clone())
    } else {
        let Ok(st) = ST.try_lock() else { return (None, None) };
        (pick_active(&st.leads[who]), st.leads[who].last_cleared.clone())
    }
}

/// Scrubs any stale face pieces from a previously cleared/replaced Face Swap back to stock `(head, face, teeth)`
/// before overlaying the new active Face Swap (or leaving stock when `active` is `None`).
fn apply_overlay_pair(
    who: usize,
    active: Option<&FaceSwapSpec>,
    last_cleared: Option<&FaceSwapSpec>,
    items: &mut Vec<(u32, u32)>,
    slot_of: &dyn Fn(u32) -> Option<u32>,
) {
    if let Some(old) = last_cleared {
        if active != Some(old) {
            *items = beneath_with(who, &[old], items);
        }
    }
    if let Some(spec) = active {
        overlay_face_with(who, spec, items, slot_of);
    }
}

/// Overlays the active Face Swap for lead `who` onto `(item, var)` pairs, leaving all body, hair,
/// brows, lashes, makeup, tattoos, and clothes untouched. Also restores stock head/face/teeth when
/// a previously active Face Swap was just cleared or switched to a donor without optional face/teeth.
pub fn overlay_face(who: usize, items: &mut Vec<(u32, u32)>) {
    let (active, last_cleared) = overlay_state_for(who, true);
    if active.is_none() && last_cleared.is_none() {
        return;
    }
    apply_overlay_pair(who, active.as_ref(), last_cleared.as_ref(), items, &default_slot_of);
}

/// Non-blocking variant of [`overlay_face`] safe inside `APPLY_OUTFIT` hooks.
pub fn overlay_face_nonblocking(who: usize, items: &mut Vec<(u32, u32)>) {
    let (active, last_cleared) = overlay_state_for(who, false);
    if active.is_none() && last_cleared.is_none() {
        return;
    }
    apply_overlay_pair(who, active.as_ref(), last_cleared.as_ref(), items, &default_slot_of);
}

/// Overlays the active Face Swap for lead `who` onto separate `(items, vars)` lists (used by `Takeover`).
pub fn overlay_face_ids(who: usize, items: &mut Vec<u32>, vars: &mut Vec<(u32, u32)>) {
    let (active, last_cleared) = overlay_state_for(who, false);
    if active.is_none() && last_cleared.is_none() {
        return;
    }
    let mut pairs: Vec<(u32, u32)> = items
        .iter()
        .map(|&id| {
            let var = vars.iter().find(|(i, _)| *i == id).map_or(BASE_VAR, |(_, v)| *v);
            (id, var)
        })
        .collect();
    apply_overlay_pair(who, active.as_ref(), last_cleared.as_ref(), &mut pairs, &default_slot_of);
    *items = pairs.iter().map(|p| p.0).collect();
    // Preserve existing vars for kept items and write explicit variants for swapped or restored stock face pieces.
    vars.retain(|(i, _)| items.contains(i));
    let (stock_head, stock_face, stock_teeth) = stock_lead_face(who == LUCIA);
    for &(id, var) in &pairs {
        let write_var = active.as_ref().is_some_and(|s| s.contains_item(id))
            || (last_cleared.is_some() && (id == stock_head || id == stock_face || id == stock_teeth));
        if write_var && var != 0 {
            if let Some(slot) = vars.iter_mut().find(|(i, _)| *i == id) {
                slot.1 = var;
            } else {
                vars.push((id, var));
            }
        }
    }
}

/// True when `item` belonged to either lead's most recently cleared/replaced Face Swap (non-blocking).
pub fn is_last_cleared_item_nonblocking(item: u32) -> bool {
    if item == 0 {
        return false;
    }
    let Ok(st) = ST.try_lock() else { return false };
    st.leads
        .iter()
        .any(|l| l.last_cleared.as_ref().is_some_and(|s| s.contains_item(item)))
}

/// Pure beneath transform on `(item, var)` pairs: swaps active deliberate face swap pieces back to the lead's
/// stock `(head, face, teeth)` so body-health guardrails treat a Face-Swapped lead as their own healthy body.
pub fn beneath_with(who: usize, specs: &[&FaceSwapSpec], items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    if who >= 2 || specs.is_empty() {
        return items.to_vec();
    }
    let (stock_head, stock_face, stock_teeth) = stock_lead_face(who == LUCIA);
    let mut out = Vec::with_capacity(items.len());
    for &(id, var) in items {
        let mapped = if specs.iter().any(|s| s.head.0 == id) {
            (stock_head, BASE_VAR)
        } else if specs.iter().any(|s| s.face_part.is_some_and(|(f, _)| f == id)) {
            (stock_face, BASE_VAR)
        } else if specs.iter().any(|s| s.teeth.is_some_and(|(t, _)| t == id)) {
            (stock_teeth, BASE_VAR)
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
pub fn beneath_ids_with(who: usize, specs: &[&FaceSwapSpec], ids: &[u32]) -> Vec<u32> {
    if who >= 2 || specs.is_empty() {
        return ids.to_vec();
    }
    let (stock_head, stock_face, stock_teeth) = stock_lead_face(who == LUCIA);
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        let mapped = if specs.iter().any(|s| s.head.0 == id) {
            stock_head
        } else if specs.iter().any(|s| s.face_part.is_some_and(|(f, _)| f == id)) {
            stock_face
        } else if specs.iter().any(|s| s.teeth.is_some_and(|(t, _)| t == id)) {
            stock_teeth
        } else {
            id
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

fn current_specs_for(who: usize) -> Vec<FaceSwapSpec> {
    if who >= 2 {
        return Vec::new();
    }
    let Ok(st) = ST.try_lock() else { return Vec::new() };
    let mut out = Vec::with_capacity(2);
    if let Some(ref p) = st.leads[who].preview {
        out.push(p.clone());
    }
    if let Some(ref c) = st.leads[who].committed {
        if !out.contains(c) {
            out.push(c.clone());
        }
    }
    out
}

/// Swaps active deliberate face pieces for lead `who` back to stock `(head, face, teeth)`.
pub fn beneath(who: usize, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let specs = current_specs_for(who);
    if specs.is_empty() {
        return items.to_vec();
    }
    let refs: Vec<&FaceSwapSpec> = specs.iter().collect();
    beneath_with(who, &refs, items)
}

/// Swaps active deliberate face item IDs for lead `who` back to stock `(head, face, teeth)`.
pub fn beneath_ids(who: usize, ids: &[u32]) -> Vec<u32> {
    let specs = current_specs_for(who);
    if specs.is_empty() {
        return ids.to_vec();
    }
    let refs: Vec<&FaceSwapSpec> = specs.iter().collect();
    beneath_ids_with(who, &refs, ids)
}

/// True when `item` belongs to lead `who`'s active (preview or committed) deliberate Face Swap.
pub fn is_active_face_item(who: usize, item: u32) -> bool {
    if who >= 2 || item == 0 {
        return false;
    }
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    st.leads[who].preview.as_ref().is_some_and(|s| s.contains_item(item))
        || st.leads[who].committed.as_ref().is_some_and(|s| s.contains_item(item))
}

/// Non-blocking variant of [`is_active_face_item`] safe inside `APPLY_OUTFIT` hooks.
pub fn is_active_face_item_nonblocking(who: usize, item: u32) -> bool {
    if who >= 2 || item == 0 {
        return false;
    }
    let Ok(st) = ST.try_lock() else { return false };
    st.leads[who].preview.as_ref().is_some_and(|s| s.contains_item(item))
        || st.leads[who].committed.as_ref().is_some_and(|s| s.contains_item(item))
}

/// True when `item` belongs to either lead's active Face Swap (non-blocking).
pub fn is_any_active_face_item(item: u32) -> bool {
    is_active_face_item_nonblocking(LUCIA, item) || is_active_face_item_nonblocking(JASON, item)
}

// ------------------------------------------------------------------------------------------ nearest NPC face picker

#[derive(Clone, Debug)]
pub(crate) struct NpcCandidate {
    pub dist_m: f32,
    pub model: u64,
    /// `0` = male (`MALE_MARKER`), `1` = female.
    pub mtype: u8,
    pub head: Option<u32>,
    pub face_part: Option<u32>,
    pub teeth: Option<u32>,
    pub name: String,
}

/// Pure candidate selection for `pick_from_nearest_npc`: picks the closest adult same-sex NPC with a valid
/// swappable head, rejecting children (`CHILD_MODELS`, `CHILD_ITEMS`), cross-sex NPCs, and lead heads.
pub(crate) fn pick_candidate_spec(who: usize, cands: &[NpcCandidate]) -> Result<FaceSwapSpec, String> {
    if who >= 2 {
        return Err("Invalid protagonist slot.".into());
    }
    let want_mtype: u8 = if who == LUCIA { 1 } else { 0 };
    let mut sorted: Vec<&NpcCandidate> = cands.iter().filter(|c| c.dist_m.is_finite() && c.dist_m <= NEAREST_NPC_RADIUS_M).collect();
    sorted.sort_by(|a, b| a.dist_m.partial_cmp(&b.dist_m).unwrap_or(std::cmp::Ordering::Equal));

    let mut saw_wrong_sex = false;
    let mut saw_child = false;
    for c in sorted {
        if c.model == cac_core::LUCIA_KEY || c.model == cac_core::JASON_KEY {
            continue;
        }
        if c.model != 0 && CHILD_MODELS.binary_search(&c.model).is_ok() {
            saw_child = true;
            continue;
        }
        if c.mtype != want_mtype {
            saw_wrong_sex = true;
            continue;
        }
        let Some(head) = c.head.filter(|&h| h != 0) else {
            continue;
        };
        if CHILD_ITEMS.binary_search(&head).is_ok() {
            saw_child = true;
            continue;
        }
        let face_part = c.face_part.filter(|&f| {
            f != 0 && f != LUCIA_FACE && f != JASON_FACE && CHILD_ITEMS.binary_search(&f).is_err()
        });
        let teeth = c.teeth.filter(|&t| {
            t != 0 && t != LUCIA_TEETH && t != JASON_TEETH && CHILD_ITEMS.binary_search(&t).is_err()
        });
        if !is_safe_face_pieces(c.model, head, face_part, teeth) {
            continue;
        }
        let name = {
            let cleaned = FaceSwapSpec::clean_name(&c.name);
            if cleaned.is_empty() {
                format!("NPC {:08x}", head)
            } else {
                cleaned
            }
        };
        let brightness = crate::skin_match_logic::head_brightness(head);
        let spec = FaceSwapSpec {
            owner_model: c.model,
            head: (head, BASE_VAR),
            face_part: face_part.map(|f| (f, BASE_VAR)),
            teeth: teeth.map(|t| (t, BASE_VAR)),
            name,
            brightness,
        };
        if is_safe_spec_for_lead(who, &spec) {
            return Ok(spec);
        }
    }
    if saw_child && !saw_wrong_sex {
        Err("Nearest NPC cannot be used (adults only).".into())
    } else if saw_wrong_sex {
        let want = if who == LUCIA { "female" } else { "male" };
        Err(format!("No adult {want} NPC nearby (within {NEAREST_NPC_RADIUS_M:.0} m)."))
    } else {
        Err(format!("No compatible adult same-sex NPC nearby (within {NEAREST_NPC_RADIUS_M:.0} m)."))
    }
}

fn read_ped_pos(ped: usize) -> Option<[f32; 3]> {
    let mut raw = [0u8; 16];
    if !crate::mem::bytes(ped + pl::ENT_POS, &mut raw) {
        return None;
    }
    let pos = pl::unpack_sector_pos(&raw);
    pos.iter().all(|v| v.is_finite()).then_some(pos)
}

/// Reads the nearest adult same-sex NPC's worn `P_HEAD`, optional `P_FACE`, optional `P_TEETH`, and owner model.
/// Rejects children, cross-sex peds, and stock lead heads. Safe to call from UI or script thread (memory-only).
pub fn pick_from_nearest_npc(who: usize) -> Result<FaceSwapSpec, String> {
    if who >= 2 {
        return Err("Invalid protagonist slot.".into());
    }
    let b = base();
    if b == 0 {
        return Err("Game not ready yet.".into());
    }
    let pr = pl::read_player(&ProcMem, b);
    if pr.ped == 0 {
        return Err("Player ped not found.".into());
    }
    let Some(my_pos) = read_ped_pos(pr.ped) else {
        return Err("Player position unreadable.".into());
    };
    let live = crate::preview_copy::live_peds_with_models(b);
    let mut cands = Vec::new();
    for (ped, model) in live {
        if ped == 0 || ped == pr.ped || crate::preview_copy::is_our_ped(ped) {
            continue;
        }
        let Some(pos) = read_ped_pos(ped) else { continue };
        let dist_m = pl::distance(my_pos, pos);
        if dist_m > NEAREST_NPC_RADIUS_M {
            continue;
        }
        let r = pl::read_ped(&ProcMem, b, ped);
        let Some(mtype) = r.mtype else { continue };
        let Some(meta) = r.meta else { continue };
        let Ok((worn, _)) = pl::read_worn(&ProcMem, meta) else { continue };
        let head = worn.iter().rfind(|w| HEAD_SLOTS.contains(&w.cat)).map(|w| w.item);
        let face_part = worn.iter().rfind(|w| FACE_SLOTS.contains(&w.cat)).map(|w| w.item);
        let teeth = worn.iter().rfind(|w| w.cat == P_TEETH).map(|w| w.item);
        // Require a human upper/lower body piece or known head to reject animals/props whose marker != MALE_MARKER.
        let has_human_body = worn.iter().any(|w| {
            matches!(w.cat, 0x3817_131D | 0x4492_5BFD)
                || cac_core::people_facts::BODY_UPPER.binary_search(&w.item).is_ok()
                || cac_core::people_facts::BODY_LOWER.binary_search(&w.item).is_ok()
        });
        if head.is_none() || !has_human_body {
            continue;
        }
        let model_key = r.model_key.unwrap_or(model);
        let name = crate::STORY_CAST
            .get()
            .and_then(|sc| sc.id_of(model_key).map(str::to_string))
            .unwrap_or_else(|| format!("NPC {:08x}", head.unwrap_or(0)));
        cands.push(NpcCandidate {
            dist_m,
            model: model_key,
            mtype,
            head,
            face_part,
            teeth,
            name,
        });
    }
    pick_candidate_spec(who, &cands)
}

// ------------------------------------------------------------------------------------------ save-load & script tick

/// Save-load teardown: bumps load generation, clears Studio previews, resets bounded late-apply state,
/// and re-syncs save guard & donor pack pins for the incoming session.
pub fn on_save_load() {
    LOAD_GEN.fetch_add(1, AcqRel);
    let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded_locked(&mut st);
    for who in 0..2 {
        st.leads[who].preview = None;
        st.leads[who].late.reset();
        st.leads[who].pending_pack = None;
        sync_save_guard(who, st.leads[who].committed.as_ref());
    }
}

/// Script-thread tick: advances donor pack-only streaming for active Face Swaps and runs bounded late-apply
/// after save loads or lead switches (max 3 applies per `(ped, who, load_gen, face_gen)`, gated off during
/// cutscenes, loads, saves, and while the Studio menu is open).
pub fn tick() {
    let seq = crate::script_host::tick_seq();
    if seq != 0 && LAST_TICK_SEQ.swap(seq, AcqRel) == seq {
        return;
    }
    let b = base();
    if b == 0 || crate::vise_link::save_loading(b) {
        return;
    }
    let (active_packs, waiting_previews, committed_pair, cleared_pair) = {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        ensure_loaded_locked(&mut st);
        let mut packs: Vec<FaceSwapSpec> = Vec::new();
        let mut waiting: [Option<FaceSwapSpec>; 2] = [None, None];
        for who in 0..2 {
            if let Some(ref p) = st.leads[who].preview {
                if p.owner_model != 0 {
                    packs.push(p.clone());
                    if !st.leads[who].preview_pack_ready {
                        waiting[who] = Some(p.clone());
                    }
                }
            }
            if let Some(ref c) = st.leads[who].committed {
                if c.owner_model != 0 {
                    packs.push(c.clone());
                }
            }
        }
        (
            packs,
            waiting,
            [st.leads[LUCIA].committed.clone(), st.leads[JASON].committed.clone()],
            [st.leads[LUCIA].last_cleared.clone(), st.leads[JASON].last_cleared.clone()],
        )
    };

    // Unconditionally refresh `pack_hold` for active committed/previewed donor faces even when already
    // known in MetaPed so `pack_hold` never releases the donor pack after `DROP_MS` (30 s) on lead switches,
    // cutscenes, or streaming transitions (prevents pitch-black untextured heads).
    for spec in &active_packs {
        register_pack_owner_if_needed(spec);
        crate::pack_hold::note_needed(spec.item_hashes());
    }

    // Wake Studio preview & skin match the moment a pack-only donor head becomes resident in MetaPed.
    let mut preview_became_ready = false;
    for (who, maybe_spec) in waiting_previews.iter().enumerate() {
        if let Some(spec) = maybe_spec {
            if is_pack_ready(spec) {
                if let Ok(mut st) = ST.try_lock() {
                    if st.leads[who].preview.as_ref() == Some(spec) && !st.leads[who].preview_pack_ready {
                        st.leads[who].preview_pack_ready = true;
                        preview_became_ready = true;
                    }
                }
            }
        }
    }
    if preview_became_ready {
        bump_gen_and_notify();
    }

    // Bounded late-apply: gated off during Studio menu, cutscenes, loads, saves, or other active dresses.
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
    let (already_worn, label) = if let Some(spec) = committed_pair[who].as_ref() {
        if !is_pack_ready(spec) {
            return;
        }
        let head_on = worn.iter().any(|w| w.item == spec.head.0);
        let face_on = spec.face_part.is_none_or(|(f, _)| {
            worn.iter().any(|w| w.item == f || crate::add_items_logic::base_card_of(w.item) == f)
        });
        (head_on && face_on, format!("{} ({:08x})", spec.name, spec.head.0))
    } else if let Some(old) = cleared_pair[who].as_ref() {
        // Restore-to-stock case: live ped still wears the cleared donor face -> re-apply stock once.
        let stale_on = worn.iter().any(|w| old.contains_item(w.item));
        if !stale_on {
            if let Ok(mut st) = ST.try_lock() {
                st.leads[who].last_cleared = None;
            }
            return;
        }
        (false, format!("stock (clearing {:08x})", old.head.0))
    } else {
        return;
    };
    let load_gen = LOAD_GEN.load(Acquire);
    let face_gen = FACE_SWAP_GEN.load(Acquire);
    let now = now_ms();
    let should_apply = {
        let Ok(mut st) = ST.try_lock() else { return };
        if already_worn {
            st.leads[who].last_cleared = None;
        }
        st.leads[who].late.step(pr.ped, who, load_gen, face_gen, already_worn, now)
    };
    if should_apply {
        crate::log(&format!("face_swap: late-applying {label} on lead {who}"));
        crate::player_wear::request_face_swap_reapply();
    }
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mandy_spec() -> FaceSwapSpec {
        FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (0x5d78_8b10, BASE_VAR),
            face_part: Some((0x9342_c964, BASE_VAR)),
            teeth: None,
            name: "Mandy".into(),
            brightness: Some(150),
        }
    }

    fn reset_global_state() {
        let mut st = ST.lock().unwrap_or_else(|e| e.into_inner());
        *st = State::new();
        st.loaded = true;
        drop(st);
        crate::eye_save_guard::set_swapped_face(LUCIA, 0, 0, 0);
        crate::eye_save_guard::set_swapped_face(JASON, 0, 0, 0);
        crate::preview_copy::WANT.store(false, Relaxed);
    }

    #[test]
    fn overlay_and_beneath_replace_only_face_slots_and_preserve_body_and_grooming() {
        const LUCIA_TORSO: u32 = 0x492e_ee75;
        const LUCIA_LEGS: u32 = 0x07d2_7af3;
        const LUCIA_HAIR: u32 = 0x02b8_4ee7;
        const LUCIA_BROWS: u32 = 0x2e50_b2e8;
        const LUCIA_LASHES: u32 = 0x5305_781b;
        const SHIRT: u32 = 0x1234_5678;
        const TATTOO: u32 = 0x2234_5678;
        const MAKEUP: u32 = 0x3234_5678;

        let spec = FaceSwapSpec {
            owner_model: 0x1234_5678_9abc_def0,
            head: (0x5d78_8b10, 0x1111_2222),
            face_part: Some((0x9342_c964, BASE_VAR)),
            teeth: Some((0x7777_8888, BASE_VAR)),
            name: "Mandy".into(),
            brightness: Some(148),
        };
        let slot_of = |i: u32| crate::story_body_logic::part_slot(i);
        let original = vec![
            (LUCIA_HEAD, BASE_VAR),
            (LUCIA_FACE, BASE_VAR),
            (LUCIA_TEETH, BASE_VAR),
            (LUCIA_TORSO, BASE_VAR),
            (LUCIA_LEGS, BASE_VAR),
            (LUCIA_HAIR, BASE_VAR),
            (LUCIA_BROWS, BASE_VAR),
            (LUCIA_LASHES, BASE_VAR),
            (SHIRT, 0x4444_5555),
            (TATTOO, BASE_VAR),
            (MAKEUP, BASE_VAR),
        ];
        let mut dressed = original.clone();
        overlay_face_with(LUCIA, &spec, &mut dressed, &slot_of);

        assert!(dressed.contains(&(0x5d78_8b10, 0x1111_2222)));
        assert!(dressed.contains(&(0x9342_c964, BASE_VAR)));
        assert!(dressed.contains(&(0x7777_8888, BASE_VAR)));
        assert!(!dressed.iter().any(|p| p.0 == LUCIA_HEAD || p.0 == LUCIA_FACE || p.0 == LUCIA_TEETH));
        // Body, hair, brows, lashes, clothes, tattoos, makeup untouched!
        for keep in [
            (LUCIA_TORSO, BASE_VAR),
            (LUCIA_LEGS, BASE_VAR),
            (LUCIA_HAIR, BASE_VAR),
            (LUCIA_BROWS, BASE_VAR),
            (LUCIA_LASHES, BASE_VAR),
            (SHIRT, 0x4444_5555),
            (TATTOO, BASE_VAR),
            (MAKEUP, BASE_VAR),
        ] {
            assert!(dressed.contains(&keep), "missing untouched piece {keep:x?}");
        }

        // Beneath maps active swapped pieces cleanly back to stock Lucia head/face/teeth.
        let restored = beneath_with(LUCIA, &[&spec], &dressed);
        assert_eq!(restored, original);

        let ids: Vec<u32> = dressed.iter().map(|p| p.0).collect();
        let restored_ids = beneath_ids_with(LUCIA, &[&spec], &ids);
        let orig_ids: Vec<u32> = original.iter().map(|p| p.0).collect();
        assert_eq!(restored_ids, orig_ids);
    }

    #[test]
    fn overlay_without_optional_face_or_teeth_leaves_stock_eyes_and_teeth_alone() {
        let spec = FaceSwapSpec {
            owner_model: 0,
            head: (0x0014_ef91, BASE_VAR),
            face_part: None,
            teeth: None,
            name: "Ambient".into(),
            brightness: Some(141),
        };
        let slot_of = |i: u32| crate::story_body_logic::part_slot(i);
        let mut items = vec![
            (JASON_HEAD, BASE_VAR),
            (JASON_FACE, 0x6fa3_4840),
            (JASON_TEETH, BASE_VAR),
        ];
        overlay_face_with(JASON, &spec, &mut items, &slot_of);
        assert!(items.contains(&(0x0014_ef91, BASE_VAR)));
        assert!(items.contains(&(JASON_FACE, 0x6fa3_4840)), "stock eyes/variant untouched");
        assert!(items.contains(&(JASON_TEETH, BASE_VAR)), "stock teeth untouched");
    }

    #[test]
    fn pick_candidate_rejects_children_cross_sex_and_lead_heads() {
        let child_model = CHILD_MODELS[0];
        let child_head = CHILD_ITEMS[0];
        let cands = vec![
            // Closest is a child model
            NpcCandidate {
                dist_m: 1.0,
                model: child_model,
                mtype: 1,
                head: Some(0x5d78_8b10),
                face_part: None,
                teeth: None,
                name: "ChildModel".into(),
            },
            // Next is a child head item
            NpcCandidate {
                dist_m: 1.5,
                model: 0xaaaa_bbbb_cccc_dddd,
                mtype: 1,
                head: Some(child_head),
                face_part: None,
                teeth: None,
                name: "ChildItem".into(),
            },
            // Next is cross-sex (male while Lucia wants female)
            NpcCandidate {
                dist_m: 2.0,
                model: 0x1111_2222_3333_4444,
                mtype: 0,
                head: Some(0x0014_ef91),
                face_part: None,
                teeth: None,
                name: "MaleNPC".into(),
            },
            // Next is stock lead head
            NpcCandidate {
                dist_m: 2.5,
                model: 0x2222_3333_4444_5555,
                mtype: 1,
                head: Some(LUCIA_HEAD),
                face_part: None,
                teeth: None,
                name: "LeadClone".into(),
            },
            // Valid adult female NPC at 4.0 m
            NpcCandidate {
                dist_m: 4.0,
                model: 0x9999_8888_7777_6666,
                mtype: 1,
                head: Some(0x5d78_8b10),
                face_part: Some(0x9342_c964),
                teeth: None,
                name: "Mandy".into(),
            },
        ];
        let picked = pick_candidate_spec(LUCIA, &cands).expect("picks valid adult same-sex NPC");
        assert_eq!(picked.head.0, 0x5d78_8b10);
        assert_eq!(picked.face_part, Some((0x9342_c964, BASE_VAR)));
        assert_eq!(picked.owner_model, 0x9999_8888_7777_6666);

        // Only child & cross-sex candidates -> rejected cleanly.
        assert!(pick_candidate_spec(LUCIA, &cands[..4]).is_err());
        // Jason picks the male NPC at 2.0 m.
        let picked_m = pick_candidate_spec(JASON, &cands).expect("Jason picks male NPC");
        assert_eq!(picked_m.head.0, 0x0014_ef91);
        assert_eq!(picked_m.brightness, Some(141));
    }

    #[test]
    fn preview_commit_cancel_lifecycle_and_generation_bumps() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_global_state();

        let g0 = FACE_SWAP_GEN.load(Acquire);
        let mandy = sample_mandy_spec();

        set_preview(LUCIA, Some(mandy.clone()));
        assert!(FACE_SWAP_GEN.load(Acquire) > g0);
        assert_eq!(preview_for(LUCIA), Some(mandy.clone()));
        assert_eq!(committed_for(LUCIA), None);

        // Studio closed -> active_for returns committed (None); Studio open -> returns preview.
        crate::preview_copy::WANT.store(false, Relaxed);
        assert_eq!(active_for(LUCIA), None);
        crate::preview_copy::WANT.store(true, Relaxed);
        assert_eq!(active_for(LUCIA), Some(mandy.clone()));

        // Cancel drops preview & pending pack pin.
        let g1 = FACE_SWAP_GEN.load(Acquire);
        cancel_preview(LUCIA);
        assert!(FACE_SWAP_GEN.load(Acquire) > g1);
        assert_eq!(preview_for(LUCIA), None);
        assert_eq!(active_for(LUCIA), None);
        assert_eq!(ST.lock().unwrap().leads[LUCIA].pending_pack, None);

        // Set preview again and commit -> promotes to committed & updates eye_save_guard.
        set_preview(LUCIA, Some(mandy.clone()));
        let committed = commit_preview(LUCIA);
        assert_eq!(committed, Some(mandy.clone()));
        assert_eq!(preview_for(LUCIA), None);
        assert_eq!(committed_for(LUCIA), Some(mandy.clone()));
        assert_eq!(crate::eye_save_guard::SWAPPED_HEAD[LUCIA].load(Acquire), mandy.head.0);
        assert_eq!(crate::eye_save_guard::SWAPPED_FACE[LUCIA].load(Acquire), 0x9342_c964);

        // Clear via set_committed(None) clears eye_save_guard too.
        set_committed(LUCIA, None);
        assert_eq!(committed_for(LUCIA), None);
        assert_eq!(crate::eye_save_guard::SWAPPED_HEAD[LUCIA].load(Acquire), 0);
        assert_eq!(crate::eye_save_guard::SWAPPED_FACE[LUCIA].load(Acquire), 0);

        reset_global_state();
    }

    #[test]
    fn persistence_round_trips_and_rejects_unsafe_specs() {
        let mandy = sample_mandy_spec();
        let text = encode_state(false, Some(&mandy), None);
        let (auto_skin, leads) = parse_state(&text);
        assert!(!auto_skin);
        assert_eq!(leads[LUCIA], Some(mandy));
        assert_eq!(leads[JASON], None);

        let bad_text = format!(
            "auto_skin_match = on\n\
             lucia = 0000000000000000 {:08x}:44e21c90 - - - Child\n\
             jason = 0000000000000000 {:08x}:44e21c90 - - - Stock\n",
            CHILD_ITEMS[0], JASON_HEAD
        );
        let (auto_skin2, leads2) = parse_state(&bad_text);
        assert!(auto_skin2);
        assert!(leads2[LUCIA].is_none());
        assert!(leads2[JASON].is_none());
    }

    #[test]
    fn late_apply_is_bounded_to_three_tries_per_tuple_and_resets_on_change() {
        let mut s = LateApplyState::default();
        assert!(s.step(0x1000, LUCIA, 1, 1, false, 1_000));
        assert!(!s.step(0x1000, LUCIA, 1, 1, false, 1_500), "cooldown respected");
        assert!(s.step(0x1000, LUCIA, 1, 1, false, 2_500));
        assert!(s.step(0x1000, LUCIA, 1, 1, false, 4_000));
        assert!(!s.step(0x1000, LUCIA, 1, 1, false, 10_000), "capped at 3 tries");

        // Changing load_gen or face_gen resets budget cleanly.
        assert!(s.step(0x1000, LUCIA, 2, 1, false, 10_000));
        assert!(s.step(0x1000, LUCIA, 2, 2, false, 10_000));
        // Already worn does not fire and resets tries.
        assert!(!s.step(0x1000, LUCIA, 2, 2, true, 20_000));
    }

    #[test]
    fn restore_stock_and_donor_switch_scrub_previous_donor_face_and_teeth() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_global_state();
        crate::preview_copy::WANT.store(true, Relaxed);

        let donor_a = FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (0x5d78_8b10, BASE_VAR),
            face_part: Some((0x9342_c964, BASE_VAR)),
            teeth: Some((0x7777_8888, BASE_VAR)),
            name: "DonorA".into(),
            brightness: Some(150),
        };
        let donor_b = FaceSwapSpec {
            owner_model: 0,
            head: (0x0014_ef91, BASE_VAR),
            face_part: None,
            teeth: None,
            name: "DonorB".into(),
            brightness: Some(135),
        };

        set_preview(LUCIA, Some(donor_a.clone()));
        let mut pairs = vec![(LUCIA_HEAD, BASE_VAR), (LUCIA_FACE, BASE_VAR), (LUCIA_TEETH, BASE_VAR)];
        overlay_face(LUCIA, &mut pairs);
        assert!(pairs.contains(&(donor_a.head.0, BASE_VAR)));
        assert!(pairs.contains(&(0x9342_c964, BASE_VAR)));
        assert!(pairs.contains(&(0x7777_8888, BASE_VAR)));

        // Switching to Donor B (no custom face_part/teeth) restores stock eyes & teeth while swapping head.
        set_preview(LUCIA, Some(donor_b.clone()));
        overlay_face(LUCIA, &mut pairs);
        assert!(pairs.contains(&(donor_b.head.0, BASE_VAR)));
        assert!(pairs.contains(&(LUCIA_FACE, BASE_VAR)), "previous donor eyes scrubbed back to stock");
        assert!(pairs.contains(&(LUCIA_TEETH, BASE_VAR)), "previous donor teeth scrubbed back to stock");
        assert!(!pairs.iter().any(|p| p.0 == 0x9342_c964 || p.0 == 0x7777_8888));

        // Commit Donor A then stage Stock preview -> overlay_face scrubs preview copy back to stock until Wear/cancel.
        set_committed(LUCIA, Some(donor_a.clone()));
        let mut preview_copy = vec![(donor_a.head.0, BASE_VAR), (0x9342_c964, BASE_VAR), (0x7777_8888, BASE_VAR)];
        set_preview_stock(LUCIA);
        assert!(has_pending_preview(LUCIA));
        overlay_face(LUCIA, &mut preview_copy);
        assert_eq!(preview_copy, vec![(LUCIA_HEAD, BASE_VAR), (LUCIA_FACE, BASE_VAR), (LUCIA_TEETH, BASE_VAR)]);
        // Commit stock preview -> committed is cleared.
        assert_eq!(commit_preview(LUCIA), None);
        assert_eq!(committed_for(LUCIA), None);

        // Commit Donor A then clear to stock -> overlay_face restores stock head/eyes/teeth.
        set_committed(LUCIA, Some(donor_a.clone()));
        let mut live = vec![(donor_a.head.0, BASE_VAR), (0x9342_c964, BASE_VAR), (0x7777_8888, BASE_VAR)];
        set_committed(LUCIA, None);
        overlay_face(LUCIA, &mut live);
        assert_eq!(live, vec![(LUCIA_HEAD, BASE_VAR), (LUCIA_FACE, BASE_VAR), (LUCIA_TEETH, BASE_VAR)]);

        reset_global_state();
    }

    #[test]
    fn late_apply_requires_sustained_stability_before_resetting_retry_cap() {
        let mut st = LateApplyState::default();
        assert!(st.step(0x1000, LUCIA, 1, 1, false, 1_000));
        // Brief 500 ms worn blip must NOT reset retry counter (prevents oscillation ping-pong).
        assert!(!st.step(0x1000, LUCIA, 1, 1, true, 1_500));
        assert!(st.step(0x1000, LUCIA, 1, 1, false, 2_600));
        assert!(!st.step(0x1000, LUCIA, 1, 1, true, 3_000));
        assert!(st.step(0x1000, LUCIA, 1, 1, false, 4_200));
        // Cap reached (LATE_APPLY_MAX == 3): stays capped across another short blip.
        assert!(!st.step(0x1000, LUCIA, 1, 1, true, 5_000));
        assert!(!st.step(0x1000, LUCIA, 1, 1, false, 7_000));
        // Sustained stability >= LATE_APPLY_STABLE_MS resets retry cap.
        assert!(!st.step(0x1000, LUCIA, 1, 1, true, 10_000));
        assert!(!st.step(0x1000, LUCIA, 1, 1, true, 10_000 + LATE_APPLY_STABLE_MS));
        assert!(st.step(0x1000, LUCIA, 1, 1, false, 20_000));
    }
}
