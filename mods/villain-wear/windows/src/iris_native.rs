//! Native Windows/VODKA BC7 iris recolouring via DirectStorage `.ttpf` pool mounting,
//! per-ped 3-LOD material descriptor swapping, and Jason Way 2 donor eye cloning (NPC-safe,
//! save-guarded, no PengVIn required).
//!
//! Adapted from Modmee Character Editor v0.43.7 (`iris_live.inc`, `iris_surface.inc`,
//! `core/eye_again.hpp`, `garment_picture.inc`, `core/garment_name.hpp`, `own_eyes.inc`,
//! `core/own_eyes.hpp`, `layer_equip_1021.inc`, GPL-3.0-or-later,
//! <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use cac_body_pure::iris_bc7::{self, STOCK_MAPS};

use crate::add_items_logic::{self as al, Elem, Rec, TableHdr};
use crate::guard::guarded;
use crate::live::ProcMem;
use crate::mem;
use crate::native_engine::*;
pub use crate::native_engine::available;
use crate::preview_copy::{site_ok, Site, H};
use crate::probe_logic::{
    metaped_lookup, plausible, Lookup, Mem, FN_BUILD_KEY, FN_REQUEST, FN_RESIDENT, MALE_MARKER, METAPED_TABLES,
    REC_MARKER, SIG_SAVE_STATE,
};
use crate::target_logic::{JASON_MODEL, LUCIA_MODEL};

// ----------------------------------------------------------------------------------------------- constants

/// Wait before a new unmounted eye colour builds and mounts a `.ttpf` pool, matching `tex_native::DEBOUNCE` so
/// dragging the eye colour wheel does not exhaust the shared 16-slot `native_engine::MAX_MOUNTS` pool.
const DEBOUNCE: Duration = Duration::from_millis(350);
const TICK_EVERY: u64 = 200;
const TICK_EVERY_MENU: u64 = 100;
/// Grace window on transient scan/material mismatch during outfit rebuilds before dropping an active lease
/// (Modmee 0.43.7 `iris_surface.inc` `missing_until`, GPL-3.0-or-later).
const MISSING_GRACE: Duration = Duration::from_secs(1);
/// Maximum simultaneous non-player lead peds (partner / mirror / cutscene clones) tracked alongside player & copy.
const MAX_EXTRAS: usize = 4;
const EXTRAS_SCAN_EVERY: Duration = Duration::from_millis(500);

/// The face slot (Modmee `story_body.inc` `face` / `own_eyes::PLACE`): eye items sit in it.
const FACE_SLOT: u32 = 0xea24_b45e;
/// Jason's stock eye item, base variation, stock head, and stock diffuse map (`own_eyes.hpp`).
const JASON_EYE: u32 = 0x9035_5d25;
const JASON_OWN_HEAD: u32 = 0x1ffa_54dc;
const BASE_EYE_VAR: u32 = 0x44e2_1c90;
const JASON_OWN_MAP: u64 = 0x242b_967b_64e4_e425;
/// Way 2 donor eye items (Modmee 0.43.7 `own_eyes.inc` `OTHERS`, GPL-3.0-or-later):
/// other eye items whose mesh visibly renders custom `.ttpf` diffuse maps on Jason.
const WAY2_DONORS: [u32; 3] = [0x1ce3_4b65, 0x7e8e_71e1, 0x9ab7_318c];
/// Modmee `own_eyes.hpp` synthetic ID scheme (Way 2 starts at slot `PER_WAY`).
const MODMEE_EYE_FIRST: u32 = 0x4d4a_4501;
const MODMEE_EYE_STEP: u32 = 0x81;
const MODMEE_PER_WAY: u32 = 32;
const WAY2_MAX_STATES: usize = 8;

/// Picture-name hash table RVAs (`garment_picture.inc` 0.43.7, 1.0.2.1, GPL-3.0-or-later).
const RVA_PIC_MANAGER: usize = 0x09dc_62c8;
const RVA_PIC_TABLE_LOCK: usize = 0x0764_a7a8;
const RVA_PIC_NAME_FIND: usize = 0x0257_ffc0;
const PIC_BLACK: u64 = 0x2e67_9672_2388_9f9d;
const PIC_EMPTY: u8 = 0x80;
const PIC_GROUP_SIZE: usize = 0x390;

const S_LOOKUP: Site = Site { rva: al::RVA_LOOKUP, bytes: al::BYTES_LOOKUP };
const S_RESERVE: Site = Site { rva: al::RVA_RESERVE, bytes: al::BYTES_RESERVE };
const S_ADD: Site = Site { rva: al::RVA_ADD, bytes: al::BYTES_ADD };
const S_HAS_VAR: Site = Site { rva: al::RVA_HAS_VAR, bytes: al::BYTES_HAS_VAR };
const S_LOCK_ENTER: Site = Site {
    rva: RVA_LOCK_FN,
    bytes: [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c, 0x48],
};
const S_LOCK_LEAVE: Site = Site {
    rva: RVA_UNLOCK_FN,
    bytes: [0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a, 0x49, 0xb8, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff],
};
const S_BUILD_KEY: Site = Site {
    rva: FN_BUILD_KEY,
    bytes: [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xc0, 0x44, 0x89, 0xc5, 0x89, 0x11],
};
const S_RESIDENT: Site = Site {
    rva: FN_RESIDENT,
    bytes: [0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xce, 0x48, 0x8d, 0x7c, 0x24, 0x20, 0x48, 0x89],
};
const S_REQUEST: Site = Site {
    rva: FN_REQUEST,
    bytes: [0x56, 0x57, 0x48, 0x83, 0xec, 0x78, 0x4c, 0x89, 0xc8, 0x4c, 0x8b, 0x8c, 0x24, 0xb8, 0x00, 0x00],
};

const NAT_REQUEST_OUTFIT_COLLECTION: u64 = 0xF3C8_7E2F_9F2F_F6B1;
const NAT_INSERT_OUTFIT_COLLECTION_ITEM: u64 = 0x7022_29C7_0178_11F7;
const NAT_RELEASE_OUTFIT_COLLECTION: u64 = 0x8D7F_C247_5110_7432;
const NAT_APPLY_INVENTORY_ITEM_TO_PED: u64 = 0x33E8_0177_B03D_A5B6;

// ----------------------------------------------------------------------------------------------- state & atomics

static NEXT_TICK_MS: AtomicU64 = AtomicU64::new(0);
static UNLOADED: AtomicBool = AtomicBool::new(false);
static LOAD_GEN: AtomicU64 = AtomicU64::new(1);
static PENDING_LOAD_RESET: AtomicBool = AtomicBool::new(false);

/// Lightweight UI-side want state, split from `STATE` so `set_want()` on the UI thread never blocks
/// while `tick()` scans pools, recolours BC7 blocks, writes `.ttpf` files, or takes game locks.
#[derive(Clone, Copy, Default)]
struct WantState {
    copy: Option<(u64, Option<[u8; 3]>)>,
    copy_since: Option<Instant>,
    copy_gen: u64,
    player: Option<(u64, Option<[u8; 3]>)>,
    player_since: Option<Instant>,
    player_gen: u64,
}

static WANT: Mutex<WantState> = Mutex::new(WantState {
    copy: None,
    copy_since: None,
    copy_gen: 0,
    player: None,
    player_since: None,
    player_gen: 0,
});

/// Bounded exponential retry backoff ported from Modmee 0.43.7 (`core/eye_again.hpp`, GPL-3.0-or-later).
/// Replaces the permanent session `failed_keys` blacklist: retries transient scan/isolation/pool/residency
/// failures up to 8 times (`[150ms .. 30s]`, 73.25 s total) per `(actor, key)`, resetting on colour change,
/// save load, or after 8 s held cleanly.
const EYE_AGAIN_PAUSES_MS: [u64; 8] = [150, 600, 1500, 3000, 6000, 12000, 20000, 30000];
const EYE_AGAIN_STAYED: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Default)]
struct EyeAgain {
    tries: usize,
    next_at: Option<Instant>,
    on_since: Option<Instant>,
    key: u64,
}

impl EyeAgain {
    fn reset(&mut self) {
        self.tries = 0;
        self.next_at = None;
        self.on_since = None;
        self.key = 0;
    }

    fn sync_key(&mut self, key: u64) {
        if key != 0 && self.key != 0 && self.key != key {
            self.reset();
        }
        if key != 0 {
            self.key = key;
        }
    }

    fn is_blocked(&self, now: Instant) -> bool {
        self.tries >= EYE_AGAIN_PAUSES_MS.len() || self.next_at.is_some_and(|t| now < t)
    }

    fn is_on(&mut self, now: Instant) {
        match self.on_since {
            None => self.on_since = Some(now),
            Some(since) if now.duration_since(since) >= EYE_AGAIN_STAYED => {
                self.tries = 0;
            }
            Some(_) => {}
        }
        self.next_at = None;
    }

    fn lost(&mut self, now: Instant, key: u64) -> bool {
        self.sync_key(key);
        if self.on_since.is_some_and(|since| now.duration_since(since) >= EYE_AGAIN_STAYED) {
            self.tries = 0;
        }
        self.on_since = None;
        if self.tries >= EYE_AGAIN_PAUSES_MS.len() {
            self.next_at = None;
            return false;
        }
        let pause = EYE_AGAIN_PAUSES_MS[self.tries];
        self.tries += 1;
        self.next_at = Some(now + Duration::from_millis(pause));
        true
    }

