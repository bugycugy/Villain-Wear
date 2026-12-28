//! Live outfit-registry writes ("instant wardrobe", ported from Protagonist Swap 3.1.1 `registry.rs` & `profile.rs`,
//! Sweet-Victory, GPL-3.0-or-later). GAME THREAD ONLY: every routine runs on the game's frame thread under the game's
//! script lock (`0x0000_4b40` / `0x04d9_dab0` on `game+0x0aad_44e0`), fault-guarded with `crate::guard::guarded` and
//! using `extern "win64"` so it works identically on both Windows and Linux (PengVIn).
//!
//! When a lead swaps to another character or restores back to themselves in-session, rewriting `BASE` (`0x3db5_f65a`),
//! saved slots (`SAVED_TAG`), and the active current slot, then notifying the registry's listeners (`0x027c_6390`),
//! prevents stale outgoing body pieces from lingering in `BASE` and makes in-game wardrobes, shops, and barber
//! immediately reflect the new character without save+load.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use super::mem;

static BASE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_base(base: usize) {
    BASE.store(base, Relaxed);
}

fn at(rva: usize) -> usize {
    BASE.load(Relaxed) + rva
}

pub(crate) const LUCIA_ID: u32 = 0xd058_819f;
pub(crate) const JASON_ID: u32 = 0x072b_3ff4;
pub(crate) const LEAD_IDS: [u32; 2] = [LUCIA_ID, JASON_ID];
pub(crate) const BASE_NAME: u32 = 0x3db5_f65a;
pub(crate) const SAVED_TAG: u32 = 0xcbe6_2f7c;
pub(crate) const TRANSIENT_SLOT: u32 = 0x1696_2b54;
pub(crate) const ARMOUR_SLOT: u32 = 0x1868_c65d;

const RECORDS: usize = 0x078a_ba10;
const RECORDS_COUNT: usize = 0x078a_ba18;
const RECORD_SIZE: usize = 0x948;
const STATES_COUNT: usize = 0x078a_34d4;
const STATES: usize = 0x078a_34d8;
const STATE_SIZE: usize = 0x80;
const SCRIPT_LOCK: usize = 0x0aad_44e0;

type Lock = unsafe extern "win64" fn(usize);
type HandleOf = unsafe extern "win64" fn(*mut u32, u32, u32);
type ByteOf = unsafe extern "win64" fn(u32) -> u8;
type ComponentOf = unsafe extern "win64" fn(u32, u32) -> u64;
type NewState = unsafe extern "win64" fn(*mut u32, *mut u8, u8);
type OnState = unsafe extern "win64" fn(u32);
type AddPiece = unsafe extern "win64" fn(*const u32, u32, u8, u8) -> u8;
type Store = unsafe extern "win64" fn(u32, u32, u32) -> u8;
type SetValue = unsafe extern "win64" fn(u32, u32, u32);
type SetCurrent = unsafe extern "win64" fn(u32, u32, u32, u32);
type DressFrom = unsafe extern "win64" fn(u32, u32, u8, u8);

pub(crate) type Pieces = Vec<(u32, u32)>;

unsafe fn routine<T: Copy>(rva: usize) -> T {
    let address = at(rva);
    unsafe { std::mem::transmute_copy(&address) }
}

fn words(address: usize, count: usize) -> Option<Vec<u32>> {
    if address < 0x1_0000 || count == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(mem::u32(address + i * 4)?);
    }
    Some(out)
}

/// Reads the pieces currently held by composer state `handle` (memory reads only).
pub(crate) fn state_pieces(handle: u32) -> Option<Pieces> {
    if BASE.load(Relaxed) == 0 {
        return None;
    }
    let index = (handle & 0xffff) as usize;
    if index >= mem::u32(at(STATES_COUNT))? as usize {
        return None;
    }
    let w = words(at(STATES) + index * STATE_SIZE, STATE_SIZE / 4)?;
    if w[0x78 / 4] & 0xffff != handle >> 16 {
        return None;
    }
    let count = w[0x4c / 4] as usize;
    if count == 0 {
        return Some(Vec::new());
    }
    if count > 255 {
        return None;
    }
    let pairs = (u64::from(w[0x50 / 4]) | u64::from(w[0x54 / 4]) << 32) as usize;
    Some(words(pairs, count * 2)?.chunks_exact(2).map(|p| (p[0], p[1])).collect())
}

