//! LOD0 protagonist head mesh vertex sculpting runtime (jaw, chin, cheeks, nose, lips).
//!
//! Adapted from Modmee Character Editor v0.37.1 (`facemesh.inc`, `sculpt.inc`,
//! GPL-3.0-or-later, <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.
//!
//! Walks the active ped's appearance draw list (`ped+0x28 -> handler+0x150 -> appearance+0x30`)
//! two pointer steps into resource memory to locate the LOD0 protagonist head vertex blob
//! (`FM_SIG_L0 = 0x03d6c42600004042`), snapshots its original quantized 8-byte vertex words at
//! `+0x80`, writes deformed vertices in place, and restores the original words on reset/unload.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use cac_body_pure::face as fp;
use cac_body_pure::face_mesh::{self as fm, HeadHeader, Landmarks, FM_SIG_L0};

use crate::mem;

const RVA_PLAYER_PED: usize = 0x0ab5_6e38;
const RVA_PAUSE_BYTE: usize = 0x0744_6278;

const NAT_GET_IS_LOADING_SCREEN_ACTIVE: u64 = 0x6F9A_64F3_8E2B_40A7;
const NAT_IS_PLAYER_SWITCH_IN_PROGRESS: u64 = 0xAD68_86E2_12DF_34E0;
const NAT_CHARACTER_SWAP_ACTIVE: u64 = 0xDDDB_538E_4C47_4272;

const QUIET_MS: u64 = 8_000;
const SWITCH_QUIET_MS: u64 = 2_000;
const TICK_GAP_MS: u64 = 1_000;
const SHARED_CHECK_MS: u64 = 2_500;
/// A ped on the same head as the played character only pauses the sculpt while it is within this many metres: farther
/// off it is drawn from a lower level of detail, and it is looked at again at the next shared check.
const SHARED_HEAD_REACH_M: f32 = 40.0;
const SHARE_WALK_MAX_SEEN: usize = 512;
const SHARE_BUDGET: Duration = Duration::from_millis(3);
const FIND_PASS_BUDGET: Duration = Duration::from_millis(8);
const FIND_WALK_MAX_SEEN: usize = 4_096;
const MISS_PED_COOLDOWN: Duration = Duration::from_secs(2);

#[inline]
fn plain_ptr(v: usize) -> bool {
    (0x1_0000..0x7fff_ffff_f000).contains(&v) && (v & 7) == 0
}

fn read_node_ptrs(addr: usize, out: &mut [usize; 128]) -> usize {
    let mut raw = [0u8; 0x400];
    let len = if mem::bytes(addr, &mut raw) {
        0x400
    } else {
        let rem = (0x1000 - (addr & 0xfff)).min(0x400) & !7;
        if rem >= 8 && mem::bytes(addr, &mut raw[..rem]) { rem } else { 0 }
    };
    let n = len / 8;
    for i in 0..n {
        out[i] = usize::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
    }
    n
}

/// Lucia's or Jason's own LOD0 head (always 64 KiB aligned per Modmee 0.43.7 `facemesh.inc`).
fn is_l0_head_blob(addr: usize) -> Option<HeadHeader> {
    if (addr & 0xffff) != 0 || !plain_ptr(addr) || mem::u64(addr)? != FM_SIG_L0 {
        return None;
    }
    header_at(addr)
}

/// The header of a vertex blob in the heads' format, whoever's it is.
fn header_at(addr: usize) -> Option<HeadHeader> {
    if (addr & 0xf) != 0 || !plain_ptr(addr) || mem::u32(addr)? != FM_SIG_L0 as u32 {
        return None;
    }
    let mut hdr = [0u8; 0x80];
    if !mem::bytes(addr, &mut hdr) {
        return None;
    }
    fm::parse_header(&hdr)
}

/// Pointer levels and pointers looked at below a ped's piece models when its LOD0 head blob is searched for.
const HEAD_WALK_LEVELS: usize = 3;
const HEAD_WALK_MAX_SEEN: usize = 20_000;
/// Vertices a head other than the leads' has at most.
const OTHER_HEAD_MAX: usize = 60_000;

/// MetaPed slot hashes for the character head and face pieces (`appearance + 0x20` list, `+0x1c`).
/// Collecting both `HEAD_SLOT` and `FACE_SLOT` ensures swapped NPC heads are found for face sculpting.
const HEAD_SLOT: u32 = 0x378a_d10c;
const FACE_SLOT: u32 = 0xea24_b45e;
/// Every slot a head piece has (the stock one and the two other characters' heads use; as `face_swap`).
const HEAD_SLOTS: [u32; 3] = [HEAD_SLOT, 0xc43c_d230, 0x6132_6bc9];
/// An appearance piece is 80 bytes: up to three model pointers 24 bytes apart, the lowest detail first (Lucia's head:
/// 599, 2958 and 8983 vertices; Modmee 0.43.7 `facemesh.inc`). The head the sliders shape is the last, most detailed one.
const PIECE_BYTES: usize = 80;
const LOD_BYTES: usize = 24;
const LODS: usize = 3;

/// Walks `roots` up to `max_levels` pointer hops until `match_ptr` returns `Some`, respecting `max_seen` and `deadline`.
fn walk_roots_until_budgeted<T>(
    roots: &[usize],
    max_levels: usize,
    max_seen: usize,
    deadline: Option<Instant>,
    readable: &impl Fn(usize) -> bool,
    mut match_ptr: impl FnMut(usize) -> Option<T>,
) -> (Option<T>, bool) {
    if roots.is_empty() {
        return (None, false);
    }
    let mut seen: HashSet<usize> = HashSet::with_capacity(roots.len().max(64));
    let mut level: Vec<usize> = Vec::with_capacity(roots.len());
    for &m in roots {
        if readable(m) && seen.insert(m) {
            if let Some(hit) = match_ptr(m) {
                return (Some(hit), false);
            }
            level.push(m);
        }
    }
    let mut a = [0usize; 128];
    let mut checks = 0usize;
    for _ in 0..max_levels {
        let mut next = Vec::new();
        for &at in &level {
            if let Some(dl) = deadline {
                checks += 1;
                if (checks & 15) == 0 && Instant::now() >= dl {
                    return (None, true);
                }
            }
            let n = read_node_ptrs(at, &mut a);
            for &p in &a[..n] {
                if seen.len() >= max_seen || !readable(p) || !seen.insert(p) {
                    continue;
                }
                if let Some(hit) = match_ptr(p) {
                    return (Some(hit), false);
                }
                next.push(p);
            }
        }
        level = next;
        if level.is_empty() || seen.len() >= max_seen {
            break;
        }
    }
    (None, false)
}

/// Walks `roots` up to `HEAD_WALK_LEVELS` pointer hops until `match_ptr` returns `Some`.
fn walk_roots_until<T>(
    roots: &[usize],
    readable: &impl Fn(usize) -> bool,
    match_ptr: impl FnMut(usize) -> Option<T>,
) -> Option<T> {
    walk_roots_until_budgeted(roots, HEAD_WALK_LEVELS, HEAD_WALK_MAX_SEEN, None, readable, match_ptr).0
}

fn make_readable() -> Option<impl Fn(usize) -> bool> {
    // Under PengVIn (Linux), `mem::is_readable` hits host userspace checks with zero `/proc/self/maps` parse.
    // On Windows / standalone, `vmas_snapshot()` is lazy on-demand `VirtualQuery`.
    #[cfg(target_os = "linux")]
    let vmas = if crate::host().is_some() { None } else { Some(mem::vmas_snapshot()?) };
    #[cfg(not(target_os = "linux"))]
    let vmas = Some(mem::vmas_snapshot()?);
    Some(move |v: usize| -> bool {
        if !plain_ptr(v) {
            return false;
        }
        match &vmas {
            Some(vm) => vm.of(v).is_some_and(|m| m.2),
            None => mem::is_readable(v, 8),
        }
    })
}

struct PedPieces {
    raw_el: Vec<u8>,
    cnt: usize,
    face_roots: Vec<usize>,
}