    /// Transient retry pause that never exhausts `EYE_AGAIN_PAUSES_MS` (used during cutscenes and
    /// preview-copy headwear/garment rebuilds so transient appearance churn never locks out eyes).
    fn lost_transient(&mut self, now: Instant, key: u64, pause_ms: u64) {
        self.sync_key(key);
        self.on_since = None;
        if self.tries >= EYE_AGAIN_PAUSES_MS.len() {
            self.tries = 0;
        }
        self.next_at = Some(now + Duration::from_millis(pause_ms));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActorKind {
    Player,
    Copy,
    Extra,
}

impl ActorKind {
    fn label(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Copy => "copy",
            Self::Extra => "extra",
        }
    }

    fn refuse_idx(self) -> usize {
        match self {
            Self::Player => 0,
            Self::Copy => 1,
            Self::Extra => 2,
        }
    }
}

/// Records a transient scan/independence/residency loss. Preview copy (headwear/garment rebuilds)
/// and active cutscenes use short transient pauses instead of burning permanent `EyeAgain` tries.
fn record_transient_loss(again: &mut EyeAgain, now: Instant, key: u64, kind: ActorKind, in_cutscene: bool) {
    if kind == ActorKind::Copy {
        again.lost_transient(now, key, 150);
    } else if in_cutscene {
        again.lost_transient(now, key, 600);
    } else {
        again.lost(now, key);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Eye {
    ap: Appearance,
    item: u32,
    slot: u32,
    m: [Material; 3],
}

impl Eye {
    fn same_owner(&self, other: &Self) -> bool {
        self.item == other.item
            && self.ap.ped == other.ap.ped
            && self.ap.tag == other.ap.tag
            && self.ap.dh == other.ap.dh
            && self.ap.pool.storage == other.ap.pool.storage
            && self.ap.pool.slots == other.ap.pool.slots
            && self.ap.pool.stride == other.ap.pool.stride
            && self.ap.pool.mask == other.ap.pool.mask
    }

    fn same_ped_owner(&self, ap: &Appearance) -> bool {
        self.ap.ped == ap.ped
            && self.ap.tag == ap.tag
            && self.ap.dh == ap.dh
            && self.ap.pool.storage == ap.pool.storage
            && self.ap.pool.slots == ap.pool.slots
            && self.ap.pool.stride == ap.pool.stride
            && self.ap.pool.mask == ap.pool.mask
    }

    fn same_mats(&self, other: &Self) -> bool {
        self.same_owner(other) && (0..3).all(|i| self.m[i].sh == other.m[i].sh && self.m[i].par == other.m[i].par)
    }

    fn all_entry(&self, entry: usize) -> bool {
        entry != 0 && self.m[0].entry == entry && self.m[1].entry == entry && self.m[2].entry == entry
    }
}

#[derive(Clone, Debug, Default)]
struct Lease {
    model: u64,
    eye: Eye,
    stock_key: u64,
    key: u64,
    entry: usize,
    binding: usize,
    stock_entry: usize,
    load_gen: u64,
    rgb: Option<[u8; 3]>,
    set: bool,
    started: Option<Instant>,
    next_check: Option<Instant>,
    missing_until: Option<Instant>,
}

// ----------------------------------------------------------------------------------------------- Jason Way 2 state

/// Rate-limiter for Way 2 piece equips ported from Modmee 0.43.7 (`core/own_eyes.hpp` `Puts`, GPL-3.0-or-later).
#[derive(Clone, Copy, Debug, Default)]
struct Way2Puts {
    next_at: Option<Instant>,
    on_since: Option<Instant>,
    tries: u32,
    rounds: u32,
}

impl Way2Puts {
    const TRIES: u32 = 3;
    const ROUNDS: u32 = 3;
    const PAUSE: Duration = Duration::from_secs(1);
    const REST: Duration = Duration::from_secs(30);
    const HELD: Duration = Duration::from_secs(5);

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn over(&self) -> bool {
        self.rounds >= Self::ROUNDS
    }

    fn may(&self, now: Instant) -> bool {
        !self.over() && self.next_at.is_none_or(|t| now >= t)
    }

    fn asked(&mut self, now: Instant) {
        self.on_since = None;
        self.tries += 1;
        if self.tries >= Self::TRIES {
            self.tries = 0;
            self.rounds += 1;
            self.next_at = Some(now + Self::REST);
        } else {
            self.next_at = Some(now + Self::PAUSE);
        }
    }

    fn is_on(&mut self, now: Instant) {
        match self.on_since {
            None => self.on_since = Some(now),
            Some(since) if now.duration_since(since) >= Self::HELD => {
                self.tries = 0;
                self.rounds = 0;
            }
            Some(_) => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way2Step {
    Rest,
    Streaming { want: u32, began: Instant },
    Confirming { want: u32, at: Instant },
}

#[derive(Debug)]
struct Way2Body {
    ped: usize,
    load_gen: u64,
    last_key: u64,
    steady_key: u64,
    steady_since: Option<Instant>,
    bare_since: Option<Instant>,
    step: Way2Step,
    puts: Way2Puts,
    backs: Way2Puts,
}

impl Default for Way2Body {
    fn default() -> Self {
        Self {
            ped: 0,
            load_gen: 0,
            last_key: 0,
            steady_key: 0,
            steady_since: None,
            bare_since: None,
            step: Way2Step::Rest,
            puts: Way2Puts::default(),
            backs: Way2Puts::default(),
        }
    }
}

struct Way2Made {
    id: u32,
    donor: u32,
    key: u64,
    load_gen: u64,
}

#[derive(Default)]
struct Way2State {
    /// Fatal disable reason (e.g. save guard unavailable, ABI mismatch, fault): Way 2 stays off until restart.
    off_why: Option<String>,
    /// Transient retry gate (e.g. donor pack not loaded yet).
    ask_after: Option<Instant>,
    last_wait: String,
    made: Vec<Way2Made>,
    /// Keeps Jason's stock eye map bound while a synthetic eye is worn so restoring `0x9035_5d25` is instant.
    stock_binding: usize,
    /// [0] = player, [1] = preview copy.
    bodies: [Way2Body; 2],
}

#[derive(Default)]
struct PoolCache {
    scanned: bool,
    pools: Vec<PathBuf>,
    pool_of: HashMap<u64, PathBuf>,
    built_pools: HashMap<u64, PathBuf>,
}

struct ExtraActor {
    ped: usize,
    model: u64,
    rgb: [u8; 3],
    lease: Lease,
    again: EyeAgain,
}

#[derive(Default)]
struct NativeState {
    pools: PoolCache,
    seen_want_gen: [u64; 2],
    copy_lease: Lease,
    player_lease: Lease,
    /// Per-actor bounded exponential backoff (`[0]` = player, `[1]` = preview copy).
    again: [EyeAgain; 2],
    /// Partner, mirror, and cutscene-clone lead peds (Lucia/Jason only, never street NPCs).
    extras: Vec<ExtraActor>,
    extras_scan_at: Option<Instant>,
    was_in_cutscene: bool,
    /// Jason Way 2 donor eye cloning & piece-swap state.
    way2: Way2State,
}

static STATE: LazyLock<Mutex<NativeState>> = LazyLock::new(|| Mutex::new(NativeState::default()));

// ----------------------------------------------------------------------------------------------- eye scanning

/// Scans `ped` for an eye draw slot whose 3 LODs all resolve to one of the 10 validated stock eye
/// maps, an already-active `active_entry`, or a Way 2 synthetic eye item (`is_synthetic_eye`).
fn scan_ped_eye(base: usize, ped: usize, active_entry: usize, active_stock: usize) -> Result<(Eye, u64, usize), String> {
    let ap = ped_appearance(base, ped)?;
    let mut stock_entries = [(0u64, 0usize); 10];
    let mut stock_len = 0usize;
    let mut jason_stock_entry = 0usize;
    for &k in &STOCK_MAPS {
        let t = read_tex_state(base, k);
        if k == JASON_OWN_MAP && t.entry != 0 {
            jason_stock_entry = t.entry;
        }
        if t.ready() {
            stock_entries[stock_len] = (k, t.entry);
            stock_len += 1;
        }
    }
    let mut uniform = Vec::new();
    for i in 0..ap.n {
        let item = mem::u32(ap.list + 272 * i + 16).unwrap_or(0);
        if item == 0 {
            continue;
        }
        let slot = mem::u32(ap.list + 272 * i + 28).unwrap_or(0);
        let mut mats = [Material::default(); 3];
        let mut ok = true;
        for k in 0..3 {
            match inspect_material(ap.rows + i * 80 + k * 24) {
                Some(m) => {
                    if (0..k).any(|j| m.aliases(&mats[j])) {
                        ok = false;
                        break;
                    }
                    mats[k] = m;
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let entry0 = mats[0].entry;
        if entry0 == 0 || mats[1].entry != entry0 || mats[2].entry != entry0 {
            continue;
        }
        uniform.push(entry0);
        // Recognize active Way 2 synthetic eye pieces even though their material points at our custom `.ttpf` key.
        if crate::eye_save_guard::is_synthetic_eye(item) {
            let eye = Eye { ap, item, slot, m: mats };
            let stock_e = if jason_stock_entry != 0 { jason_stock_entry } else { entry0 };
            return Ok((eye, JASON_OWN_MAP, stock_e));
        }
        let lookup_entry = if active_entry != 0 && entry0 == active_entry { active_stock } else { entry0 };
        if let Some(&(stock_key, stock_e)) = stock_entries[..stock_len].iter().find(|&&(_, e)| e == lookup_entry) {
            let eye = Eye { ap, item, slot, m: mats };
            return Ok((eye, stock_key, stock_e));
        }
    }
    Err(format!(
        "no eye item on a stock eye map: {} items, {} with one entry {uniform:x?}, {stock_len} of {} stock maps ready",
        ap.n,
        uniform.len(),
        STOCK_MAPS.len()
    ))
}

fn independence(base: usize, eye: &Eye) -> Result<(), String> {
    let mut slots = [FACE_SLOT, 0];
    let n = if eye.slot != 0 && eye.slot != FACE_SLOT {
        slots[1] = eye.slot;
        2
    } else {
        1
    };
    independence_of(base, &eye.ap, &eye.m, &slots[..n])
}

fn is_independent(base: usize, eye: &Eye) -> bool {
    independence(base, eye).is_ok()
}

/// Logs why a requested eye colour was not applied, once per actor until the reason changes.
fn refuse(kind: ActorKind, model: u64, rgb: [u8; 3], why: &str) {
    static LAST: Mutex<[String; 3]> = Mutex::new([String::new(), String::new(), String::new()]);
    let who = kind.label();
    let line = format!("iris_native: {who} model {model:#x} #{:02x}{:02x}{:02x} not applied: {why}", rgb[0], rgb[1], rgb[2]);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let idx = kind.refuse_idx();
    if last[idx] != line {
        crate::log(&line);
        last[idx] = line;
    }
}

// ----------------------------------------------------------------------------------------------- stock pool discovery & cache

fn scan_pools(cache: &mut PoolCache) {
    if cache.scanned {
        return;
    }
    cache.scanned = true;
    let roots = game_roots();
    for root in &roots {
        let mut dirs = vec![root.join("data").join("ttdb").join("peds")];
        if let Ok(rd) = fs::read_dir(root.join("pack")) {
            for ent in rd.flatten().take(512) {
                dirs.push(ent.path().join("data").join("ttdb").join("peds"));
            }
        }
        let mut other = Vec::new();
        for dir in dirs {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for ent in rd.flatten() {
                let path = ent.path();
                if !path.is_file() {
                    continue;
                }
                let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                if name.ends_with(".ttpf") {
                    if name.starts_with("ttdb_peds") {
                        cache.pools.push(path);
                    } else {
                        other.push(path);
                    }
                }
            }
        }
        cache.pools.extend(other);
        if !cache.pools.is_empty() {
            break;
        }
    }
    crate::log(&format!("iris_native: found {} ped texture pool files", cache.pools.len()));
    if cache.pools.is_empty() {
        crate::log(&format!("iris_native: eye colours stay off, looked in {roots:?}"));
    }
}

fn load_stock_eye(cache: &mut PoolCache, stock_key: u64) -> Result<Vec<u8>, String> {
    scan_pools(cache);
    let path = if let Some(p) = cache.pool_of.get(&stock_key) {
        p.clone()
    } else {
        let mut found = None;
        for p in &cache.pools {
            let Ok(mut f) = File::open(p) else { continue };
            if iris_bc7::pool_has(|off, dst| read_file_at(&mut f, off, dst), stock_key) {
                found = Some(p.clone());
                break;
            }
        }
        let Some(p) = found else {
            return Err(format!("stock eye map {stock_key:016x} not found in {} pools", cache.pools.len()));
        };
        cache.pool_of.insert(stock_key, p.clone());
        p
    };
    let mut f = File::open(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
    iris_bc7::load_eye(|off, dst| read_file_at(&mut f, off, dst), stock_key)
}

fn ensure_pool_file(cache: &mut PoolCache, stock_key: u64, rgb: [u8; 3], key: u64, mounted: bool) -> Result<PathBuf, String> {
    if let Some(cached) = cache.built_pools.get(&key) {
        if cached.is_file() {
            return Ok(cached.clone());
        }
    }
    let dir = crate::beside("villain_wear_iris").ok_or_else(|| "no DLL dir".to_string())?;
    let _ = fs::create_dir_all(&dir);
    let out = dir.join(format!("{key:016x}.ttpf"));
    let mut data = load_stock_eye(cache, stock_key)?;
    let rgb24 = ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32);
    let stats = iris_bc7::recolour(&mut data, rgb24).ok_or_else(|| "recolour failed".to_string())?;
    if stats.bad != 0 || stats.changed < 200 {
        return Err(format!("recolour blocks invalid (changed={} bad={})", stats.changed, stats.bad));
    }
    let pool = iris_bc7::build_pool(&data, key).ok_or_else(|| "build_pool failed".to_string())?;
    if out.is_file() {
        if let Ok(existing) = fs::read(&out) {
            if existing == pool {
                cache.built_pools.insert(key, out.clone());
                return Ok(out);
            }
        }
        if mounted {
            return Err("mounted pool file stale".into());
        }
    }
    let tmp = dir.join(format!("{key:016x}.ttpf.tmp"));
    fs::write(&tmp, &pool).map_err(|e| format!("write tmp: {e}"))?;
    fs::rename(&tmp, &out).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename pool: {e}")
    })?;
    cache.built_pools.insert(key, out.clone());
    Ok(out)
}

// ----------------------------------------------------------------------------------------------- picture-name table (Modmee 0.43.7 garment_picture.inc + garment_name.hpp)

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PicRow {
    name: u64,
    base: u64,
    kind: u64,
    items: u64,
    count: u16,
    cap: u16,
    aux: u32,
    x: u64,
    y: u64,
}
const _: () = assert!(std::mem::size_of::<PicRow>() == 0x38);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PicHead {
    groups: u32,
    size: u32,
    rows: u64,
}
const _: () = assert!(std::mem::size_of::<PicHead>() == 0x10);

fn pic_room(groups: u32) -> u32 {
    groups.wrapping_mul(0x570) / 100
}

fn pic_first_group(name: u64, groups: u32) -> u32 {
    ((name as u32) >> 7) & (groups - 1)
}

fn pic_tag(name: u64) -> u8 {
    (name & 0x7f) as u8
}

fn pic_plain(r: &PicRow, name: u64) -> bool {
    r.name == name && r.base == name && r.kind == 1 && r.count == 0 && r.x == 0xffff_ffff_ff00_0002 && r.y == 0
}

fn pic_read_head(at: usize) -> Option<PicHead> {
    let mut raw = [0u8; 16];
    if at < 0x1_0000 || !mem::bytes(at, &mut raw) {
        return None;
    }
    let h = PicHead {
        groups: u32::from_le_bytes(raw[0..4].try_into().unwrap()),
        size: u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        rows: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
    };
    if h.groups == 0
        || h.groups > 0x1_0000
        || !h.groups.is_power_of_two()
        || h.rows < 0x1_0000
        || (h.rows & 15) != 0
        || h.size > pic_room(h.groups)
    {
        return None;
    }
    Some(h)
}

fn pic_read_row(at: usize) -> Option<PicRow> {
    let mut raw = [0u8; 0x38];
    if at < 0x1_0000 || !mem::bytes(at, &mut raw) {
        return None;
    }
    Some(PicRow {
        name: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
        base: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
        kind: u64::from_le_bytes(raw[16..24].try_into().unwrap()),
        items: u64::from_le_bytes(raw[24..32].try_into().unwrap()),
        count: u16::from_le_bytes(raw[32..34].try_into().unwrap()),
        cap: u16::from_le_bytes(raw[34..36].try_into().unwrap()),
        aux: u32::from_le_bytes(raw[36..40].try_into().unwrap()),
        x: u64::from_le_bytes(raw[40..48].try_into().unwrap()),
        y: u64::from_le_bytes(raw[48..56].try_into().unwrap()),
    })
}

fn pic_row_bytes(r: &PicRow) -> [u8; 0x38] {
    let mut out = [0u8; 0x38];
    out[0..8].copy_from_slice(&r.name.to_le_bytes());
    out[8..16].copy_from_slice(&r.base.to_le_bytes());
    out[16..24].copy_from_slice(&r.kind.to_le_bytes());
    out[24..32].copy_from_slice(&r.items.to_le_bytes());
    out[32..34].copy_from_slice(&r.count.to_le_bytes());
    out[34..36].copy_from_slice(&r.cap.to_le_bytes());
    out[36..40].copy_from_slice(&r.aux.to_le_bytes());
    out[40..48].copy_from_slice(&r.x.to_le_bytes());
    out[48..56].copy_from_slice(&r.y.to_le_bytes());
    out
}

fn pic_write(at: usize, bytes: &[u8]) -> bool {
    if at < 0x1_0000 || !mem::is_writable(at, bytes.len()) {
        return false;
    }
    std::sync::atomic::fence(SeqCst);
    let ok = guarded(|| unsafe {
        match bytes.len() {
            1 => std::ptr::write_volatile(at as *mut u8, bytes[0]),
            4 => std::ptr::write_volatile(at as *mut u32, u32::from_le_bytes(bytes.try_into().unwrap())),
            _ => std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()),
        }
    })
    .is_ok();
    std::sync::atomic::fence(SeqCst);
    ok
}

fn pic_find(h: &PicHead, name: u64) -> Result<Option<usize>, &'static str> {
    let want_tag = pic_tag(name);
    let mut g = pic_first_group(name, h.groups);
    for _ in 0..h.groups {
        let at = (h.rows as usize).wrapping_add((g as usize) * PIC_GROUP_SIZE);
        let mut tags = [0u8; 16];
        if !mem::bytes(at, &mut tags) {
            return Err("picture table unreadable");
        }
        let mut saw_empty = false;
        for k in 0..16usize {
            if tags[k] == PIC_EMPTY {
                saw_empty = true;
            }
            if tags[k] != want_tag {
                continue;
            }
            let row = at + 0x10 + k * 0x38;
            let Some(n) = mem::u64(row) else {
                return Err("picture row unreadable");
            };
            if n == name {
                return Ok(Some(row));
            }
        }
        if saw_empty {
            return Ok(None);
        }
        g = (g + 1) & (h.groups - 1);
    }
    Err("picture table has no empty slot")
}

struct PicAdded {
    head: usize,
    group: usize,
    row: usize,
    slot: usize,
    old_size: u32,
    tag: u8,
}

fn pic_add_row(head_at: usize, like: u64, name: u64) -> Result<PicAdded, String> {
    if name == 0 || name == like {
        return Err("invalid picture name".into());
    }
    let h = pic_read_head(head_at).ok_or_else(|| "picture table header mismatch".to_string())?;
    if h.size >= pic_room(h.groups) {
        return Err(format!("picture table full ({}/{})", h.size, pic_room(h.groups)));
    }
    let from = pic_find(&h, like).map_err(|e| e.to_string())?.ok_or_else(|| "pattern picture missing".to_string())?;
    let mut r = pic_read_row(from).ok_or_else(|| "pattern picture unreadable".to_string())?;
    if !pic_plain(&r, like) {
        return Err("pattern picture row is not plain".into());
    }
    if pic_find(&h, name).map_err(|e| e.to_string())?.is_some() {
        return Err("picture name already exists".into());
    }
    let want_tag = pic_tag(name);
    let mut g = pic_first_group(name, h.groups);
    for _ in 0..h.groups {
        let at = (h.rows as usize).wrapping_add((g as usize) * PIC_GROUP_SIZE);
        let mut tags = [0u8; 16];
        if !mem::bytes(at, &mut tags) {
            return Err("picture table unreadable".into());
        }
        for k in 0..16usize {
            if tags[k] != PIC_EMPTY {
                continue;
            }
            let row_addr = at + 0x10 + k * 0x38;
            r.name = name;
            r.base = name;
            r.items = 0;
            r.cap = 0;
            let row_raw = pic_row_bytes(&r);
            if !pic_write(row_addr, &row_raw) || pic_read_row(row_addr).as_ref() != Some(&r) {
                return Err("picture row write/readback failed".into());
            }
            let new_size = h.size + 1;
            if !pic_write(head_at + 4, &new_size.to_le_bytes()) {
                return Err("picture table size write failed".into());
            }
            if !pic_write(at + k, &[want_tag]) {
                let _ = pic_write(head_at + 4, &h.size.to_le_bytes());
                return Err("picture tag write failed".into());
            }
            return Ok(PicAdded {
                head: head_at,
                group: at,
                row: row_addr,
                slot: k,
                old_size: h.size,
                tag: want_tag,
            });
        }
        g = (g + 1) & (h.groups - 1);
    }
    Err("picture table has no empty slot".into())
}

fn pic_undo_row(a: &PicAdded) -> bool {
    if mem::u8(a.group + a.slot) != Some(a.tag) || mem::u32(a.head + 4) != Some(a.old_size + 1) {
        return false;
    }
    pic_write(a.group + a.slot, &[PIC_EMPTY]) && pic_write(a.head + 4, &a.old_size.to_le_bytes())
}

fn pic_name_unhooked(base: usize) -> bool {
    const BYTES: [u8; 16] = [
        0x56, 0x57, 0x48, 0x85, 0xc9, 0x74, 0x71, 0x41, 0xb9, 0xff, 0xff, 0xff, 0xff, 0x85, 0xd2, 0x74,
    ];
    let mut b = [0u8; 16];
    mem::bytes(base + RVA_PIC_NAME_FIND, &mut b) && b == BYTES
}

fn pic_table_abi(base: usize) -> bool {
    const NAME_BYTES: [u8; 16] = [
        0x56, 0x57, 0x48, 0x85, 0xc9, 0x74, 0x71, 0x41, 0xb9, 0xff, 0xff, 0xff, 0xff, 0x85, 0xd2, 0x74,
    ];
    sig(base, 0x0258_2010, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x88])
        && sig(base, 0x0258_2108, &[0x69, 0x06, 0x70, 0x05, 0x00, 0x00, 0x03, 0x56, 0x04, 0x48, 0x69, 0xc0, 0x1f, 0x85, 0xeb, 0x51])
        && sig(base, 0x0258_111c, &[0x4c, 0x8d, 0x35, 0x85, 0x96, 0x0c, 0x05])
        && sig(base, 0x0258_171f, &[0x48, 0x8d, 0x0d, 0x82, 0x90, 0x0c, 0x05])
        && sig(base, 0x0279_06bd, &[0x48, 0x8b, 0x57, 0x18, 0x4c, 0x89, 0xf1, 0x45, 0x31, 0xc0, 0x31, 0xed, 0xe8, 0x92, 0xf8, 0xde, 0xff, 0x48, 0x89, 0x46, 0x10])
        && sig(base, 0x0257_ff60, &[0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xd6, 0x44, 0x89, 0xc2, 0xe8, 0x20, 0x00, 0x00, 0x00, 0x8b, 0x10, 0x4c, 0x8b, 0x40, 0x08])
        && sig(base, RVA_PIC_NAME_FIND, &NAME_BYTES)
}

/// Registers our mounted `.ttpf` `key` in the game's kind-0 picture-name hash table so a cloned
/// Way 2 eye item naming `key` is accepted and drawn by the game (`garment_picture::name_in`).
fn pic_name_in(base: usize, key: u64, donor_map: u64) -> Result<(), String> {
    if !pic_table_abi(base) {
        return Err("picture-name table ABI mismatch".into());
    }
    if !engine_lock(base, base + RVA_PIC_TABLE_LOCK, true) {
        return Err("failed to acquire picture-name table lock".into());
    }
    struct Unlock(usize);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = engine_lock(self.0, self.0 + RVA_PIC_TABLE_LOCK, false);
        }
    }
    let _unlock = Unlock(base);

    let manager = ptr(base + RVA_PIC_MANAGER);
    if manager == 0 {
        return Err("picture manager pointer is null".into());
    }
    let head_at = manager + 0x10;
    let h = pic_read_head(head_at).ok_or_else(|| "picture-name table header unreadable".to_string())?;
    if let Some(row) = pic_find(&h, key).map_err(|e| e.to_string())? {
        return match pic_read_row(row) {
            Some(r) if pic_plain(&r, key) => Ok(()),
            _ => Err("picture name already stands for another entry".into()),
        };
    }
    let (added, like) = match pic_add_row(head_at, PIC_BLACK, key) {
        Ok(a) => (a, PIC_BLACK),
        Err(first_err) if donor_map != 0 && donor_map != PIC_BLACK => {
            (pic_add_row(head_at, donor_map, key).map_err(|e| format!("{first_err}; {e}"))?, donor_map)
        }
        Err(e) => return Err(e),
    };
    if pic_name_unhooked(base) {
        let find_fn: extern "win64" fn(u64, u32, usize) -> usize = unsafe { std::mem::transmute(base + RVA_PIC_NAME_FIND) };
        let seen = guarded(|| find_fn(key, h.groups, h.rows as usize));
        let orig = guarded(|| find_fn(like, h.groups, h.rows as usize));
        let ok = matches!((seen, orig), (Ok(s), Ok(o)) if s == added.row + 8 && o != 0 && o != s);
        if !ok {
            let undone = pic_undo_row(&added);
            crate::log(&format!(
                "iris_native: picture name {:016x} failed engine lookup check (undo={undone})",
                key
            ));
            return Err("picture name not found by game search".into());
        }
    }
    crate::log(&format!(
        "iris_native: registered picture name {:016x} in game table (row {}/{}, slot {})",
        key,
        added.old_size + 1,
        pic_room(h.groups),
        added.slot
    ));
    Ok(())
}

// ----------------------------------------------------------------------------------------------- Jason Way 2 donor eye cloning & equip

#[repr(C, align(16))]
struct AlignedRec([u8; al::REC]);

#[repr(C, align(16))]
struct AlignedStates([[u8; al::ELEM]; WAY2_MAX_STATES]);

fn read_metaped_table(base: usize) -> Result<TableHdr, &'static str> {
    let tables = plausible(ProcMem.u64(base + METAPED_TABLES).ok_or("tables_unreadable")?).ok_or("tables_implausible")?;
    let tbl = tables + usize::from(al::ITEM_TYPE) * al::TABLE;
    let mut b = [0u8; al::TABLE];
    if !mem::bytes(tbl, &mut b) {
        return Err("table_unreadable");
    }
    TableHdr::parse(&b).ok_or("table_short")
}

fn read_metaped_record(base: usize, id: u32) -> Result<Option<(usize, [u8; al::REC], Vec<[u8; al::ELEM]>)>, &'static str> {
    let at = match metaped_lookup(&ProcMem, base, al::ITEM_TYPE, id)? {
        Lookup::Found(a) => a,
        Lookup::Absent => return Ok(None),
        Lookup::NotBuilt => return Err("table_not_built"),
    };
    let mut raw = [0u8; al::REC];
    if !mem::bytes(at, &mut raw) {
        return Err("record_unreadable");
    }
    let r = Rec::parse(&raw).ok_or("record_short")?;
    let mut els = Vec::new();
    if r.count > 0 {
        if r.count > al::MAX_ELEMS || r.count > r.cap {
            return Err("element_count_implausible");
        }
        let p = plausible(r.elems).ok_or("element_pointer_implausible")?;
        let mut all = vec![0u8; r.count as usize * al::ELEM];
        if !mem::bytes(p, &mut all) {
            return Err("elements_unreadable");
        }
        els = all.chunks_exact(al::ELEM).map(|c| c.try_into().unwrap()).collect();
    }
    Ok(Some((at, raw, els)))
}

