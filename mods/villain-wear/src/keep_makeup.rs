//! Keep makeup on: Lucia's makeup stays on through swimming, sweat, hits, a day passing, the sink, the shower and sleep.
//! The mirror and the salon change it in another way, which is not touched. Settings toggle `keep_makeup`, shown on the
//! Makeup tab.
//!
//! Reduced from Persistent Makeup by Vausito (MIT, https://github.com/Vausito/persistent-makeup), title 1.0.2.1. Two
//! calls inside the title's script natives are redirected, each only while the script making the call is one of the two
//! everyday scripts (`keep_makeup_logic`); a mission's own script keeps its say:
//!  - "wear the makeup down to level N" is refused for Lucia, and a worn piece is put back to clean with the title's own
//!    steps (set the piece's state, the record's state and time, refresh the character);
//!  - "is she wearing makeup?" is answered no while it is worn, so the sink, the shower and sleep leave it alone.
//!
//! A call site that is not the title's own (another mod keeps the makeup on already) is left alone.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

use crate::hook::{self, Patch, Regs};
use crate::keep_makeup_logic::{self as logic, Clean, Wear};
use crate::preview_copy::{rd, site_ok, tls_block_for_slot, Site};

/// The routines the clean-up calls, each checked by its first 16 bytes: outfit from its number, the worn makeup piece
/// `{id, state}` of a character, the wear level of a state, set a piece's state, a character's time, refresh a character.
const S_OUTFIT: Site = Site { rva: 0x0114_3140, bytes: [0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x3D, 0x6B, 0x29, 0x75, 0x06, 0x89, 0xCE, 0x48] };
const S_PIECE: Site = Site { rva: 0x027C_8A90, bytes: [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x5C, 0x24, 0x28, 0x89, 0xCF, 0x48, 0x89] };
const S_LEVEL_OF: Site = Site { rva: 0x027C_8BA0, bytes: [0x56, 0x31, 0xC0, 0x85, 0xC9, 0x74, 0x52, 0x44, 0x0F, 0xB7, 0x05, 0xA1, 0x2E, 0x0E, 0x05, 0x4D] };
const S_SET: Site = Site { rva: 0x0277_7970, bytes: [0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0x48, 0x8D, 0x0D, 0x38, 0xE1, 0x11, 0x05] };
const S_TIME: Site = Site { rva: 0x027C_2F60, bytes: [0x56, 0x57, 0x48, 0x83, 0xEC, 0x38, 0x89, 0xCF, 0x31, 0xF6, 0xE8, 0xD1, 0xE5, 0x1E, 0xFE, 0x84] };
const S_REFRESH: Site = Site { rva: 0x027C_6390, bytes: [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xC8] };
const SITES: [&Site; 6] = [&S_OUTFIT, &S_PIECE, &S_LEVEL_OF, &S_SET, &S_TIME, &S_REFRESH];

/// The two script natives' calls: where they are and what they call.
const SITE_WEAR: usize = 0x03E9_2996;
const TARGET_WEAR: usize = 0x03E9_4D50;
const SITE_WORN: usize = 0x03E8_C191;
const TARGET_WORN: usize = 0x03EA_02F0;

/// The characters' records: pointer and count at `STORE`, `RECORD_SIZE` apart.
const STORE: usize = 0x078A_BA10;
const RECORD_SIZE: usize = 0x948;
const REC_ID: usize = 0x00;
const REC_SLOTS: usize = 0x10;
const REC_SLOT_COUNT: usize = 0x18;
const REC_ITEM: usize = 0x30;
const REC_STATE: usize = 0x34;
const REC_TIME: usize = 0x38;

/// The script interpreter's frames of a thread: `[TLS block + 0x1478]` is the thread, `[thread + 0x48]` its top frame, one
/// frame every 0x38 bytes: `{code address, program}`. A program has its name hash at +0x10, its code at +0xE8 and +0xF8.
const TLS_THREAD: usize = 0x1478;
const THREAD_TOP_FRAME: usize = 0x48;
const PROGRAM_NAME: usize = 0x10;
const PROGRAM_CODE: usize = 0xE8;
const PROGRAM_CODE_SIZE: usize = 0xF8;

static GAME: AtomicUsize = AtomicUsize::new(0);
static HOOKED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicUsize = AtomicUsize::new(0);
static PATCHES: Mutex<Vec<Patch>> = Mutex::new(Vec::new());
/// The makeup item a mission wore down on purpose (0 = none): not cleaned while it stays worn.
static KEEP: AtomicU32 = AtomicU32::new(0);
/// When the record-only clean-up last ran (`mem::tick_ms`, 0 = never).
static RECORD_ONLY_AT: AtomicU64 = AtomicU64::new(0);
/// The TLS slot the script thread was found in (128 = not known yet).
static SLOT: AtomicUsize = AtomicUsize::new(128);

fn log(line: &str) {
    crate::log(&format!("keep makeup: {line}"));
}

