//! Native Windows/VODKA texture override: fur-mask zone colours, mask eye colours and stamps, and add-on custom BC7
//! patches, with no GPU hook. Same approach as `iris_native`, generalised: the stock texture is read from the game's
//! `.ttpf` pool file (read-only), recoloured by the shared pure code (`tex_pure`, the same source PengVIn draws
//! with), written as our own pool file under our own key, mounted through the engine, and the ped's material entries
//! that show the stock texture are swapped to ours (`native_engine`).
//!
//! Scope: the player and the preview copy only (a swap needs materials no other ped shares; `independence_of`
//! checks that and a shared material is left alone and logged). NPCs wearing the same mask keep the stock colours.
//! A texture that is in no ttdb pool file cannot be reached by this route (logged once, left untouched). Lead eye
//! colours are not drawn here: `iris_native` does them.
//!
//! Limit: the engine has no pool unmount and `native_engine::MAX_MOUNTS` (16, shared with `iris_native`) caps the
//! pools mounted per session, so colour edits are debounced and a colour that was mounted before is reused.
//!
//! Adapted from Modmee Character Editor v0.43.7 (`iris_live.inc`, `iris_surface.inc`, `core/eye_again.hpp`,
//! GPL-3.0-or-later, <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use cac_body_pure::ttpf_tex;

use crate::native_engine::*;
use crate::tex_pure::blocks::{self, CustomBand, CustomBc7PatchFn, CustomPatch};
use crate::tex_pure::recolour::{self, Colours, EyeStyle, Kind, Mask};

/// Wait before a changed colour is built, so a slider drag builds (and mounts) its last value only.
const DEBOUNCE: Duration = Duration::from_millis(350);
/// Wait for a mounted texture to become fully resident before giving up on it.
const RESIDENCY: Duration = Duration::from_secs(5);
const TICK_EVERY: Duration = Duration::from_millis(200);
/// Bounded exponential retry backoff (Modmee 0.43.7 `EyeAgain` cadence) for transient mount/residency errors.
const RETRY_PAUSES_MS: [u64; 8] = [150, 600, 1500, 3000, 6000, 12000, 20000, 30000];

static ON: AtomicBool = AtomicBool::new(false);
static PENDING_LOAD_RESET: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Want {
    colours: Colours,
    since: Instant,
}

#[derive(Clone, Copy)]
struct Custom {
    mask: &'static Mask,
    band: CustomBand,
}

enum Built {
    Pending,
    /// The colours change no block: the stock texture stays.
    Stock,
    Ready(PathBuf),
    Failed,
}

struct Variant {
    name: u64,
    stock_entry: usize,
    entry: usize,
    binding: usize,
    started: Instant,
}

#[derive(Clone, Copy)]
struct KeyRetry {
    name: u64,
    tries: usize,
    next_at: Option<Instant>,
}

impl KeyRetry {
    fn is_blocked(&self, now: Instant) -> bool {
        self.tries >= RETRY_PAUSES_MS.len() || self.next_at.is_some_and(|t| now < t)
    }

    fn record_failure(&mut self, now: Instant) {
        if self.tries < RETRY_PAUSES_MS.len() {
            self.next_at = Some(now + Duration::from_millis(RETRY_PAUSES_MS[self.tries]));
            self.tries += 1;
        } else {
            self.next_at = None;
        }
    }
}

/// Lightweight UI-side state separated from `STATE` so UI calls (`set_mask_colours_styled`,
/// `register_custom_bc7`, `bump_custom_bc7`) never block on `find_texture_pools()` or engine locks.
#[derive(Default)]
struct WantState {
    wanted: HashMap<u64, Want>,
    custom: HashMap<u64, Custom>,
    changed: Vec<u64>,
}

#[derive(Default)]
struct State {
    /// Pool key (content hash) of each build, shared with the build threads.
    built: Arc<Mutex<HashMap<u64, Built>>>,
    variants: HashMap<u64, Variant>,
    pools: Option<Arc<Vec<PathBuf>>>,
    next: Option<Instant>,
    said: HashMap<String, String>,
    retries: HashMap<u64, KeyRetry>,
}

static WANT: LazyLock<Mutex<WantState>> = LazyLock::new(|| Mutex::new(WantState::default()));
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn lock_want() -> std::sync::MutexGuard<'static, WantState> {
    WANT.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Logs `what` once per state change of `who` (the last line said for `who` is remembered).