/// Checks via a throwaway outfit collection whether the game accepts `id` with `BASE_EYE_VAR`.
fn way2_fits_collection(id: u32) -> bool {
    let Some(c_ret) = crate::vise_link::invoke(NAT_REQUEST_OUTFIT_COLLECTION, &[]) else { return false };
    let coll = c_ret[0] as u32;
    if coll == 0 || coll == u32::MAX {
        return false;
    }
    let pair = u64::from(id) | (u64::from(BASE_EYE_VAR) << 32);
    let ok = crate::vise_link::invoke(NAT_INSERT_OUTFIT_COLLECTION_ITEM, &[u64::from(coll), pair])
        .is_some_and(|r| (r[0] & 0xFF) != 0);
    let _ = crate::vise_link::invoke(NAT_RELEASE_OUTFIT_COLLECTION, &[u64::from(coll)]);
    ok
}

fn way2_pick_free_id(base: usize, made: &[Way2Made], lookup: extern "win64" fn(u32, u32) -> u64) -> Option<u32> {
    let modmee_way2 = (0..MODMEE_PER_WAY).map(|slot| MODMEE_EYE_FIRST + (MODMEE_PER_WAY + slot) * MODMEE_EYE_STEP);
    let vw_eye = al::EYE_FIRST..=al::EYE_LAST;
    for cand in modmee_way2.chain(vw_eye) {
        if !crate::eye_save_guard::is_synthetic_eye(cand) {
            continue;
        }
        if made.iter().any(|m| m.id == cand) {
            continue;
        }
        if !matches!(metaped_lookup(&ProcMem, base, al::ITEM_TYPE, cand), Ok(Lookup::Absent)) {
            continue;
        }
        if matches!(guarded(|| lookup(u32::from(al::ITEM_TYPE), cand)), Ok(0)) {
            return Some(cand);
        }
    }
    None
}

