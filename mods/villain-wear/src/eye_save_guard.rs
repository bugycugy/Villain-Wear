//! Save-copy eye guard: scrubs session-local synthetic eye item IDs from the game's private save copy
//! before it is written to disk, replacing them with the protagonist's stock eye item so a save loaded
//! without Villain Wear (or in a later session) never leaves Jason or Lucia eyeless.
//!
//! Ported from Modmee 0.43.7 (KLVS and Z-ROX, GPL-3.0-or-later; see NOTICE.md):
//! - `core/own_eyes_save.hpp` (`clean`, record/outfit/pair layout, `hide` deduplication)
//! - `vise_wardrobe.inc` (`RVA_SAVE_OUTFITS`, `RVA_SAVE_OUTFITS_SLOT`, prologue check, atomic vtable swap)
//!
//! Shared by both PengVIn (Linux) and Windows builds. The hook runs on the game's save thread:
//! zero mutexes, zero heap allocations, and zero logging inside `save_outfits_hook`.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};

use crate::add_items_logic as al;

/// Game 1.0.2.1 (`game_scarlett_master.exe`) routine that fills the save's private copy of stored outfits.
pub(crate) const RVA_SAVE_OUTFITS: usize = 0x0288_2f40;
/// Vtable slot pointing to `RVA_SAVE_OUTFITS` in read-only data.
pub(crate) const RVA_SAVE_OUTFITS_SLOT: usize = 0x062f_be28;
/// Exact 19-byte prologue verified at `base + RVA_SAVE_OUTFITS` before installing the hook.
pub(crate) const PROLOGUE_SAVE_OUTFITS: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x98,
    0x03, 0x00, 0x00,
];

const LUCIA_ID: u32 = 0xd058_819f;
const LUCIA_OWN_EYE: u32 = 0x9b09_8d4e;
const JASON_OWN_EYE: u32 = 0x9035_5d25;
const BASE_VAR: u32 = 0x44e2_1c90;

/// Modmee 0.43.7 `core/own_eyes.hpp` synthetic eye ID range (`FIRST + slot * STEP`, 64 slots).
const MODMEE_EYE_FIRST: u32 = 0x4d4a_4501;
const MODMEE_EYE_STEP: u32 = 0x81;
const MODMEE_EYE_SLOTS: u32 = 64;

const MAX_RECORDS: u32 = 4096;
const MAX_OUTFITS: u32 = 1024;
const MAX_PIECES: usize = 256;
const RECORD_STRIDE: usize = 0x130;
const OUTFIT_STRIDE: usize = 0x30;