fn say(st: &mut State, who: String, what: String) {
    if st.said.get(&who) != Some(&what) {
        crate::log(&format!("tex_native: {who}: {what}"));
        st.said.insert(who, what);
    }
}

// ----------------------------------------------------------------------------------------------- pure helpers

/// A stable salt of the wanted colours: the pool key of a build is `ttpf_tex::key_for(stock name, salt)`.
fn salt_of(c: &Colours) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut put = |b: u8| {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for z in c.zones.iter().chain(std::iter::once(&c.eye)) {
        match z {
            Some(rgb) => {
                put(1);
                rgb.iter().for_each(|&b| put(b));
            }
            None => put(0),
        }
    }
    put(c.eye_style as u8);
    c.custom_gen.to_le_bytes().iter().for_each(|&b| put(b));
    h
}

fn is_empty(c: &Colours, custom: bool) -> bool {
    !custom && c.zones.iter().all(Option::is_none) && c.eye.is_none() && c.eye_style == EyeStyle::Default
}

/// The mask a name draws into: a fur mask (or the painted-eye cat and fox) or a registered custom BC7 texture.
/// Lead eye textures are not ours (`iris_native`).
fn mask_of(custom: &HashMap<u64, Custom>, name: u64) -> Option<&'static Mask> {
    match recolour::target_of_name(name) {
        Some(m) if m.kind == Kind::FurMask => Some(m),
        Some(_) => None,
        None => custom.get(&name).map(|c| c.mask),
    }
}

// ----------------------------------------------------------------------------------------------- API (platform::tex)

pub fn set_enabled(on: bool) {
    ON.store(on, Release);
}

/// Save-load teardown signal (lock-free): `tick()` releases stale variants and clears retry backoff on the script thread.
pub fn on_save_load() {
    PENDING_LOAD_RESET.store(true, Release);
}

/// The backend is on and the game build is supported (1.0.2.1) and has not faulted.
pub fn enabled() -> bool {
    ON.load(Acquire) && available()
}

/// Sets zone colours, eye colour and eye stamp for the mask `name_hash`; gives whether they changed. All `None` clears.
pub fn set_mask_colours_styled(name_hash: u64, zones: [Option<[u8; 3]>; crate::mask_texture::ZONES], eye: Option<[u8; 3]>, style: u8) -> bool {
    if !enabled() {
        return false;
    }
    let mut w = lock_want();
    if mask_of(&w.custom, name_hash).is_none() {
        return false;
    }
    let colours = Colours { zones, eye, eye_style: EyeStyle::from_u8(style), custom_gen: 0 };
    let before = w.wanted.get(&name_hash).map_or(Colours::default(), |x| x.colours);
    if before == colours {
        return false;
    }
    w.wanted.insert(name_hash, Want { colours, since: Instant::now() });
    if !w.changed.contains(&name_hash) {
        w.changed.push(name_hash);
    }
    true
}

/// An add-on's BC7 patch for the texture `name_hash`, drawn between `v_min` and `v_max` (UV rows).
pub fn register_custom_bc7(name_hash: u64, v_min: f32, v_max: f32, patch: CustomBc7PatchFn, user_data: usize) {
    let v_min = v_min.clamp(0.0, 1.0);
    let v_max = v_max.clamp(v_min, 1.0);
    let band = CustomBand { v_min, v_max, patch, user_data };
    let mut w = lock_want();
    if let Some(c) = w.custom.get_mut(&name_hash) {
        c.band = band;
        if !w.changed.contains(&name_hash) {
            w.changed.push(name_hash);
        }
        return;
    }
    let mask: &'static Mask = Box::leak(Box::new(Mask {
        item: 0,
        name_hash,
        label: "custom BC7",
        kind: Kind::CustomBc7,
        dxgi: 99,
        zones: recolour::Zones::None,
        eye: None,
        default_stamp: None,
    }));
    w.custom.insert(name_hash, Custom { mask, band });
    w.wanted.entry(name_hash).or_insert(Want { colours: Colours::default(), since: Instant::now() });
    if !w.changed.contains(&name_hash) {
        w.changed.push(name_hash);
    }
    crate::log(&format!("tex_native: add-on BC7 patch registered for {name_hash:016x} rows {v_min:.2}..{v_max:.2}"));
}