/// Clones a Way 2 donor eye item (`WAY2_DONORS`) pointing at `picture_key` into the game's type-0 item table.
/// Strictly gated on `crate::eye_save_guard::ensure_installed(base)`.
fn way2_ensure_item(st: &mut NativeState, base: usize, picture_key: u64, load_gen: u64) -> Option<u32> {
    if st.way2.off_why.is_some() || FAULT.load(Acquire) {
        return None;
    }
    if let Some(m) = st.way2.made.iter().find(|m| m.key == picture_key && m.load_gen == load_gen) {
        return Some(m.id);
    }
    if st.way2.ask_after.is_some_and(|t| Instant::now() < t) {
        return None;
    }
    if !crate::script_host::on_script_turn() {
        return None;
    }
    let disable = |w: &mut Way2State, why: String| -> Option<u32> {
        crate::log(&format!("iris_native: Jason Way 2 eyes disabled for session: {why}"));
        w.off_why = Some(why);
        None
    };
    let defer = |w: &mut Way2State, why: &str| -> Option<u32> {
        w.ask_after = Some(Instant::now() + Duration::from_secs(10));
        if w.last_wait != why {
            w.last_wait = why.to_string();
            crate::log(&format!("iris_native: Jason Way 2 waiting: {why}"));
        }
        None
    };

    if !crate::eye_save_guard::ensure_installed(base) {
        return disable(&mut st.way2, "eye_save_guard could not be installed; refusing synthetic eye item".into());
    }
    for s in [&S_LOOKUP, &S_RESERVE, &S_ADD, &S_HAS_VAR, &S_LOCK_ENTER, &S_LOCK_LEAVE] {
        if !site_ok(base, s) {
            return disable(&mut st.way2, format!("metaped routine bytes differ at +{:#x}", s.rva));
        }
    }
    if engine_find(base, picture_key).unwrap_or(0) == 0 || FAULT.load(Acquire) {
        return defer(&mut st.way2, "mounted eye texture key not resolved yet");
    }
    if let Err(why) = pic_name_in(base, picture_key, JASON_OWN_MAP) {
        return disable(&mut st.way2, format!("picture-name registration failed: {why}"));
    }

    let lookup: extern "win64" fn(u32, u32) -> u64 = unsafe { std::mem::transmute(base + S_LOOKUP.rva) };
    let reserve: extern "win64" fn(u32, u64) = unsafe { std::mem::transmute(base + S_RESERVE.rva) };
    let add_fn: extern "win64" fn(u32, *const u8) = unsafe { std::mem::transmute(base + S_ADD.rva) };
    let has_var: extern "win64" fn(u32, u32, u32) -> u8 = unsafe { std::mem::transmute(base + S_HAS_VAR.rva) };
    let ty = u32::from(al::ITEM_TYPE);

    // If we already made an item for `picture_key` before a save load, check if it survived in the table.
    let existing_id = st.way2.made.iter().find(|m| m.key == picture_key).map(|m| m.id);
    if let Some(eid) = existing_id {
        if let Ok(Some((_, raw, els))) = read_metaped_record(base, eid) {
            let valid = Rec::parse(&raw).is_some_and(|r| r.key == eid && r.category == FACE_SLOT && r.count > 0)
                && els.iter().filter_map(|e| Elem::parse(e)).any(|e| e.var == BASE_EYE_VAR && e.colour == picture_key);
            if valid {
                if let Some(m) = st.way2.made.iter_mut().find(|m| m.id == eid) {
                    m.load_gen = load_gen;
                }
                return Some(eid);
            }
        }
    }

    // Read table room under the item lock, then release before Reserve/Add (which take the lock themselves).
    if !engine_lock(base, base + al::RVA_ITEM_LOCK, true) {
        return defer(&mut st.way2, "could not acquire item table lock");
    }
    let hdr = read_metaped_table(base);
    let _ = engine_lock(base, base + al::RVA_ITEM_LOCK, false);
    let hdr = match hdr {
        Ok(h) => h,
        Err(why) => return defer(&mut st.way2, why),
    };
    if let Err(why) = hdr.room_for_one() {
        return defer(&mut st.way2, why);
    }

    let id = match existing_id {
        Some(eid) if matches!(guarded(|| lookup(ty, eid)), Ok(0)) => eid,
        _ => match way2_pick_free_id(base, &st.way2.made, lookup) {
            Some(free) => free,
            None => return disable(&mut st.way2, "no free save-guarded synthetic eye IDs remaining".into()),
        },
    };

    // Clone the first available Way 2 donor item (`own_eyes::copy_of`).
    let mut rec = AlignedRec([0u8; al::REC]);
    let mut states = AlignedStates([[0u8; al::ELEM]; WAY2_MAX_STATES]);
    let mut state_count = 0usize;
    let mut donor_used = 0u32;
    let mut donor_elems_ptr = 0u64;
    let mut any_missing = false;

    for &donor in &WAY2_DONORS {
        let mut who = donor;
        let mut found_idx = None;
        let mut found_count = 0u32;
        let mut donor_raw = [0u8; al::REC];
        let mut donor_els: Vec<[u8; al::ELEM]> = Vec::new();
        let mut parent_worn: Option<[u8; al::ELEM]> = None;
        let mut ok_donor = true;
        for depth in 0..8usize {
            if who == 0 {
                ok_donor = false;
                break;
            }
            match read_metaped_record(base, who) {
                Ok(Some((_, raw, els))) => {
                    let Some(r) = Rec::parse(&raw) else {
                        ok_donor = false;
                        break;
                    };
                    if r.key != who || (depth == 0 && r.category != FACE_SLOT) || els.len() > WAY2_MAX_STATES {
                        ok_donor = false;
                        break;
                    }
                    if depth == 0 {
                        donor_raw = raw;
                        donor_els = els.clone();
                        donor_elems_ptr = r.elems;
                    }
                    for (idx, e) in els.iter().enumerate() {
                        if u32::from_le_bytes(e[0..4].try_into().unwrap()) == BASE_EYE_VAR {
                            found_count += 1;
                            if depth == 0 {
                                found_idx = Some(idx);
                            } else {
                                parent_worn = Some(*e);
                            }
                        }
                    }
                    if found_count > 0 {
                        break;
                    }
                    who = r.parent;
                }
                Ok(None) => {
                    any_missing = true;
                    ok_donor = false;
                    break;
                }
                Err(_) => {
                    any_missing = true;
                    ok_donor = false;
                    break;
                }
            }
        }
        if !ok_donor || found_count != 1 {
            continue;
        }
        let mut n = donor_els.len();
        let worn_idx = if let Some(idx) = found_idx {
            for (i, e) in donor_els.iter().enumerate() {
                states.0[i] = *e;
            }
            idx
        } else if let Some(pe) = parent_worn {
            if n >= WAY2_MAX_STATES {
                continue;
            }
            for (i, e) in donor_els.iter().enumerate() {
                states.0[i] = *e;
            }
            states.0[n] = pe;
            let idx = n;
            n += 1;
            idx
        } else {
            continue;
        };
        let Some(worn_parsed) = Elem::parse(&states.0[worn_idx]) else { continue };
        if worn_parsed.drawable == 0 || worn_parsed.colour == 0 || worn_parsed.colour == picture_key {
            continue;
        }
        rec.0 = donor_raw;
        rec.0[0..4].copy_from_slice(&id.to_le_bytes());
        rec.0[8..12].copy_from_slice(&(n as u32).to_le_bytes());
        rec.0[0x0c..0x10].copy_from_slice(&(n as u32).to_le_bytes());
        states.0[worn_idx][0x10..0x18].copy_from_slice(&picture_key.to_le_bytes());
        state_count = n;
        donor_used = donor;
        break;
    }

    if donor_used == 0 {
        return if any_missing {
            defer(&mut st.way2, "no Way 2 donor eye item in table yet")
        } else {
            disable(&mut st.way2, "no compatible Way 2 donor eye item found".into())
        };
    }

    let states_ptr = states.0.as_ptr() as u64;
    rec.0[0x10..0x18].copy_from_slice(&states_ptr.to_le_bytes());

    if guarded(|| reserve(ty, 1)).is_err() {
        FAULT.store(true, Release);
        return disable(&mut st.way2, "fault in metaped Reserve".into());
    }
    match read_metaped_table(base) {
        Ok(h) if h.cap == hdr.cap && h.records == hdr.records => {}
        _ => return defer(&mut st.way2, "item table moved during Reserve"),
    }
    if guarded(|| add_fn(ty, rec.0.as_ptr())).is_err() {
        FAULT.store(true, Release);
        return disable(&mut st.way2, "fault in metaped Add".into());
    }

    // Readback verification (`own_eyes::check`): confirm game deep-copied the record and its states.
    let (live_raw, live_els) = match read_metaped_record(base, id) {
        Ok(Some((_, r, els))) => (r, els),
        _ => return disable(&mut st.way2, "cloned Way 2 eye item not found after Add".into()),
    };
    let Some(lr) = Rec::parse(&live_raw) else {
        return disable(&mut st.way2, "cloned Way 2 eye record short".into());
    };
    let Some(sr) = Rec::parse(&rec.0) else {
        return disable(&mut st.way2, "source Way 2 eye record short".into());
    };
    let states_ok = lr.elems != 0
        && lr.elems != donor_elems_ptr
        && lr.elems != states_ptr
        && live_els.len() == state_count
        && (0..state_count).all(|i| live_els[i][0..4] == states.0[i][0..4] && live_els[i][8..0x28] == states.0[i][8..0x28]);
    let rec_ok = lr.key == sr.key
        && lr.parent == sr.parent
        && lr.count as usize == state_count
        && lr.category == FACE_SLOT
        && lr.palette == sr.palette
        && lr.tint == sr.tint;
    if !rec_ok || !states_ok {
        return disable(&mut st.way2, "cloned Way 2 eye readback mismatch".into());
    }
    if !matches!(guarded(|| has_var(ty, id, BASE_EYE_VAR)), Ok(v) if v != 0) {
        return disable(&mut st.way2, "cloned Way 2 eye missing BASE_EYE_VAR".into());
    }
    if !way2_fits_collection(id) {
        return disable(&mut st.way2, "game rejected cloned Way 2 eye in test outfit collection".into());
    }

    if let Some(m) = st.way2.made.iter_mut().find(|m| m.id == id) {
        m.donor = donor_used;
        m.key = picture_key;
        m.load_gen = load_gen;
    } else {
        st.way2.made.push(Way2Made {
            id,
            donor: donor_used,
            key: picture_key,
            load_gen,
        });
    }
    st.way2.last_wait.clear();
    crate::log(&format!(
        "iris_native: cloned Jason Way 2 eye {id:08x} from donor {donor_used:08x} -> picture {picture_key:016x} ({state_count} states)"
    ));
    Some(id)
}