static INSTALLED: AtomicBool = AtomicBool::new(false);
static SLOT_ADDR: AtomicUsize = AtomicUsize::new(0);
static ORIG_FN: AtomicUsize = AtomicUsize::new(0);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static CLEANED_OUTFITS: AtomicU64 = AtomicU64::new(0);
static CLEANED_EYES: AtomicU64 = AtomicU64::new(0);
static SAVE_FAULTS: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pair {
    h: u32,
    v: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cleaned {
    outfits: u32,
    ours: u32,
    odd: bool,
}

/// Returns `true` for session-local synthetic eye IDs that must never be persisted to a save file:
/// both Villain Wear's `EYE_FIRST..=EYE_LAST` (`0xfffb_00c0..=0xfffb_00ff`) and Modmee's `own_eyes` range.
#[inline]
pub(crate) fn is_synthetic_eye(id: u32) -> bool {
    if al::is_eye_child(id) {
        return true;
    }
    let delta = id.wrapping_sub(MODMEE_EYE_FIRST);
    delta < MODMEE_EYE_SLOTS * MODMEE_EYE_STEP && delta % MODMEE_EYE_STEP == 0
}

#[inline]
fn sane(at: usize, align: usize) -> bool {
    at >= 0x1_0000 && at < 0x7FFF_FFFF_0000 && (at & (align - 1)) == 0
}

#[inline]
unsafe fn read_unaligned_at<T: Copy>(at: usize) -> T {
    unsafe { std::ptr::read_unaligned(at as *const T) }
}

/// Replaces every synthetic eye in `list[..n]` with `(stock_eye, BASE_VAR)` once, deduplicating if
/// `stock_eye` is already present. Returns the new length (`<= n`).
fn hide_eyes(list: &mut [Pair], n: usize, stock_eye: u32) -> usize {
    let mut has_own = list[..n].iter().any(|p| p.h == stock_eye);
    let mut w = 0usize;
    for i in 0..n {
        let mut x = list[i];
        if is_synthetic_eye(x.h) {
            if has_own {
                continue;
            }
            has_own = true;
            x.h = stock_eye;
            x.v = BASE_VAR;
        }
        list[w] = x;
        w += 1;
    }
    w
}

/// Walks the game's private save copy at `self_ptr` (1.0.2.1 layout from Modmee `core/own_eyes_save.hpp`),
/// rewriting any synthetic eye piece back to the character's stock eye. Stack-only, lock-free, no allocation.
unsafe fn clean_save_copy(self_ptr: usize) -> Cleaned {
    let mut out = Cleaned::default();
    if !sane(self_ptr, 8) {
        out.odd = true;
        return out;
    }
    let records = u32::from(unsafe { read_unaligned_at::<u16>(self_ptr + 0x18) });
    let record0 = unsafe { read_unaligned_at::<usize>(self_ptr + 0x10) };
    if records != 0 && (records > MAX_RECORDS || !sane(record0, 8)) {
        out.odd = true;
        return out;
    }
    let mut buf = [Pair::default(); MAX_PIECES];
    for r in 0..records {
        let Some(record) = (r as usize).checked_mul(RECORD_STRIDE).and_then(|o| record0.checked_add(o)) else {
            out.odd = true;
            return out;
        };
        let who = unsafe { read_unaligned_at::<u32>(record) };
        let outfit0 = unsafe { read_unaligned_at::<usize>(record + 0x10) };
        let outfits = u32::from(unsafe { read_unaligned_at::<u16>(record + 0x18) });
        if outfits != 0 && (outfits > MAX_OUTFITS || !sane(outfit0, 8)) {
            out.odd = true;
            continue;
        }
        let stock_eye = if who == LUCIA_ID { LUCIA_OWN_EYE } else { JASON_OWN_EYE };
        for k in 0..outfits {
            let Some(outfit) = (k as usize).checked_mul(OUTFIT_STRIDE).and_then(|o| outfit0.checked_add(o)) else {
                out.odd = true;
                break;
            };
            let room = unsafe { read_unaligned_at::<u32>(outfit + 0x08) };
            let count = unsafe { read_unaligned_at::<u32>(outfit + 0x0c) };
            let pairs = unsafe { read_unaligned_at::<usize>(outfit + 0x10) };
            if count == 0 {
                continue;
            }
            if count as usize > MAX_PIECES || room < count || !sane(pairs, 4) {
                out.odd = true;
                continue;
            }
            out.outfits += 1;
            let n = count as usize;
            unsafe { std::ptr::copy_nonoverlapping(pairs as *const Pair, buf.as_mut_ptr(), n) };
            let mut found = 0u32;
            for p in &buf[..n] {
                if is_synthetic_eye(p.h) {
                    found += 1;
                }
            }
            if found == 0 {
                continue;
            }
            let new_n = hide_eyes(&mut buf, n, stock_eye);
            unsafe {
                std::ptr::copy_nonoverlapping(buf.as_ptr(), pairs as *mut Pair, new_n);
                std::ptr::write_unaligned((outfit + 0x0c) as *mut u32, new_n as u32);
            }
            out.ours += found;
        }
    }
    out
}

struct InFlightGuard;

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, AcqRel);
    }
}

/// Vtable hook replacing `base + RVA_SAVE_OUTFITS` on the game's save thread.
/// Calls the original save-copy builder first, then scrubs synthetic eyes behind `catch_unwind` + `guarded`.
unsafe extern "win64" fn save_outfits_hook(self_ptr: usize, b: usize, c: usize, d: usize) -> usize {
    IN_FLIGHT.fetch_add(1, AcqRel);
    let _guard = InFlightGuard;

    let orig = ORIG_FN.load(Acquire);
    let ret = if orig != 0 {
        let orig_fn: unsafe extern "win64" fn(usize, usize, usize, usize) -> usize = unsafe { std::mem::transmute(orig) };
        unsafe { orig_fn(self_ptr, b, c, d) }
    } else {
        0
    };

    if self_ptr != 0 {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::guard::guarded(|| unsafe { clean_save_copy(self_ptr) })
        }));
        match res {
            Ok(Ok(cleaned)) => {
                if cleaned.outfits != 0 {
                    CLEANED_OUTFITS.fetch_add(u64::from(cleaned.outfits), Relaxed);
                }
                if cleaned.ours != 0 {
                    CLEANED_EYES.fetch_add(u64::from(cleaned.ours), Relaxed);
                }
                if cleaned.odd {
                    SAVE_FAULTS.fetch_add(1, Relaxed);
                }
            }
            Ok(Err(_)) | Err(_) => {
                SAVE_FAULTS.fetch_add(1, Relaxed);
            }
        }
    }

    ret
}