/// Redraws an add-on's patched texture: false when the backend is off or `name_hash` is not registered.
pub fn bump_custom_bc7(name_hash: u64) -> bool {
    if !enabled() {
        return false;
    }
    let mut w = lock_want();
    if !w.custom.contains_key(&name_hash) {
        return false;
    }
    let entry = w.wanted.entry(name_hash).or_insert(Want { colours: Colours::default(), since: Instant::now() });
    entry.colours.custom_gen = entry.colours.custom_gen.wrapping_add(1).max(1);
    entry.since = Instant::now();
    if !w.changed.contains(&name_hash) {
        w.changed.push(name_hash);
    }
    true
}

// ----------------------------------------------------------------------------------------------- build (worker thread)

struct GuardedBand(CustomBand);

impl CustomPatch for GuardedBand {
    fn band(&self) -> (f32, f32) {
        CustomPatch::band(&self.0)
    }

    fn patch(&self, rgba: *mut u8, w: usize, h: usize, y0: usize, uv_w: usize, uv_h: usize, name_hash: u64) -> bool {
        // Gate add-on BC7 callbacks on live backend state and process shutdown so unload never enters foreign code.
        if !ON.load(Acquire) || crate::stopping() {
            return false;
        }
        crate::guard::guarded(|| CustomPatch::patch(&self.0, rgba, w, h, y0, uv_w, uv_h, name_hash)).unwrap_or(false)
    }
}

struct Job {
    name: u64,
    key: u64,
    mask: &'static Mask,
    colours: Colours,
    band: Option<CustomBand>,
    pools: Arc<Vec<PathBuf>>,
    dir: PathBuf,
}

fn build(job: &Job) -> Result<Option<PathBuf>, String> {
    if !ON.load(Acquire) || crate::stopping() {
        return Err("backend stopping".into());
    }
    let mut rec = None;
    for p in job.pools.iter() {
        if !ON.load(Acquire) || crate::stopping() {
            return Err("backend stopping".into());
        }
        let Ok(mut f) = File::open(p) else { continue };
        match ttpf_tex::load_tex(|off, dst| read_file_at(&mut f, off, dst), job.name) {
            Ok(r) => {
                rec = Some(r);
                break;
            }
            Err(e) if e == "key not in this pool" => continue,
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    if !ON.load(Acquire) || crate::stopping() {
        return Err("backend stopping".into());
    }
    let mut rec = rec.ok_or_else(|| format!("texture {:016x} is in none of the {} pool files", job.name, job.pools.len()))?;
    let guarded_band = job.band.map(GuardedBand);
    let Some(data) = blocks::recolour_pool_texture(
        job.mask,
        &job.colours,
        &rec.data,
        guarded_band.as_ref().map(|b| b as &dyn blocks::CustomPatch),
        2,
    )? else {
        return Ok(None);
    };
    if !ON.load(Acquire) || crate::stopping() {
        return Err("backend stopping".into());
    }
    rec.data = data;
    let pool = ttpf_tex::build_pool(&rec, job.key).ok_or_else(|| "build_pool failed".to_string())?;
    let _ = fs::create_dir_all(&job.dir);
    let out = job.dir.join(format!("{:016x}.ttpf", job.key));
    if fs::read(&out).is_ok_and(|e| e == pool) {
        return Ok(Some(out));
    }
    let tmp = job.dir.join(format!("{:016x}.ttpf.tmp", job.key));
    fs::write(&tmp, &pool).map_err(|e| format!("write tmp: {e}"))?;
    fs::rename(&tmp, &out).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename pool: {e}")
    })?;
    Ok(Some(out))
}

// ----------------------------------------------------------------------------------------------- tick

/// What a name should show now.
enum Desired {
    Stock,
    Key(u64),
    /// Built or building: leave the materials as they are.
    Wait,
}

fn note_retry_failure(st: &mut State, key: u64, name: u64) {
    let now = Instant::now();
    st.retries
        .entry(key)
        .or_insert(KeyRetry { name, tries: 0, next_at: None })
        .record_failure(now);
}

