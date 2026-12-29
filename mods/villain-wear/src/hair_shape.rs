//! Live strand hair shaping (Length, Ends Curl, Curl Start, Volume, Wave Height, Wave Length, Stiffness).
//! Config `hair_shape = on|off` (default `on`). Pure math, UI state, and persistence: `cac_body_pure::hair_shape`.
//!
//! Groom layout, section refresh, and strand shaping maths ported from Hair Studio
//! (MIT, Copyright (c) 2026 Askelad7d, <https://github.com/Heliumrich/hair-studio>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.
//!
//! Walks live worn head-hair pieces (`haircol::target_of_place == Some(0)`) on the preview copy, parlor copy,
//! played lead, and same-model player twins via `ped+0x28 -> +0x150 -> +0x1C/+0x20/+0xE0` -> `hair_inst` ->
//! LOD 0..3 `sys` (`RVA_GROOM_VT = 0x065C_3738`, `sys[0x1A] == 3`, `u32[sys+0x1C] == 0x7D8F_3DB3`,
//! `desc = [sys+0x70]`, `gfx = [desc+0x18]`). Works on all Lucia, Jason, NPC, and cross-body hairstyles with
//! zero `.dat` file and zero load-time hooks.
//!
//! Single-writer coordination with `mesh_patch`: blocks actively shaped here are registered in `OWNED_BLOCKS`
//! (`owns_block(gfx) == true`); any cross-body hair retarget row from `mesh_patch` is composed onto `orig`
//! before `hair_shape::apply` runs so cross-body fit and Hair Shape combine without fighting.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};

use cac_body_pure::hair_shape as hs;
use cac_body_pure::haircol as hc;

use crate::mem;
use crate::mesh_patch::{hair_inst, handoff_strand_orig, others_wearing_strands, retarget_hair_points};
use crate::mesh_patch_logic::{Rig, HDR as ML_HDR};
use crate::preview_copy::{base, is_our_ped, now_ms, peds_of_model, rd, COPY_PED, PARLOR_PED, WANT};

const RVA_PLAYER_PED: usize = 0x0AB5_6E38;
const RVA_GROOM_VT: usize = 0x065C_3738;
const GROOM_LOD_OFFS: [usize; 4] = [0x168, 0x170, 0x178, 0x180];
const PED_RECORD: usize = 0x20;
const REC_MODEL_KEY: usize = 0x60;

/// Debounce delay after slider edits before kicking a background reshape job (ms).
const DEBOUNCE_MS: u64 = 180;
/// Grace window before restoring a shaped groom that temporarily leaves worn lists during re-dress (ms).
const MISSING_GRACE_MS: u64 = 1_500;
/// Tick interval while the studio menu is open (ms).
const MENU_TICK_MS: u64 = 50;
/// Tick interval during normal gameplay (ms).
const WORLD_TICK_MS: u64 = 150;

#[cfg(target_os = "windows")]
const RVA_WIN_SIZE: usize = 0x09E1_DAC8;
#[cfg(target_os = "windows")]
const RVA_WIN_B: usize = 0x09E1_DAD0;
#[cfg(target_os = "windows")]
const RVA_PLACE: usize = 0x02BA_EC50;
#[cfg(target_os = "windows")]
const RVA_CREATE_BUFFER: usize = 0x04EC_54F0;
#[cfg(target_os = "windows")]
const RVA_MAKE_VIEW: usize = 0x04EC_5BB0;
#[cfg(target_os = "windows")]
const K_PLACE_BYTES: [u8; 16] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x49, 0x8B, 0x10, 0x4C, 0x89, 0xC6, 0x45, 0x8B, 0x48,
];
#[cfg(target_os = "windows")]
const K_CREATE_BYTES: [u8; 5] = [0xE9, 0x2B, 0x87, 0x1A, 0xFB];
#[cfg(target_os = "windows")]
const K_VIEW_BYTES: [u8; 13] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xC0, 0x00, 0x00, 0x00];

/// Config `hair_shape = on|off` (default on).
pub static ENABLED: AtomicBool = AtomicBool::new(true);
static UNLOADING: AtomicBool = AtomicBool::new(false);
static RESET_PENDING: AtomicBool = AtomicBool::new(false);
static OWNED_COUNT: AtomicUsize = AtomicUsize::new(0);
static OWNED_BLOCKS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
#[cfg(target_os = "windows")]
static BUF_REFRESH_FAULTED: AtomicBool = AtomicBool::new(false);

static ST: Mutex<Option<St>> = Mutex::new(None);

/// Background worker queue shared with the single `vw-hair-shape` worker thread.
struct WorkerBus {
    mu: Mutex<WorkerQueues>,
    cv: Condvar,
}

#[derive(Default)]
struct WorkerQueues {
    stop: bool,
    todo: VecDeque<ShapeJob>,
    done: VecDeque<ShapeResult>,
}

struct ShapeJob {
    gfx: usize,
    epoch: u32,
    orig: Arc<Vec<u8>>,
    sys0: [u8; hs::SYS_SNAPSHOT_LEN],
    params: hs::Params,
    rig: Option<Rig>,
}