#[cfg(target_os = "linux")]
unsafe fn entry_swap(slot_addr: usize, was: usize, now: usize) -> bool {
    if slot_addr < 0x1_0000 || !slot_addr.is_multiple_of(std::mem::align_of::<AtomicUsize>()) {
        return false;
    }
    let already_rw = crate::mem::vma_of(slot_addr).is_some_and(|(_, hi, _, w)| w && slot_addr + std::mem::size_of::<usize>() <= hi);
    if already_rw {
        let slot = unsafe { &*(slot_addr as *const AtomicUsize) };
        return crate::guard::guarded(|| slot.compare_exchange(was, now, AcqRel, Acquire).is_ok()).unwrap_or(false);
    }
    let page_size = {
        let sz = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if sz > 0 { sz as usize } else { 4096 }
    };
    let page = slot_addr & !(page_size - 1);
    let offset = slot_addr - page;
    let span = if offset + std::mem::size_of::<usize>() > page_size { page_size * 2 } else { page_size };
    if unsafe { libc::mprotect(page as *mut libc::c_void, span, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
        return false;
    }
    let slot = unsafe { &*(slot_addr as *const AtomicUsize) };
    let swapped = crate::guard::guarded(|| slot.compare_exchange(was, now, AcqRel, Acquire).is_ok()).unwrap_or(false);
    let _ = unsafe { libc::mprotect(page as *mut libc::c_void, span, libc::PROT_READ) };
    swapped
}

#[cfg(target_os = "windows")]
unsafe fn entry_swap(slot_addr: usize, was: usize, now: usize) -> bool {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};

    if slot_addr < 0x1_0000 || !slot_addr.is_multiple_of(std::mem::align_of::<AtomicUsize>()) {
        return false;
    }
    let mut old = 0u32;
    let mut back = 0u32;
    if unsafe { VirtualProtect(slot_addr as *const c_void, std::mem::size_of::<usize>(), PAGE_READWRITE, &mut old) } == 0 {
        return false;
    }
    let slot = unsafe { &*(slot_addr as *const AtomicUsize) };
    let swapped = crate::guard::guarded(|| slot.compare_exchange(was, now, AcqRel, Acquire).is_ok()).unwrap_or(false);
    let _ = unsafe { VirtualProtect(slot_addr as *const c_void, std::mem::size_of::<usize>(), old, &mut back) };
    swapped
}

#[cfg(target_os = "windows")]
unsafe fn pin_module() {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
    };
    let mut module: HMODULE = std::ptr::null_mut();
    let _ = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            save_outfits_hook as unsafe extern "win64" fn(usize, usize, usize, usize) -> usize as usize as *const u16,
            &mut module,
        )
    };
}

#[cfg(not(target_os = "windows"))]
unsafe fn pin_module() {}

/// Idempotently verifies the 1.0.2.1 save-outfits routine and installs the vtable-slot guard.
/// Returns `true` if installed and protecting saves; `false` if bytes/slot differ or protection failed.
pub(crate) fn ensure_installed(base: usize) -> bool {
    if INSTALLED.load(Acquire) {
        return true;
    }
    if base == 0 {
        return false;
    }
    let fn_addr = base + RVA_SAVE_OUTFITS;
    let slot_addr = base + RVA_SAVE_OUTFITS_SLOT;
    let mut prologue = [0u8; PROLOGUE_SAVE_OUTFITS.len()];
    if !crate::mem::bytes(fn_addr, &mut prologue) || prologue != PROLOGUE_SAVE_OUTFITS {
        return false;
    }
    if crate::mem::u64(slot_addr) != Some(fn_addr as u64) {
        return false;
    }
    ORIG_FN.store(fn_addr, Release);
    SLOT_ADDR.store(slot_addr, Release);
    let hook_addr = save_outfits_hook as *const () as usize;
    // SAFETY: `slot_addr` was verified to hold `fn_addr` and `ORIG_FN` is published before swap.
    if unsafe { entry_swap(slot_addr, fn_addr, hook_addr) } {
        INSTALLED.store(true, Release);
        crate::log("eye_save_guard: installed save-copy vtable guard (synthetic eyes scrubbed on save)");
        true
    } else {
        false
    }
}