/// Starts the build for `name`'s colours when due and says what it should show.
fn plan(st: &mut State, wanted: &HashMap<u64, Want>, custom_map: &HashMap<u64, Custom>, name: u64) -> Desired {
    let Some(mask) = mask_of(custom_map, name) else { return Desired::Stock };
    let custom = mask.kind == Kind::CustomBc7;
    let Some(w) = wanted.get(&name) else { return Desired::Stock };
    let (colours, since) = (w.colours, w.since);
    if is_empty(&colours, custom) {
        return Desired::Stock;
    }
    let key = ttpf_tex::key_for(name, salt_of(&colours));
    if st.retries.get(&key).is_some_and(|r| r.is_blocked(Instant::now())) {
        return Desired::Stock;
    }
    let mut built = st.built.lock().unwrap_or_else(|e| e.into_inner());
    match built.get(&key) {
        Some(Built::Stock) => return Desired::Stock,
        Some(Built::Ready(_)) => return Desired::Key(key),
        Some(Built::Pending) => return Desired::Wait,
        Some(Built::Failed) => return Desired::Stock,
        None => {}
    }
    if since.elapsed() < DEBOUNCE {
        return Desired::Wait;
    }
    let Some(dir) = crate::beside("villain_wear_tex") else { return Desired::Stock };
    let pools = st.pools.get_or_insert_with(|| {
        let p = find_texture_pools();
        crate::log(&format!("tex_native: found {} texture pool files", p.len()));
        Arc::new(p)
    });
    if pools.is_empty() {
        built.insert(key, Built::Failed);
        return Desired::Stock;
    }
    built.insert(key, Built::Pending);
    drop(built);
    let job = Job {
        name,
        key,
        mask,
        colours,
        band: custom_map.get(&name).map(|c| c.band),
        pools: pools.clone(),
        dir,
    };
    let shared = st.built.clone();
    let spawned = std::thread::Builder::new().name("vw-tex-build".into()).spawn(move || {
        if !ON.load(Acquire) || crate::stopping() {
            return;
        }
        let t = Instant::now();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(&job))).unwrap_or_else(|_| Err("panic".into()));
        let ms = t.elapsed().as_millis();
        let mut b = shared.lock().unwrap_or_else(|e| e.into_inner());
        match res {
            Ok(Some(p)) => {
                crate::log(&format!("tex_native: built {:016x} for {:016x} in {ms} ms", job.key, job.name));
                b.insert(job.key, Built::Ready(p));
            }
            Ok(None) => {
                b.insert(job.key, Built::Stock);
            }
            Err(e) => {
                if ON.load(Acquire) && !crate::stopping() {
                    crate::log(&format!("tex_native: build of {:016x} failed: {e}", job.name));
                }
                b.insert(job.key, Built::Failed);
            }
        }
    });
    if spawned.is_err() {
        st.built.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Built::Failed);
    }
    Desired::Wait
}

/// Mounts, warms and binds the variant `key` of `name` (once); gives its entry once it is fully resident.
fn variant_ready(st: &mut State, base: usize, name: u64, stock_entry: usize, key: u64, is_copy: bool) -> Option<usize> {
    if st.retries.get(&key).is_some_and(|r| r.is_blocked(Instant::now())) {
        return None;
    }
    if !st.variants.contains_key(&key) {
        let file = match st.built.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            Some(Built::Ready(p)) => p.clone(),
            _ => return None,
        };
        let mounted = engine_find(base, key).unwrap_or(0) != 0;
        if FAULT.load(Acquire) {
            return None;
        }
        if !mounted {
            if is_copy && !crate::native_engine::can_mount_preview(false) {
                say(st, "preview_cap".to_string(), "preview mount cap reached; confirm to apply on player".to_string());
                return None;
            }
            if let Err(why) = engine_load_pool(base, &file, key) {
                crate::log(&format!("tex_native: pool mount for {name:016x} failed: {why}"));
                note_retry_failure(st, key, name);
                return None;
            }
            if is_copy {
                crate::native_engine::note_preview_mount();
            } else {
                crate::native_engine::reset_preview_mounts();
            }
        }
        let Some(entry) = tex_warm(base, key) else {
            note_retry_failure(st, key, name);
            return None;
        };
        let Some(binding) = tex_bind(base, key) else {
            tex_unwarm(base, entry);
            note_retry_failure(st, key, name);
            return None;
        };
        st.variants.insert(key, Variant { name, stock_entry, entry, binding, started: Instant::now() });
    }
    let v = st.variants.get(&key)?;
    let ts = read_tex_state(base, key);
    if ts.entry == v.entry && ts.full_resident() {
        let entry = v.entry;
        st.retries.remove(&key);
        return Some(entry);
    }
    if v.started.elapsed() > RESIDENCY {
        let name = v.name;
        crate::log(&format!("tex_native: texture residency timeout for {name:016x}; will retry with backoff"));
        drop_variant(st, base, key);
        note_retry_failure(st, key, name);
    }
    None
}

fn drop_variant(st: &mut State, base: usize, key: u64) {
    if let Some(v) = st.variants.remove(&key) {
        tex_unbind(base, v.binding);
        tex_unwarm(base, v.entry);
    }
}