fn enabled() -> bool {
    cac_core::menu_settings::snapshot().0.on(cac_core::menu_settings::KEEP_MAKEUP)
}

/// Startup: the two redirects, when every routine is where this build has it and both calls are the title's own.
pub fn place_early(game: usize) {
    if game == 0 || HOOKED.load(Acquire) {
        return;
    }
    if !SITES.iter().all(|s| site_ok(game, s)) {
        return log("not the title build this knows, the makeup wears off as before");
    }
    GAME.store(game, Release);
    let patches = match (
        hook::redirect_call(game + SITE_WEAR, game + TARGET_WEAR, wear_asked, true, "keep makeup: wear"),
        hook::redirect_call_refusing(game + SITE_WORN, game + TARGET_WORN, worn_asked, "keep makeup: worn"),
    ) {
        (Ok(a), Ok(b)) => vec![a, b],
        (Err(e), _) | (_, Err(e)) => return log(&format!("not placed ({e}), the makeup wears off as before")),
    };
    if let Err(e) = hook::write_live(&patches) {
        return log(&format!("not placed ({}), the makeup wears off as before", e.reason));
    }
    if let Ok(mut p) = PATCHES.lock() {
        *p = patches;
    }
    HOOKED.store(true, Release);
    log("ready");
}

/// Takes the redirects out and waits briefly for a call still inside.
pub fn unload() {
    HOOKED.store(false, Release);
    let undo: Vec<Patch> = PATCHES.try_lock().map(|p| p.iter().map(hook::undo).collect()).unwrap_or_default();
    if !undo.is_empty() && hook::write_live(&undo).is_ok() {
        if let Ok(mut p) = PATCHES.try_lock() {
            p.clear();
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    while BUSY.load(Acquire) != 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Counts a call inside the redirects, so `unload` waits for it.
struct Busy;

impl Busy {
    fn enter() -> Busy {
        BUSY.fetch_add(1, AcqRel);
        Busy
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, AcqRel);
    }
}

/// "Wear `rcx`'s makeup down to level `rdx`", asked by a script native.
unsafe extern "win64" fn wear_asked(regs: *mut Regs) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let regs = unsafe { &mut *regs };
        regs.rax = 0; // the call goes on unless told otherwise
        let (who, want) = (regs.rcx as u32, regs.rdx as u32);
        if who != logic::LUCIA || want == 0 {
            return;
        }
        let _busy = Busy::enter();
        let base = GAME.load(Acquire);
        if !HOOKED.load(Acquire) || base == 0 {
            return;
        }
        match logic::wear(enabled(), who, want, logic::caller(nearest_program())) {
            Wear::PassThrough => {}
            Wear::Block => {
                clean(base);
                regs.rax = 1;
            }
            Wear::Mission => {
                // the call is made here, so what a mission wore down on purpose can be remembered after it
                let wear_down: extern "win64" fn(u32, u32) = unsafe { std::mem::transmute(base + TARGET_WEAR) };
                let _ = crate::guard::guarded(|| wear_down(who, want));
                let (rec, level, _) = measure(base);
                KEEP.store(logic::keep_after_mission(rec.map_or(0, |r| r.item), level), Release);
                regs.rax = 1;
            }
        }
    }));
}

/// "Is category `rdx` worn on the person `rcx` points to?", asked by a script native; the sink, the shower and sleep ask
/// before they take makeup off.
unsafe extern "win64" fn worn_asked(regs: *mut Regs) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let regs = unsafe { &mut *regs };
        regs.rax = 0; // the call goes on unless told otherwise
        let category = regs.rdx as u32;
        if category != logic::MAKEUP {
            return;
        }
        let _busy = Busy::enter();
        let base = GAME.load(Acquire);
        if !HOOKED.load(Acquire) || base == 0 || !logic::hide_worn_makeup(enabled(), category, logic::caller(nearest_program())) {
            return;
        }
        // only a worn piece is hidden and cleaned: ask the title first
        let worn: extern "win64" fn(usize, u32) -> u8 = unsafe { std::mem::transmute(base + TARGET_WORN) };
        if crate::guard::guarded(|| worn(regs.rcx as usize, category)).unwrap_or(0) != 0 {
            clean(base);
            regs.rax = 1; // the caller sees "not worn"
        }
    }));
}

/// Lucia's record: where it is, her makeup item and its state, and the outfit in her "worn" slot.
struct Record {
    at: usize,
    item: u32,
    state: u32,
    outfit: u32,
}