/// The model pointers of piece `e` in `raw_el` (80 bytes a piece), the most detailed first, without any that is not a
/// pointer and without repeats.
fn piece_models(raw_el: &[u8], e: usize) -> Vec<usize> {
    let mut models: Vec<usize> = Vec::with_capacity(LODS);
    for l in (0..LODS).rev() {
        let off = e * PIECE_BYTES + l * LOD_BYTES;
        let Some(bytes) = raw_el.get(off..off + 8) else { continue };
        let model = usize::from_le_bytes(bytes.try_into().unwrap());
        if plain_ptr(model) && !models.contains(&model) {
            models.push(model);
        }
    }
    models
}

impl PedPieces {
    /// The model pointers of every piece, the most detailed level of all of them first.
    fn all_roots(&self) -> Vec<usize> {
        let mut all: Vec<usize> = Vec::with_capacity(self.cnt * LODS);
        for l in (0..LODS).rev() {
            for e in 0..self.cnt {
                let off = e * PIECE_BYTES + l * LOD_BYTES;
                let Some(bytes) = self.raw_el.get(off..off + 8) else { continue };
                let model = usize::from_le_bytes(bytes.try_into().unwrap());
                if plain_ptr(model) && !all.contains(&model) {
                    all.push(model);
                }
            }
        }
        all
    }
}

fn read_ped_pieces(ped: usize) -> Option<PedPieces> {
    if !plain_ptr(ped) {
        return None;
    }
    let handler = mem::u64(ped + 0x28)? as usize;
    if !plain_ptr(handler) {
        return None;
    }
    let app = mem::u64(handler + 0x150)? as usize;
    if !plain_ptr(app) {
        return None;
    }
    let cnt = mem::u32(app + 0x28)? as usize;
    let arr = mem::u64(app + 0x30)? as usize;
    if cnt == 0 || cnt > 64 || !plain_ptr(arr) {
        return None;
    }
    let mut raw_el = vec![0u8; cnt * 80];
    if !mem::bytes(arr, &mut raw_el) {
        return None;
    }
    let mut face_roots = Vec::with_capacity(4);
    let mut eye_roots = Vec::with_capacity(4);
    let list_cnt = mem::u32(app + 0x1c).unwrap_or(0) as usize;
    let list_ptr = mem::u64(app + 0x20).unwrap_or(0) as usize;
    if list_cnt > 0 && list_cnt <= 64 && plain_ptr(list_ptr) {
        for e in 0..cnt.min(list_cnt) {
            let slot = mem::u32(list_ptr + e * 0x110 + 0x1c);
            if slot.is_some_and(|s| HEAD_SLOTS.contains(&s)) {
                for model in piece_models(&raw_el, e) {
                    if !face_roots.contains(&model) {
                        face_roots.push(model);
                    }
                }
            } else if slot == Some(FACE_SLOT) {
                for model in piece_models(&raw_el, e) {
                    if !eye_roots.contains(&model) {
                        eye_roots.push(model);
                    }
                }
            }
        }
    }
    for m in eye_roots {
        if !face_roots.contains(&m) {
            face_roots.push(m);
        }
    }
    Some(PedPieces { raw_el, cnt, face_roots })
}

/// Walks `ped`'s appearance piece models to find its LOD0 head vertex blob: the head pieces' models first (every level of
/// detail, the most detailed first: the blob is the last of the three), for another character's head the most head-like
/// blob of those, and only then every piece's models (a head the slot list does not name).
/// Uses `mem::is_readable` directly when running under the PengVIn host (avoiding synchronous `/proc/self/maps` stalls).
fn find_ped_head_blob(ped: usize) -> Option<(usize, HeadHeader)> {
    let pieces = read_ped_pieces(ped)?;
    let readable = make_readable()?;
    let check = |p: usize| (p & 0xffff == 0).then(|| is_l0_head_blob(p).map(|hdr| (p, hdr))).flatten();
    if !pieces.face_roots.is_empty() {
        let dl = Some(Instant::now() + FIND_PASS_BUDGET);
        if let (Some(hit), _) = walk_roots_until_budgeted(&pieces.face_roots, HEAD_WALK_LEVELS, FIND_WALK_MAX_SEEN, dl, &readable, check) {
            return Some(hit);
        }
        // another character's head has its own vertex count, so another signature: the most detailed blob of the face piece
        // that passes Modmee `head_box` bounds and landmark detection (rejecting beards/hair/accessories)
        let mut best: Option<(usize, HeadHeader)> = None;
        let dl3 = Some(Instant::now() + FIND_PASS_BUDGET);
        let _ = walk_roots_until_budgeted(&pieces.face_roots, HEAD_WALK_LEVELS, FIND_WALK_MAX_SEEN, dl3, &readable, |p| {
            if let Some(hdr) = header_at(p).filter(|h| h.count <= OTHER_HEAD_MAX && best.is_none_or(|b| h.count > b.1.count)) {
                let pos: Option<Vec<[f64; 3]>> = read_words(p, hdr.count).map(|w| w.iter().map(|&q| fm::decode_pos(&hdr, q)).collect());
                if pos.is_some_and(|pos| fm::is_head_box(&pos) && fm::detect_landmarks(&pos).is_some()) {
                    best = Some((p, hdr));
                }
            }
            None::<()>
        });
        if best.is_some() {
            return best;
        }
    }
    // the slot list may not name the head (or is not readable): a lead's own head is found among all the pieces
    let dl2 = Some(Instant::now() + FIND_PASS_BUDGET);
    walk_roots_until_budgeted(&pieces.all_roots(), 2, FIND_WALK_MAX_SEEN, dl2, &readable, check).0
}

/// Checks whether `ped` reaches `target_head` through its `FACE_SLOT` model, memoizing per-root results in
/// `root_cache` across ticks and respecting `deadline` so checking ambient NPCs never stalls the script thread.
/// Returns `Some(true)` if shared, `Some(false)` if proven unshared, or `None` if `deadline` expired.
fn ped_uses_head_cached(
    ped: usize,
    target_head: usize,
    readable: &impl Fn(usize) -> bool,
    root_cache: &mut HashMap<(usize, usize), bool>,
    deadline: Instant,
) -> Option<bool> {
    let Some(pieces) = read_ped_pieces(ped) else {
        return Some(false);
    };
    if pieces.face_roots.is_empty() {
        return Some(false);
    }
    let check = |p: usize| (p == target_head).then_some(());
    for root in pieces.face_roots {
        if let Some(&hit) = root_cache.get(&(target_head, root)) {
            if hit {
                return Some(true);
            }
            continue;
        }
        if Instant::now() >= deadline {
            return None;
        }
        let (found, timed_out) = walk_roots_until_budgeted(&[root], HEAD_WALK_LEVELS, SHARE_WALK_MAX_SEEN, Some(deadline), readable, check);
        if found.is_some() {
            if root_cache.len() >= 2048 {
                root_cache.clear();
            }
            root_cache.insert((target_head, root), true);
            return Some(true);
        }
        if timed_out {
            return None;
        }
        if root_cache.len() >= 2048 {
            root_cache.clear();
        }
        root_cache.insert((target_head, root), false);
    }
    Some(false)
}

/// The words into the head (memory only). The renderer is told separately (`refresh`), so a renderer that is not ready
/// yet never makes the words be worked out and written again (Modmee face_display.inc: only the present is retried).
fn put_words(blob_at: usize, words: &[u64]) -> bool {
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8) };
    mem::write_bytes(blob_at + 0x80, bytes)
}

/// The renderer may keep its own copy (VODKA): hand it the whole blob, header included, as Modmee fm_present does.
/// False = not ready, ask again later.
fn refresh(blob_at: usize, count: usize) -> bool {
    crate::platform::mesh_written(blob_at, 0x80 + count * 8)
}

fn read_words(blob_at: usize, count: usize) -> Option<Vec<u64>> {
    let mut raw = vec![0u8; count * 8];
    if !mem::bytes(blob_at + 0x80, &mut raw) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for ch in raw.chunks_exact(8) {
        out.push(u64::from_le_bytes(ch.try_into().unwrap()));
    }
    Some(out)
}