struct ShapeResult {
    gfx: usize,
    epoch: u32,
    params: hs::Params,
    rig: Option<Rig>,
    had_retarget: bool,
    out_gfx: Vec<u8>,
    out_sys: [u8; hs::SYS_SNAPSHOT_LEN],
}

static WORKER_BUS: std::sync::OnceLock<Arc<WorkerBus>> = std::sync::OnceLock::new();
static WORKER_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn bus() -> &'static Arc<WorkerBus> {
    WORKER_BUS.get_or_init(|| {
        Arc::new(WorkerBus {
            mu: Mutex::new(WorkerQueues::default()),
            cv: Condvar::new(),
        })
    })
}

fn ensure_worker() {
    if UNLOADING.load(Acquire) {
        return;
    }
    let Ok(mut slot) = WORKER_THREAD.lock() else { return };
    if slot.is_some() {
        return;
    }
    let b = Arc::clone(bus());
    if let Ok(mut q) = b.mu.lock() {
        q.stop = false;
    }
    if let Ok(h) = std::thread::Builder::new().name("vw-hair-shape".into()).spawn(move || {
        worker_loop(&b);
    }) {
        *slot = Some(h);
    }
}

fn worker_loop(b: &WorkerBus) {
    loop {
        let job = {
            let Ok(mut q) = b.mu.lock() else { return };
            while !q.stop && q.todo.is_empty() {
                let Ok(g) = b.cv.wait(q) else { return };
                q = g;
            }
            if q.stop {
                return;
            }
            q.todo.pop_front()
        };
        let Some(job) = job else { continue };
        let (work_base, had_retarget) = compose_retarget(&job.orig, job.rig);
        let (out_gfx, out_sys) = hs::apply(&work_base, &job.sys0, &job.params);
        if let Ok(mut q) = b.mu.lock() {
            if !q.stop {
                q.done.push_back(ShapeResult {
                    gfx: job.gfx,
                    epoch: job.epoch,
                    params: job.params,
                    rig: job.rig,
                    had_retarget,
                    out_gfx,
                    out_sys,
                });
            }
        }
    }
}

/// Applies cross-body `mesh_patch` hair retargeting onto `orig` before Hair Shape runs, if an
/// indexed hair row matches `orig`'s header + stock points for `rig`.
fn compose_retarget(orig: &[u8], rig: Option<Rig>) -> (Vec<u8>, bool) {
    let Some(r) = rig else { return (orig.to_vec(), false) };
    if orig.len() < ML_HDR {
        return (orig.to_vec(), false);
    }
    let Some(v) = hs::View::open(orig) else { return (orig.to_vec(), false) };
    let po = v.off(0x44);
    let plen = v.s.saturating_mul(v.k).saturating_mul(8);
    if po == 0 || po.checked_add(plen).is_none_or(|e| e > orig.len()) {
        return (orig.to_vec(), false);
    }
    let mut hdr = [0u8; ML_HDR];
    hdr.copy_from_slice(&orig[..ML_HDR]);
    if let Some(retargeted) = retarget_hair_points(&hdr, &orig[po..po + plen], r) {
        if retargeted.len() == plen {
            let mut out = orig.to_vec();
            out[po..po + plen].copy_from_slice(&retargeted);
            return (out, true);
        }
    }
    (orig.to_vec(), false)
}

fn mark_owned(gfx: usize) {
    if let Ok(mut g) = OWNED_BLOCKS.lock() {
        let set = g.get_or_insert_with(HashSet::new);
        if set.insert(gfx) {
            OWNED_COUNT.store(set.len(), Release);
        }
    }
}

fn unmark_owned(gfx: usize) {
    if let Ok(mut g) = OWNED_BLOCKS.lock() {
        if let Some(set) = g.as_mut() {
            if set.remove(&gfx) {
                OWNED_COUNT.store(set.len(), Release);
            }
        }
    }
}

fn clear_owned() {
    OWNED_COUNT.store(0, Release);
    if let Ok(mut g) = OWNED_BLOCKS.try_lock() {
        if let Some(set) = g.as_mut() {
            set.clear();
        }
    }
}

/// Fast single-writer check consulted by `mesh_patch`: true while `hair_shape` owns `gfx`.
pub fn owns_block(gfx: usize) -> bool {
    if OWNED_COUNT.load(Acquire) == 0 || UNLOADING.load(Acquire) {
        return false;
    }
    OWNED_BLOCKS.try_lock().is_ok_and(|g| g.as_ref().is_some_and(|s| s.contains(&gfx)))
}

/// Reads `hair_shape = on|off` from `villain-wear-render.txt` (called at startup from `probe_live::configure`).
pub(crate) fn configure(cfg_text: &str) {
    let on = hs::parse_config(cfg_text);
    ENABLED.store(on, Relaxed);
    let mut g = hs::lock();
    g.enabled = on;
    if !on {
        g.ready = false;
        g.reason = "Turned off in villain-wear-render.txt (set hair_shape = on).".to_string();
        crate::log("hair_shape: off (hair_shape = off in villain-wear-render.txt)");
    } else {
        g.reason.clear();
        crate::log("hair_shape: on (live strand shaping; Hair Studio MIT math port)");
    }
}

