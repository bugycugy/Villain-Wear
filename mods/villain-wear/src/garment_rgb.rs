//! Any-garment live per-piece RGB dyeing runtime (`0xf00`-byte material parameter block builder).
//!
//! Adapted from Modmee Character Editor v0.37.1 (`garment_rgb.inc`, GPL-3.0-or-later,
//! <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use cac_body_pure::garment_rgb::{
    self as pure, DyeAction, Parameter, PieceZoneState, PresetCopy, Route, SavedDye, WornPieceInfo,
    FORCED_SLOTS, MAX_PARAMS, PRESET_SIZE, TABLE_SIZE,
};

use crate::guard::guarded;
use crate::mem;

pub const DYE_FILE: &str = "villain-wear-garment-colours.txt";

// ----------------------------------------------------------------------------------------------- 1.0.2.1 RVAs

const RVA_REQUEST: usize = 0x004d_36f0;
const RVA_SETUP: usize = 0x035b_55d5;
const RVA_POPULATE: usize = 0x004d_3b83;
const RVA_COMMIT: usize = 0x004d_3910;
const RVA_LOOP_STORE: usize = 0x004d_3920;
const RVA_PLAYER_PED: usize = 0x0ab5_6e38;

const SHADER_VAR_KEEP_BLOCK: u32 = 0x9917_7ad3 & 0x3fff_ffff;
/// Routes (1 = Forced, 4 = Bare, 8 = Donor borrow).
/// Forced + safe Bare (zeroed private preset + 32 `TILE_KEY` entries for preset-less items with
/// `keeps_block(piece) == Some(false)`); donor-borrow (bit 8) stays OFF so textures never leak between garments.
const ROUTES_ALL: u32 = 1 | 4;

static FAULT: AtomicBool = AtomicBool::new(false);
static ABI_OK: AtomicU32 = AtomicU32::new(0); // 0=unchecked, 1=ok, 2=bad

#[inline]
fn valid_ptr(a: usize) -> bool {
    (0x1_0000..0x7fff_ffff_f000).contains(&a) && (a & 7) == 0
}

#[inline]
fn ptr_at(a: usize) -> Option<usize> {
    let p = mem::u64(a)? as usize;
    valid_ptr(p).then_some(p)
}

fn sig(base: usize, rva: usize, want: &[u8]) -> bool {
    let mut buf = [0u8; 32];
    want.len() <= buf.len() && mem::bytes(base + rva, &mut buf[..want.len()]) && &buf[..want.len()] == want
}

fn check_abi(base: usize) -> bool {
    if base == 0 || FAULT.load(Acquire) {
        return false;
    }
    sig(base, RVA_REQUEST, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x90, 0, 0, 0, 0x48, 0x89, 0xce])
        && sig(base, RVA_SETUP, &[0x0f, 0xb6, 0x54, 0x08, 0x25, 0x44, 0x0f, 0xb6, 0x4c, 0x08, 0x24, 0x48, 0x89, 0xf1, 0x89, 0x54, 0x24, 0x20, 0x44, 0x89, 0xf2])
        && sig(base, RVA_POPULATE, &[0x4c, 0x89, 0xf1, 0xe8, 0xf5, 0x7e, 0x2f, 0x01, 0xba, 0, 0x0f, 0, 0, 0x4c, 0x89, 0xf1])
        && sig(base, RVA_COMMIT, &[0x89, 0xd0, 0x48, 0xc1, 0xe0, 0x07, 0x44, 0x89, 0x44, 0x01, 0x74, 0xc3])
}

fn check_bare_abi(base: usize) -> bool {
    sig(base, RVA_LOOP_STORE, &[0x48, 0x63, 0xc2, 0x44, 0x89, 0x84, 0x81, 0x28, 0x01, 0x00, 0x00, 0xc3])
}

pub fn available() -> bool {
    if FAULT.load(Acquire) {
        return false;
    }
    match ABI_OK.load(Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let base = crate::preview_copy::base();
            if base == 0 {
                return false;
            }
            let ok = check_abi(base);
            ABI_OK.store(if ok { 1 } else { 2 }, Release);
            crate::log(&format!("garment_rgb: ABI check {}", if ok { "OK (1.0.2.1)" } else { "incompatible" }));
            ok
        }
    }
}

#[inline]
fn offset_ok(v: u32) -> bool {
    v > 0 && (v % 0xf00) == 0 && v < 320 * 0xf00
}