/// Script-thread tick: builds due textures and keeps the player's and the preview copy's materials on them.
pub fn tick() {
    if !enabled() || crate::stopping() {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) || crate::model_swap::busy() {
        return;
    }
    let mut st = lock();
    if PENDING_LOAD_RESET.swap(false, AcqRel) {
        let live_keys: Vec<u64> = st.variants.keys().copied().collect();
        for k in live_keys {
            drop_variant(&mut st, base, k);
        }
        st.retries.clear();
        st.said.clear();
        st.next = None;
        if let Ok(mut b) = st.built.lock() {
            b.retain(|_, v| !matches!(v, Built::Failed));
        }
    }
    if st.next.is_some_and(|t| Instant::now() < t) {
        return;
    }
    st.next = Some(Instant::now() + TICK_EVERY);
    let menu_open = crate::preview_copy::WANT.load(Relaxed);
    crate::native_engine::poll_preview_menu(menu_open);

    // Snapshot UI wants briefly so `WANT` is never held across pool discovery or engine locks.
    let (wanted, custom_map, changed) = {
        let mut w = lock_want();
        let changed = std::mem::take(&mut w.changed);
        (w.wanted.clone(), w.custom.clone(), changed)
    };
    if !changed.is_empty() {
        st.retries.retain(|_, r| !changed.contains(&r.name));
        if let Ok(mut b) = st.built.lock() {
            b.retain(|_, v| !matches!(v, Built::Failed));
        }
    }

    // names that matter now: wanted, or still showing a variant
    let mut names: Vec<u64> = wanted.keys().copied().collect();
    for v in st.variants.values() {
        if !names.contains(&v.name) {
            names.push(v.name);
        }
    }
    if names.is_empty() {
        return;
    }
    names.sort_unstable();
    let desired: Vec<Desired> = names.iter().map(|&n| plan(&mut st, &wanted, &custom_map, n)).collect();
    // Skip engine texture lookups and ped material scans completely when no variant is live and no build is ready
    // to apply (prevents 20-31 ms script-thread stalls every 200 ms after close when pool files are absent/failed).
    if st.variants.is_empty() && !desired.iter().any(|d| matches!(d, Desired::Key(_))) {
        return;
    }
    let stock: Vec<usize> = names.iter().map(|&n| read_tex_state(base, n).entry).collect();
    if FAULT.load(Acquire) {
        return;
    }

    // scan slots: the stock entries, then the entries of the live variants
    let keys: Vec<u64> = st.variants.keys().copied().collect();
    let mut entries = stock.clone();
    entries.extend(keys.iter().map(|k| st.variants[k].entry));
    if entries.iter().all(|&e| e == 0) {
        return;
    }
    let mut actors = vec![("copy", crate::preview_copy::COPY_PED.load(Acquire))];
    if !menu_open {
        actors.push(("player", ptr(base + RVA_PLAYER_PED)));
    }
    let mut used: HashSet<u64> = HashSet::new();
    for (who, ped) in actors {
        if ped == 0 {
            continue;
        }
        let (ap, found) = match materials_on(base, ped, &entries) {
            Ok(v) => v,
            Err(_) => continue,
        };
        // (material, slot, from entry, to entry, name) swaps this actor needs
        let mut swaps: Vec<(Material, u32, usize, usize, u64)> = Vec::new();
        for (at, slot, m) in found {
            let (name_ix, cur_key) = if at < names.len() {
                (at, None)
            } else {
                let k = keys[at - names.len()];
                let Some(vname) = st.variants.get(&k).map(|v| v.name) else { continue };
                let Some(ix) = names.iter().position(|&n| n == vname) else { continue };
                (ix, Some(k))
            };
            if let Some(k) = cur_key {
                used.insert(k);
            }
            let name = names[name_ix];
            let target = match desired[name_ix] {
                Desired::Wait => continue,
                Desired::Stock => (None, stock[name_ix]),
                Desired::Key(k) => {
                    if cur_key == Some(k) {
                        continue;
                    }
                    match variant_ready(&mut st, base, name, stock[name_ix], k, who == "copy") {
                        Some(e) => (Some(k), e),
                        None => continue,
                    }
                }
            };
            if target.0.is_none() && cur_key.is_none() {
                continue; // already stock
            }
            if target.1 == 0 || target.1 == m.entry {
                continue;
            }
            swaps.push((m, slot, m.entry, target.1, name));
            if let Some(k) = target.0 {
                used.insert(k);
            }
        }
        if swaps.is_empty() {
            continue;
        }
        // Check isolation per `(name, slot)` group so one shared material (like M9 `1_3:1142`)
        // does not abort independent swaps on the same actor.
        let mut groups: Vec<(u64, u32, Vec<usize>)> = Vec::new();
        for (idx, s) in swaps.iter().enumerate() {
            if let Some(g) = groups.iter_mut().find(|g| g.0 == s.4 && g.1 == s.1) {
                g.2.push(idx);
            } else {
                groups.push((s.4, s.1, vec![idx]));
            }
        }
        for (name, slot, idxs) in groups {
            let mats: Vec<Material> = idxs.iter().map(|&i| swaps[i].0).collect();
            let slots: &[u32] = if slot != 0 { std::slice::from_ref(&slot) } else { &[] };
            if let Err(why) = independence_of(base, &ap, &mats, slots) {
                say(&mut st, format!("{who} {name:016x}"), format!("not applied: {why}"));
                continue;
            }
            for i in idxs {
                let (m, _, from, to, name) = swaps[i];
                if assign_material(base, &m, from, to) {
                    say(&mut st, format!("{who} {name:016x}"), format!("applied (entry {from:#x} -> {to:#x})"));
                } else {
                    say(&mut st, format!("{who} {name:016x}"), "material swap refused".to_string());
                }
            }
            if FAULT.load(Acquire) {
                crate::log("tex_native: engine fault; native textures are off until restart");
                return;
            }
        }
    }

    // a variant nothing shows and nothing wants any more gives its residency back (its pool stays mounted)
    let wanted_keys: HashSet<u64> = desired.iter().filter_map(|d| if let Desired::Key(k) = d { Some(*k) } else { None }).collect();
    for k in keys {
        if !used.contains(&k) && !wanted_keys.contains(&k) {
            drop_variant(&mut st, base, k);
        }
    }
}