#[derive(Clone, Copy, Default)]
struct SeenJasonEye {
    valid: bool,
    own_head: bool,
    eyes: u32,
    item: u32,
}

fn seen_jason_eye(base: usize, ped: usize) -> SeenJasonEye {
    let mut out = SeenJasonEye::default();
    let Ok(ap) = ped_appearance(base, ped) else { return out };
    out.valid = true;
    for i in 0..ap.n {
        let item = mem::u32(ap.list + 272 * i + 16).unwrap_or(0);
        if item == JASON_OWN_HEAD {
            out.own_head = true;
        }
        if mem::u32(ap.list + 272 * i + 28).unwrap_or(0) == FACE_SLOT {
            out.eyes += 1;
            out.item = item;
        }
    }
    out
}

/// Single-piece streaming equip ported from Modmee 0.43.7 (`layer_equip_1021.inc`, GPL-3.0-or-later):
/// returns `1` accepted, `0` streaming in progress, `-1` refused/faulted.
fn equip_eye_piece(base: usize, ped: usize, ped_h: H, item: u32, first: bool) -> i32 {
    if !crate::preview_copy::exists(ped_h)
        || !site_ok(base, &S_BUILD_KEY)
        || !site_ok(base, &S_RESIDENT)
        || !site_ok(base, &S_REQUEST)
    {
        return -1;
    }
    let model_rec = ptr(ped + 0x20);
    let Some(marker) = (model_rec != 0).then(|| mem::u32(model_rec + REC_MARKER)).flatten() else {
        return -1;
    };
    let rig: u32 = u32::from(marker != 0 && marker != MALE_MARKER);

    #[repr(C, align(16))]
    #[derive(Clone, Copy, Default)]
    struct ItemKey {
        item: u32,
        variant: u32,
        flags: u32,
        pad: u32,
    }
    #[repr(C, align(16))]
    struct Origin([f32; 4]);
    #[repr(C, align(16))]
    struct Delegates([u64; 8]);

    let build_fn: extern "win64" fn(*mut ItemKey, u32, u32, u32) -> *mut ItemKey =
        unsafe { std::mem::transmute(base + S_BUILD_KEY.rva) };
    let ready_fn: extern "win64" fn(*const ItemKey) -> u8 =
        unsafe { std::mem::transmute(base + S_RESIDENT.rva) };
    let req_fn: extern "win64" fn(*mut ItemKey, *const ItemKey, u32, *const f32, *mut u64, *mut u64) -> *mut ItemKey =
        unsafe { std::mem::transmute(base + S_REQUEST.rva) };

    let mut key = ItemKey::default();
    let prep = guarded(|| {
        build_fn(&mut key, item, rig, BASE_EYE_VAR);
        if key.item != item || key.variant != BASE_EYE_VAR || (key.flags >> 24) != 0xFF {
            return -1i32;
        }
        key.flags = (key.flags & 0xff00_ffff) | 0x000f_0000;
        if ready_fn(&key) != 0 {
            return 1;
        }
        if first {
            let mut answer = ItemKey::default();
            let origin = Origin([0.0; 4]);
            let mut del = Delegates([0; 8]);
            let dp = del.0.as_mut_ptr();
            req_fn(&mut answer, &key, 0, origin.0.as_ptr(), dp, unsafe { dp.add(4) });
            if answer.item != key.item || answer.variant != key.variant || answer.flags != key.flags {
                return -1;
            }
        }
        0
    });
    match prep {
        Ok(1) => {}
        Ok(0) => return 0,
        Ok(_) => return -1,
        Err(_) => {
            FAULT.store(true, Release);
            return -1;
        }
    }
    let pair = u64::from(key.item) | (u64::from(key.variant) << 32);
    let args = [ped_h.0, ped_h.1, pair, u64::from(key.flags), 1];
    if crate::vise_link::invoke(NAT_APPLY_INVENTORY_ITEM_TO_PED, &args).is_some_and(|r| (r[0] & 0xFF) != 0) {
        1
    } else {
        -1
    }
}