fn read_normals(blob_at: usize, hdr: &HeadHeader) -> Option<Vec<[f32; 3]>> {
    // Verified octahedral 4-byte normal stream (slot 2, format 0x25; Modmee `gs_drawable.hpp` / `garment/src/drawable.rs`).
    let pos_end = 0x80usize.checked_add(hdr.count.checked_mul(8)?)?;
    if hdr.normal_fmt != 0x25 || hdr.normal_off < pos_end {
        return None;
    }
    let byte_len = hdr.count.checked_mul(4)?;
    let mut raw = vec![0u8; byte_len];
    if !mem::bytes(blob_at.checked_add(hdr.normal_off)?, &mut raw) {
        return None;
    }
    let mut out = Vec::with_capacity(hdr.count);
    for ch in raw.chunks_exact(4) {
        let w = u32::from_le_bytes(ch.try_into().unwrap());
        out.push(fm::decode_octa_normal(w)?);
    }
    Some(out)
}

struct SculptMesh {
    model: u64,
    lm: Landmarks,
    orig: Vec<[f64; 3]>,
    deformed: Vec<[f64; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    sig: Vec<u32>,
}

static SCULPT_MESH: Mutex<Option<SculptMesh>> = Mutex::new(None);

/// Runs `f` with the cached landmarks, rest, and currently deformed LOD0 head vertices of the active preview character
/// (lock-scoped, zero vertex-buffer cloning on the UI thread).
pub(crate) fn with_sculpt_mesh<R>(f: impl FnOnce(u64, &Landmarks, &[[f64; 3]], &[[f64; 3]]) -> R) -> Option<R> {
    let g = SCULPT_MESH.try_lock().ok()?;
    let m = g.as_ref()?;
    Some(f(m.model, &m.lm, &m.orig, &m.deformed))
}

/// Extended variant of [`with_sculpt_mesh`] that also exposes verified octahedral per-vertex normals when present.
#[allow(dead_code)]
pub(crate) fn with_sculpt_mesh_ext<R>(
    f: impl FnOnce(u64, &Landmarks, &[[f64; 3]], &[[f64; 3]], Option<&[[f32; 3]]>) -> R,
) -> Option<R> {
    let g = SCULPT_MESH.try_lock().ok()?;
    let m = g.as_ref()?;
    Some(f(m.model, &m.lm, &m.orig, &m.deformed, m.normals.as_deref()))
}

fn publish_sculpt_mesh(
    model: u64,
    orig: &[[f64; 3]],
    normals: Option<&[[f32; 3]]>,
    lm: &Landmarks,
    vals: &fp::Values,
    warp: &[fp::WarpPt],
    sig: &[u32],
) {
    if let Ok(mut g) = SCULPT_MESH.try_lock() {
        if let Some(m) = g.as_ref() {
            if m.model == model && m.orig.len() == orig.len() && m.sig == sig {
                return;
            }
        }
        let deformed = fm::deformed_positions(orig, lm, vals, warp);
        *g = Some(SculptMesh {
            model,
            lm: *lm,
            orig: orig.to_vec(),
            deformed,
            normals: normals.map(|n| n.to_vec()),
            sig: sig.to_vec(),
        });
    }
}

fn clear_sculpt_mesh() {
    if let Ok(mut g) = SCULPT_MESH.try_lock() {
        *g = None;
    }
}

fn clear_sculpt_mesh_blocking() {
    *SCULPT_MESH.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

struct CachedHead {
    at: usize,
    hdr: HeadHeader,
    orig: Vec<u64>,
    pos: Vec<[f64; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    lm: Landmarks,
    applied_sig: Vec<u32>,
    mine: bool,
    /// A few (vertex, word) pairs of the written shape: the game can reload the head in place (same address and header),
    /// which puts the stock words back without telling us.
    probe: Vec<(usize, u64)>,
    /// The words we last wrote (what the head must still hold before anything is written over it).
    last: Vec<u64>,
    /// The head holds the wanted words but the renderer has not taken them yet: only the refresh is asked again.
    refresh_due: bool,
}

/// Reads the head's whole word block right before a write or restore (Modmee facemesh.inc fm_head_there + fm_holds):
/// the header must still be this head's and the words must be the game's own or exactly what we left. Foreign = a freed
/// or reloaded blob: the caller drops the head and searches again. None = unreadable (treated as Foreign).
fn verdict(h: &CachedHead) -> fm::Held {
    if header_at(h.at) != Some(h.hdr) {
        return fm::Held::Foreign;
    }
    match read_words(h.at, h.hdr.count) {
        Some(now) => fm::held(&now, &h.orig, h.mine.then_some(h.last.as_slice())),
        None => fm::Held::Foreign,
    }
}

/// A head that no longer holds what it should: forget it and the search that found it.
fn drop_head(st: &mut State, at: usize, why: &str) {
    crate::log(&format!("face_mesh: head at {at:#x} {why} - nothing written, searching for it again"));
    st.heads.remove(&at);
    st.found = None;
    st.missed = None;
}

/// Up to 8 vertices the sculpt moved, spread over the head.
fn probe_of(orig: &[u64], deformed: &[u64]) -> Vec<(usize, u64)> {
    let moved: Vec<usize> = (0..deformed.len()).filter(|&i| orig.get(i) != deformed.get(i)).collect();
    let step = (moved.len() / 8).max(1);
    moved.iter().step_by(step).take(8).map(|&i| (i, deformed[i])).collect()
}

/// Whether the head still holds the written shape (a fault reads as not held, so the shape is written again).
fn probe_holds(at: usize, probe: &[(usize, u64)]) -> bool {
    probe.iter().all(|&(i, w)| mem::u64(at + 0x80 + i * 8) == Some(w))
}

#[derive(Default)]
struct State {
    heads: HashMap<usize, CachedHead>,
    /// Original and last-written vertex words per head address so re-scanning after a quiet window never treats our
    /// already-written deformation as the title's stock head.
    ours: HashMap<usize, (HeadHeader, Vec<u64>, Vec<u64>)>,
    last_write: Option<Instant>,
    /// The last head found: (ped, its appearance array, face_swap_gen, head at, header). Reused while the ped, array,
    /// and face swap generation stay unchanged and the head still reads as that head, so the search does not run every tick.
    found: Option<(usize, usize, u64, usize, HeadHeader)>,
    /// The last search that found no head: (ped, its appearance array, face_swap_gen, when). Invalidated immediately
    /// when `FACE_SWAP_GEN` changes.
    missed: Option<(usize, usize, u64, Instant)>,
    last_face_swap_gen: u64,
    last_tick_ms: u64,
    quiet_until_ms: u64,
    last_player_model: u64,
    last_shared_check_ms: u64,
    shared_cache: Option<(usize, bool)>,
    /// Persistent per-(head, face_root) memo table so checking ambient NPCs across ticks stays sub-millisecond.
    shared_roots: HashMap<(usize, usize), bool>,
    /// Why the face sliders of the mesh do nothing, as last logged: (ped, why).
    said: Option<(usize, &'static str)>,
}

/// Logs once per ped why its jaw, chin, cheek, nose and lip sliders do nothing.
fn say_idle(st: &mut State, ped: usize, model: u64, why: &'static str) {
    if st.said != Some((ped, why)) {
        st.said = Some((ped, why));
        crate::log(&format!("face_mesh: jaw, chin, cheeks, nose and lips do nothing on model {model:#018x}: {why}"));
    }
}

const MISS_RETRY: Duration = Duration::from_secs(10);

/// `ped`'s appearance piece array (3 reads), the key the found head is kept under.
fn appearance_array(ped: usize) -> Option<usize> {
    if !plain_ptr(ped) {
        return None;
    }
    let handler = mem::u64(ped + 0x28)? as usize;
    if !plain_ptr(handler) {
        return None;
    }
    let app = mem::u64(handler + 0x150)? as usize;
    if !plain_ptr(app) {
        return None;
    }
    Some(mem::u64(app + 0x30)? as usize)
}

/// The head of `ped`: the one found last time while still valid and matching `FACE_SWAP_GEN`, else a search.
fn head_of(st: &mut State, ped: usize) -> Option<(usize, HeadHeader)> {
    let arr = appearance_array(ped)?;
    let fgen = crate::face_swap::FACE_SWAP_GEN.load(std::sync::atomic::Ordering::Acquire);
    if let Some((p, a, g, at, hdr)) = st.found {
        if p == ped && a == arr && g == fgen && header_at(at) == Some(hdr) {
            return Some((at, hdr));
        }
    }
    if let Some((p, a, g, t)) = st.missed {
        let wait = if a == arr { MISS_RETRY } else { MISS_PED_COOLDOWN };
        if p == ped && g == fgen && t.elapsed() < wait {
            return None;
        }
    }
    let Some((at, hdr)) = find_ped_head_blob(ped) else {
        st.missed = Some((ped, arr, fgen, Instant::now()));
        return None;
    };
    st.missed = None;
    st.found = Some((ped, arr, fgen, at, hdr));
    Some((at, hdr))
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn native_active(hash: u64) -> bool {
    crate::vise_link::invoke(hash, &[]).is_some_and(|r| r[0] & 1 != 0)
}

fn loading_or_switching(base: usize) -> bool {
    if crate::vise_link::save_loading(base) || crate::model_swap::busy() {
        return true;
    }
    if !matches!(mem::u8(base + RVA_PAUSE_BYTE), Some(0 | 1)) {
        return true;
    }
    native_active(NAT_GET_IS_LOADING_SCREEN_ACTIVE)
        || native_active(NAT_IS_PLAYER_SWITCH_IN_PROGRESS)
        || native_active(NAT_CHARACTER_SWAP_ACTIVE)
}

fn quiet_trigger(
    now: u64,
    last_tick_ms: u64,
    last_player_model: u64,
    player_model: u64,
    loading_or_switching: bool,
    found_valid: bool,
) -> bool {
    if loading_or_switching {
        return true;
    }
    if player_model != 0 && last_player_model != 0 && player_model != last_player_model {
        return true;
    }
    let tick_gap = last_tick_ms != 0 && now.saturating_sub(last_tick_ms) > TICK_GAP_MS;
    if tick_gap {
        // Keep cached head scans across a transient >1 s stutter while the same character stays live and
        // `st.found` still validates, avoiding self-reinforcing re-scan loops.
        return !(player_model != 0 && player_model == last_player_model && found_valid);
    }
    false
}

fn clear_cached_scans(st: &mut State) {
    st.heads.clear();
    st.found = None;
    st.missed = None;
    st.shared_cache = None;
    st.shared_roots.clear();
    st.last_shared_check_ms = 0;
}

const JASON_MODEL: u64 = 0xfbf1_dae4_1545_b75d;
const LUCIA_MODEL: u64 = 0x6b13_b6b4_3f95_9856;

fn allow_same_lead_clones(model: u64) -> bool {
    match model {
        LUCIA_MODEL => {
            !crate::pswap::wears::lead_wears_other(0) && crate::face_swap::active_for_nonblocking(0).is_none()
        }
        JASON_MODEL => {
            !crate::pswap::wears::lead_wears_other(1) && crate::face_swap::active_for_nonblocking(1).is_none()
        }
        _ => false,
    }
}

/// Filters live world peds down to non-player NPCs that must be checked for head-blob sharing.
/// Crucially, checks ALL live NPCs regardless of model key (`m != model` included), because
/// same-sex MetaPed NPCs can share the exact same LOD0 head vertex blob across different model keys.
/// Only skips our own peds (`target_ped`, `player_ped`, `copy_ped`, `parlor`, `is_our_ped`) and
/// same-lead mirror/cutscene clones when playing an unswapped stock lead.
#[allow(clippy::too_many_arguments)]
fn shared_head_candidates(
    live_peds: &[(usize, u64)],
    target_ped: usize,
    player_ped: usize,
    copy_ped: usize,
    parlor: usize,
    model: u64,
    allow_lead_clones: bool,
    mut is_our: impl FnMut(usize) -> bool,
) -> Vec<(usize, u64)> {
    live_peds
        .iter()
        .copied()
        .filter(|&(p, m)| {
            p != 0
                && p != target_ped
                && p != player_ped
                && p != copy_ped
                && p != parlor
                && !is_our(p)
                && !(allow_lead_clones && m == model)
        })
        .collect()
}

/// A ped's world position from its packed position (`ped+0x70`), `None` when it cannot be read.
fn ped_position(ped: usize) -> Option<[f32; 3]> {
    let mut b = [0u8; 16];
    if ped < 0x1_0000 || !crate::mem::bytes(ped + 0x70, &mut b) {
        return None;
    }
    cac_core::decode_position(&b)
}

/// Whether a ped at `other` is within `reach_m` of the one at `anchor`; a position that is not known counts as near.
fn within_reach(anchor: Option<[f32; 3]>, other: Option<[f32; 3]>, reach_m: f32) -> bool {
    let (Some(a), Some(o)) = (anchor, other) else { return true };
    let d2 = (a[0] - o[0]).powi(2) + (a[1] - o[1]).powi(2) + (a[2] - o[2]).powi(2);
    d2 <= reach_m * reach_m
}

fn head_is_shared(
    st: &mut State,
    base: usize,
    target_ped: usize,
    player_ped: usize,
    copy_ped: usize,
    model: u64,
    head: usize,
    now: u64,
    force_check: bool,
) -> bool {
    if model == 0 {
        return true;
    }
    // Modmee 0.43.7 `creator.inc:17019-17032` fast-path: an unswapped stock lead wearing their own unique
    // LOD0 head (`FM_SIG_L0`) is never shared with ambient street NPCs — return immediately with zero crowd scan.
    let allow_lead_clones = allow_same_lead_clones(model);
    if allow_lead_clones && is_l0_head_blob(head).is_some() {
        st.last_shared_check_ms = now;
        st.shared_cache = Some((head, false));
        return false;
    }
    if !force_check {
        if let Some((cached_head, cached_shared)) = st.shared_cache {
            if cached_head == head && now.saturating_sub(st.last_shared_check_ms) < SHARED_CHECK_MS {
                return cached_shared;
            }
        }
    }
    let parlor = crate::preview_copy::PARLOR_PED.load(std::sync::atomic::Ordering::Acquire);
    let live_peds = crate::preview_copy::live_peds_with_models(base);
    let candidates = shared_head_candidates(
        &live_peds,
        target_ped,
        player_ped,
        copy_ped,
        parlor,
        model,
        allow_lead_clones,
        crate::preview_copy::is_our_ped,
    );
    let anchor = ped_position(if player_ped != 0 { player_ped } else { target_ped });
    let candidates: Vec<(usize, u64)> =
        candidates.into_iter().filter(|&(p, _)| within_reach(anchor, ped_position(p), SHARED_HEAD_REACH_M)).collect();
    let mut incomplete = false;
    let shared_with: Option<u64> = if candidates.is_empty() {
        None
    } else if let Some(readable) = make_readable() {
        let deadline = Instant::now() + SHARE_BUDGET;
        let mut found = None;
        for (p, m) in candidates {
            match ped_uses_head_cached(p, head, &readable, &mut st.shared_roots, deadline) {
                Some(true) => {
                    found = Some(m);
                    break;
                }
                Some(false) => {}
                None => {
                    incomplete = true;
                    break;
                }
            }
        }
        found
    } else {
        Some(0)
    };
    let shared = shared_with.is_some();
    let was_shared = st.shared_cache;
    // If time budget expired before scanning all NPCs, keep prior verdict if cached and re-check sooner (still throttled).
    if incomplete && !shared {
        st.last_shared_check_ms = now;
        return was_shared.is_some_and(|(h, s)| h == head && s);
    }
    st.last_shared_check_ms = now;
    st.shared_cache = Some((head, shared));
    if shared && was_shared != Some((head, true)) {
        let other = shared_with.unwrap_or(0);
        crate::log(&format!(
            "face_mesh: head at {head:#x} is shared with another live NPC (target={model:#x}, npc={other:#x}) - mesh edits paused"
        ));
    }
    shared
}

fn restore_other_heads(st: &mut State, keep_blob: Option<usize>) {
    let to_restore: Vec<usize> = st
        .heads
        .iter()
        .filter_map(|(&at, h)| (h.mine && Some(at) != keep_blob).then_some(at))
        .collect();
    for at in to_restore {
        restore_shared_head(st, at);
    }
}

/// Lets go of the copies of heads we hold nothing in: only the one at `keep`, a head still holding our sculpt and a head
/// waiting for the renderer to be asked again are kept (a copy is the head's vertex words, decoded as well).
fn drop_idle_heads(st: &mut State, keep: Option<usize>) {
    st.heads.retain(|&at, h| Some(at) == keep || h.mine || h.refresh_due);
}

fn restore_shared_head(st: &mut State, blob_at: usize) {
    let Some(h) = st.heads.get_mut(&blob_at) else { return };
    if !h.mine {
        return;
    }
    match verdict(h) {
        fm::Held::Foreign => {
            st.ours.remove(&blob_at);
            drop_head(st, blob_at, "does not hold what was left in it");
        }
        fm::Held::Stock => {
            h.mine = false;
            h.applied_sig.clear();
            h.probe.clear();
            h.last.clear();
            h.refresh_due = false;
            st.ours.remove(&blob_at);
        }
        fm::Held::Ours => {
            if put_words(h.at, &h.orig) {
                let _ = refresh(h.at, h.hdr.count);
                h.mine = false;
                h.applied_sig.clear();
                h.probe.clear();
                h.last.clear();
                h.refresh_due = false;
                st.ours.remove(&blob_at);
            }
        }
    }
}

/// The LOD0 head is the model's resource, shared by every ped of that model: the sculpt is the lead's face, so the player
/// and the menu's preview copy show it together (as Keep would), and a world clone of the lead shows it too. Moving every
/// slider back to 0 writes the stock words back.
#[allow(clippy::too_many_arguments)]
fn apply_to_ped(
    st: &mut State,
    base: usize,
    target_ped: usize,
    player_ped: usize,
    copy_ped: usize,
    target_model: u64,
    vals: &fp::Values,
    warp: &[fp::WarpPt],
    bind_for_sculpt: bool,
    now: u64,
) {
    let active = fm::any_active(vals, warp);
    // no slider/warp set and not binding for direct sculpt and no head of ours to put back: nothing to do
    if !active && !bind_for_sculpt && !st.heads.values().any(|h| h.mine || h.refresh_due) {
        return;
    }
    let sig = fm::signature(vals, warp);
    let Some((blob_at, hdr)) = head_of(st, target_ped) else {
        restore_other_heads(st, None);
        if active || bind_for_sculpt {
            say_idle(st, target_ped, target_model, "no head found that can be shaped");
        }
        return;
    };
    restore_other_heads(st, Some(blob_at));
    drop_idle_heads(st, Some(blob_at));

    // Ensure original vertex snapshot is cached
    if !st.heads.contains_key(&blob_at) {
        if !active && !bind_for_sculpt {
            return;
        }
        let Some(words) = read_words(blob_at, hdr.count) else { return };
        let (orig, mine, last) = match st.ours.get(&blob_at) {
            Some((saved_hdr, saved_orig, saved_last)) if *saved_hdr == hdr && words == *saved_last => {
                (saved_orig.clone(), true, saved_last.clone())
            }
            _ => {
                st.ours.remove(&blob_at);
                (words, false, Vec::new())
            }
        };
        let pos: Vec<[f64; 3]> = orig.iter().map(|&q| fm::decode_pos(&hdr, q)).collect();
        let Some(lm) = fm::detect_landmarks(&pos) else {
            return say_idle(st, target_ped, target_model, "its head is not shaped as expected");
        };
        let normals = read_normals(blob_at, &hdr);
        let nrm8 = (hdr.normal_off >= 0x80)
            .then(|| blob_at.checked_add(hdr.normal_off).and_then(mem::u64))
            .flatten()
            .unwrap_or(0);
        st.said = None;
        let whose = if is_l0_head_blob(blob_at).is_some() { "a lead's" } else { "another character's" };
        crate::log(&format!(
            "face_mesh: bound {whose} LOD0 head at {blob_at:#x} ({} verts, axis_mode={}, normals={}, nrm8={nrm8:#018x})",
            hdr.count,
            hdr.axis_mode,
            normals.is_some()
        ));
        st.heads.insert(
            blob_at,
            CachedHead { at: blob_at, hdr, orig, pos, normals, lm, applied_sig: Vec::new(), mine, probe: Vec::new(), last, refresh_due: false },
        );
    }

    let Some(h) = st.heads.get_mut(&blob_at) else { return };
    if h.hdr != hdr {
        // Blob was reallocated/reloaded by the title
        st.heads.remove(&blob_at);
        st.ours.remove(&blob_at);
        clear_sculpt_mesh();
        return;
    }
    if bind_for_sculpt {
        publish_sculpt_mesh(target_model, &h.pos, h.normals.as_deref(), &h.lm, vals, warp, &sig);
    }
    if !active {
        if h.mine {
            match verdict(h) {
                fm::Held::Foreign => {
                    st.ours.remove(&blob_at);
                    return drop_head(st, blob_at, "does not hold what was left in it");
                }
                fm::Held::Stock => {}
                fm::Held::Ours => {
                    if !put_words(h.at, &h.orig) {
                        return;
                    }
                }
            }
            h.mine = false;
            h.applied_sig.clear();
            h.last.clear();
            h.refresh_due = true;
            st.ours.remove(&blob_at);
        }
        if h.refresh_due {
            if verdict(h) == fm::Held::Foreign {
                st.ours.remove(&blob_at);
                return drop_head(st, blob_at, "does not hold what was left in it");
            }
            h.refresh_due = !refresh(h.at, h.hdr.count);
        }
        return;
    }
    let already_shared = st.shared_cache == Some((blob_at, true));
    if h.mine && h.applied_sig == sig {
        if head_is_shared(st, base, target_ped, player_ped, copy_ped, target_model, blob_at, now, false) {
            restore_shared_head(st, blob_at);
            return;
        }
        let Some(h) = st.heads.get_mut(&blob_at) else { return };
        if h.refresh_due {
            // the words stand: only the renderer is asked again, the head is not re-deformed or rewritten
            if verdict(h) != fm::Held::Ours {
                st.ours.remove(&blob_at);
                return drop_head(st, blob_at, "does not hold what was left in it");
            }
            h.refresh_due = !refresh(h.at, h.hdr.count);
            return;
        }
        if probe_holds(h.at, &h.probe) {
            return;
        }
        crate::log(&format!("face_mesh: head at {:#x} was reloaded in place, sculpt written again", h.at));
    }
    if head_is_shared(st, base, target_ped, player_ped, copy_ped, target_model, blob_at, now, !already_shared) {
        restore_shared_head(st, blob_at);
        return;
    }
    let Some(h) = st.heads.get_mut(&blob_at) else { return };
    // right before the write: the head must hold the title's words or exactly ours, else it is not written over
    if verdict(h) == fm::Held::Foreign {
        st.ours.remove(&blob_at);
        return drop_head(st, blob_at, "does not hold the title's words or ours");
    }
    let deformed = fm::deform(&h.hdr, &h.orig, &h.pos, &h.lm, vals, warp);
    if put_words(h.at, &deformed) {
        h.mine = true;
        h.applied_sig = sig;
        h.probe = probe_of(&h.orig, &deformed);
        st.ours.insert(h.at, (h.hdr, h.orig.clone(), deformed.clone()));
        h.last = deformed;
        h.refresh_due = !refresh(h.at, h.hdr.count);
    }
}

pub fn tick() {
    let base = crate::preview_copy::base();
    if base == 0 {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::preview_copy::now_ms();
    let player_ped = mem::u64(base + RVA_PLAYER_PED).unwrap_or(0) as usize;
    let player_model = if player_ped != 0 {
        crate::face_sculpt::model_of(player_ped).unwrap_or(0)
    } else {
        0
    };
    let switching = loading_or_switching(base);
    let fgen = crate::face_swap::FACE_SWAP_GEN.load(std::sync::atomic::Ordering::Acquire);
    if fgen != st.last_face_swap_gen {
        st.last_face_swap_gen = fgen;
        restore_other_heads(&mut st, None);
        st.found = None;
        st.missed = None;
        st.shared_cache = None;
        st.shared_roots.clear();
        st.last_shared_check_ms = 0;
        st.said = None;
        st.last_write = None;
        clear_sculpt_mesh();
    }
    let tick_gap = st.last_tick_ms != 0 && now.saturating_sub(st.last_tick_ms) > TICK_GAP_MS;
    let found_valid = tick_gap && st.found.is_some_and(|(_, _, g, at, hdr)| g == fgen && header_at(at) == Some(hdr));
    let triggered = quiet_trigger(now, st.last_tick_ms, st.last_player_model, player_model, switching, found_valid);
    st.last_tick_ms = now;
    if player_model != 0 {
        st.last_player_model = player_model;
    }
    if triggered {
        if now >= st.quiet_until_ms && (!st.heads.is_empty() || st.found.is_some()) {
            crate::log("face_mesh: load, character switch, or tick gap - resting 8 s before re-scanning head");
        }
        st.quiet_until_ms = now.saturating_add(QUIET_MS);
        clear_cached_scans(&mut st);
        clear_sculpt_mesh();
    }
    if switching || now < st.quiet_until_ms {
        return;
    }

    let menu_open = crate::preview_copy::WANT.load(std::sync::atomic::Ordering::Relaxed);
    let (vals, vals_model, face_on, warp, sculpt_on, sculpt_dragging) = {
        let g = fp::lock();
        (g.values, g.model, g.enabled, g.warp.clone(), g.sculpt_on, g.sculpt_dragging)
    };
    let debounce = if menu_open && sculpt_dragging {
        Duration::from_millis(16)
    } else if menu_open {
        Duration::from_millis(80)
    } else {
        Duration::from_millis(500)
    };
    if st.last_write.is_some_and(|t| t.elapsed() < debounce) {
        return;
    }
    st.last_write = Some(Instant::now());

    let copy_ped = crate::preview_copy::COPY_PED.load(std::sync::atomic::Ordering::Acquire);
    // Fall back to live target ped when copy_ped == 0 instead of immediately wiping SCULPT_MESH.
    let target_ped = if menu_open && copy_ped != 0 { copy_ped } else { player_ped };
    let bind_for_sculpt = menu_open && sculpt_on && target_ped != 0;
    if !bind_for_sculpt {
        clear_sculpt_mesh();
    }
    // the values are one model's (loaded by `face_sculpt` at start and on every model switch from that model's file):
    // never written onto another character's head, as after a Lucia <-> Jason switch with the menu closed
    if target_ped != 0 {
        if !face_on {
            apply_to_ped(&mut st, base, target_ped, player_ped, copy_ped, 0, &fp::Values::default(), &[], false, now); // switched off: what we wrote is put back
        } else if let Some(raw_model) = crate::face_sculpt::model_of(target_ped) {
            let target_model = values_model_of(raw_model);
            if fm::values_fit(vals_model, Some(target_model)) {
                apply_to_ped(&mut st, base, target_ped, player_ped, copy_ped, target_model, &vals, &warp, bind_for_sculpt, now);
            } else if fm::any_active(&vals, &warp) {
                say_idle(&mut st, target_ped, target_model, "the sliders are set for another model");
            }
        }
    }
}

/// The model the face values of a ped of model `raw` are kept for: `face_sculpt` loads and the menu edits them under the
/// person a lead plays as (Protagonist Swap) rather than under the lead's own key, as the body sliders are (`body_key`).
fn values_model_of(raw: u64) -> u64 {
    crate::body_shape::body_key(raw)
}

/// Clears cached head/sharing scans, restores any heads we sculpted, clears `SCULPT_MESH`,
/// and sets a short quiet window so `face_mesh` cleanly re-binds to the new character's head after a PSwap switch.
pub fn on_character_switch() {
    clear_sculpt_mesh_blocking();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    restore_other_heads(&mut st, None);
    drop_idle_heads(&mut st, None);
    st.found = None;
    st.missed = None;
    st.shared_cache = None;
    st.shared_roots.clear();
    st.last_shared_check_ms = 0;
    st.said = None;
    let now = crate::preview_copy::now_ms();
    st.quiet_until_ms = st.quiet_until_ms.max(now.saturating_add(SWITCH_QUIET_MS));
}

/// Restores all modified heads back to stock (`orig`) and clears every cached head, sharing, and sculpt state.
pub fn full_reset() {
    clear_sculpt_mesh_blocking();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    restore_other_heads(&mut st, None);
    for (at, (hdr, orig, last)) in st.ours.drain() {
        if header_at(at) == Some(hdr)
            && read_words(at, hdr.count).is_some_and(|now| fm::held(&now, &orig, Some(&last)) == fm::Held::Ours)
            && put_words(at, &orig)
        {
            let _ = refresh(at, hdr.count);
        }
    }
    st.heads.clear();
    st.found = None;
    st.missed = None;
    st.shared_cache = None;
    st.shared_roots.clear();
    st.last_shared_check_ms = 0;
    st.said = None;
}

pub fn unload() {
    clear_sculpt_mesh();
    if let Ok(mut st) = STATE.try_lock() {
        for h in st.heads.values_mut() {
            if h.mine && verdict(h) == fm::Held::Ours && put_words(h.at, &h.orig) {
                let _ = refresh(h.at, h.hdr.count);
                h.mine = false;
            }
        }
        st.heads.clear();
        st.ours.clear();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_ped_within_reach_or_of_unknown_position_pauses_the_sculpt() {
        let me = Some([100.0, 200.0, 5.0]);
        for (other, near) in [
            (Some([100.0, 200.0, 5.0]), true),
            (Some([130.0, 200.0, 5.0]), true),
            (Some([140.0, 200.0, 5.0]), true),
            (Some([141.0, 200.0, 5.0]), false),
            (Some([100.0 + 30.0, 200.0 + 30.0, 5.0]), false),
            (Some([100.0, 200.0, 50.0]), false),
            (None, true),
        ] {
            assert_eq!(within_reach(me, other, SHARED_HEAD_REACH_M), near, "{other:?}");
        }
        assert!(within_reach(None, Some([9_000.0, 0.0, 0.0]), SHARED_HEAD_REACH_M), "an unknown anchor never frees a ped");
    }

    use super::*;

    static STATE_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// `pieces` pieces of 80 bytes, each with up to three model pointers (lowest detail first; 0: none).
    fn piece_bytes(models: &[[usize; 3]]) -> Vec<u8> {
        let mut raw = vec![0u8; models.len() * PIECE_BYTES];
        for (e, m) in models.iter().enumerate() {
            for (l, &p) in m.iter().enumerate() {
                let off = e * PIECE_BYTES + l * LOD_BYTES;
                raw[off..off + 8].copy_from_slice(&p.to_le_bytes());
            }
        }
        raw
    }

    #[test]
    fn a_lead_playing_as_another_person_has_that_persons_face_values() {
        let _pswap_guard = crate::pswap::settings::LEAD0_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let saved = crate::pswap::settings::snapshot();
        crate::pswap::settings::set_character(0, 0);
        crate::pswap::settings::set_restore(false);
        // as themself: the values are Lucia's and fit her ped
        let lucia = cac_core::LUCIA_KEY;
        assert_eq!(values_model_of(lucia), lucia);
        assert!(fm::values_fit(lucia, Some(values_model_of(lucia))));
        // as another person: `face_sculpt` keeps the values under that person, and they fit the lead's ped
        crate::pswap::settings::set_character(0, 1);
        let person = crate::pswap::settings::character(0).key;
        assert!(person != 0 && person != lucia);
        assert_eq!(values_model_of(lucia), person);
        assert!(fm::values_fit(person, Some(values_model_of(lucia))), "the sliders apply to Lucia's ped");
        assert!(!fm::values_fit(lucia, Some(values_model_of(lucia))), "Lucia's own are not the ones in use");
        // another model is untouched
        assert_eq!(values_model_of(0x1234_5678_9abc_def0), 0x1234_5678_9abc_def0);
        crate::pswap::settings::restore_snapshot(&saved);
    }

    #[test]
    fn a_piece_gives_its_most_detailed_model_first() {
        // Lucia's head: 599, 2958 and 8983 vertices, in that order in memory; the 8983 one is the one shaped
        let raw = piece_bytes(&[[0x1000_0000, 0x2000_0000, 0x3000_0000]]);
        assert_eq!(piece_models(&raw, 0), vec![0x3000_0000, 0x2000_0000, 0x1000_0000]);
    }

    #[test]
    fn a_piece_skips_what_is_not_a_pointer_and_what_repeats() {
        let raw = piece_bytes(&[[0x1000_0000, 0, 0x1000_0000], [0x1000_0008, 5, 0x2000_0000]]);
        assert_eq!(piece_models(&raw, 0), vec![0x1000_0000]);
        assert_eq!(piece_models(&raw, 1), vec![0x2000_0000, 0x1000_0008]);
        assert!(piece_models(&raw, 2).is_empty(), "a piece past the end has none");
    }

    #[test]
    fn every_piece_is_searched_most_detailed_level_first() {
        let raw = piece_bytes(&[[0x10_0000, 0x20_0000, 0x30_0000], [0x40_0000, 0x50_0000, 0x60_0000]]);
        let pieces = PedPieces { raw_el: raw, cnt: 2, face_roots: Vec::new() };
        assert_eq!(pieces.all_roots(), vec![0x30_0000, 0x60_0000, 0x20_0000, 0x50_0000, 0x10_0000, 0x40_0000]);
    }

    #[test]
    fn the_head_slots_are_the_ones_face_swap_knows() {
        assert!(HEAD_SLOTS.contains(&crate::face_swap::P_HEAD));
        assert_eq!(HEAD_SLOTS.len(), 3);
    }

    struct FakeBlob {
        _buf: Vec<u8>,
        addr: usize,
        hdr: HeadHeader,
    }

    impl FakeBlob {
        /// Allocates a 64 KiB-aligned synthetic head blob (`FM_SIG_L0` when `l0_sig` is true) with `words` at `+0x80`.
        fn new(l0_sig: bool, align_offset: usize, words: &[u64]) -> Self {
            let mut buf = vec![0u8; 0x30000];
            let base = buf.as_ptr() as usize;
            let aligned = (base + 0xffff) & !0xffff;
            let off = (aligned - base) + align_offset;
            let mut hdr_bytes = [0u8; 0x80];
            let sig = if l0_sig { FM_SIG_L0 } else { 0x0000_0000_0000_4042 };
            hdr_bytes[0..8].copy_from_slice(&sig.to_le_bytes());
            // Slot 2 ends the position stream right after `words.len()` 8-byte vertices.
            let next_off = 0x80u32 + (words.len() as u32) * 8;
            let slot2 = ((next_off / 2) << 8) | 0x01;
            hdr_bytes[8..12].copy_from_slice(&slot2.to_le_bytes());
            for (k, val) in [0.0f32, 0.0, 0.0].iter().enumerate() {
                hdr_bytes[0x60 + k * 4..0x64 + k * 4].copy_from_slice(&val.to_le_bytes());
            }
            hdr_bytes[0x6c..0x70].copy_from_slice(&0u32.to_le_bytes());
            for (k, val) in [0.001f32, 0.001, 0.001].iter().enumerate() {
                hdr_bytes[0x70 + k * 4..0x74 + k * 4].copy_from_slice(&val.to_le_bytes());
            }
            buf[off..off + 0x80].copy_from_slice(&hdr_bytes);
            for (i, &w) in words.iter().enumerate() {
                let p = off + 0x80 + i * 8;
                buf[p..p + 8].copy_from_slice(&w.to_le_bytes());
            }
            let hdr = fm::parse_header(&hdr_bytes).expect("valid synthetic head header");
            let addr = base + off;
            #[cfg(target_os = "linux")]
            mem::read_snapshot_now();
            Self { _buf: buf, addr, hdr }
        }

        fn read_words(&self) -> Vec<u64> {
            read_words(self.addr, self.hdr.count).expect("readable synthetic blob words")
        }
    }

    fn dummy_landmarks() -> Landmarks {
        Landmarks {
            tip_y: -0.1,
            tip_z: 0.6,
            m_z: 0.56,
            mouth_z: 0.54,
            pog_z: 0.50,
            sub_z: 0.48,
            center: [0.0, 0.0, 0.55],
        }
    }

    fn make_cached_head(blob: &FakeBlob, orig: Vec<u64>, deformed: Vec<u64>) -> CachedHead {
        let pos: Vec<[f64; 3]> = orig.iter().map(|&q| fm::decode_pos(&blob.hdr, q)).collect();
        CachedHead {
            at: blob.addr,
            hdr: blob.hdr,
            orig,
            pos,
            normals: None,
            lm: dummy_landmarks(),
            applied_sig: vec![1, 2, 3],
            mine: true,
            probe: vec![(0, deformed[0])],
            last: deformed,
            refresh_due: false,
        }
    }

    #[test]
    fn quiet_trigger_conditions() {
        assert!(!quiet_trigger(1_000, 0, 0, 0x1111, false, false));
        assert!(!quiet_trigger(2_000, 1_000, 0x1111, 0x1111, false, false));
        // Tick gap triggers when no valid head is cached, but NOT on a transient stutter with same model + valid head.
        assert!(quiet_trigger(2_001, 1_000, 0x1111, 0x1111, false, false));
        assert!(!quiet_trigger(2_001, 1_000, 0x1111, 0x1111, false, true));
        // Loading/switching or model change still triggers even when the prior head validates.
        assert!(quiet_trigger(1_100, 1_000, 0x1111, 0x2222, false, true));
        assert!(quiet_trigger(2_001, 1_000, 0x1111, 0x2222, false, true));
        assert!(quiet_trigger(1_100, 1_000, 0x1111, 0x1111, true, true));
        assert!(!quiet_trigger(1_100, 1_000, 0x1111, 0, false, false));
        assert!(quiet_trigger(2_001, 1_000, 0x1111, 0, false, true));
    }

    #[test]
    fn is_l0_head_blob_requires_64kib_alignment_while_header_at_keeps_16b() {
        let words = [0x1111_2222_3333_4444u64; 4];
        let aligned = FakeBlob::new(true, 0, &words);
        assert_eq!(aligned.addr & 0xffff, 0);
        assert_eq!(is_l0_head_blob(aligned.addr), Some(aligned.hdr));
        assert_eq!(header_at(aligned.addr), Some(aligned.hdr));

        let unaligned_16 = FakeBlob::new(true, 0x10, &words);
        assert_eq!(unaligned_16.addr & 0xf, 0);
        assert_ne!(unaligned_16.addr & 0xffff, 0);
        assert_eq!(is_l0_head_blob(unaligned_16.addr), None);
        assert_eq!(header_at(unaligned_16.addr), Some(unaligned_16.hdr));
    }

    #[test]
    fn head_is_shared_stock_lead_fast_path_skips_crowd_scan() {
        let words = [0x1020_3040_5060_7080u64; 4];
        let l0_blob = FakeBlob::new(true, 0, &words);
        let non_l0_blob = FakeBlob::new(false, 0, &words);

        let mut st = State::default();
        // Even with base=0 and force_check=true, unswapped Lucia/Jason with an L0 head returns false immediately.
        assert!(!head_is_shared(&mut st, 0, 0x100, 0x100, 0, LUCIA_MODEL, l0_blob.addr, 5_000, true));
        assert_eq!(st.shared_cache, Some((l0_blob.addr, false)));
        assert_eq!(st.last_shared_check_ms, 5_000);
        assert!(st.shared_roots.is_empty());

        assert!(!head_is_shared(&mut st, 0, 0x100, 0x100, 0, JASON_MODEL, l0_blob.addr, 6_000, true));
        assert_eq!(st.shared_cache, Some((l0_blob.addr, false)));
        assert_eq!(st.last_shared_check_ms, 6_000);

        // Zero model always returns shared (true).
        assert!(head_is_shared(&mut st, 0, 0x100, 0x100, 0, 0, l0_blob.addr, 6_500, true));

        // Non-lead model does NOT bypass via the stock-lead fast-path (honors cached shared=true verdict).
        st.shared_cache = Some((l0_blob.addr, true));
        st.last_shared_check_ms = 6_900;
        assert!(head_is_shared(&mut st, 0, 0x100, 0x100, 0, 0x78b2_6fde_4636_0cd8, l0_blob.addr, 7_000, false));

        // Stock lead wearing a non-L0 head blob does NOT bypass via the fast-path.
        st.shared_cache = Some((non_l0_blob.addr, true));
        st.last_shared_check_ms = 7_100;
        assert!(head_is_shared(&mut st, 0, 0x100, 0x100, 0, LUCIA_MODEL, non_l0_blob.addr, 7_200, false));
    }

    #[test]
    fn on_character_switch_restores_our_heads_clears_caches_and_sets_quiet_window() {
        let _guard = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let orig = vec![0x1111_0000_0000_0001u64, 0x2222_0000_0000_0002, 0x3333_0000_0000_0003, 0x4444_0000_0000_0004];
        let deformed = vec![0xaaaa_0000_0000_0001u64, 0xbbbb_0000_0000_0002, 0xcccc_0000_0000_0003, 0xdddd_0000_0000_0004];
        let blob = FakeBlob::new(true, 0, &deformed);

        {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            *st = State::default();
            st.heads.insert(blob.addr, make_cached_head(&blob, orig.clone(), deformed.clone()));
            st.ours.insert(blob.addr, (blob.hdr, orig.clone(), deformed.clone()));
            st.found = Some((0x100, 0x200, 0, blob.addr, blob.hdr));
            st.missed = Some((0x100, 0x200, 0, Instant::now()));
            st.shared_cache = Some((blob.addr, false));
            st.shared_roots.insert((blob.addr, 0x300), false);
            st.last_shared_check_ms = 1234;
            st.quiet_until_ms = 0;
        }
        publish_sculpt_mesh(LUCIA_MODEL, &[[0.0, 0.0, 0.55]], None, &dummy_landmarks(), &fp::Values::default(), &[], &[1]);
        assert!(with_sculpt_mesh(|_, _, _, _| ()).is_some());

        let before_ms = crate::preview_copy::now_ms();
        on_character_switch();

        assert_eq!(blob.read_words(), orig, "sculpted head words must be restored to stock");
        assert!(with_sculpt_mesh(|_, _, _, _| ()).is_none(), "SCULPT_MESH must be cleared");
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(st.found.is_none());
        assert!(st.missed.is_none());
        assert!(st.shared_cache.is_none());
        assert!(st.shared_roots.is_empty());
        assert_eq!(st.last_shared_check_ms, 0);
        assert!(st.ours.is_empty());
        assert!(st.heads.is_empty(), "the restored head's copy must be let go");
        assert!(st.quiet_until_ms >= before_ms.saturating_add(SWITCH_QUIET_MS));
        *st = State::default();
    }

    #[test]
    fn idle_heads_are_let_go_but_ours_and_waiting_ones_stay() {
        let _guard = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let words = vec![0x1111_0000_0000_0001u64, 0x2222_0000_0000_0002];
        let blobs: Vec<FakeBlob> = (0..4).map(|_| FakeBlob::new(true, 0, &words)).collect();
        let mut st = State::default();
        for (i, b) in blobs.iter().enumerate() {
            let mut h = make_cached_head(b, words.clone(), words.clone());
            h.mine = i == 1;
            h.refresh_due = i == 2;
            st.heads.insert(b.addr, h);
        }
        drop_idle_heads(&mut st, Some(blobs[3].addr));
        let mut kept: Vec<usize> = st.heads.keys().copied().collect();
        kept.sort_unstable();
        let mut want = vec![blobs[1].addr, blobs[2].addr, blobs[3].addr];
        want.sort_unstable();
        assert_eq!(kept, want);
        drop_idle_heads(&mut st, None);
        assert_eq!(st.heads.len(), 2, "only the head holding our sculpt and the one waiting for the renderer are left");
    }

    #[test]
    fn full_reset_restores_all_modified_heads_and_clears_all_state() {
        let _guard = STATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let orig_a = vec![0x1001u64, 0x1002, 0x1003, 0x1004];
        let def_a = vec![0x9001u64, 0x9002, 0x9003, 0x9004];
        let orig_b = vec![0x2001u64, 0x2002, 0x2003, 0x2004];
        let def_b = vec![0xa001u64, 0xa002, 0xa003, 0xa004];
        let blob_a = FakeBlob::new(true, 0, &def_a);
        let blob_b = FakeBlob::new(true, 0, &def_b);

        {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            *st = State::default();
            st.heads.insert(blob_a.addr, make_cached_head(&blob_a, orig_a.clone(), def_a.clone()));
            st.ours.insert(blob_a.addr, (blob_a.hdr, orig_a.clone(), def_a.clone()));
            // Simulate a second modified head surviving only in `st.ours` after a quiet-window scan clear.
            st.ours.insert(blob_b.addr, (blob_b.hdr, orig_b.clone(), def_b.clone()));
            st.found = Some((0x100, 0x200, 0, blob_a.addr, blob_a.hdr));
            st.missed = Some((0x100, 0x200, 0, Instant::now()));
            st.shared_cache = Some((blob_a.addr, false));
            st.shared_roots.insert((blob_a.addr, 0x300), true);
            st.last_shared_check_ms = 9999;
        }
        publish_sculpt_mesh(JASON_MODEL, &[[0.0, 0.0, 0.60]], None, &dummy_landmarks(), &fp::Values::default(), &[], &[2]);
        assert!(with_sculpt_mesh(|_, _, _, _| ()).is_some());

        full_reset();

        assert_eq!(blob_a.read_words(), orig_a, "head tracked in st.heads must be restored to stock");
        assert_eq!(blob_b.read_words(), orig_b, "head tracked only in st.ours must also be restored to stock");
        assert!(with_sculpt_mesh(|_, _, _, _| ()).is_none(), "SCULPT_MESH must be cleared");
        let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(st.heads.is_empty());
        assert!(st.ours.is_empty());
        assert!(st.found.is_none());
        assert!(st.missed.is_none());
        assert!(st.shared_cache.is_none());
        assert!(st.shared_roots.is_empty());
        assert_eq!(st.last_shared_check_ms, 0);
    }

    #[test]
    fn shared_head_candidates_includes_other_model_npcs_and_respects_lead_clones() {
        let live = vec![
            (0x100, JASON_MODEL),      // player
            (0x200, JASON_MODEL),      // preview copy
            (0x300, JASON_MODEL),      // parlor ped
            (0x400, JASON_MODEL),      // spawned/our ped
            (0x500, JASON_MODEL),      // same-lead mirror/cutscene clone
            (0x600, 0x78b2_6fde_4636_0cd8), // Cal / another male NPC model
            (0x700, 0x1234_5678_9abc_def0), // ambient male street NPC
        ];
        // Unswapped Jason: mirror clone (0x500) skipped, ALL other-model NPCs (0x600, 0x700) MUST be checked.
        let unswapped = shared_head_candidates(&live, 0x200, 0x100, 0x200, 0x300, JASON_MODEL, true, |p| p == 0x400);
        assert_eq!(unswapped, vec![(0x600, 0x78b2_6fde_4636_0cd8), (0x700, 0x1234_5678_9abc_def0)]);

        // Swapped lead (allow_lead_clones = false): even same-model peds (0x500) plus all other NPCs are checked.
        let swapped = shared_head_candidates(&live, 0x200, 0x100, 0x200, 0x300, JASON_MODEL, false, |p| p == 0x400);
        assert_eq!(
            swapped,
            vec![
                (0x500, JASON_MODEL),
                (0x600, 0x78b2_6fde_4636_0cd8),
                (0x700, 0x1234_5678_9abc_def0),
            ]
        );
    }

    #[test]
    fn head_slot_and_face_swap_gen_invalidate_cached_head_and_disable_clone_fast_path() {
        let _fg = crate::face_swap::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(HEAD_SLOT, crate::face_swap::P_HEAD);
        assert_eq!(FACE_SLOT, crate::face_swap::P_FACE);

        crate::face_swap::set_committed(0, None);
        assert!(allow_same_lead_clones(LUCIA_MODEL));

        let g0 = crate::face_swap::FACE_SWAP_GEN.load(std::sync::atomic::Ordering::Acquire);
        let spec = cac_core::faces::FaceSwapSpec {
            owner_model: 0,
            head: (0x5d78_8b10, cac_core::faces::BASE_VAR),
            face_part: None,
            teeth: None,
            name: "Mandy".into(),
            brightness: Some(150),
        };
        crate::face_swap::set_committed(0, Some(spec));
        let g1 = crate::face_swap::FACE_SWAP_GEN.load(std::sync::atomic::Ordering::Acquire);
        assert!(g1 > g0, "committing a Face Swap bumps FACE_SWAP_GEN");
        assert!(
            !allow_same_lead_clones(LUCIA_MODEL),
            "swapped Lucia head must check ambient crowd sharing instead of stock lead fast-path"
        );
        crate::face_swap::set_committed(0, None);
    }
}