/// One slot of a lead's registry record: name, A, B, and the state's pieces (`None` when the handle names no live state).
#[derive(Clone, Debug)]
pub(crate) struct SlotState {
    pub name: u32,
    pub a: u32,
    pub b: u32,
    pub pieces: Option<Pieces>,
}

/// Address of character `id`'s registry record (memory reads only).
fn record(id: u32) -> Option<usize> {
    if BASE.load(Relaxed) == 0 {
        return None;
    }
    let records = mem::u64(at(RECORDS))? as usize;
    let count = (mem::u32(at(RECORDS_COUNT))? & 0xffff) as usize;
    if records < 0x1_0000 || count > 8 {
        return None;
    }
    (0..count).map(|i| records + i * RECORD_SIZE).find(|r| mem::u32(*r) == Some(id))
}

/// Whether character `id` currently has a registry record (memory reads only).
pub(crate) fn record_exists(id: u32) -> bool {
    record(id).is_some()
}

/// The two current outfit names (`+0x20`, `+0x24`) and slots of character `id` (memory reads only).
pub(crate) fn slots(id: u32) -> Option<([u32; 2], Vec<SlotState>)> {
    let rec = record(id)?;
    let current = [mem::u32(rec + 0x20)?, mem::u32(rec + 0x24)?];
    let at_slots = mem::u64(rec + 0x10)? as usize;
    let count = (mem::u32(rec + 0x18)? & 0xffff) as usize;
    if at_slots < 0x1_0000 || count > 64 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = at_slots + i * 16;
        let name = mem::u32(e)?;
        let handle = mem::u32(e + 4)?;
        let a = mem::u32(e + 8)?;
        let b = mem::u32(e + 12)?;
        out.push(SlotState { name, a, b, pieces: state_pieces(handle) });
    }
    Some((current, out))
}

/// Summary of `BASE` pieces of `id` for the log: count and the first `n` pairs in hex.
pub(crate) fn base_text(id: u32, n: usize) -> String {
    match slots(id)
        .and_then(|(_, s)| s.into_iter().find(|s| s.name == BASE_NAME))
        .and_then(|s| s.pieces)
    {
        Some(p) => format!(
            "{} pieces: {}",
            p.len(),
            p.iter()
                .take(n)
                .map(|(c, v)| format!("{c:08x}:{v:08x}"))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        None => "not readable".to_string(),
    }
}

fn locked<R>(f: impl FnOnce() -> R) -> Option<R> {
    if BASE.load(Relaxed) == 0 {
        return None;
    }
    let (lock, unlock): (Lock, Lock) = unsafe { (routine(0x0000_4b40), routine(0x04d9_dab0)) };
    if crate::guard::guarded(|| unsafe { lock(at(SCRIPT_LOCK)) }).is_err() {
        return None;
    }
    let r = crate::guard::guarded(f).ok();
    let _ = crate::guard::guarded(|| unsafe { unlock(at(SCRIPT_LOCK)) });
    r
}

/// Outfit name flag (`0` = player-owned slot, non-zero = scripted/mission slot).
pub(crate) fn name_flag(name: u32) -> Option<u8> {
    if BASE.load(Relaxed) == 0 || name == 0 {
        return None;
    }
    crate::guard::guarded(|| unsafe { routine::<ByteOf>(0x0277_2710)(name) }).ok()
}

/// Component slot hash from set 0 (`0x0006_5fb0`).
pub(crate) fn slot_of(component: u32) -> Option<u32> {
    if BASE.load(Relaxed) == 0 || component == 0 {
        return None;
    }
    let rec = crate::guard::guarded(|| unsafe { routine::<ComponentOf>(0x0006_5fb0)(0, component) }).ok()? as usize;
    if rec < 0x1_0000 {
        return None;
    }
    mem::u32(rec + 0x18).filter(|s| *s != 0)
}

/// Slot body flag (`0` = clothing slot, non-zero = body-side slot belonging in `BASE`).
pub(crate) fn body_flag(component: u32) -> Option<u8> {
    let slot = slot_of(component)?;
    crate::guard::guarded(|| unsafe { routine::<ByteOf>(0x011d_6060)(slot) }).ok()
}

pub(crate) fn handle(id: u32, name: u32) -> Option<u32> {
    if BASE.load(Relaxed) == 0 {
        return None;
    }
    let mut h = 0xffff_ffffu32;
    crate::guard::guarded(|| unsafe { routine::<HandleOf>(0x0114_3180)(&mut h, id, name) }).ok()?;
    (h & 0xffff != 0xffff).then_some(h)
}

pub(crate) fn is_raw(h: u32) -> bool {
    if BASE.load(Relaxed) == 0 {
        return false;
    }
    crate::guard::guarded(|| unsafe { routine::<ByteOf>(0x027a_5390)(h) != 0 }).unwrap_or(false)
}

/// Writes `pieces` into a raw registry slot (`name`) of character `id` via the game's `STORE` (`0x027c_4bb0`).
/// Guards `NEW_STATE` separately and always releases the temporary composer state if allocated, even if
/// `CLEAR`/`AddPiece`/`Store` faults.
pub(crate) fn store(id: u32, name: u32, pieces: &[(u32, u32)]) -> Result<(), &'static str> {
    if pieces.is_empty() {
        return Err("nothing to store");
    }
    locked(|| {
        let Some(h) = handle(id, name) else { return Err("no such slot") };
        if !is_raw(h) {
            return Err("not raw, skipped");
        }
        let (mut s, mut reused) = (0u32, 0u8);
        if crate::guard::guarded(|| unsafe { routine::<NewState>(0x01ad_8d40)(&mut s, &mut reused, 1) }).is_err() {
            if s != 0 && (s & 0xffff) != 0xffff {
                let _ = crate::guard::guarded(|| unsafe { routine::<OnState>(0x01ad_8a70)(s) });
            }
            return Err("NEW_STATE faulted");
        }
        if s == 0 || (s & 0xffff) == 0xffff {
            return Err("no free state");
        }
        let outcome = crate::guard::guarded(|| unsafe {
            routine::<OnState>(0x0277_50b0)(s);
            for p in pieces {
                let pair = [p.0, p.1];
                routine::<AddPiece>(0x01d8_e120)(pair.as_ptr(), s, 0, 0);
            }
            let held = state_pieces(s).map_or(0, |p| p.len());
            let done = if held == 0 { 0 } else { routine::<Store>(0x027c_4bb0)(id, s, name) };
            match (held, done) {
                (0, _) => Err("pieces did not enter temp state"),
                (_, 0) => Err("game STORE refused"),
                _ => Ok(()),
            }
        });
        // Always release the temp composer state even if CLEAR/AddPiece/Store faulted.
        let _ = crate::guard::guarded(|| unsafe { routine::<OnState>(0x01ad_8a70)(s) });
        outcome.unwrap_or(Err("store operation faulted"))
    })
    .unwrap_or(Err("script lock fault"))
}

