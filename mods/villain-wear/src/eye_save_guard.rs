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

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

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
const JASON_ID: u32 = 0x072b_3ff4;
const LUCIA_OWN_HEAD: u32 = cac_core::faces::LUCIA_HEAD;
const JASON_OWN_HEAD: u32 = cac_core::faces::JASON_HEAD;
const LUCIA_OWN_EYE: u32 = cac_core::faces::LUCIA_FACE;
const JASON_OWN_EYE: u32 = cac_core::faces::JASON_FACE;
const LUCIA_OWN_TEETH: u32 = cac_core::faces::LUCIA_TEETH;
const JASON_OWN_TEETH: u32 = cac_core::faces::JASON_TEETH;
const BASE_VAR: u32 = cac_core::faces::BASE_VAR;

/// Lock-free active non-stock swapped face pieces per lead (`0` = Lucia, `1` = Jason; `0` = none).
/// Read on the game's save thread inside `clean_save_copy` with zero mutexes and zero allocations.
pub(crate) static SWAPPED_HEAD: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
pub(crate) static SWAPPED_FACE: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
pub(crate) static SWAPPED_TEETH: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// Publishes active non-stock Face Swap hashes for lead `who` (`0` = Lucia, `1` = Jason).
/// Pass `0` for any unswapped piece.
pub(crate) fn set_swapped_face(who: usize, head: u32, face: u32, teeth: u32) {
    if who >= 2 {
        return;
    }
    let (stock_head, stock_face, stock_teeth) = cac_core::faces::stock_lead_face(who == 0);
    SWAPPED_HEAD[who].store(if head == stock_head { 0 } else { head }, Release);
    SWAPPED_FACE[who].store(if face == stock_face { 0 } else { face }, Release);
    SWAPPED_TEETH[who].store(if teeth == stock_teeth { 0 } else { teeth }, Release);
}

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

/// A copy of the stored outfits as the last save wrote them, taken on the save thread without a lock or an allocation and
/// read by the tick (`log_new`): which outfit of each lead is the stored look, and what its header holds. A save that finds
/// it still being read skips it.
const SNAP_OUTFITS: usize = 96;
const SNAP_PIECES: usize = 80;
const SNAP_IDLE: u32 = 0;
const SNAP_WRITING: u32 = 1;
const SNAP_READY: u32 = 2;
const SNAP_READING: u32 = 3;

#[derive(Clone, Copy)]
struct SnapOutfit {
    who: u32,
    index: u32,
    /// The 0x30 bytes of the outfit, as 12 words (room, count and the pieces pointer among them).
    head: [u32; 12],
    count: u32,
    pairs: [Pair; SNAP_PIECES],
}

struct SnapCell(std::cell::UnsafeCell<([SnapOutfit; SNAP_OUTFITS], usize)>);
// SAFETY: `SNAP_STATE` hands the cell to one side at a time (writer: IDLE -> WRITING -> READY, reader: READY -> READING -> IDLE).
unsafe impl Sync for SnapCell {}

static SNAP_STATE: AtomicU32 = AtomicU32::new(SNAP_IDLE);
static SNAP: SnapCell = SnapCell(std::cell::UnsafeCell::new((
    [SnapOutfit { who: 0, index: 0, head: [0; 12], count: 0, pairs: [Pair { h: 0, v: 0 }; SNAP_PIECES] }; SNAP_OUTFITS],
    0,
)));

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

/// Replaces every synthetic eye and any active non-stock swapped head/face/teeth in `list[..n]`
/// with the protagonist's stock `(item, BASE_VAR)` once each, deduplicating if already present.
/// Returns the new length (`<= n`). Zero allocations, zero locks.
#[allow(clippy::too_many_arguments)]
fn scrub_outfit_pairs(
    list: &mut [Pair],
    n: usize,
    stock_eye: u32,
    swapped_head: u32,
    stock_head: u32,
    swapped_face: u32,
    stock_face: u32,
    swapped_teeth: u32,
    stock_teeth: u32,
) -> usize {
    let mut has_own_eye = list[..n].iter().any(|p| p.h == stock_eye);
    let mut has_own_head = stock_head != 0 && list[..n].iter().any(|p| p.h == stock_head);
    let mut has_own_teeth = stock_teeth != 0 && list[..n].iter().any(|p| p.h == stock_teeth);
    let mut w = 0usize;
    for i in 0..n {
        let mut x = list[i];
        if is_synthetic_eye(x.h) || (swapped_face != 0 && x.h == swapped_face) {
            if has_own_eye {
                continue;
            }
            has_own_eye = true;
            x.h = if stock_face != 0 { stock_face } else { stock_eye };
            x.v = BASE_VAR;
        } else if swapped_head != 0 && x.h == swapped_head {
            if has_own_head {
                continue;
            }
            has_own_head = true;
            x.h = stock_head;
            x.v = BASE_VAR;
        } else if swapped_teeth != 0 && x.h == swapped_teeth {
            if has_own_teeth {
                continue;
            }
            has_own_teeth = true;
            x.h = stock_teeth;
            x.v = BASE_VAR;
        }
        list[w] = x;
        w += 1;
    }
    w
}