fn ped_handle_for(base: usize, ped: usize, is_copy: bool) -> Option<H> {
    if is_copy {
        crate::preview_copy::active_copy(ped)
    } else if ptr(base + RVA_PLAYER_PED) == ped {
        crate::preview_copy::player()
    } else {
        None
    }
}

/// Drives Jason Way 2 donor eye swapping (and restoration to `0x9035_5d25` when cleared) for one actor.
fn way2_step_actor(
    st: &mut NativeState,
    base: usize,
    ped: usize,
    want: Option<(u64, Option<[u8; 3]>)>,
    is_copy: bool,
    load_gen: u64,
) {
    if ped == 0 || FAULT.load(Acquire) || !crate::script_host::on_script_turn() {
        return;
    }
    if crate::vise_link::save_loading(base)
        || crate::model_swap::busy()
        || crate::vise_link::cutscene_playing()
        || mem::u32(base + SIG_SAVE_STATE).unwrap_or(1) != 0
    {
        return;
    }
    let idx = usize::from(is_copy);
    if st.way2.bodies[idx].ped != ped || st.way2.bodies[idx].load_gen != load_gen {
        st.way2.bodies[idx] = Way2Body { ped, load_gen, ..Default::default() };
    }
    let now = Instant::now();
    let seen = seen_jason_eye(base, ped);
    if !seen.valid {
        return;
    }
    let wearing_synthetic = seen.eyes == 1 && crate::eye_save_guard::is_synthetic_eye(seen.item);
    let wearing_jason_own = seen.eyes == 1 && seen.item == JASON_EYE;
    let is_jason_eyes = wearing_synthetic || wearing_jason_own;

    // Advance an in-flight equip first.
    match st.way2.bodies[idx].step {
        Way2Step::Streaming { want: item_want, began } => {
            if let Some(h) = ped_handle_for(base, ped, is_copy) {
                match equip_eye_piece(base, ped, h, item_want, false) {
                    1 => st.way2.bodies[idx].step = Way2Step::Confirming { want: item_want, at: now },
                    0 if now.duration_since(began) < Duration::from_secs(6) => {}
                    _ => {
                        crate::log(&format!(
                            "iris_native: Jason Way 2 {} equip {item_want:08x} timed out/refused",
                            if is_copy { "copy" } else { "player" }
                        ));
                        st.way2.bodies[idx].step = Way2Step::Rest;
                    }
                }
            } else {
                st.way2.bodies[idx].step = Way2Step::Rest;
            }
            return;
        }
        Way2Step::Confirming { want: item_want, at } => {
            if seen.eyes == 1 && seen.item == item_want {
                crate::log(&format!(
                    "iris_native: Jason Way 2 {} now wearing eye item {item_want:08x}",
                    if is_copy { "copy" } else { "player" }
                ));
                if crate::eye_save_guard::is_synthetic_eye(item_want) {
                    st.way2.bodies[idx].backs.reset();
                }
                st.way2.bodies[idx].step = Way2Step::Rest;
            } else if now.duration_since(at) >= Duration::from_millis(2500) {
                st.way2.bodies[idx].step = Way2Step::Rest;
            }
            return;
        }
        Way2Step::Rest => {}
    }

    if wearing_jason_own {
        st.way2.bodies[idx].backs.is_on(now);
    }

    // Safety net: never leave Jason's own head without any eye piece for > 3 s.
    if seen.eyes == 0 && seen.own_head {
        let since = *st.way2.bodies[idx].bare_since.get_or_insert(now);
        if now.duration_since(since) >= Duration::from_secs(3) && st.way2.bodies[idx].backs.may(now) {
            if let Some(h) = ped_handle_for(base, ped, is_copy) {
                st.way2.bodies[idx].bare_since = None;
                st.way2.bodies[idx].backs.asked(now);
                let r = equip_eye_piece(base, ped, h, JASON_EYE, true);
                st.way2.bodies[idx].step = match r {
                    1 => Way2Step::Confirming { want: JASON_EYE, at: now },
                    0 => Way2Step::Streaming { want: JASON_EYE, began: now },
                    _ => Way2Step::Rest,
                };
            }
        }
        return;
    } else {
        st.way2.bodies[idx].bare_since = None;
    }

    let want_rgb = want.and_then(|(_, rgb)| rgb);
    let lease = if is_copy { &st.copy_lease } else { &st.player_lease };
    let ready_key = if is_jason_eyes
        && want_rgb.is_some()
        && lease.set
        && lease.rgb == want_rgb
        && lease.eye.ap.ped == ped
        && lease.load_gen == load_gen
        && lease.stock_key == JASON_OWN_MAP
    {
        lease.key
    } else {
        0
    };

    if ready_key != st.way2.bodies[idx].steady_key {
        st.way2.bodies[idx].steady_key = ready_key;
        st.way2.bodies[idx].steady_since = (ready_key != 0).then_some(now);
    }
    if ready_key != 0 && ready_key != st.way2.bodies[idx].last_key {
        st.way2.bodies[idx].last_key = ready_key;
        st.way2.bodies[idx].puts.reset();
    }

    // Decide desired eye item: restore `0x9035_5d25` when cleared, or equip synthetic donor eye when colour is ready.
    let settle = if is_copy { Duration::from_millis(150) } else { Duration::from_millis(600) };
    let target_item = if want_rgb.is_none() {
        if wearing_synthetic { Some(JASON_EYE) } else { None }
    } else if ready_key != 0
        && st.way2.bodies[idx].steady_since.is_some_and(|t| now.duration_since(t) >= settle)
        && (is_copy || !st.way2.bodies[idx].puts.over())
    {
        let syn_id = way2_ensure_item(st, base, ready_key, load_gen);
        match syn_id {
            Some(id) if seen.eyes == 1 && seen.item == id => {
                st.way2.bodies[idx].puts.is_on(now);
                None
            }
            Some(id) => Some(id),
            None => None,
        }
    } else {
        None
    };

    let Some(item_to_equip) = target_item else { return };
    let is_restore = item_to_equip == JASON_EYE;
    let may = if is_restore {
        st.way2.bodies[idx].backs.may(now)
    } else if is_copy {
        // Preview copy rebuilds outfits on every headwear/garment preview: allow brisk re-equip without
        // hitting the 3-round live-player cap.
        st.way2.bodies[idx].puts.next_at.is_none_or(|t| now >= t)
    } else {
        st.way2.bodies[idx].puts.may(now)
    };
    if !may {
        return;
    }
    let Some(h) = ped_handle_for(base, ped, is_copy) else { return };

    // Keep Jason's stock map bound before swapping away from his stock eye piece so restore is seamless.
    if !is_restore && st.way2.stock_binding == 0 {
        if let Some(b) = tex_bind(base, JASON_OWN_MAP) {
            st.way2.stock_binding = b;
        }
    }

    if is_restore {
        st.way2.bodies[idx].backs.asked(now);
    } else if is_copy {
        st.way2.bodies[idx].puts.next_at = Some(now + Duration::from_millis(250));
    } else {
        st.way2.bodies[idx].puts.asked(now);
    }
    match equip_eye_piece(base, ped, h, item_to_equip, true) {
        1 => st.way2.bodies[idx].step = Way2Step::Confirming { want: item_to_equip, at: now },
        0 => st.way2.bodies[idx].step = Way2Step::Streaming { want: item_to_equip, began: now },
        _ => {}
    }
}

// ----------------------------------------------------------------------------------------------- lease lifecycle

fn release_lease(base: usize, l: &mut Lease) {
    if l.binding != 0 {
        tex_unbind(base, l.binding);
    }
    if l.entry != 0 {
        tex_unwarm(base, l.entry);
    }
    *l = Lease::default();
}