// ----------------------------------------------------------------------------------------------- piece snapshot

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Garment {
    actor: usize,
    handler: usize,
    appearance: usize,
    list: usize,
    render: usize,
    piece: usize,
    texture_list: usize,
    preset: usize,
    table: usize,
    colours: usize,
    slot: u32,
    size: u32,
    item: u32,
    place: u32,
    flags: u32,
    wear: u8,
    blend: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Snapshot {
    g: Garment,
    offset: u32,
    params: Vec<Parameter>,
    route: Route,
    donor: usize,
}

#[derive(Clone, Copy, Debug)]
struct OwnBlock {
    actor: usize,
    slot: u32,
    item: u32,
    offset: u32,
    wrinkle: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DyeSpec {
    whole: Option<[u8; 3]>,
    zones: Vec<(u8, [u8; 3])>,
}

impl DyeSpec {
    fn is_empty(&self) -> bool {
        self.whole.is_none() && self.zones.is_empty()
    }

    fn single(rgb: [u8; 3]) -> Self {
        Self { whole: Some(rgb), zones: Vec::new() }
    }

    fn fallback_rgb(&self) -> Option<[u8; 3]> {
        self.whole.or_else(|| self.zones.first().map(|&(_, c)| c))
    }
}

#[derive(Default)]
struct DyeState {
    loaded_book: bool,
    saved: Vec<SavedDye>,
    owned: Vec<OwnBlock>,
    worn_copy: Vec<Snapshot>,
    last_copy_ped: usize,
    last_refresh: Option<Instant>,
    last_world_sync: Option<Instant>,
    /// Tracks `(actor, model, item, spec)` already dyed on live world peds (player + partner) so we don't spam `+0x4d36f0`.
    world_applied: Vec<(usize, u64, u32, DyeSpec)>,
    /// `(item, spec)` saved dyes that took on the current menu copy; the rest are tried again on every scan (a piece
    /// seen before it is drawn, or before the copy's model is known, refused the first try: owner 12-17). No slot in
    /// the key: a piece's slot moves while it stays worn, and dyeing it again shifted its colour (owner 12-17).
    copy_applied: Vec<(u32, DyeSpec)>,
    /// `coll_dress::COPY_DRESSED` when `copy_applied` was last cleared, and when to clear it once more: the pieces of
    /// a new whole look are drawn a moment after the dress, and a dye that landed before that is lost with them.
    copy_dressed: u64,
    copy_redye_at: Option<Instant>,
    /// The pieces of that look (`coll_dress::DRESSED_LOOK`): pieces outside it keep their mark.
    copy_redye_items: Vec<u32>,
    /// Dyes tried on the copy and not saved yet (`DyeAction::Try`): saved by Wear, dropped otherwise.
    trials: Vec<SavedDye>,
    /// Debounce timestamp for persisting `saved` to disk (flushed 400 ms after last drag change or immediately on menu close/Wear).
    book_dirty_at: Option<Instant>,
    /// The preset copies handed to the dye request, per `(render, slot)`.
    presets: Vec<(usize, u32, Box<PresetCopy>)>,
}

const BOOK_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

static STATE: LazyLock<Mutex<DyeState>> = LazyLock::new(|| Mutex::new(DyeState::default()));

fn owned_block(st: &DyeState, g: &Garment, offset: u32) -> bool {
    offset != 0
        && st.owned.iter().any(|o| o.actor == g.actor && o.slot == g.slot && o.item == g.item && o.offset == offset)
}

fn record_owned(st: &mut DyeState, g: &Garment, offset: u32, wrinkle: u32) {
    if let Some(o) = st.owned.iter_mut().find(|o| o.actor == g.actor && o.slot == g.slot && o.item == g.item) {
        o.offset = offset;
        return;
    }
    if st.owned.len() >= 128 {
        st.owned.remove(0);
    }
    st.owned.push(OwnBlock { actor: g.actor, slot: g.slot, item: g.item, offset, wrinkle });
}

fn disown_block(st: &mut DyeState, g: &Garment) -> Option<u32> {
    let pos = st.owned.iter().position(|o| o.actor == g.actor && o.slot == g.slot && o.item == g.item)?;
    Some(st.owned.remove(pos).wrinkle)
}

/// Returns `Some(true)` if every material of `model` carries shader var `0x99177ad3` (game keeps its block),
/// `Some(false)` if at least one lacks it (eligible for `Bare` route), `None` if unreadable.
fn keeps_block(model: usize) -> Option<bool> {
    let group = ptr_at(model + 0x10)?;
    let n = mem::u16(group + 0x18)? as usize;
    if n > 256 {
        return None;
    }
    let mats = if n > 0 { ptr_at(group + 0x10)? } else { 0 };
    for k in 0..n {
        let material = ptr_at(mats + k * 8)?;
        let shader = ptr_at(material)?;
        let vars = ptr_at(shader + 0xc98)?;
        let count = mem::u8(vars + 8 + 3)? as usize;
        let at = mem::u16(vars + 8 + 0xe)? as usize;
        let mut found = false;
        for j in 0..count {
            let entry = mem::u32(vars + 8 + at + j * 8)?;
            if (entry >> 2) == SHADER_VAR_KEEP_BLOCK {
                found = true;
                break;
            }
        }
        if !found {
            return Some(false);
        }
    }
    Some(true)
}

fn read_params(addr: usize, count: usize) -> Option<Vec<Parameter>> {
    if count == 0 {
        return Some(Vec::new());
    }
    if count > MAX_PARAMS {
        return None;
    }
    let mut raw = vec![0u8; count * std::mem::size_of::<Parameter>()];
    if !mem::bytes(addr, &mut raw) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for chunk in raw.chunks_exact(12) {
        out.push(Parameter {
            key: u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
            value: u32::from_le_bytes(chunk[4..8].try_into().unwrap()),
            layer: chunk[8],
            part: chunk[9],
            reserved: u16::from_le_bytes([chunk[10], chunk[11]]),
        });
    }
    Some(out)
}

fn donor_of(st: &DyeState, ped: usize) -> usize {
    for i in 0..sample_bound(ped) {
        if let Some(d) = sample_any(st, ped, i, 1) {
            if d.g.preset != 0
                && d.params.len() + FORCED_SLOTS <= MAX_PARAMS
                && d.params.windows(2).all(|w| w[0].key <= w[1].key)
            {
                return d.g.preset;
            }
        }
    }
    0
}

/// How many indices `sample_any` can accept for `ped`: it refuses every `i` at or past the appearance's piece count
/// (and every `i` when the chain is unreadable or the count is over 64), so the 0..64 walks stop there.
fn sample_bound(ped: usize) -> u32 {
    if !valid_ptr(ped) {
        return 0;
    }
    let Some(count) = ptr_at(ped + 0x28).and_then(|h| ptr_at(h + 0x150)).and_then(|a| mem::u32(a + 0x1c)) else { return 0 };
    if count > 64 { 0 } else { count }
}

/// True when `item` (or its fur card / added-item parent) is owned by `cac_core::mat_override::SPECS`
/// (`0xc698_79c5` Fox, `0xf253_ef95` Cat), so `garment_rgb` and `mat_override` never fight over `(handler, slot)`.
fn is_mat_override_item(item: u32) -> bool {
    let card = crate::add_items_logic::fur_card_of(item);
    let parent = crate::add_items_logic::parent_of_added_child(item);
    cac_core::mat_override::SPECS
        .iter()
        .any(|s| item == s.item || card == s.item || parent == Some(s.item))
}

fn sample_any(st: &DyeState, ped: usize, i: u32, routes: u32) -> Option<Snapshot> {
    let any_forced = (routes & 1) != 0;
    if !valid_ptr(ped) || i >= 64 {
        return None;
    }
    let handler = ptr_at(ped + 0x28)?;
    let appearance = ptr_at(handler + 0x150)?;
    let count = mem::u32(appearance + 0x1c)?;
    if count > 64 || i >= count {
        return None;
    }
    let list = ptr_at(appearance + 0x20)?;
    let n = mem::u32(appearance + 0x28)?;
    if n > 64 || i >= n {
        return None;
    }
    let models = ptr_at(appearance + 0x30)?;
    let render = ptr_at(handler + 0x300)?;
    let state = ptr_at(handler + 0x870)?;
    let cap = mem::u32(state + 12)?;
    if cap > 128 || i >= cap {
        return None;
    }
    let texture_list = ptr_at(state + 16)?;
    let rec = list + 0x110 * (i as usize);
    let item = mem::u32(rec + 0x10)?;
    let place = mem::u32(rec + 0x1c)?;
    let offset = mem::u32(render + (i as usize) * 128 + 0x74)?;
    if item == 0 || item == u32::MAX || is_mat_override_item(item) {
        return None;
    }
    let gate = mem::u32(handler + 0x318 + (i as usize) * 4)?;
    if gate == 0 {
        return None;
    }
    let wear = mem::u8(rec + 0x24)?;
    let blend = mem::u8(rec + 0x25)?;
    let mut piece = 0usize;
    for k in [48usize, 24, 0] {
        if let Some(m) = ptr_at(models + (i as usize) * 80 + k) {
            piece = m;
            break;
        }
    }
    if piece == 0 {
        return None;
    }
    let raw_preset = mem::u64(rec + 8)? as usize;
    if raw_preset == 0 {
        // Route Bare (no preset)
        if (routes & 4) == 0 || keeps_block(piece)? {
            return None;
        }
        let g = Garment {
            actor: ped,
            handler,
            appearance,
            list,
            render,
            piece,
            texture_list,
            preset: 0,
            table: 0,
            colours: 0,
            slot: i,
            size: 0,
            item,
            place,
            flags: 0,
            wear,
            blend,
        };
        if offset != 0 && !owned_block(st, &g, offset) {
            return None;
        }
        let donor = if (routes & 8) != 0 { donor_of(st, ped) } else { 0 };
        return Some(Snapshot { g, offset, params: Vec::new(), route: Route::Bare, donor });
    }
    if !valid_ptr(raw_preset) {
        return None;
    }
    if mem::u8(rec + 0x26)? != 1 {
        return None;
    }
    let table = ptr_at(raw_preset + 8)?;
    let flags = mem::u32(table + 4)?;
    let size = mem::u32(table + 0x7c)?;
    if size as usize > MAX_PARAMS {
        return None;
    }
    let colours = if size > 0 {
        ptr_at(table + 0x80)?
    } else if any_forced {
        mem::u64(table + 0x80)? as usize
    } else {
        return None;
    };
    if !offset_ok(offset) {
        return None;
    }
    let params = read_params(colours, size as usize)?;
    let route = if params.iter().any(pure::usable) {
        Route::Layered
    } else if any_forced {
        Route::Forced
    } else {
        return None;
    };
    let g = Garment {
        actor: ped,
        handler,
        appearance,
        list,
        render,
        piece,
        texture_list,
        preset: raw_preset,
        table,
        colours,
        slot: i,
        size,
        item,
        place,
        flags,
        wear,
        blend,
    };
    Some(Snapshot { g, offset, params, route, donor: 0 })
}

// ----------------------------------------------------------------------------------------------- guarded engine calls

fn call_request(base: usize, g: &Garment, preset_arg: usize) -> bool {
    let f: extern "win64" fn(usize, u32, usize, u32, u32) = unsafe { std::mem::transmute(base + RVA_REQUEST) };
    match guarded(|| f(g.handler, g.slot, preset_arg, g.wear as u32, g.blend as u32)) {
        Ok(()) => true,
        Err(_) => {
            FAULT.store(true, Release);
            crate::log("garment_rgb: FAULT inside +0x4d36f0; disabling garment dye for session");
            false
        }
    }
}

fn call_store_zero(base: usize, rva: usize, first: usize, slot: u32) -> bool {
    let f: extern "win64" fn(usize, u32, u32) = unsafe { std::mem::transmute(base + rva) };
    match guarded(|| f(first, slot, 0)) {
        Ok(()) => true,
        Err(_) => {
            FAULT.store(true, Release);
            false
        }
    }
}

fn invoke_dye(base: usize, st: &mut DyeState, snap: &Snapshot, spec: Option<&DyeSpec>) -> bool {
    if FAULT.load(Acquire) || !available() {
        return false;
    }
    let g = &snap.g;
    match spec.filter(|s| !s.is_empty()) {
        Some(spec) => {
            let mut copy = Box::new(PresetCopy::default());
            let whole24 = spec.whole.map(pure::rgb_to_u32);
            let zone24: Vec<(u8, u32)> = spec.zones.iter().map(|&(z, c)| (z, pure::rgb_to_u32(c))).collect();
            let ok = match snap.route {
                Route::Layered | Route::Forced => {
                    let mut pbuf = [0u8; PRESET_SIZE];
                    let mut tbuf = [0u8; TABLE_SIZE];
                    mem::bytes(g.preset, &mut pbuf)
                        && mem::bytes(g.table, &mut tbuf)
                        && copy.prepare_preset_zones(
                            snap.route,
                            &pbuf,
                            &tbuf,
                            g.table as u64,
                            g.colours as u64,
                            g.flags,
                            &snap.params,
                            whole24,
                            &zone24,
                        )
                }
                Route::Bare => {
                    if !check_bare_abi(base) {
                        return false;
                    }
                    let Some(rgb) = spec.fallback_rgb() else { return false };
                    let rgb24 = pure::rgb_to_u32(rgb);
                    let donor_data = if snap.donor != 0 {
                        let mut dp = [0u8; PRESET_SIZE];
                        let mut dt = [0u8; TABLE_SIZE];
                        if mem::bytes(snap.donor, &mut dp) {
                            let inner = u64::from_le_bytes(dp[8..16].try_into().unwrap()) as usize;
                            if valid_ptr(inner) && mem::bytes(inner, &mut dt) {
                                let sz = u32::from_le_bytes(dt[0x7c..0x80].try_into().unwrap()) as usize;
                                let col = u64::from_le_bytes(dt[0x80..0x88].try_into().unwrap()) as usize;
                                if sz <= MAX_PARAMS && (sz == 0 || valid_ptr(col)) {
                                    read_params(col, sz).map(|vp| (dp, dt, vp))
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    match &donor_data {
                        Some((dp, dt, vp)) => copy.prepare_bare(Some((dp, dt, vp.as_slice())), rgb24),
                        None => copy.prepare_bare(None, rgb24),
                    }
                }
            };
            if !ok {
                return false;
            }
            copy.rebind_pointers();
            // the request may keep the preset pointer (render slot, deferred job): the copy lives until this garment
            // slot is dyed again or the state is dropped; a Box's heap address does not move with the Box
            let preset = copy.preset_ptr();
            st.presets.retain(|(r, sl, _)| !(*r == g.render && *sl == g.slot));
            if st.presets.len() >= 128 {
                st.presets.remove(0);
            }
            st.presets.push((g.render, g.slot, copy));
            if g.preset != 0 {
                call_request(base, g, preset)
            } else {
                let wrinkle_at = g.render + (g.slot as usize) * 128 + 0x5c;
                let offset_at = g.render + (g.slot as usize) * 128 + 0x74;
                let wrinkle = mem::u32(wrinkle_at).unwrap_or(u32::MAX);
                if !call_request(base, g, preset) {
                    return false;
                }
                if let Some(after) = mem::u32(offset_at) {
                    if after != 0 {
                        record_owned(st, g, after, wrinkle);
                    }
                }
                true
            }
        }
        None => {
            if g.preset != 0 {
                call_request(base, g, g.preset)
            } else {
                if !check_bare_abi(base) || !valid_ptr(g.render) || !valid_ptr(g.handler) || g.slot >= 64 {
                    return false;
                }
                if !call_store_zero(base, RVA_LOOP_STORE, g.handler + 0x2f0, g.slot)
                    || !call_store_zero(base, RVA_COMMIT, g.render, g.slot)
                {
                    return false;
                }
                if let Some(wrinkle) = disown_block(st, g) {
                    let wrinkle_at = g.render + (g.slot as usize) * 128 + 0x5c;
                    if wrinkle != u32::MAX && mem::u32(wrinkle_at) == Some(u32::MAX) {
                        let _ = guarded(|| unsafe {
                            std::ptr::write_volatile(wrinkle_at as *mut u32, wrinkle);
                        });
                    }
                }
                true
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------- persistence & UI sync

fn ensure_loaded(st: &mut DyeState) {
    if st.loaded_book {
        return;
    }
    st.loaded_book = true;
    if let Some(Ok(text)) = crate::read_beside(DYE_FILE, 1 << 20) {
        st.saved = pure::parse_saved(&text);
        if !st.saved.is_empty() {
            pure::lock().saved_entries = st.saved.clone();
            crate::log(&format!("garment_rgb: loaded {} saved garment dyes", st.saved.len()));
        }
    }
}

fn save_book(st: &DyeState) {
    let text = pure::format_saved(&st.saved);
    let _ = crate::write_beside_atomic(DYE_FILE, &text);
}

fn mark_book_dirty(st: &mut DyeState) {
    st.book_dirty_at = Some(Instant::now());
}

fn flush_book(st: &mut DyeState, force: bool) {
    let Some(at) = st.book_dirty_at else { return };
    if force || at.elapsed() >= BOOK_SAVE_DEBOUNCE {
        st.book_dirty_at = None;
        save_book(st);
    }
}

fn item_label(item: u32, slot: u32) -> String {
    if let Some(cat) = crate::catalog() {
        if let Some(it) = cat.get(item) {
            return it.name.clone();
        }
    }
    format!("Piece #{slot} ({item:08x})")
}

fn entry_matches_snap(e: &SavedDye, model: u64, snap: &Snapshot) -> bool {
    e.model == model
        && e.item == snap.g.item
        && e.place == snap.g.place
        && e.flags == snap.g.flags
        && e.route == snap.route
}

fn saved_spec_for(st: &DyeState, model: u64, snap: &Snapshot, include_trials: bool) -> DyeSpec {
    let mut spec = DyeSpec::default();
    let mut matched_exact = false;
    for e in &st.saved {
        if entry_matches_snap(e, model, snap) {
            matched_exact = true;
            match e.zone {
                None => spec.whole = Some(e.rgb),
                Some(z) => {
                    if let Some(slot) = spec.zones.iter_mut().find(|(zi, _)| *zi == z) {
                        slot.1 = e.rgb;
                    } else {
                        spec.zones.push((z, e.rgb));
                    }
                }
            }
        }
    }
    // Look-restored entries saved before a piece was scanned carry place=0, flags=0, zone=None.
    if !matched_exact {
        if let Some(e) = st
            .saved
            .iter()
            .rev()
            .find(|e| e.model == model && e.item == snap.g.item && e.place == 0 && e.flags == 0 && e.zone.is_none())
        {
            spec.whole = Some(e.rgb);
        }
    }
    if include_trials {
        for t in &st.trials {
            if t.model == model && t.item == snap.g.item {
                match t.zone {
                    None => {
                        spec.whole = Some(t.rgb);
                        spec.zones.clear();
                    }
                    Some(z) => {
                        if let Some(slot) = spec.zones.iter_mut().find(|(zi, _)| *zi == z) {
                            slot.1 = t.rgb;
                        } else {
                            spec.zones.push((z, t.rgb));
                        }
                    }
                }
            }
        }
    }
    spec.zones.sort_unstable_by_key(|&(z, _)| z);
    spec
}

fn publish_ui(st: &DyeState, model: u64) {
    let mut ui = pure::lock();
    ui.enabled = available();
    ui.model = model;
    if ui.saved_entries != st.saved {
        ui.saved_entries = st.saved.clone();
    }
    let mut new_zone_state: Vec<PieceZoneState> = Vec::with_capacity(st.worn_copy.len());
    let new_pieces: Vec<WornPieceInfo> = st
        .worn_copy
        .iter()
        .map(|s| {
            let zones = pure::zone_count(&s.params);
            let prev_sel = ui
                .pieces
                .iter()
                .find(|p| p.item == s.g.item)
                .and_then(|p| p.selected_zone)
                .filter(|&z| zones > 1 && z < zones);
            let spec = saved_spec_for(st, model, s, true);
            let base_rgbs: Vec<[u8; 3]> = (0..zones)
                .map(|z| pure::u32_to_rgb(pure::base_colour_for_zone(&s.params, s.route, Some(z)).unwrap_or(0x808080)))
                .collect();
            let zone_dyed: Vec<Option<[u8; 3]>> = (0..zones)
                .map(|z| spec.zones.iter().find(|&&(zi, _)| zi == z).map(|&(_, c)| c))
                .collect();
            let base_rgb = match prev_sel {
                Some(z) => base_rgbs.get(z as usize).copied().unwrap_or(base_rgbs[0]),
                None => base_rgbs.first().copied().unwrap_or([0x80, 0x80, 0x80]),
            };
            let dyed_rgb = match prev_sel {
                Some(z) => zone_dyed.get(z as usize).copied().flatten().or(spec.whole),
                None => spec.whole.or_else(|| zone_dyed.iter().flatten().next().copied()),
            };
            new_zone_state.push(PieceZoneState {
                item: s.g.item,
                base_rgbs,
                whole_dyed: spec.whole,
                zone_dyed,
            });
            WornPieceInfo {
                slot: s.g.slot,
                item: s.g.item,
                place: s.g.place,
                label: item_label(s.g.item, s.g.slot),
                route: s.route,
                base_rgb,
                dyed_rgb,
                zones,
                selected_zone: prev_sel,
            }
        })
        .collect();
    if ui.zone_state != new_zone_state {
        ui.zone_state = new_zone_state;
    }
    if ui.pieces != new_pieces {
        ui.pieces = new_pieces;
        if ui.selected >= ui.pieces.len() {
            ui.selected = 0;
        }
    }
}

fn ped_model_key(ped: usize) -> u64 {
    if !valid_ptr(ped) {
        return 0;
    }
    ptr_at(ped + 0x20).and_then(|a| mem::u64(a + 0x60)).unwrap_or(0)
}

/// Resolves the live partner ped pointer and model key (`preview_copy::partner_handle()` + ped pool fallback).
fn resolve_partner_ped(base: usize, player_ped: usize, player_model: u64) -> Option<(usize, u64)> {
    let other_lead = match player_model {
        m if m == crate::target_logic::LUCIA_MODEL => Some(crate::target_logic::JASON_MODEL),
        m if m == crate::target_logic::JASON_MODEL => Some(crate::target_logic::LUCIA_MODEL),
        _ => None,
    };
    if let Some(h) = crate::preview_copy::partner_handle().filter(|&h| crate::preview_copy::exists(h)) {
        let p = crate::preview_copy::ped_ptr(base, h, 0);
        if valid_ptr(p) && p != player_ped {
            let m = ped_model_key(p);
            if m != 0 {
                return Some((p, m));
            }
        }
        if let Some(other) = other_lead {
            let p = crate::preview_copy::ped_ptr(base, h, other);
            if valid_ptr(p) && p != player_ped {
                return Some((p, other));
            }
        }
    }
    if let Some(want_m) = other_lead {
        if let Some((p, m)) = crate::preview_copy::live_peds_with_models(base)
            .into_iter()
            .find(|&(p, m)| valid_ptr(p) && p != player_ped && m == want_m)
        {
            return Some((p, m));
        }
    }
    None
}

// ----------------------------------------------------------------------------------------------- tick / unload

pub fn tick() {
    if !available() || FAULT.load(Acquire) {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded(&mut st);

    // Apply any queued Saved Looks garment dye snapshot (works both in menu and headless).
    if let Some((look_model, look_dyes)) = pure::lock().pending_look_dyes.take() {
        if look_model != 0 {
            st.saved.retain(|e| e.model != look_model);
            st.trials.retain(|t| t.model != look_model);
            for (item, rgb24) in look_dyes {
                if item == 0 || item == u32::MAX || rgb24 > 0x00ff_ffff {
                    continue;
                }
                let rgb = pure::u32_to_rgb(rgb24);
                let matched = st
                    .worn_copy
                    .iter()
                    .find(|s| s.g.item == item)
                    .map(|s| (s.g.place, s.g.flags, s.route));
                let (place, flags, route) = matched.unwrap_or((0, 0, Route::Layered));
                st.saved.push(SavedDye {
                    model: look_model,
                    item,
                    place,
                    flags,
                    route,
                    zone: None,
                    rgb,
                });
            }
            st.copy_applied.clear();
            st.world_applied.retain(|a| a.1 != look_model);
            st.last_refresh = None;
            st.last_world_sync = None;
            mark_book_dirty(&mut st);
            flush_book(&mut st, true);
        }
    }

    let copy_ped = crate::preview_copy::COPY_PED.load(Acquire);
    let menu_open = crate::preview_copy::WANT.load(Relaxed);

    if menu_open && copy_ped != 0 {
        let model = crate::preview_copy::TARGET_MODEL.load(Acquire);
        let need_scan = st.last_copy_ped != copy_ped
            || st.last_refresh.is_none_or(|t| t.elapsed() >= Duration::from_millis(350));
        if need_scan {
            let same_ped = st.last_copy_ped == copy_ped;
            st.last_copy_ped = copy_ped;
            st.last_refresh = Some(Instant::now());
            let mut now = Vec::new();
            for i in 0..sample_bound(copy_ped) {
                if let Some(s) = sample_any(&st, copy_ped, i, ROUTES_ALL) {
                    now.push(s);
                }
            }
            if !same_ped {
                st.copy_applied.clear();
            }
            // a whole look on the copy rebuilt every piece: their saved and tried dyes go on again (once now, once
            // when the pieces are drawn)
            let dressed = crate::coll_dress::COPY_DRESSED.load(Relaxed);
            if dressed != st.copy_dressed {
                st.copy_dressed = dressed;
                st.copy_redye_items = crate::coll_dress::DRESSED_LOOK.lock().map(|l| l.clone()).unwrap_or_default();
                let items = std::mem::take(&mut st.copy_redye_items);
                st.copy_applied.retain(|a| !items.contains(&a.0));
                st.copy_redye_items = items;
                st.copy_redye_at = Some(Instant::now() + Duration::from_millis(700));
            } else if st.copy_redye_at.is_some_and(|t| Instant::now() >= t) {
                st.copy_redye_at = None;
                let items = std::mem::take(&mut st.copy_redye_items);
                st.copy_applied.retain(|a| !items.contains(&a.0));
            }
            if now != st.worn_copy {
                st.worn_copy = now;
                // a piece taken off forgets its dye, so wearing it again dyes it again
                let worn: Vec<u32> = st.worn_copy.iter().map(|s| s.g.item).collect();
                st.copy_applied.retain(|a| worn.contains(&a.0));
            }
            // Saved dyes go onto copy pieces once each: a shirt change rebuilds every piece's render state, and dyeing
            // the unchanged pants again recoloured them each time (owner 12-17)
            let to_apply: Vec<(Snapshot, DyeSpec)> = st
                .worn_copy
                .iter()
                .filter_map(|s| {
                    let spec = saved_spec_for(&st, model, s, true);
                    (!spec.is_empty()).then(|| (s.clone(), spec))
                })
                .filter(|(s, spec)| !st.copy_applied.contains(&(s.g.item, spec.clone())))
                .collect();
            for (snap, spec) in to_apply {
                if invoke_dye(base, &mut st, &snap, Some(&spec)) {
                    st.copy_applied.retain(|a| a.0 != snap.g.item);
                    st.copy_applied.push((snap.g.item, spec));
                    crate::log(&format!("garment_rgb: saved dye on the menu copy slot={} item={:08x}", snap.g.slot, snap.g.item));
                }
            }
            publish_ui(&st, model);
        }

        // Wear saves the tried dyes of pieces still worn; not wearing drops them (the saved colour, or none, goes back)
        let trials = pure::lock().trials.take();
        if let Some(keep) = trials {
            let tried = std::mem::take(&mut st.trials);
            let worn: Vec<Snapshot> = st.worn_copy.clone();
            for t in tried {
                let Some(snap) = worn.iter().find(|s| s.g.item == t.item) else { continue };
                if keep {
                    st.saved.retain(|e| !(entry_matches_snap(e, t.model, snap) && e.zone == t.zone));
                    st.saved.push(t);
                } else {
                    let back = saved_spec_for(&st, model, snap, false);
                    let _ = invoke_dye(base, &mut st, snap, (!back.is_empty()).then_some(&back));
                    st.copy_applied.retain(|a| a.0 != t.item);
                    if !back.is_empty() {
                        st.copy_applied.push((t.item, back));
                    }
                }
            }
            if keep {
                mark_book_dirty(&mut st);
                flush_book(&mut st, true);
                st.world_applied.clear();
            }
            publish_ui(&st, model);
        }

        // Process pending UI dye action
        let action = pure::lock().pending.take();
        if let Some(act) = action {
            match act {
                DyeAction::Try { slot, item, rgb } => {
                    if let Some(snap) = st.worn_copy.iter().find(|s| s.g.slot == slot && s.g.item == item).cloned() {
                        let spec = DyeSpec::single(rgb);
                        if invoke_dye(base, &mut st, &snap, Some(&spec)) && model != 0 {
                            st.copy_applied.retain(|a| a.0 != snap.g.item);
                            st.copy_applied.push((snap.g.item, spec));
                            st.trials.retain(|t| t.item != snap.g.item);
                            st.trials.push(SavedDye {
                                model,
                                item: snap.g.item,
                                place: snap.g.place,
                                flags: snap.g.flags,
                                route: snap.route,
                                zone: None,
                                rgb,
                            });
                        }
                    }
                }
                DyeAction::Set { slot, item, rgb, zone } => {
                    st.trials.retain(|t| t.item != item);
                    if let Some(snap) = st.worn_copy.iter().find(|s| s.g.slot == slot && s.g.item == item).cloned() {
                        if model != 0 {
                            if zone.is_none() {
                                st.saved.retain(|e| {
                                    !(entry_matches_snap(e, model, &snap)
                                        || (e.model == model && e.item == snap.g.item && e.place == 0 && e.flags == 0 && e.zone.is_none()))
                                });
                            } else {
                                st.saved.retain(|e| !(entry_matches_snap(e, model, &snap) && e.zone == zone));
                            }
                            st.saved.push(SavedDye {
                                model,
                                item: snap.g.item,
                                place: snap.g.place,
                                flags: snap.g.flags,
                                route: snap.route,
                                zone,
                                rgb,
                            });
                        }
                        let spec = if model != 0 {
                            saved_spec_for(&st, model, &snap, false)
                        } else {
                            match zone {
                                None => DyeSpec::single(rgb),
                                Some(z) => DyeSpec { whole: None, zones: vec![(z, rgb)] },
                            }
                        };
                        if invoke_dye(base, &mut st, &snap, Some(&spec)) && model != 0 {
                            st.copy_applied.retain(|a| a.0 != snap.g.item);
                            st.copy_applied.push((snap.g.item, spec));
                            mark_book_dirty(&mut st);
                            st.world_applied.clear();
                            crate::log(&format!(
                                "garment_rgb: dyed slot={} item={:08x} route={:?} zone={:?} #{:02x}{:02x}{:02x}",
                                slot, item, snap.route, zone, rgb[0], rgb[1], rgb[2]
                            ));
                        }
                    }
                }
                DyeAction::Restore { slot, item, zone } => {
                    st.trials.retain(|t| t.item != item);
                    st.copy_applied.retain(|a| a.0 != item);
                    if let Some(snap) = st.worn_copy.iter().find(|s| s.g.slot == slot && s.g.item == item).cloned() {
                        match zone {
                            None => {
                                st.saved.retain(|e| {
                                    !(entry_matches_snap(e, model, &snap)
                                        || (e.model == model && e.item == snap.g.item && e.place == 0 && e.flags == 0 && e.zone.is_none()))
                                });
                            }
                            Some(z) => {
                                st.saved.retain(|e| !(entry_matches_snap(e, model, &snap) && e.zone == Some(z)));
                            }
                        }
                        let remaining = saved_spec_for(&st, model, &snap, false);
                        let _ = invoke_dye(base, &mut st, &snap, (!remaining.is_empty()).then_some(&remaining));
                        if !remaining.is_empty() {
                            st.copy_applied.push((snap.g.item, remaining));
                        }
                        mark_book_dirty(&mut st);
                        flush_book(&mut st, true);
                        st.world_applied.clear();
                    }
                }
                DyeAction::RestoreAll => {
                    st.trials.clear();
                    st.copy_applied.clear();
                    let all = st.worn_copy.clone();
                    for snap in &all {
                        let _ = invoke_dye(base, &mut st, snap, None);
                    }
                    st.saved.retain(|e| e.model != model);
                    mark_book_dirty(&mut st);
                    flush_book(&mut st, true);
                    st.world_applied.clear();
                }
            }
            publish_ui(&st, model);
        }
        flush_book(&mut st, false);
        return;
    }

    // Menu closed: drain any pending Wear/discard trials decision BEFORE clearing st.trials, and flush debounced writes.
    if let Some(keep) = pure::lock().trials.take() {
        let tried = std::mem::take(&mut st.trials);
        if keep && !tried.is_empty() {
            for t in tried {
                if st.worn_copy.is_empty() || st.worn_copy.iter().any(|s| s.g.item == t.item) {
                    st.saved.retain(|e| {
                        !(e.model == t.model
                            && e.item == t.item
                            && e.place == t.place
                            && e.flags == t.flags
                            && e.route == t.route
                            && e.zone == t.zone)
                    });
                    st.saved.push(t);
                }
            }
            mark_book_dirty(&mut st);
            st.world_applied.clear();
        }
    }
    flush_book(&mut st, true);
    if st.last_copy_ped != 0 {
        st.last_copy_ped = 0;
        st.worn_copy.clear();
        st.copy_applied.clear();
        st.trials.clear();
        let mut ui = pure::lock();
        ui.pieces.clear();
        ui.zone_state.clear();
        if ui.saved_entries != st.saved {
            ui.saved_entries = st.saved.clone();
        }
    }
    if st.saved.is_empty() || st.last_world_sync.is_some_and(|t| t.elapsed() < Duration::from_millis(750)) {
        return;
    }
    st.last_world_sync = Some(Instant::now());
    let player_ped = ptr_at(base + RVA_PLAYER_PED).unwrap_or(0);
    let player_model = crate::coll_dress::PLAYER_MODEL.load(Relaxed);
    if player_ped == 0 || player_model == 0 {
        return;
    }

    let mut targets: Vec<(usize, u64)> = Vec::with_capacity(2);
    targets.push((player_ped, player_model));
    if let Some(partner) = resolve_partner_ped(base, player_ped, player_model) {
        targets.push(partner);
    }
    // Drop entries for peds/models that despawned, switched lead, or left.
    st.world_applied.retain(|a| targets.iter().any(|&(p, m)| a.0 == p && a.1 == m));

    for (ped, ped_model) in targets {
        if !st.saved.iter().any(|e| e.model == ped_model) {
            continue;
        }
        let snaps: Vec<Snapshot> = (0..sample_bound(ped))
            .filter_map(|i| sample_any(&st, ped, i, ROUTES_ALL))
            .collect();
        // a piece taken off forgets its dye, so wearing it again dyes it again (matching copy_applied)
        st.world_applied.retain(|a| a.0 != ped || snaps.iter().any(|s| s.g.item == a.2));
        for snap in snaps {
            let spec = saved_spec_for(&st, ped_model, &snap, false);
            if spec.is_empty() {
                continue;
            }
            // no render offset and no slot in the key: both move whenever another piece changes while this one stays
            // worn, and dyeing it again shifted its colour (owner 12-17: shorts recoloured in the world)
            if st.world_applied.iter().any(|a| a.0 == ped && a.1 == ped_model && a.2 == snap.g.item && a.3 == spec) {
                continue;
            }
            if invoke_dye(base, &mut st, &snap, Some(&spec)) {
                st.world_applied.retain(|a| !(a.0 == ped && a.2 == snap.g.item));
                if st.world_applied.len() >= 256 {
                    st.world_applied.remove(0);
                }
                st.world_applied.push((ped, ped_model, snap.g.item, spec));
            }
        }
    }
}

/// A save load frees the peds: dyes already applied to their addresses say nothing about the next ones.
pub fn on_save_load() {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    flush_book(&mut st, true);
    st.world_applied.clear();
    st.owned.clear();
    st.presets.clear();
    st.last_copy_ped = 0;
    st.worn_copy.clear();
    st.copy_applied.clear();
    st.trials.clear();
}

pub fn unload() {
    if let Ok(mut st) = STATE.try_lock() {
        flush_book(&mut st, true);
    }
    FAULT.store(true, Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_mat_override_specs_and_keeps_donor_borrow_off() {
        assert!(is_mat_override_item(0xc698_79c5), "Fox mask owned by mat_override");
        assert!(is_mat_override_item(0xf253_ef95), "Cat mask owned by mat_override");
        assert!(!is_mat_override_item(0x1234_5678), "normal garment not skipped");
        assert_eq!(ROUTES_ALL, 1 | 4, "Forced + safe Bare only; donor-borrow bit 8 OFF");
        assert_eq!(ROUTES_ALL & 8, 0);
    }

    #[test]
    fn saved_spec_combines_whole_and_per_zone_and_look_wildcard() {
        let mut st = DyeState::default();
        let snap = Snapshot {
            g: Garment { item: 0x1111, place: 0x22, flags: 0x33, ..Garment::default() },
            route: Route::Layered,
            ..Snapshot::default()
        };
        // Wildcard look-restored dye matches when no exact entry exists
        st.saved.push(SavedDye {
            model: 7,
            item: 0x1111,
            place: 0,
            flags: 0,
            route: Route::Layered,
            zone: None,
            rgb: [10, 20, 30],
        });
        assert_eq!(saved_spec_for(&st, 7, &snap, false), DyeSpec::single([10, 20, 30]));

        // Exact whole + per-zone override takes precedence
        st.saved.push(SavedDye {
            model: 7,
            item: 0x1111,
            place: 0x22,
            flags: 0x33,
            route: Route::Layered,
            zone: None,
            rgb: [40, 50, 60],
        });
        st.saved.push(SavedDye {
            model: 7,
            item: 0x1111,
            place: 0x22,
            flags: 0x33,
            route: Route::Layered,
            zone: Some(2),
            rgb: [200, 100, 50],
        });
        assert_eq!(
            saved_spec_for(&st, 7, &snap, false),
            DyeSpec { whole: Some([40, 50, 60]), zones: vec![(2, [200, 100, 50])] }
        );
    }
}