/// Walks the game's private save copy at `self_ptr` (1.0.2.1 layout from Modmee `core/own_eyes_save.hpp`),
/// rewriting any synthetic eye piece and any active non-stock swapped head/face/teeth back to the
/// protagonist's stock piece. Stack-only, lock-free, no allocation.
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
    // the copy of what is stored, for the log: only when the last one has been read (no lock: one side at a time)
    let snap = SNAP_STATE.compare_exchange(SNAP_IDLE, SNAP_WRITING, AcqRel, Acquire).is_ok();
    let mut snapped = 0usize;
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
        let (swapped_head, stock_head, swapped_face, stock_face, swapped_teeth, stock_teeth) = match who {
            LUCIA_ID => (
                SWAPPED_HEAD[0].load(Acquire),
                LUCIA_OWN_HEAD,
                SWAPPED_FACE[0].load(Acquire),
                LUCIA_OWN_EYE,
                SWAPPED_TEETH[0].load(Acquire),
                LUCIA_OWN_TEETH,
            ),
            JASON_ID => (
                SWAPPED_HEAD[1].load(Acquire),
                JASON_OWN_HEAD,
                SWAPPED_FACE[1].load(Acquire),
                JASON_OWN_EYE,
                SWAPPED_TEETH[1].load(Acquire),
                JASON_OWN_TEETH,
            ),
            _ => (0, 0, 0, 0, 0, 0),
        };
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
            if snap && snapped < SNAP_OUTFITS && matches!(who, LUCIA_ID | JASON_ID) {
                // SAFETY: the cell is ours while the state is WRITING; `outfit` was checked to be a readable outfit entry.
                let slot = unsafe { &mut (*SNAP.0.get()).0[snapped] };
                slot.who = who;
                slot.index = k;
                for (i, w) in slot.head.iter_mut().enumerate() {
                    *w = unsafe { read_unaligned_at::<u32>(outfit + i * 4) };
                }
                let kept = n.min(SNAP_PIECES);
                slot.count = n as u32;
                slot.pairs[..kept].copy_from_slice(&buf[..kept]);
                snapped += 1;
            }
            let mut found = 0u32;
            for p in &buf[..n] {
                if is_synthetic_eye(p.h)
                    || (swapped_head != 0 && p.h == swapped_head)
                    || (swapped_face != 0 && p.h == swapped_face)
                    || (swapped_teeth != 0 && p.h == swapped_teeth)
                {
                    found += 1;
                }
            }
            if found == 0 {
                continue;
            }
            let new_n = scrub_outfit_pairs(
                &mut buf,
                n,
                stock_eye,
                swapped_head,
                stock_head,
                swapped_face,
                stock_face,
                swapped_teeth,
                stock_teeth,
            );
            unsafe {
                std::ptr::copy_nonoverlapping(buf.as_ptr(), pairs as *mut Pair, new_n);
                std::ptr::write_unaligned((outfit + 0x0c) as *mut u32, new_n as u32);
            }
            out.ours += found;
        }
    }
    if snap {
        // SAFETY: still WRITING: the cell is ours.
        unsafe { (*SNAP.0.get()).1 = snapped };
        SNAP_STATE.store(SNAP_READY, Release);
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

/// What `stats` showed when `log_new` last wrote.
static LOGGED: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// From a tick (never from the save thread, where nothing may be logged): writes what the guard did since the last call, so
/// a log shows that saves went through it and how many mod-only pieces went back to the stock ones.
/// Saves dumped to the log this session (the dump is long): the first few only.
static DUMPS: AtomicU32 = AtomicU32::new(0);
const DUMPS_MAX: u32 = 2;

/// Writes the copy of the stored outfits the last save took (`SNAP`) to the log, once it is ready, for the first
/// `DUMPS_MAX` saves of a session. Lead, outfit number, the header words and the pieces of each.
fn dump_snapshot() {
    if SNAP_STATE.compare_exchange(SNAP_READY, SNAP_READING, AcqRel, Acquire).is_err() {
        return;
    }
    // SAFETY: READING: the cell is ours until the state goes back to IDLE.
    let (outfits, n) = unsafe {
        let cell = &*SNAP.0.get();
        (cell.0[..cell.1].to_vec(), cell.1)
    };
    SNAP_STATE.store(SNAP_IDLE, Release);
    if DUMPS.fetch_add(1, Relaxed) >= DUMPS_MAX {
        return;
    }
    crate::log(&format!("eye_save_guard: stored outfits as the save took them: {n} of the leads'"));
    for o in &outfits {
        let head: Vec<String> = o.head.iter().map(|w| format!("{w:08x}")).collect();
        let pieces: Vec<String> = o.pairs[..(o.count as usize).min(SNAP_PIECES)].iter().map(|p| format!("{:08x}:{:08x}", p.h, p.v)).collect();
        crate::log(&format!(
            "eye_save_guard: stored {} #{} head [{}] {} piece(s): {}",
            if o.who == LUCIA_ID { "Lucia" } else { "Jason" },
            o.index,
            head.join(" "),
            o.count,
            pieces.join(" ")
        ));
    }
}

pub(crate) fn log_new() {
    dump_snapshot();
    let now = stats();
    let now = [now.0, now.1, now.2];
    let before = [LOGGED[0].load(Relaxed), LOGGED[1].load(Relaxed), LOGGED[2].load(Relaxed)];
    if now == before {
        return;
    }
    for (slot, value) in LOGGED.iter().zip(now) {
        slot.store(value, Relaxed);
    }
    crate::log(&format!(
        "eye_save_guard: a save was written: {} outfit(s) read so far, {} mod-only eye or face piece(s) put back to the stock ones (+{}), {} outfit(s) not as expected (+{})",
        now[0],
        now[1],
        now[1] - before[1],
        now[2],
        now[2] - before[2]
    ));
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

    #[test]
    fn clean_save_copy_scrubs_swapped_head_face_and_teeth_to_stock_and_dedups() {
        static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = GUARD.lock().unwrap_or_else(|e| e.into_inner());
        const MANDY_HEAD: u32 = 0x5d78_8b10;
        const MANDY_FACE: u32 = 0x9342_c964;
        const MANDY_TEETH: u32 = 0x7777_8888;
        const NPC_HEAD_M: u32 = 0x0014_ef91;
        set_swapped_face(0, MANDY_HEAD, MANDY_FACE, MANDY_TEETH);
        set_swapped_face(1, NPC_HEAD_M, 0, 0);

        let mut lucia_pairs = Box::new([
            Pair { h: 0x492e_ee75, v: BASE_VAR },
            Pair { h: MANDY_HEAD, v: 0x1111_2222 },
            Pair { h: MANDY_FACE, v: 0x3333_4444 },
            Pair { h: MANDY_TEETH, v: 0x5555_6666 },
        ]);
        let mut jason_pairs = Box::new([
            Pair { h: JASON_OWN_HEAD, v: BASE_VAR },
            Pair { h: NPC_HEAD_M, v: BASE_VAR },
            Pair { h: 0xfffb_00c0, v: BASE_VAR },
        ]);
        let mut lucia_outfits = Box::new([make_outfit(&mut *lucia_pairs, 4, 4)]);
        let mut jason_outfits = Box::new([make_outfit(&mut *jason_pairs, 3, 3)]);
        let mut records = Box::new([
            make_record(LUCIA_ID, &mut *lucia_outfits),
            make_record(JASON_ID, &mut *jason_outfits),
        ]);
        let save = Box::new(FakeSave {
            pad0: [0; 0x10],
            records: records.as_mut_ptr() as usize,
            count: records.len() as u16,
            pad1: [0; 6],
        });

        let cleaned = unsafe { clean_save_copy(&*save as *const FakeSave as usize) };
        set_swapped_face(0, 0, 0, 0);
        set_swapped_face(1, 0, 0, 0);

        assert!(!cleaned.odd);
        assert_eq!(cleaned.outfits, 2);
        assert_eq!(cleaned.ours, 5);
        assert_eq!(lucia_outfits[0].count, 4);
        assert_eq!(
            *lucia_pairs,
            [
                Pair { h: 0x492e_ee75, v: BASE_VAR },
                Pair { h: LUCIA_OWN_HEAD, v: BASE_VAR },
                Pair { h: LUCIA_OWN_EYE, v: BASE_VAR },
                Pair { h: LUCIA_OWN_TEETH, v: BASE_VAR },
            ]
        );
        // Jason already had JASON_OWN_HEAD -> NPC_HEAD_M deduplicated out, synthetic eye scrubbed to stock.
        assert_eq!(jason_outfits[0].count, 2);
        assert_eq!(
            &jason_pairs[..2],
            &[Pair { h: JASON_OWN_HEAD, v: BASE_VAR }, Pair { h: JASON_OWN_EYE, v: BASE_VAR }]
        );
    }
}