/// Empties raw slot `name` of `id` (`CLEAR` on its state) and zeros its A and B metadata words.
pub(crate) fn clear(id: u32, name: u32) -> Result<(), &'static str> {
    locked(|| {
        let Some(h) = handle(id, name) else { return Err("no such slot") };
        if !is_raw(h) {
            return Err("not raw, skipped");
        }
        crate::guard::guarded(|| unsafe {
            routine::<OnState>(0x0277_50b0)(h);
            routine::<SetValue>(0x027c_4da0)(id, name, 0);
            routine::<SetValue>(0x027c_4f50)(id, name, 0);
        })
        .map_err(|_| "clear faulted")
    })
    .unwrap_or(Err("script lock fault"))
}

/// Sets A (`+0x08`) and B (`+0x0c`) metadata words of slot `name` on character `id`.
pub(crate) fn set_ab(id: u32, name: u32, a: u32, b: u32) {
    let _ = locked(|| {
        let _ = crate::guard::guarded(|| unsafe {
            routine::<SetValue>(0x027c_4da0)(id, name, a);
            routine::<SetValue>(0x027c_4f50)(id, name, b);
        });
    });
}

/// Sets current outfit name `which` (`0` = `+0x20`, `1` = `+0x24`) of character `id` with reason `1`.
pub(crate) fn set_current(id: u32, name: u32, which: u32) {
    let _ = locked(|| {
        let _ = crate::guard::guarded(|| unsafe {
            routine::<SetCurrent>(0x0277_1980)(id, name, which, 1);
        });
    });
}

/// Notifies the outfit registry's listeners that `id`'s `BASE` changed (`0x027c_6390`).
pub(crate) fn tell_base(id: u32) {
    let _ = locked(|| {
        let _ = crate::guard::guarded(|| unsafe { routine::<OnState>(0x027c_6390)(id) });
    });
}