fn reset_lease(base: usize, l: &mut Lease) {
    if l.entry == 0 {
        return;
    }
    if l.set && !FAULT.load(Acquire) {
        if let Ok((now, _, stock_e)) = scan_ped_eye(base, l.eye.ap.ped, l.entry, l.stock_entry) {
            if !crate::eye_save_guard::is_synthetic_eye(now.item)
                && l.eye.same_mats(&now)
                && stock_e == l.stock_entry
                && stock_e != 0
                && is_independent(base, &now)
            {
                for m in &now.m {
                    if m.entry == l.entry {
                        let _ = assign_material(base, m, l.entry, l.stock_entry);
                    }
                }
            }
        }
    }
    release_lease(base, l);
}

#[allow(clippy::too_many_arguments)]
fn step_actor(
    st: &mut NativeState,
    base: usize,
    ped: usize,
    want: Option<(u64, Option<[u8; 3]>)>,
    since: Option<Instant>,
    want_gen: u64,
    is_copy: bool,
    in_cutscene: bool,
    load_gen: u64,
) {
    let actor_idx = usize::from(is_copy);
    if st.seen_want_gen[actor_idx] != want_gen {
        st.seen_want_gen[actor_idx] = want_gen;
        st.again[actor_idx].reset();
    }
    let NativeState { pools, copy_lease, player_lease, again, .. } = st;
    let lease = if is_copy { copy_lease } else { player_lease };
    let kind = if is_copy { ActorKind::Copy } else { ActorKind::Player };
    step_lease(pools, lease, &mut again[actor_idx], base, ped, want, since, kind, in_cutscene, load_gen);
}

#[allow(clippy::too_many_arguments)]
fn step_lease(
    pools: &mut PoolCache,
    lease: &mut Lease,
    actor_again: &mut EyeAgain,
    base: usize,
    ped: usize,
    want: Option<(u64, Option<[u8; 3]>)>,
    since: Option<Instant>,
    kind: ActorKind,
    in_cutscene: bool,
    load_gen: u64,
) {
    let is_copy = kind == ActorKind::Copy;
    let now = Instant::now();

    if ped == 0 || FAULT.load(Acquire) {
        if let Some((model, Some(rgb))) = want {
            refuse(kind, model, rgb, if ped == 0 { "no ped" } else { "disabled after a fault" });
        }
        if lease.entry != 0 {
            reset_lease(base, lease);
        }
        return;
    }
    let Some((model, rgb_opt)) = want else { return };
    let Some(rgb) = rgb_opt else {
        if lease.entry != 0 {
            reset_lease(base, lease);
        }
        actor_again.reset();
        return;
    };

    // Stale load_gen lease: release immediately without touching dead peds.
    if lease.entry != 0 && lease.load_gen != load_gen {
        release_lease(base, lease);
    }

    // Already matching active lease: monitor / finish binding once resident
    let active_match =
        lease.entry != 0 && lease.model == model && lease.rgb == Some(rgb) && lease.eye.ap.ped == ped && lease.load_gen == load_gen;
    if active_match {
        if lease.next_check.is_some_and(|next| now < next) {
            return;
        }
        // Monitor preview copy more briskly (100 ms) so headwear/garment outfit rebuilds rebind custom eyes
        // immediately without flashing standard eyes.
        lease.next_check = Some(now + Duration::from_millis(if lease.set && !is_copy { 500 } else { 100 }));
        let scan_res = scan_ped_eye(base, ped, lease.entry, lease.stock_entry);
        let Ok((live, live_stock_key, stock_e)) = scan_res else {
            // 1.0 s grace window during staged outfit rebuilds on the same ped (even across `dh`/`tag` changes).
            if (lease.set || is_copy) && ped_appearance(base, ped).is_ok_and(|ap| ap.ped == lease.eye.ap.ped) {
                let until = *lease.missing_until.get_or_insert_with(|| now + MISSING_GRACE);
                if now < until {
                    lease.next_check = Some(now + Duration::from_millis(50));
                    return;
                }
            }
            let lost_key = lease.key;
            reset_lease(base, lease);
            record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
            return;
        };

        // Keep the existing colour during intermediate draw-builder frames where the new material has neither
        // the stock nor our texture bound yet (`missing_until` 1.0 s grace).
        let is_syn_live = crate::eye_save_guard::is_synthetic_eye(live.item);
        let same_stock = stock_e == lease.stock_entry || is_syn_live || (live_stock_key == lease.stock_key && stock_e != 0);
        if lease.set
            && !lease.eye.same_mats(&live)
            && live.ap.ped == lease.eye.ap.ped
            && !live.all_entry(lease.stock_entry)
            && !(stock_e != 0 && live.all_entry(stock_e))
            && !live.all_entry(lease.entry)
            && !is_syn_live
        {
            let until = *lease.missing_until.get_or_insert_with(|| now + MISSING_GRACE);
            if now < until {
                lease.next_check = Some(now + Duration::from_millis(35));
                return;
            }
        }

        if !lease.eye.same_mats(&live) {
            // Headwear/clothing previews rebuild the ped's appearance (`dh`/`tag` and material descriptors change
            // on the same ped). Hand off directly to the new descriptors without tearing down the warm texture
            // lease or charging exponential `EyeAgain` backoff, and rebind on this same tick.
            if live.ap.ped == lease.eye.ap.ped && same_stock {
                if !is_independent(base, &live) {
                    let until = *lease.missing_until.get_or_insert_with(|| now + MISSING_GRACE);
                    if now < until {
                        lease.next_check = Some(now + Duration::from_millis(50));
                        return;
                    }
                    let lost_key = lease.key;
                    reset_lease(base, lease);
                    record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
                    return;
                }
                lease.missing_until = None;
                lease.eye = live;
                if stock_e != 0 && !is_syn_live {
                    lease.stock_entry = stock_e;
                }
                if live.all_entry(lease.entry) {
                    lease.set = true;
                    actor_again.is_on(now);
                    return;
                }
                lease.set = false;
                lease.started = Some(now);
            } else {
                lease.missing_until = None;
                let lost_key = lease.key;
                reset_lease(base, lease);
                record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
                return;
            }
        } else {
            lease.missing_until = None;
            if lease.set {
                if live.all_entry(lease.entry) {
                    actor_again.is_on(now);
                    return;
                }
                // Headwear/garment rebuilds on `COPY_PED` or cutscene refreshes can reset the texture entry
                // back to stock inside the same material descriptor: rebind in place on this same tick.
                let stock_reset =
                    live.all_entry(lease.stock_entry) || (stock_e != 0 && live.all_entry(stock_e)) || is_syn_live;
                if (is_copy || in_cutscene) && same_stock && stock_reset && is_independent(base, &live) {
                    if stock_e != 0 && !is_syn_live {
                        lease.stock_entry = stock_e;
                    }
                    lease.set = false;
                    lease.started = Some(now);
                } else {
                    let lost_key = lease.key;
                    reset_lease(base, lease);
                    record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
                    return;
                }
            }
        }

        let ts = read_tex_state(base, lease.key);
        let mut applied_now = false;
        let ready_to_bind = ts.entry == lease.entry
            && ts.full_resident()
            && is_independent(base, &live)
            && (live.all_entry(lease.stock_entry) || (is_syn_live && live.all_entry(live.m[0].entry)));
        if ready_to_bind {
            let mut ok = true;
            for m in &live.m {
                if m.entry == lease.entry {
                    continue;
                }
                if !assign_material(base, m, m.entry, lease.entry) {
                    ok = false;
                    break;
                }
            }
            if ok {
                lease.set = true;
                applied_now = true;
                actor_again.is_on(now);
                crate::log(&format!(
                    "iris_native: {} applied #{:02x}{:02x}{:02x} key={:016x}",
                    kind.label(),
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    lease.key
                ));
            } else {
                let lost_key = lease.key;
                reset_lease(base, lease);
                record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
                return;
            }
        }
        if !applied_now && lease.started.is_some_and(|t| t.elapsed() > Duration::from_secs(5)) {
            let lost_key = lease.key;
            crate::log("iris_native: texture residency/independence timeout; scheduling retry");
            reset_lease(base, lease);
            record_transient_loss(actor_again, now, lost_key, kind, in_cutscene);
        }
        return;
    }

    // New colour / actor requested: check per-(actor, key) EyeAgain exponential backoff.
    if actor_again.is_blocked(now) {
        return;
    }
    let (probe_eye, probe_stock_map, _) = match scan_ped_eye(base, ped, lease.entry, lease.stock_entry) {
        Ok(v) => v,
        Err(why) => {
            record_transient_loss(actor_again, now, 0, kind, in_cutscene);
            return refuse(kind, model, rgb, &why);
        }
    };
    // Extra peds (partner / cutscene clones) only use NPC-safe Way 1 material swaps; Jason's stock eye item
    // ignores Way 1 diffuse overrides without Way 2 inventory equips, which we never invoke on non-player peds.
    if kind == ActorKind::Extra
        && probe_stock_map == JASON_OWN_MAP
        && !crate::eye_save_guard::is_synthetic_eye(probe_eye.item)
    {
        return;
    }
    let key = iris_bc7::key_for_model(model, probe_stock_map, rgb);
    actor_again.sync_key(key);
    if actor_again.is_blocked(now) {
        return;
    }
    let mounted = engine_find(base, key).unwrap_or(0) != 0;
    if FAULT.load(Acquire) {
        return;
    }
    // Debounce brand-new unmounted pool builds so wheel drags only mount the settled colour.
    if !mounted && since.is_some_and(|t| t.elapsed() < DEBOUNCE) {
        return;
    }
    static PREVIEW_CAP_LOGGED: AtomicBool = AtomicBool::new(false);
    if is_copy && !mounted && !crate::native_engine::can_mount_preview(false) {
        if !PREVIEW_CAP_LOGGED.swap(true, Relaxed) {
            crate::log("iris_native: preview mount cap reached; confirm to apply on player");
        }
        return;
    }
    if is_copy && !mounted {
        PREVIEW_CAP_LOGGED.store(false, Relaxed);
    }
    reset_lease(base, lease);
    let (eye, stock_map, stock_entry) = match scan_ped_eye(base, ped, 0, 0) {
        Ok(v) => v,
        Err(why) => {
            record_transient_loss(actor_again, now, key, kind, in_cutscene);
            return refuse(kind, model, rgb, &why);
        }
    };
    if let Err(why) = independence(base, &eye) {
        record_transient_loss(actor_again, now, key, kind, in_cutscene);
        return refuse(kind, model, rgb, &why);
    }
    let file = match ensure_pool_file(pools, stock_map, rgb, key, mounted) {
        Ok(p) => p,
        Err(why) => {
            crate::log(&format!("iris_native: pool build failed: {why}"));
            actor_again.lost(now, key);
            return;
        }
    };
    if !mounted {
        if let Err(why) = engine_load_pool(base, &file, key) {
            crate::log(&format!("iris_native: pool mount failed: {why}"));
            actor_again.lost(now, key);
            return;
        }
        if is_copy {
            crate::native_engine::note_preview_mount();
        } else if kind == ActorKind::Player {
            crate::native_engine::reset_preview_mounts();
        }
    }
    let Some(entry) = tex_warm(base, key) else {
        record_transient_loss(actor_again, now, key, kind, in_cutscene);
        return refuse(kind, model, rgb, "the recoloured eye map did not stream in");
    };
    let Some(binding) = tex_bind(base, key) else {
        tex_unwarm(base, entry);
        record_transient_loss(actor_again, now, key, kind, in_cutscene);
        return refuse(kind, model, rgb, "the recoloured eye map could not be bound");
    };
    *lease = Lease {
        model,
        eye,
        stock_key: stock_map,
        key,
        entry,
        binding,
        stock_entry,
        load_gen,
        rgb: Some(rgb),
        set: false,
        started: Some(now),
        next_check: Some(now + Duration::from_millis(80)),
        missing_until: None,
    };
}