/// Called from overlay close paths so uncommitted slider trials revert cleanly when leaving without Wear.
pub fn on_menu_closed() {
    let _ = hs::revert_unworn_all();
}

/// Save-load teardown: restore modified grooms and drop live addresses while keeping saved presets loaded.
pub fn on_save_load() {
    RESET_PENDING.store(true, Release);
    if let Ok(mut g) = ST.try_lock() {
        if let Some(st) = g.as_mut() {
            reset_live_grooms(st);
        }
    }
}

/// Loader-lock safe teardown flag for Windows `DLL_PROCESS_DETACH` (never acquires locks or joins threads).
pub fn mark_unloading() {
    UNLOADING.store(true, Release);
    ENABLED.store(false, Relaxed);
    OWNED_COUNT.store(0, Release);
}

/// Full Linux shutdown teardown: stops worker thread and restores every shaped live groom back to stock.
pub fn unload() {
    mark_unloading();
    if let Some(b) = WORKER_BUS.get() {
        if let Ok(mut q) = b.mu.lock() {
            q.stop = true;
            q.todo.clear();
            q.done.clear();
        }
        b.cv.notify_all();
    }
    if let Ok(mut slot) = WORKER_THREAD.try_lock() {
        if let Some(h) = slot.take() {
            let _ = h.join();
        }
    }
    if let Ok(mut g) = ST.try_lock() {
        if let Some(st) = g.as_mut() {
            reset_live_grooms(st);
        }
    }
    clear_owned();
}

// ------------------------------------------------------------------------------------------ memory helpers

fn rd32(a: usize) -> Option<u32> {
    (a >= 0x1_0000).then(|| mem::u32(a)).flatten()
}

fn model_of(ped: usize) -> Option<u64> {
    mem::u64(rd(ped + PED_RECORD)? + REC_MODEL_KEY).filter(|k| *k != 0)
}

fn header_ok(sys: usize) -> Option<(usize, usize, [u8; hs::SYS_SNAPSHOT_LEN])> {
    if sys < 0x1_0000 || sys & 15 != 0 || sys >= 0x7FFF_FFFF_0000 {
        return None;
    }
    let mut sys0 = [0u8; hs::SYS_SNAPSHOT_LEN];
    if !mem::bytes(sys, &mut sys0) {
        return None;
    }
    let tag = u32::from_le_bytes([sys0[0x1C], sys0[0x1D], sys0[0x1E], sys0[0x1F]]);
    if sys0[0x1A] != 3 || tag != hs::GROOM_TAG {
        return None;
    }
    let desc = u64::from_le_bytes(sys0[0x70..0x78].try_into().ok()?) as usize;
    if desc < 0x1_0000 || desc & 7 != 0 || desc >= 0x7FFF_FFFF_0000 {
        return None;
    }
    let gfx = rd(desc + 0x18).filter(|v| *v >= 0x1_0000 && v & 15 == 0 && *v < 0x7FFF_FFFF_0000)?;
    Some((desc, gfx, sys0))
}