/// Puts the stock textures back on every material we swapped and releases the variants (the DLL unloads).
pub fn unload() {
    ON.store(false, Release);
    let base = crate::preview_copy::base();
    if base == 0 || FAULT.load(Acquire) {
        return;
    }
    let Ok(mut st) = STATE.try_lock() else { return };
    let keys: Vec<u64> = st.variants.keys().copied().collect();
    if keys.is_empty() {
        return;
    }
    let mut entries: Vec<usize> = keys.iter().map(|k| st.variants[k].stock_entry).collect();
    entries.extend(keys.iter().map(|k| st.variants[k].entry));
    let n = keys.len();
    let mut actors = vec![crate::preview_copy::COPY_PED.load(Acquire)];
    actors.push(ptr(base + RVA_PLAYER_PED));
    for ped in actors.into_iter().filter(|&p| p != 0) {
        let Ok((ap, found)) = materials_on(base, ped, &entries[n..]) else { continue };
        let mut groups: Vec<(usize, u32, Vec<Material>)> = Vec::new();
        for (at, slot, m) in found {
            if let Some(g) = groups.iter_mut().find(|g| g.0 == at && g.1 == slot) {
                g.2.push(m);
            } else {
                groups.push((at, slot, vec![m]));
            }
        }
        for (at, slot, mats) in groups {
            let slots: &[u32] = if slot != 0 { std::slice::from_ref(&slot) } else { &[] };
            if mats.is_empty() || independence_of(base, &ap, &mats, slots).is_err() {
                continue;
            }
            for m in mats {
                let _ = assign_material(base, &m, m.entry, entries[at]);
            }
        }
    }
    for k in keys {
        drop_variant(&mut st, base, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salt_differs_by_every_field() {
        let base = Colours::default();
        let mut seen = HashSet::new();
        seen.insert(salt_of(&base));
        let mut a = base;
        a.zones[0] = Some([1, 2, 3]);
        let mut b = base;
        b.zones[1] = Some([1, 2, 3]);
        let mut c = base;
        c.eye = Some([1, 2, 3]);
        let mut d = base;
        d.eye_style = EyeStyle::Heart;
        let mut e = base;
        e.custom_gen = 1;
        for x in [a, b, c, d, e] {
            assert!(seen.insert(salt_of(&x)), "{x:?}");
        }
        assert_eq!(salt_of(&a), salt_of(&a));
    }

    #[test]
    fn empty_colours_mean_stock_but_a_custom_patch_never_does() {
        let c = Colours::default();
        assert!(is_empty(&c, false));
        assert!(!is_empty(&c, true));
        let mut s = c;
        s.eye_style = EyeStyle::Star;
        assert!(!is_empty(&s, false));
    }
}