fn record(base: usize) -> Option<Record> {
    let first = crate::mem::u64(base + STORE)? as usize;
    let count = crate::mem::u16(base + STORE + 8)? as usize;
    if first == 0 || count > 64 {
        return None;
    }
    (0..count).map(|i| first + i * RECORD_SIZE).find(|at| crate::mem::u32(at + REC_ID) == Some(logic::LUCIA)).and_then(|at| {
        let slots = crate::mem::u64(at + REC_SLOTS)? as usize;
        let n = crate::mem::u16(at + REC_SLOT_COUNT)? as usize;
        let mut outfit = 0;
        if n != 0 && n <= 256 {
            let mut raw = vec![0u8; 16 * n];
            if crate::mem::bytes(slots, &mut raw) {
                outfit = raw
                    .chunks_exact(16)
                    .find(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) == logic::WORN_SLOT)
                    .map_or(0, |s| u32::from_le_bytes([s[4], s[5], s[6], s[7]]));
            }
        }
        Some(Record { at, item: crate::mem::u32(at + REC_ITEM)?, state: crate::mem::u32(at + REC_STATE)?, outfit })
    })
}

/// Lucia's record, the wear level on her face (-1: no makeup piece) and the piece `{id, state}`.
fn measure(base: usize) -> (Option<Record>, i32, [u32; 2]) {
    let mut piece = [0u32; 2];
    let Some(rec) = record(base) else { return (None, -1, piece) };
    if rec.item == 0 || rec.outfit == 0 || rec.outfit & 0xFFFF == 0xFFFF {
        return (Some(rec), -1, piece);
    }
    let outfit_of: extern "win64" fn(u32) -> usize = unsafe { std::mem::transmute(base + S_OUTFIT.rva) };
    let piece_of: extern "win64" fn(u32, *mut u32) -> u8 = unsafe { std::mem::transmute(base + S_PIECE.rva) };
    let level_of: extern "win64" fn(u32) -> u32 = unsafe { std::mem::transmute(base + S_LEVEL_OF.rva) };
    // checked first, like the title does: the next routine needs an outfit
    let level = crate::guard::guarded(|| {
        let outfit = outfit_of(rec.outfit);
        if outfit == 0 || crate::mem::u32(outfit + 4).unwrap_or(0) == 0 || piece_of(logic::LUCIA, piece.as_mut_ptr()) == 0 {
            return -1;
        }
        level_of(piece[1]) as i32
    })
    .unwrap_or(-1);
    (Some(rec), level, piece)
}

/// Sets Lucia's worn makeup back to clean, with the same steps as the title's own wear routine.
fn clean(base: usize) {
    let (Some(rec), level, piece) = measure(base) else { return };
    let now = crate::mem::tick_ms().max(1);
    let last = RECORD_ONLY_AT.load(Acquire);
    let recent = last != 0 && now.saturating_sub(last) < logic::RECORD_ONLY_EVERY_MS;
    let (keep, plan) = logic::plan_clean(KEEP.load(Acquire), rec.item, rec.state, level, recent);
    KEEP.store(keep, Release);
    match plan {
        Clean::Nothing => return,
        Clean::RecordOnly => RECORD_ONLY_AT.store(now, Release),
        Clean::PieceAndRecord => {
            let mut pair = [piece[0], logic::CLEAN];
            let set: extern "win64" fn(*mut u32, u32) -> u8 = unsafe { std::mem::transmute(base + S_SET.rva) };
            if crate::guard::guarded(|| set(pair.as_mut_ptr(), rec.outfit)).unwrap_or(0) == 0 {
                return;
            }
        }
    }
    let time_of: extern "win64" fn(u32) -> u32 = unsafe { std::mem::transmute(base + S_TIME.rva) };
    let refresh: extern "win64" fn(u32) = unsafe { std::mem::transmute(base + S_REFRESH.rva) };
    let time = crate::guard::guarded(|| time_of(logic::LUCIA)).unwrap_or(0);
    let wrote = crate::mem::write_bytes(rec.at + REC_STATE, &logic::CLEAN.to_le_bytes())
        && crate::mem::write_bytes(rec.at + REC_TIME, &u64::from(time).to_le_bytes());
    let _ = crate::guard::guarded(|| refresh(logic::LUCIA));
    log(&format!("cleaned: wear level {level}, record {:08X} -> clean (makeup {:08X}), record written {wrote}", rec.state, rec.item));
}

/// The name hash of the script making the call: the nearest interpreter frame of the script thread. `None` when the
/// frames cannot be read (the call then goes on untouched).
fn nearest_program() -> Option<u32> {
    let known = SLOT.load(Relaxed);
    let slots = if known < 128 { known..known + 1 } else { 0..128 };
    for slot in slots {
        let top = tls_block_for_slot(slot).and_then(|b| rd(b + TLS_THREAD)).and_then(|t| rd(t + THREAD_TOP_FRAME));
        if let Some(name) = top.and_then(frame_program) {
            SLOT.store(slot, Relaxed);
            return Some(name);
        }
    }
    None
}

/// The program of one frame, when its code address lies inside the program's code.
fn frame_program(frame: usize) -> Option<u32> {
    let (at, program) = (rd(frame)?, rd(frame + 8)?);
    let name = crate::mem::u32(program + PROGRAM_NAME)?;
    let (code, size) = (rd(program + PROGRAM_CODE)?, crate::mem::u32(program + PROGRAM_CODE_SIZE)? as usize);
    (name != 0 && at >= code && at < code + size).then_some(name)
}