fn gfx_header_fp(hdr: &[u8; hs::GFX_HEADER_LEN]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in hdr {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Discovered live head-hair groom belonging to a ped's equipped hair piece.
struct LiveGroom {
    item: u32,
    lod: u8,
    sys: usize,
    gfx: usize,
    sys0: [u8; hs::SYS_SNAPSHOT_LEN],
    hdr_c0: [u8; hs::GFX_HEADER_LEN],
    need: usize,
}

/// Walks a ped's active head-hair pieces (`haircol::target_of_place(place) == Some(0)`),
/// resolving `hair_inst` -> LOD 0..3 `sys` grooms. Never touches fur, cloth, beards, or lashes.
fn walk_head_grooms(base: usize, ped: usize, out: &mut Vec<LiveGroom>) -> bool {
    out.clear();
    let Some(app) = rd(ped + 0x28).and_then(|h| rd(h + 0x150)) else { return false };
    let Some(n) = rd32(app + 0x1C).filter(|n| *n <= 224) else { return false };
    if n == 0 {
        return true;
    }
    let (Some(pieces), Some(lists)) = (rd(app + 0x20), mem::u64(app + 0xE0).map(|v| v as usize)) else {
        return false;
    };
    if lists < 0x1_0000 {
        return true;
    }
    let mut bits = [0u8; 28];
    if !mem::bytes(app + 0x384, &mut bits) {
        return false;
    }
    let groom_vt = base.wrapping_add(RVA_GROOM_VT);
    let mut seen_gfx = HashSet::new();
    for i in 0..n as usize {
        if (bits[i >> 3] >> (i & 7)) & 1 == 0 {
            continue;
        }
        let Some(place) = rd32(pieces + i * 0x110 + 0x1C) else { return false };
        if hc::target_of_place(place) != Some(0) {
            continue;
        }
        let item = rd32(pieces + i * 0x110 + 0x10).unwrap_or(0);
        if item == 0 {
            continue;
        }
        let (Some(p), Some(cnt)) = (rd(lists + i * 0x10), rd32(lists + i * 0x10 + 8).map(|c| c & 0xFFFF)) else {
            continue;
        };
        if cnt == 0 || cnt > 64 {
            continue;
        }
        for k in 0..cnt as usize {
            let Some(handle) = rd32(p + k * 4) else { continue };
            let Some(inst) = hair_inst(base, handle) else { continue };
            for (lod, &io) in GROOM_LOD_OFFS.iter().enumerate() {
                let Some(sys) = rd(inst + io).filter(|v| *v >= 0x1_0000 && v & 15 == 0 && *v < 0x7FFF_FFFF_0000) else {
                    continue;
                };
                if rd(sys) != Some(groom_vt) {
                    continue;
                }
                let Some((_desc, gfx, sys0)) = header_ok(sys) else { continue };
                if !seen_gfx.insert(gfx) {
                    continue;
                }
                let mut hdr_c0 = [0u8; hs::GFX_HEADER_LEN];
                if !mem::bytes(gfx, &mut hdr_c0) {
                    continue;
                }
                let need = hs::need_bytes(&hdr_c0);
                if need == 0 {
                    continue;
                }
                out.push(LiveGroom {
                    item,
                    lod: lod as u8,
                    sys,
                    gfx,
                    sys0,
                    hdr_c0,
                    need,
                });
            }
        }
    }
    true
}

/// Classifies a groom's `Role` using cached `(gfx, hdr_fp)` so untouched hairstyles do not re-read strands every tick.
fn classify_role(role_cache: &mut HashMap<usize, (u64, hs::Role)>, g: &LiveGroom) -> Option<hs::Role> {
    let fp = gfx_header_fp(&g.hdr_c0);
    if let Some(&(cached_fp, r)) = role_cache.get(&g.gfx) {
        if cached_fp == fp {
            return Some(r);
        }
    }
    let mut buf = vec![0u8; g.need];
    if !mem::bytes(g.gfx, &mut buf) {
        return None;
    }
    let v = hs::View::open(&buf)?;
    let r = hs::role(&v);
    if role_cache.len() > 512 {
        role_cache.clear();
    }
    role_cache.insert(g.gfx, (fp, r));
    Some(r)
}

// ------------------------------------------------------------------------------------------ commit & GPU refresh

struct GroomEntry {
    sys: usize,
    gfx: usize,
    epoch: u32,
    role: hs::Role,
    sys0: [u8; hs::SYS_SNAPSHOT_LEN],
    orig: Arc<Vec<u8>>,
    applied: hs::Params,
    applied_rig: Option<Rig>,
    wanted: hs::Params,
    wanted_rig: Option<Rig>,
    had_retarget: bool,
    busy: bool,
    failed: bool,
    missing_since: Option<u64>,
}

fn commit_groom(entry: &GroomEntry, out_gfx: &[u8], out_sys: &[u8; hs::SYS_SNAPSHOT_LEN]) -> bool {
    let Some((_desc, gfx_now, _)) = header_ok(entry.sys) else { return false };
    if gfx_now != entry.gfx {
        return false;
    }
    let mut hdr_now = [0u8; 0x80];
    if !mem::bytes(entry.gfx, &mut hdr_now) || hdr_now != entry.orig[..0x80] {
        return false;
    }
    let Some(v) = hs::View::open(&entry.orig) else { return false };
    let mut ok = true;
    for (off, len) in v.write_sections() {
        if off + len > out_gfx.len() {
            return false;
        }
        ok &= mem::write_bytes(entry.gfx + off, &out_gfx[off..off + len]);
    }
    ok &= mem::write_bytes(entry.sys + 0xEA, &out_sys[0xEA..0xF0]);
    ok &= mem::write_bytes(entry.sys + 0x50, &out_sys[0x50..0x70]);
    ok
}

fn refresh_gpu(base: usize, sys: usize, gfx: usize, len: usize, can_buf: bool) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (base, sys, gfx, len, can_buf);
        // PengVIn's `mem::write_bytes` notifies `stream_pager::vram::written` automatically.
        true
    }
    #[cfg(target_os = "windows")]
    {
        let desc = rd(sys + 0x70).unwrap_or(0);
        let card = (desc >= 0x1_0000).then(|| rd(desc + 0x38)).flatten().unwrap_or(0);
        let win_b = rd(base + RVA_WIN_B).unwrap_or(0);
        let win_sz = rd(base + RVA_WIN_SIZE).unwrap_or(0);
        let in_win_b = card != 0 && win_b != 0 && win_sz != 0 && card >= win_b && card < win_b.saturating_add(win_sz);
        if in_win_b && crate::vb_refresh::refresh(gfx, len) {
            return true;
        }
        if can_buf && !BUF_REFRESH_FAULTED.load(Relaxed) && buf_refresh_win(base, sys, gfx, len) {
            return true;
        }
        crate::vb_refresh::refresh(gfx, len)
    }
}