pub(crate) fn is_installed() -> bool {
    INSTALLED.load(Acquire)
}

/// Returns `(cleaned_outfits, cleaned_eyes, save_faults)`.
pub(crate) fn stats() -> (u64, u64, u64) {
    (
        CLEANED_OUTFITS.load(Relaxed),
        CLEANED_EYES.load(Relaxed),
        SAVE_FAULTS.load(Relaxed),
    )
}

/// Attempts to restore the original vtable pointer at unload and drain any in-flight save call.
/// If another mod chained in front of our vtable slot, leaves the hook intact and pins the module safely.
pub(crate) fn unload() {
    if !INSTALLED.swap(false, AcqRel) {
        return;
    }
    let slot_addr = SLOT_ADDR.load(Acquire);
    let orig = ORIG_FN.load(Acquire);
    if slot_addr == 0 || orig == 0 {
        return;
    }
    let hook_addr = save_outfits_hook as *const () as usize;
    // SAFETY: only swaps back when the vtable slot still points directly to `save_outfits_hook`.
    if unsafe { entry_swap(slot_addr, hook_addr, orig) } {
        for _ in 0..500 {
            if IN_FLIGHT.load(Acquire) == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    } else {
        // Another mod replaced the vtable slot and may still chain into `save_outfits_hook`.
        unsafe { pin_module() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(8))]
    struct FakeOutfit {
        pad0: u64,
        room: u32,
        count: u32,
        pairs: usize,
        pad1: [u8; 0x18],
    }
    const _: () = assert!(std::mem::size_of::<FakeOutfit>() == OUTFIT_STRIDE);

    #[repr(C, align(8))]
    struct FakeRecord {
        who: u32,
        pad0: [u8; 0x0c],
        outfits: usize,
        count: u16,
        pad1: [u8; 0x116],
    }
    const _: () = assert!(std::mem::size_of::<FakeRecord>() == RECORD_STRIDE);

    #[repr(C, align(8))]
    struct FakeSave {
        pad0: [u8; 0x10],
        records: usize,
        count: u16,
        pad1: [u8; 6],
    }

    fn make_outfit(pairs: &mut [Pair], room: u32, count: u32) -> FakeOutfit {
        FakeOutfit {
            pad0: 0,
            room,
            count,
            pairs: pairs.as_mut_ptr() as usize,
            pad1: [0; 0x18],
        }
    }

    fn make_record(who: u32, outfits: &mut [FakeOutfit]) -> FakeRecord {
        FakeRecord {
            who,
            pad0: [0; 0x0c],
            outfits: outfits.as_mut_ptr() as usize,
            count: outfits.len() as u16,
            pad1: [0; 0x116],
        }
    }

    #[test]
    fn synthetic_eye_matches_villain_wear_and_modmee_ranges_only() {
        assert!(is_synthetic_eye(0xfffb_00c0));
        assert!(is_synthetic_eye(0xfffb_00df));
        assert!(is_synthetic_eye(al::EYE_LAST));
        assert!(!is_synthetic_eye(0xfffb_00bf));
        assert!(!is_synthetic_eye(0xfffb_0001));
        assert!(is_synthetic_eye(0x4d4a_4501));
        assert!(is_synthetic_eye(0x4d4a_4501 + 0x81));
        assert!(is_synthetic_eye(0x4d4a_4501 + 63 * 0x81));
        assert!(!is_synthetic_eye(0x4d4a_4501 + 64 * 0x81));
        assert!(!is_synthetic_eye(0x4d4a_4502));
        assert!(!is_synthetic_eye(LUCIA_OWN_EYE));
        assert!(!is_synthetic_eye(JASON_OWN_EYE));
    }

    #[test]
    fn clean_save_copy_rewrites_lucia_and_jason_synthetic_eyes_and_dedups() {
        // Heap-allocate via Box so pointers stay well below 0x7FFF_FFFF_0000 on every Linux ASLR layout.
        let mut lucia_pairs = Box::new([
            Pair { h: 0x1111_1111, v: BASE_VAR },
            Pair { h: 0xfffb_00c0, v: 0x1234_5678 },
        ]);
        let mut jason_pairs = Box::new([
            Pair { h: 0x2222_2222, v: BASE_VAR },
            Pair { h: 0x4d4a_4501, v: BASE_VAR },
            Pair { h: 0xfffb_00c1, v: BASE_VAR },
        ]);
        let mut dedup_pairs = Box::new([
            Pair { h: JASON_OWN_EYE, v: 0x6fa3_4840 },
            Pair { h: 0xfffb_00c2, v: BASE_VAR },
            Pair { h: 0x3333_3333, v: BASE_VAR },
        ]);

        let mut lucia_outfits = Box::new([make_outfit(&mut *lucia_pairs, 2, 2)]);
        let mut jason_outfits = Box::new([
            make_outfit(&mut *jason_pairs, 3, 3),
            make_outfit(&mut *dedup_pairs, 3, 3),
        ]);
        let mut records = Box::new([
            make_record(LUCIA_ID, &mut *lucia_outfits),
            make_record(0x072b_3ff4, &mut *jason_outfits),
        ]);
        let save = Box::new(FakeSave {
            pad0: [0; 0x10],
            records: records.as_mut_ptr() as usize,
            count: records.len() as u16,
            pad1: [0; 6],
        });

        let cleaned = unsafe { clean_save_copy(&*save as *const FakeSave as usize) };
        assert!(!cleaned.odd);
        assert_eq!(cleaned.outfits, 3);
        assert_eq!(cleaned.ours, 4);

        // Lucia: 0xfffb_00c0 -> (0x9b09_8d4e, BASE_VAR)
        assert_eq!(lucia_outfits[0].count, 2);
        assert_eq!(
            *lucia_pairs,
            [Pair { h: 0x1111_1111, v: BASE_VAR }, Pair { h: LUCIA_OWN_EYE, v: BASE_VAR }]
        );

        // Jason outfit 0: Modmee 0x4d4a_4501 + VW 0xfffb_00c1 -> single (0x9035_5d25, BASE_VAR), count 2
        assert_eq!(jason_outfits[0].count, 2);
        assert_eq!(
            &jason_pairs[..2],
            &[Pair { h: 0x2222_2222, v: BASE_VAR }, Pair { h: JASON_OWN_EYE, v: BASE_VAR }]
        );

        // Jason outfit 1: stock eye already present -> synthetic eye removed, stock variant preserved, count 2
        assert_eq!(jason_outfits[1].count, 2);
        assert_eq!(
            &dedup_pairs[..2],
            &[Pair { h: JASON_OWN_EYE, v: 0x6fa3_4840 }, Pair { h: 0x3333_3333, v: BASE_VAR }]
        );
    }

    #[test]
    fn clean_save_copy_rejects_corrupt_pointers_and_bounds_safely() {
        // Low / unaligned self pointer
        assert!(unsafe { clean_save_copy(0x100) }.odd);
        assert!(unsafe { clean_save_copy(0x1_0003) }.odd);

        // Record count > MAX_RECORDS
        let bad_records = Box::new(FakeSave { pad0: [0; 0x10], records: 0x2_0000, count: 5000, pad1: [0; 6] });
        assert!(unsafe { clean_save_copy(&*bad_records as *const FakeSave as usize) }.odd);

        // Outfit with count > room or unaligned pairs pointer
        let mut pairs = Box::new([Pair { h: 0xfffb_00c0, v: BASE_VAR }]);
        let mut bad_outfits = Box::new([
            FakeOutfit { pad0: 0, room: 0, count: 1, pairs: pairs.as_mut_ptr() as usize, pad1: [0; 0x18] },
            FakeOutfit { pad0: 0, room: 4, count: 1, pairs: (pairs.as_mut_ptr() as usize) + 1, pad1: [0; 0x18] },
            FakeOutfit { pad0: 0, room: 300, count: 300, pairs: pairs.as_mut_ptr() as usize, pad1: [0; 0x18] },
        ]);
        let mut records = Box::new([make_record(LUCIA_ID, &mut *bad_outfits)]);
        let save = Box::new(FakeSave {
            pad0: [0; 0x10],
            records: records.as_mut_ptr() as usize,
            count: 1,
            pad1: [0; 6],
        });
        let cleaned = unsafe { clean_save_copy(&*save as *const FakeSave as usize) };
        assert!(cleaned.odd);
        assert_eq!(cleaned.outfits, 0);
        assert_eq!(cleaned.ours, 0);
        assert_eq!(pairs[0].h, 0xfffb_00c0, "corrupt outfits must never be mutated");
    }
}