/// Asks the game to dress `id` from `[BASE, name]` (`0x0277_18b0`, head-gear byte `0`).
pub(crate) fn dress_from_registry(id: u32, name: u32) {
    let _ = locked(|| {
        let _ = crate::guard::guarded(|| unsafe { routine::<DressFrom>(0x0277_18b0)(id, name, 0, 0) });
    });
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Split {
    pub body: Pieces,
    pub clothes: Pieces,
    pub unknown: usize,
}

impl Split {
    pub(crate) fn usable(&self) -> bool {
        !self.body.is_empty() && !self.clothes.is_empty()
    }
}

/// Splits `pieces` into `BASE` (body-side / unknown slots) and current outfit (clothing slots).
pub(crate) fn split_pieces(pieces: &[(u32, u32)], mut flag_of: impl FnMut(u32) -> Option<u8>) -> Split {
    let mut out = Split::default();
    for &p in pieces {
        match flag_of(p.0) {
            Some(0) => out.clothes.push(p),
            Some(_) => out.body.push(p),
            None => {
                out.unknown += 1;
                out.body.push(p);
            }
        }
    }
    out
}

/// Strips pieces belonging to `drop_slot` (e.g. `TRANSIENT_SLOT`).
pub(crate) fn without_slot(pieces: &[(u32, u32)], drop_slot: u32, mut slot_fn: impl FnMut(u32) -> Option<u32>) -> Pieces {
    pieces.iter().copied().filter(|&(c, _)| slot_fn(c) != Some(drop_slot)).collect()
}

/// Carries pieces of `slot` (e.g. body armour) from `outgoing` onto `incoming`, matching Protagonist Swap 3.1.1
/// (`profile.rs:212-223`): when `outgoing` has any piece in `slot`, strip existing `slot` pieces from `incoming`
/// and append outgoing's `slot` pieces; when `outgoing` has none, leave `incoming` untouched.
pub(crate) fn carry_slot(
    outgoing: &[(u32, u32)],
    incoming: &[(u32, u32)],
    slot: u32,
    mut slot_fn: impl FnMut(u32) -> Option<u32>,
) -> Pieces {
    let carried: Pieces = outgoing.iter().copied().filter(|&(c, _)| slot_fn(c) == Some(slot)).collect();
    if carried.is_empty() {
        return incoming.to_vec();
    }
    let mut out: Pieces = incoming.iter().copied().filter(|&(c, _)| slot_fn(c) != Some(slot)).collect();
    for p in carried {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_routes_body_and_unknown_to_base_and_clothes_to_current() {
        let pieces = [(1, 10), (2, 20), (3, 30), (4, 40)];
        let s = split_pieces(&pieces, |c| match c {
            1 => Some(1), // body
            2 | 3 => Some(0), // clothes
            _ => None, // unknown -> body
        });
        assert!(s.usable());
        assert_eq!(s.body, vec![(1, 10), (4, 40)]);
        assert_eq!(s.clothes, vec![(2, 20), (3, 30)]);
        assert_eq!(s.unknown, 1);
    }

    #[test]
    fn carry_slot_replaces_incoming_armour_when_outgoing_has_armour_and_leaves_untouched_when_none() {
        let slot = |c: u32| (c == 20 || c == 40).then_some(ARMOUR_SLOT);
        let outgoing_with = [(10, 1), (20, 2)];
        let outgoing_none = [(10, 1)];
        let incoming = [(30, 3)];
        let incoming_with = [(30, 3), (40, 4)];

        assert_eq!(carry_slot(&outgoing_with, &incoming, ARMOUR_SLOT, slot), vec![(30, 3), (20, 2)]);
        assert_eq!(carry_slot(&outgoing_with, &incoming_with, ARMOUR_SLOT, slot), vec![(30, 3), (20, 2)]);
        assert_eq!(carry_slot(&outgoing_none, &incoming_with, ARMOUR_SLOT, slot), incoming_with.to_vec());
        assert_eq!(carry_slot(&[(20, 2)], &[(20, 2)], ARMOUR_SLOT, slot), vec![(20, 2)]);
    }

    #[test]
    fn without_slot_strips_matching_and_keeps_unknown() {
        let slot = |c: u32| match c {
            10 => Some(TRANSIENT_SLOT),
            99 => None,
            _ => Some(7),
        };
        assert_eq!(without_slot(&[(1, 0), (10, 5), (99, 0)], TRANSIENT_SLOT, slot), vec![(1, 0), (99, 0)]);
    }
}