#[cfg(target_os = "windows")]
fn buf_refresh_win(base: usize, sys: usize, gfx: usize, orig_len: usize) -> bool {
    #[repr(C)]
    struct BufInit {
        data: u64,
        size: u64,
        address: u64,
        bytes: u64,
        a: u32,
        b: u8,
    }
    let Some(desc) = rd(sys + 0x70).filter(|v| *v >= 0x1_0000 && v & 7 == 0) else { return false };
    if rd(desc + 0x18) != Some(gfx) {
        return false;
    }
    let (Some(count), Some(fmt)) = (rd32(desc + 8), rd32(desc + 0xC)) else { return false };
    if (fmt & 0xFFF) != 4 || (fmt >> 16) != 8 || count == 0 || (count as usize).saturating_mul(4).saturating_add(16) < orig_len {
        return false;
    }
    let create_fn: extern "win64" fn(usize, *mut BufInit) -> bool = unsafe { std::mem::transmute(base + RVA_CREATE_BUFFER) };
    let view_fn: extern "win64" fn(usize, usize, *mut u32) = unsafe { std::mem::transmute(base + RVA_MAKE_VIEW) };
    let res = crate::guard::guarded(|| {
        let mut init = BufInit {
            data: 0,
            size: 0,
            address: gfx as u64,
            bytes: u64::from(count) * 4,
            a: 0,
            b: 0,
        };
        if !create_fn(desc, &mut init) {
            return false;
        }
        if let Some(view) = rd(desc + 0x28).filter(|v| *v >= 0x1_0000 && v & 7 == 0) {
            let mut range = [0u32, count, 0u32];
            view_fn(view, desc, range.as_mut_ptr());
        }
        true
    });
    match res {
        Ok(ok) => ok,
        Err(f) => {
            BUF_REFRESH_FAULTED.store(true, Relaxed);
            crate::log(&format!(
                "hair_shape: buffer refresh faulted ({:#x} at {:#x}); falling back to vb_refresh only",
                f.code, f.address
            ));
            false
        }
    }
}

#[cfg(target_os = "windows")]
fn check_platform_compat(base: usize) -> Result<bool, &'static str> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let wide: Vec<u16> = "hairstudio.asi\0".encode_utf16().collect();
    let loaded = unsafe { !GetModuleHandleW(wide.as_ptr()).is_null() };
    if loaded {
        return Err("Hair Studio mod (hairstudio.asi) is active; Villain Wear Hair Shape stayed off to avoid conflicts.");
    }
    let mut place = [0u8; 16];
    if mem::bytes(base + RVA_PLACE, &mut place) && place != K_PLACE_BYTES {
        return Err("Another hair grooming hook is active at SecMotionStore::Place; Villain Wear Hair Shape stayed off.");
    }
    let mut c = [0u8; 5];
    let mut v = [0u8; 13];
    let can_buf = mem::bytes(base + RVA_CREATE_BUFFER, &mut c)
        && c == K_CREATE_BYTES
        && mem::bytes(base + RVA_MAKE_VIEW, &mut v)
        && v == K_VIEW_BYTES;
    Ok(can_buf)
}

#[cfg(not(target_os = "windows"))]
fn check_platform_compat(_base: usize) -> Result<bool, &'static str> {
    Ok(false)
}

// ------------------------------------------------------------------------------------------ persistence

fn load_files(st: &mut St) {
    let mut g = hs::lock();
    for lead in [hs::JASON, hs::LUCIA] {
        let fname = hs::file_name(lead);
        let text = crate::data_dir()
            .map(|d| d.join(fname))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .filter(|t| t.len() < 128 * 1024);
        if let Some(t) = text {
            let (map, include_base, bad) = hs::from_text(&t);
            if bad > 0 {
                crate::log(&format!("hair_shape: skipped {bad} unreadable line(s) in {fname}"));
            }
            g.leads[lead].worn = map.clone();
            g.leads[lead].kept = map;
            g.leads[lead].worn_include_base = include_base;
            g.leads[lead].include_base = include_base;
        }
    }
    st.saved_wear_rev = g.wear_rev;
    st.last_ui_rev = g.rev;
    st.loaded = true;
}