/// Applies saved lead eye colours to non-player lead peds (partner lead, mirrors, and cutscene clones)
/// using NPC-safe Way 1 material swaps. Restricted strictly to `LUCIA_MODEL` and `JASON_MODEL`.
fn step_extras(st: &mut NativeState, base: usize, player_ped: usize, copy_ped: usize, in_cutscene: bool, load_gen: u64) {
    let now = Instant::now();
    // Immediately release any extra lease whose ped just became the active player or preview copy.
    if st.extras.iter().any(|e| e.ped == player_ped || e.ped == copy_ped) {
        let mut kept = Vec::with_capacity(st.extras.len());
        for mut e in std::mem::take(&mut st.extras) {
            if e.ped == player_ped || e.ped == copy_ped {
                release_lease(base, &mut e.lease);
            } else {
                kept.push(e);
            }
        }
        st.extras = kept;
        st.extras_scan_at = None;
    }

    let saved_lucia = crate::eye_colour::saved_colour(LUCIA_MODEL);
    let saved_jason = crate::eye_colour::saved_colour(JASON_MODEL);
    if saved_lucia.is_none() && saved_jason.is_none() {
        for mut e in std::mem::take(&mut st.extras) {
            reset_lease(base, &mut e.lease);
        }
        return;
    }

    if st.extras_scan_at.is_none_or(|t| now >= t) {
        st.extras_scan_at = Some(now + EXTRAS_SCAN_EVERY);
        let mut wanted: Vec<(usize, u64, [u8; 3])> = Vec::with_capacity(MAX_EXTRAS);
        for (model, rgb_opt) in [(LUCIA_MODEL, saved_lucia), (JASON_MODEL, saved_jason)] {
            let Some(rgb) = rgb_opt else { continue };
            for p in crate::preview_copy::peds_of_model(base, model) {
                if p == 0 || p == player_ped || p == copy_ped || crate::preview_copy::is_our_ped(p) {
                    continue;
                }
                if wanted.len() < MAX_EXTRAS && !wanted.iter().any(|w| w.0 == p) {
                    wanted.push((p, model, rgb));
                }
            }
        }
        let mut kept = Vec::with_capacity(wanted.len());
        for mut e in std::mem::take(&mut st.extras) {
            if let Some(&(_, m, rgb)) = wanted.iter().find(|w| w.0 == e.ped) {
                if e.model != m {
                    reset_lease(base, &mut e.lease);
                    e.again.reset();
                    e.model = m;
                }
                e.rgb = rgb;
                kept.push(e);
            } else {
                reset_lease(base, &mut e.lease);
            }
        }
        for (p, m, rgb) in wanted {
            if !kept.iter().any(|e| e.ped == p) {
                kept.push(ExtraActor {
                    ped: p,
                    model: m,
                    rgb,
                    lease: Lease::default(),
                    again: EyeAgain::default(),
                });
            }
        }
        st.extras = kept;
    }

    let NativeState { pools, extras, .. } = st;
    for e in extras.iter_mut() {
        step_lease(
            pools,
            &mut e.lease,
            &mut e.again,
            base,
            e.ped,
            Some((e.model, Some(e.rgb))),
            None,
            ActorKind::Extra,
            in_cutscene,
            load_gen,
        );
    }
}

// ----------------------------------------------------------------------------------------------- public API

/// Sets the desired eye colour for the preview copy (`is_preview = true`) or live player.
/// Locks only the lightweight `WANT` mutex so the UI thread never blocks on pool scans, BC7 recolouring, or game locks.
pub fn set_want(model: u64, rgb: Option<[u8; 3]>, is_preview: bool) {
    let mut w = WANT.lock().unwrap_or_else(|e| e.into_inner());
    let next = Some((model, rgb));
    if is_preview {
        if w.copy != next {
            w.copy = next;
            w.copy_since = Some(Instant::now());
            w.copy_gen = w.copy_gen.wrapping_add(1);
        }
    } else if w.player != next {
        w.player = next;
        w.player_since = Some(Instant::now());
        w.player_gen = w.player_gen.wrapping_add(1);
    }
}

/// Save-load teardown signal (lock-free): bumps `LOAD_GEN` and flags `tick()` to release stale leases and clear
/// transient retry backoff on the game's script thread.
pub fn on_save_load() {
    LOAD_GEN.fetch_add(1, AcqRel);
    PENDING_LOAD_RESET.store(true, Release);
}

/// Loader-lock safe atomic shutdown flag (called from DllMain `DLL_PROCESS_DETACH`).
pub(crate) fn mark_unloading() {
    UNLOADED.store(true, Release);
}

/// Script-thread tick: advances preview copy, live player, and partner/cutscene lead BC7 iris leases and Jason Way 2 eye swaps.
pub fn tick() {
    if UNLOADED.load(Acquire) || crate::stopping() || !available() || FAULT.load(Acquire) {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) || crate::model_swap::busy() {
        return;
    }
    let load_gen = LOAD_GEN.load(Acquire);
    let pending_reset = PENDING_LOAD_RESET.swap(false, AcqRel);

    let menu_open = crate::preview_copy::WANT.load(Relaxed);
    let now_ms = crate::preview_copy::now_ms();
    if !pending_reset && now_ms < NEXT_TICK_MS.load(Relaxed) {
        return;
    }
    NEXT_TICK_MS.store(now_ms + if menu_open { TICK_EVERY_MENU } else { TICK_EVERY }, Relaxed);
    crate::native_engine::poll_preview_menu(menu_open);

    // Snapshot UI wants briefly and release `WANT` before touching `STATE`, disk, or engine locks.
    let want = *WANT.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());

    if pending_reset {
        release_lease(base, &mut st.copy_lease);
        release_lease(base, &mut st.player_lease);
        for mut e in std::mem::take(&mut st.extras) {
            release_lease(base, &mut e.lease);
        }
        st.extras_scan_at = None;
        st.was_in_cutscene = false;
        if st.way2.stock_binding != 0 {
            tex_unbind(base, st.way2.stock_binding);
            st.way2.stock_binding = 0;
        }
        st.again = Default::default();
        st.way2.bodies = Default::default();
        st.way2.ask_after = None;
    }

    let in_cutscene = crate::vise_link::cutscene_playing();
    if in_cutscene != st.was_in_cutscene {
        st.extras_scan_at = None;
        if !in_cutscene {
            // Cutscene just ended: clear retry delays so player & partner eyes rebind immediately.
            st.again[0].reset();
            for e in &mut st.extras {
                e.again.reset();
            }
        }
        st.was_in_cutscene = in_cutscene;
    }

    let copy_ped = crate::preview_copy::COPY_PED.load(Acquire);
    step_actor(&mut st, base, copy_ped, want.copy, want.copy_since, want.copy_gen, true, in_cutscene, load_gen);
    way2_step_actor(&mut st, base, copy_ped, want.copy, true, load_gen);

    if !menu_open {
        let player_ped = ptr(base + RVA_PLAYER_PED);
        step_actor(&mut st, base, player_ped, want.player, want.player_since, want.player_gen, false, in_cutscene, load_gen);
        way2_step_actor(&mut st, base, player_ped, want.player, false, load_gen);
        step_extras(&mut st, base, player_ped, copy_ped, in_cutscene, load_gen);
    }
}

pub fn unload() {
    UNLOADED.store(true, Release);
    let base = crate::preview_copy::base();
    if base == 0 || FAULT.load(Acquire) {
        return;
    }
    if let Ok(mut st) = STATE.try_lock() {
        let mut c = std::mem::take(&mut st.copy_lease);
        let mut p = std::mem::take(&mut st.player_lease);
        let extras = std::mem::take(&mut st.extras);
        let sb = std::mem::replace(&mut st.way2.stock_binding, 0);
        drop(st);
        reset_lease(base, &mut c);
        reset_lease(base, &mut p);
        for mut e in extras {
            reset_lease(base, &mut e.lease);
        }
        if sb != 0 {
            tex_unbind(base, sb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_losses_during_copy_rebuilds_or_cutscenes_never_permanently_block() {
        let t0 = Instant::now();
        let mut copy_again = EyeAgain::default();
        let mut cut_again = EyeAgain::default();
        let mut live_again = EyeAgain::default();

        for i in 0..20u64 {
            let now = t0 + Duration::from_secs(i * 40);
            record_transient_loss(&mut copy_again, now, 0x1234, ActorKind::Copy, false);
            assert!(!copy_again.is_blocked(now + Duration::from_millis(200)), "copy must unblock after 150 ms");

            record_transient_loss(&mut cut_again, now, 0x1234, ActorKind::Player, true);
            assert!(!cut_again.is_blocked(now + Duration::from_millis(700)), "cutscene player must unblock after 600 ms");

            record_transient_loss(&mut live_again, now, 0x1234, ActorKind::Player, false);
        }
        // Outside cutscenes, normal player still locks out after 8 permanent failures until reset.
        assert!(live_again.is_blocked(t0 + Duration::from_secs(10_000)));
        live_again.reset();
        assert!(!live_again.is_blocked(t0 + Duration::from_secs(10_000)));
    }
}