fn save_files(st: &mut St) {
    let (wear_rev, snapshots) = {
        let g = hs::lock();
        if g.wear_rev == st.saved_wear_rev {
            return;
        }
        (
            g.wear_rev,
            [
                (g.leads[hs::JASON].worn.clone(), g.leads[hs::JASON].worn_include_base),
                (g.leads[hs::LUCIA].worn.clone(), g.leads[hs::LUCIA].worn_include_base),
            ],
        )
    };
    let Some(dir) = crate::data_dir() else {
        st.saved_wear_rev = wear_rev;
        return;
    };
    for lead in [hs::JASON, hs::LUCIA] {
        let p = dir.join(hs::file_name(lead));
        let tmp = p.with_extension("tmp");
        let text = hs::to_text(&snapshots[lead].0, snapshots[lead].1);
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
    st.saved_wear_rev = wear_rev;
}

// ------------------------------------------------------------------------------------------ runtime state & tick

struct St {
    checked: bool,
    off: bool,
    can_buf_refresh: bool,
    loaded: bool,
    next_ms: u64,
    saved_wear_rev: u64,
    last_ui_rev: u64,
    last_ui_touch: u64,
    next_gen: u32,
    grooms: HashMap<usize, GroomEntry>,
    role_cache: HashMap<usize, (u64, hs::Role)>,
    twins: Vec<usize>,
    twins_at: u64,
    last_player_model: u64,
    walk_buf: Vec<LiveGroom>,
    first_shaped_logged: bool,
}

impl Default for St {
    fn default() -> Self {
        Self {
            checked: false,
            off: false,
            can_buf_refresh: false,
            loaded: false,
            next_ms: 0,
            saved_wear_rev: 0,
            last_ui_rev: 0,
            last_ui_touch: 0,
            next_gen: 1,
            grooms: HashMap::new(),
            role_cache: HashMap::new(),
            twins: Vec::new(),
            twins_at: 0,
            last_player_model: 0,
            walk_buf: Vec::new(),
            first_shaped_logged: false,
        }
    }
}

fn reset_live_grooms(st: &mut St) {
    RESET_PENDING.store(false, Release);
    let b = base();
    for (_, e) in st.grooms.drain() {
        if (e.applied.any() || e.had_retarget) && commit_groom(&e, &e.orig, &e.sys0) && b != 0 {
            let _ = refresh_gpu(b, e.sys, e.gfx, e.orig.len(), st.can_buf_refresh);
        }
        unmark_owned(e.gfx);
    }
    st.role_cache.clear();
    st.twins.clear();
    st.twins_at = 0;
    if let Some(wb) = WORKER_BUS.get() {
        if let Ok(mut q) = wb.mu.try_lock() {
            q.todo.clear();
            q.done.clear();
        }
    }
}

fn lead_of(ped: usize, body: Option<cac_core::Gender>) -> Option<usize> {
    model_of(ped).and_then(hc::lead_of_model).or(match body {
        Some(cac_core::Gender::Female) => Some(hs::LUCIA),
        Some(cac_core::Gender::Male) => Some(hs::JASON),
        _ => None,
    })
}

fn rig_of(lead: usize, body: Option<cac_core::Gender>) -> Option<Rig> {
    Rig::of_body(body).or(Some(if lead == hs::LUCIA { Rig::Fr1 } else { Rig::Mr1 }))
}

fn capture_groom(g: &LiveGroom, role: hs::Role, epoch: u32) -> Option<GroomEntry> {
    let mut orig = vec![0u8; g.need];
    if !mem::bytes(g.gfx, &mut orig) {
        return None;
    }
    if let Some((po, stock_pts)) = handoff_strand_orig(g.gfx) {
        if po.checked_add(stock_pts.len()).is_some_and(|e| e <= orig.len()) {
            orig[po..po + stock_pts.len()].copy_from_slice(&stock_pts);
        }
    }
    hs::View::open(&orig)?;
    mark_owned(g.gfx);
    Some(GroomEntry {
        sys: g.sys,
        gfx: g.gfx,
        epoch,
        role,
        sys0: g.sys0,
        orig: Arc::new(orig),
        applied: hs::Params::default(),
        applied_rig: None,
        wanted: hs::Params::default(),
        wanted_rig: None,
        had_retarget: false,
        busy: false,
        failed: false,
        missing_since: None,
    })
}

pub fn tick() {
    if !ENABLED.load(Relaxed) || UNLOADING.load(Acquire) {
        return;
    }
    let b = base();
    if b == 0 {
        return;
    }
    let Ok(mut guard) = ST.try_lock() else { return };
    let st = guard.get_or_insert_with(St::default);
    if st.off {
        return;
    }
    if RESET_PENDING.load(Acquire) {
        reset_live_grooms(st);
    }
    if !st.checked {
        st.checked = true;
        match check_platform_compat(b) {
            Ok(can_buf) => {
                st.can_buf_refresh = can_buf;
                let mut g = hs::lock();
                g.enabled = true;
                g.ready = true;
                g.reason.clear();
                drop(g);
                crate::log(&format!(
                    "hair_shape: ready (live strand shaping active{})",
                    if can_buf { ", buffer refresh available" } else { "" }
                ));
            }
            Err(why) => {
                st.off = true;
                let mut g = hs::lock();
                g.enabled = false;
                g.ready = false;
                g.reason = why.to_string();
                drop(g);
                crate::log(&format!("hair_shape: disabled: {why}"));
                return;
            }
        }
    }
    if !st.loaded {
        load_files(st);
    }
    if crate::vise_link::save_loading(b) || crate::model_swap::busy() {
        return;
    }

    // Drain completed background shaping jobs promptly on every tick.
    if let Some(wb) = WORKER_BUS.get() {
        let mut completed = VecDeque::new();
        if let Ok(mut q) = wb.mu.try_lock() {
            std::mem::swap(&mut completed, &mut q.done);
        }
        for res in completed {
            let Some(e) = st.grooms.get_mut(&res.gfx) else { continue };
            e.busy = false;
            if e.epoch != res.epoch {
                continue;
            }
            if commit_groom(e, &res.out_gfx, &res.out_sys)
                && refresh_gpu(b, e.sys, e.gfx, e.orig.len(), st.can_buf_refresh)
            {
                e.applied = res.params;
                e.applied_rig = res.rig;
                e.had_retarget = res.had_retarget;
                if res.params.any() && !st.first_shaped_logged {
                    st.first_shaped_logged = true;
                    crate::log(&format!("hair_shape: shaped first live groom ({:#x})", e.gfx));
                }
            } else {
                e.failed = true;
            }
        }
    }

    save_files(st);

    let now = now_ms();
    let menu_open = WANT.load(Relaxed);
    let (ui_rev, any_active) = {
        let g = hs::lock();
        (g.rev, hs::has_any_active(&g))
    };
    if ui_rev != st.last_ui_rev {
        st.last_ui_rev = ui_rev;
        st.last_ui_touch = now;
    }
    if now < st.next_ms && st.grooms.is_empty() && !menu_open && !any_active {
        return;
    }
    if now < st.next_ms {
        return;
    }
    st.next_ms = now + if menu_open { MENU_TICK_MS } else { WORLD_TICK_MS };

    // Fast idle path: nothing active, menu closed, no shaped grooms to restore.
    if !menu_open && !any_active && st.grooms.is_empty() {
        return;
    }

    let copy = COPY_PED.load(Acquire);
    let parlor = PARLOR_PED.load(Acquire);
    let player = rd(b + RVA_PLAYER_PED).unwrap_or(0);
    let player_model = (player >= 0x1_0000).then(|| model_of(player)).flatten().unwrap_or(0);
    if player_model != 0 && st.last_player_model != 0 && player_model != st.last_player_model {
        st.twins.clear();
        st.twins_at = 0;
    }
    if player_model != 0 {
        st.last_player_model = player_model;
    }
    let is_lead_model = matches!(player_model, hc::LUCIA_MODEL | hc::JASON_MODEL);
    if now >= st.twins_at {
        st.twins_at = now + 500;
        if is_lead_model && (any_active || !st.grooms.is_empty()) {
            st.twins = peds_of_model(b, player_model);
            st.twins.retain(|&p| p >= 0x1_0000 && p != player && p != copy && p != parlor && !is_our_ped(p));
        } else {
            st.twins.clear();
        }
    }

    let copy_body = crate::probe_logic::edited_body();
    let player_body = crate::add_items::player_body();
    let copy_lead = (copy >= 0x1_0000 && copy != player).then(|| lead_of(copy, copy_body)).flatten();
    let player_lead = (player >= 0x1_0000).then(|| lead_of(player, player_body)).flatten();

    // Order: preview copy first (so live slider preview wins over world ped if they share the same gfx),
    // then parlor copy, then player, then same-model player twins.
    let mut targets: Vec<(usize, usize, Option<Rig>, bool)> = Vec::new();
    if let Some(l) = copy_lead {
        targets.push((copy, l, rig_of(l, copy_body), true));
    }
    if parlor >= 0x1_0000 && parlor != copy && parlor != player {
        if let Some(l) = copy_lead.or(player_lead) {
            let is_prev = copy_lead.is_some();
            let r = rig_of(l, if is_prev { copy_body } else { player_body });
            targets.push((parlor, l, r, is_prev));
        }
    }
    if let Some(l) = player_lead {
        targets.push((player, l, rig_of(l, player_body), false));
        let prig = rig_of(l, player_body);
        for &tw in &st.twins {
            targets.push((tw, l, prig, false));
        }
    }
    let our_peds: Vec<usize> = targets.iter().map(|t| t.0).collect();

    // Walk head grooms across our peds and gather desired params per unique `gfx`.
    let mut desired: HashMap<usize, (hs::Params, Option<Rig>, LiveGroom, hs::Role)> = HashMap::new();
    let mut ui_item: u32 = 0;
    let mut ui_roles: [usize; 3] = [0; 3];
    let mut ui_lead: usize = copy_lead.or(player_lead).unwrap_or(hs::LUCIA);
    let mut ui_captured = false;
    let mut walk_buf = std::mem::take(&mut st.walk_buf);

    for &(ped, lead, rig, is_preview) in &targets {
        if !walk_head_grooms(b, ped, &mut walk_buf) || walk_buf.is_empty() {
            continue;
        }
        // Group grooms by item to know whether each hairstyle has any `Role::Free` pieces.
        let mut classified: Vec<(usize, hs::Role)> = Vec::with_capacity(walk_buf.len());
        let mut item_has_free: HashMap<u32, bool> = HashMap::new();
        for (idx, g) in walk_buf.iter().enumerate() {
            let r = st
                .grooms
                .get(&g.gfx)
                .map(|e| e.role)
                .or_else(|| classify_role(&mut st.role_cache, g));
            let Some(r) = r else { continue };
            if r == hs::Role::Free {
                item_has_free.insert(g.item, true);
            } else {
                item_has_free.entry(g.item).or_insert(false);
            }
            classified.push((idx, r));
        }

        // Publish active hairstyle & LOD0 piece role counts to the Hair Shape UI panel.
        if !ui_captured && (is_preview || copy_lead.is_none()) && !classified.is_empty() {
            ui_captured = true;
            ui_lead = lead;
            ui_item = classified
                .iter()
                .find(|&&(_, r)| r == hs::Role::Free)
                .or_else(|| classified.first())
                .map(|&(idx, _)| walk_buf[idx].item)
                .unwrap_or(0);
            for &(idx, r) in &classified {
                if walk_buf[idx].item == ui_item && walk_buf[idx].lod == 0 {
                    match r {
                        hs::Role::Free => ui_roles[0] += 1,
                        hs::Role::Tied => ui_roles[1] += 1,
                        hs::Role::Short => ui_roles[2] += 1,
                    }
                }
            }
        }

        let shared = hs::lock();
        let mut per_item: HashMap<u32, (hs::Params, bool)> = HashMap::new();
        for &item in item_has_free.keys() {
            per_item.insert(item, hs::effective_params(&shared, lead, item, is_preview));
        }
        drop(shared);

        for (idx, r) in classified {
            let g = &walk_buf[idx];
            if desired.contains_key(&g.gfx) {
                continue; // preview copy (listed first) takes precedence over world ped on shared gfx
            }
            let (raw_p, include_base) = per_item.get(&g.item).copied().unwrap_or_default();
            let has_free = item_has_free.get(&g.item).copied().unwrap_or(false);
            let p = if raw_p.any() && hs::should_shape(r, has_free, include_base) {
                raw_p
            } else {
                hs::Params::default()
            };
            desired.insert(
                g.gfx,
                (
                    p,
                    rig,
                    LiveGroom {
                        item: g.item,
                        lod: g.lod,
                        sys: g.sys,
                        gfx: g.gfx,
                        sys0: g.sys0,
                        hdr_c0: g.hdr_c0,
                        need: g.need,
                    },
                    r,
                ),
            );
        }
    }
    st.walk_buf = walk_buf;

    // Update UI header metadata only when changed (avoid unnecessary lock churn).
    {
        let mut g = hs::lock();
        if g.edit_lead != ui_lead || g.active_item != ui_item || g.active_roles != ui_roles {
            g.edit_lead = ui_lead;
            g.active_item = ui_item;
            g.active_roles = ui_roles;
        }
    }

    // Lazily query other pool peds only when we might write or unshare a groom.
    let need_others = !st.grooms.is_empty() || desired.values().any(|(p, _, _, _)| p.any());
    let others = if need_others {
        others_wearing_strands(&our_peds, b)
    } else {
        None
    };

    // Restore grooms that left our peds (after grace) or became shared with an ambient NPC.
    let mut drop_keys = Vec::new();
    for (&gfx, e) in st.grooms.iter_mut() {
        let shared_now = others.as_ref().is_none_or(|o| o.contains(&gfx));
        let listed = desired.contains_key(&gfx);
        if listed {
            e.missing_since = None;
        }
        let expired = !listed && now.saturating_sub(*e.missing_since.get_or_insert(now)) >= MISSING_GRACE_MS;
        if shared_now || expired {
            if (e.applied.any() || e.had_retarget) && commit_groom(e, &e.orig, &e.sys0) {
                let _ = refresh_gpu(b, e.sys, e.gfx, e.orig.len(), st.can_buf_refresh);
            }
            unmark_owned(gfx);
            drop_keys.push(gfx);
        } else if !e.busy && !e.applied.any() && !e.wanted.any() && !e.had_retarget {
            // Fully neutral and untouched: release ownership & memory so `mesh_patch` can run freely.
            unmark_owned(gfx);
            drop_keys.push(gfx);
        }
    }
    for k in drop_keys {
        st.grooms.remove(&k);
    }

    // Update wanted state and capture newly shaped grooms.
    let settled = !menu_open || now.saturating_sub(st.last_ui_touch) >= DEBOUNCE_MS;
    for (gfx, (p, rig, live, r)) in desired {
        if others.as_ref().is_none_or(|o| o.contains(&gfx)) {
            continue;
        }
        if let Some(e) = st.grooms.get_mut(&gfx) {
            if e.sys != live.sys {
                // Slot reloaded at the same gfx address: recapture untouched original.
                if let Some(fresh) = capture_groom(&live, r, st.next_gen) {
                    st.next_gen = st.next_gen.wrapping_add(1);
                    *e = fresh;
                } else {
                    continue;
                }
            }
            if settled || !p.any() {
                e.wanted = p;
                e.wanted_rig = rig;
            }
        } else if p.any() && settled {
            let epoch = st.next_gen;
            st.next_gen = st.next_gen.wrapping_add(1);
            if let Some(mut e) = capture_groom(&live, r, epoch) {
                e.wanted = p;
                e.wanted_rig = rig;
                st.grooms.insert(gfx, e);
            }
        }
    }

    // Queue background worker jobs for any tracked groom whose `wanted != applied`.
    let mut jobs = Vec::new();
    for e in st.grooms.values_mut() {
        if e.busy || e.failed {
            continue;
        }
        if e.wanted != e.applied || (e.wanted.any() && e.wanted_rig != e.applied_rig) {
            e.busy = true;
            jobs.push(ShapeJob {
                gfx: e.gfx,
                epoch: e.epoch,
                orig: Arc::clone(&e.orig),
                sys0: e.sys0,
                params: e.wanted,
                rig: e.wanted_rig,
            });
        }
    }
    if !jobs.is_empty() {
        ensure_worker();
        let wb = bus();
        if let Ok(mut q) = wb.mu.lock() {
            if !q.stop {
                q.todo.extend(jobs);
                wb.cv.notify_one();
            }
        }
    }
}
