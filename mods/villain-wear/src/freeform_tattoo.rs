//! Freeform Tattoos runtime (Nosee Ink GPL-3.0 port for Villain Wear).
//!
//! Ported from Nosee Ink 0.3.10 (`source/plugin/{deri,oyun,oyun_deseni,kullanici}.h` and
//! `source/plugin/nosee_ink.cpp`) — GPL-3.0, NoseeMods <https://github.com/NoseeMods/nosee-ink>.
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.
//!
//! Architecture:
//! - Hooks the game's skin-decoration baker (`S_PICTURE`, `S_LIST`, `S_BUILD`, `S_LEVEL`) via
//!   `hook::join_chain` (PengVIn) or `hook::hook_entry_detour_chainable` (Windows / fallback).
//!   Never touches `S_POSE` (owned by `face_sculpt.rs`).
//! - Zero custom `.ttpf` mount: copies each template preset's own stock texture hash (`layer + 0x08`)
//!   so the baker creates valid texture references which `h_picture` intercepts and redirects to our
//!   live `R8G8B8A8_UNORM` textures created via `S_TEXTURE`.
//! - Rebakes both `PLAYER_PED` (confirmed `worn` tattoos) and `COPY_PED` (live `kept` + `editing`
//!   preview), plus the unplayed lead's world ped (`OTHER`), while excluding `PARLOR_PED` (`cs_mandy`).
//! - Background worker (`vw-freeform-ink`) builds/loads `<data_dir>/villain-wear-body-uv.bin`,
//!   indexes `.ttpf` pools for stock tattoos discovered dynamically from `D_DECOR`, watches
//!   `<data_dir>/tattoos/User/` for PNG/BMP/TGA custom designs, applies geodesic move/rotate/jump
//!   requests, and rasterizes 1024 draft / 2048 fine skin UV sheets.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cac_body_pure::freeform_assets::{
    self as fa, TattooRecipe, TtpfIndex, build_body_uv_bin, decode_image_rgba,
};
use cac_body_pure::freeform_tattoo::{
    self as ft, CATS, DRAFT_SIZE, DesignEntry, FINE_SIZE, InkInfo, JASON, LUCIA, Mask,
    Mesh, PART_COUNT, PaintLook, PlacedTattoo, Sheet, UvMap, convert_rgba_to_tattoo,
    find_inks, paint, recolor_mask, tint_any,
};

use crate::hook::{self, Patch};
use crate::preview_copy::{base as game_base, now_ms};

/// Master config switch (`freeform_tattoos = on|off`, default on).
pub static ENABLED: AtomicBool = AtomicBool::new(true);

static UNLOADING: AtomicBool = AtomicBool::new(false);
static HOOKED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicU32 = AtomicU32::new(0);
static FAULTS: AtomicU32 = AtomicU32::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);

struct BusyGuard;
impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, AcqRel);
    }
}

// ----------------------------------------------------------------------------------------------- 1.0.2.1 RVAs & prologues

struct HookSite {
    rva: usize,
    /// Full 16-byte signature for build verification.
    sig: [u8; 16],
    /// Exact instruction-aligned prologue length (>= 5, no RIP-relative instructions) for detouring.
    prologue_len: usize,
    name: &'static str,
}

const S_PICTURE: HookSite = HookSite {
    rva: 0x053E_1140,
    // sub rsp, 0x28 (4); test ecx, 0x1fffffff (6); je +0x8e (6 -> RIP-relative, NOT copied!)
    sig: [0x48, 0x83, 0xEC, 0x28, 0xF7, 0xC1, 0xFF, 0xFF, 0xFF, 0x1F, 0x0F, 0x84, 0x8E, 0x00, 0x00, 0x00],
    prologue_len: 10,
    name: "freeform_picture",
};
const S_LIST: HookSite = HookSite {
    rva: 0x054E_44A0,
    // 8 pushes (12 bytes); sub rsp, 0x78 (7 bytes -> 12 is exact instruction boundary)
    sig: [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x78],
    prologue_len: 12,
    name: "freeform_list",
};
const S_BUILD: HookSite = HookSite {
    rva: 0x0374_5230,
    // 8 pushes (12 bytes); sub rsp, 0xe8 (7 bytes -> 12 is exact instruction boundary)
    sig: [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xE8],
    prologue_len: 12,
    name: "freeform_build",
};
const S_LEVEL: HookSite = HookSite {
    rva: 0x00CF_B550,
    // 6 pushes (9 bytes) + sub rsp, 0x38 (4 bytes) = 13 bytes exact instruction boundary
    sig: [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x83, 0xB9, 0x24],
    prologue_len: 13,
    name: "freeform_level",
};

struct CallSite {
    rva: usize,
    sig: [u8; 16],
}

const S_TEXTURE: CallSite = CallSite {
    rva: 0x0034_BEB0,
    sig: [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x68],
};
const S_LETGO: CallSite = CallSite {
    rva: 0x04FB_0380,
    sig: [0x56, 0x48, 0x83, 0xEC, 0x20, 0x66, 0xB8, 0xFF, 0xFF, 0x66, 0xF0, 0x0F, 0xC1, 0x41, 0x46, 0x0F],
};
const S_BAKE: CallSite = CallSite {
    rva: 0x00FE_A940,
    sig: [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xB8],
};
const S_APPLY: CallSite = CallSite {
    rva: 0x0374_4050,
    sig: [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xD8],
};
const S_OWNER: CallSite = CallSite {
    rva: 0x054C_B640,
    sig: [0x48, 0x83, 0xC1, 0x18, 0xBA, 0x0A, 0x00, 0x00, 0x00, 0xE9, 0x82, 0x4F, 0xBA, 0xFF, 0xCC, 0xCC],
};
const S_NEWOWNER: CallSite = CallSite {
    rva: 0x00FE_C570,
    sig: [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x49, 0x89, 0xD1, 0x48, 0x89, 0xCB, 0x48, 0x83, 0xC1],
};
const S_LOCK: CallSite = CallSite {
    rva: 0x0000_4B40,
    sig: [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x8B, 0x69, 0x1C, 0x48],
};
const S_UNLOCK: CallSite = CallSite {
    rva: 0x04D9_DAB0,
    sig: [0x48, 0x8B, 0x01, 0xFF, 0x49, 0x10, 0x75, 0x2A, 0x49, 0xB8, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF],
};

const D_DECOR: usize = 0x08F0_2DD8;
const D_BAKER: usize = 0x08F0_5D50;
const D_NATIVELOCK: usize = 0x0AAD_44E0;
const RVA_PLAYER_PED: usize = 0x0AB5_6E38;

const MODEL_JASON_JOAAT: u32 = 0x072B_3FF4;
const MODEL_LUCIA_JOAAT: u32 = 0xD058_819F;

// ----------------------------------------------------------------------------------------------- deri.h structures & constants

const K_PRESET: usize = 0xE0;
const K_LAYER: usize = 0x140;
const K_LAYERS: usize = 3;
const K_RING: usize = 32;
const K_REST_MS: u64 = 400;
const K_NO_HANDLE: u32 = 0x0FFF_FFFF;
const K_PICTURE_MASK: u32 = 0x1FFF_FFFF;
const K_INK_COLOUR: u32 = 0xFF43_8982;
const K_MAX_LIST: usize = 256;
const K_MAKEUP: usize = CATS;
const K_HEAD: usize = 2;
const K_MAKEUP_MODEL: u32 = 0x8E29_0E43;

struct PartInfo {
    name: &'static str,
    category: u32,
    model: u32,
    uv_set: u32,
}

const K_PARTS: [PartInfo; CATS] = [
    PartInfo { name: "Upper Body", category: 0x3817_131D, model: 0x1CDE_3FBB, uv_set: 1 },
    PartInfo { name: "Legs", category: 0x4492_5BFD, model: 0xCB6C_0A1E, uv_set: 1 },
    PartInfo { name: "Head", category: 0x378A_D10C, model: 0x8D7F_2629, uv_set: 0 },
];

#[repr(C)]
#[derive(Clone, Copy)]
struct DecorEntry {
    preset: *const u8,
    weight: f32,
    zero: u32,
    extra: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DecorHeld {
    preset: *const u8,
    weight: f32,
    zero: u32,
}

#[repr(C)]
struct DecorList {
    at: *const u8,
    n: u32,
}

#[repr(C, align(16))]
struct Slot {
    preset: [u8; K_PRESET],
    layer: [[u8; K_LAYER]; K_LAYERS],
    extra: [[u8; 32]; K_LAYERS],
    texture: AtomicUsize,
    dye: AtomicUsize,
    id: AtomicU64,
    idle_ms: AtomicU64,
}

impl Slot {
    fn new() -> Self {
        Self {
            preset: [0u8; K_PRESET],
            layer: [[0u8; K_LAYER]; K_LAYERS],
            extra: [[0u8; 32]; K_LAYERS],
            texture: AtomicUsize::new(0),
            dye: AtomicUsize::new(0),
            id: AtomicU64::new(0),
            idle_ms: AtomicU64::new(0),
        }
    }
}

/// 2 leads × 3 skin categories × 32 ring slots. Allocated once and leaked (`'static`) so preset pointers
/// held inside the game's baker remain valid for the lifetime of the process (matching `deri.h::g_ring`).
struct RingStore {
    slots: Box<[[[Slot; K_RING]; CATS]; 2]>,
    lo: usize,
    hi: usize,
    split: usize,
}

static RING: std::sync::OnceLock<RingStore> = std::sync::OnceLock::new();

fn ring() -> &'static RingStore {
    RING.get_or_init(|| {
        let slots = Box::new(std::array::from_fn(|_| {
            std::array::from_fn(|_| std::array::from_fn(|_| Slot::new()))
        }));
        let lo = (&slots[0][0][0] as *const Slot) as usize;
        let split = (&slots[1][0][0] as *const Slot) as usize;
        let hi = lo + std::mem::size_of::<[[[Slot; K_RING]; CATS]; 2]>();
        RingStore { slots, lo, hi, split }
    })
}

fn is_our_preset(p: *const u8) -> bool {
    let Some(r) = RING.get() else { return false };
    let a = p as usize;
    a >= r.lo && a < r.hi
}

fn slot_side(s: *const Slot) -> usize {
    let Some(r) = RING.get() else { return 0 };
    usize::from((s as usize) >= r.split)
}

#[derive(Clone)]
struct TemplateModel {
    ok: bool,
    preset: [u8; K_PRESET],
    layer: [u8; K_LAYER],
    extra: [u8; 32],
    tex_hash: u64,
}

impl Default for TemplateModel {
    fn default() -> Self {
        Self {
            ok: false,
            preset: [0; K_PRESET],
            layer: [0; K_LAYER],
            extra: [0; 32],
            tex_hash: 0,
        }
    }
}

static MODELS: Mutex<[TemplateModel; CATS + 1]> = Mutex::new([
    TemplateModel { ok: false, preset: [0; K_PRESET], layer: [0; K_LAYER], extra: [0; 32], tex_hash: 0 },
    TemplateModel { ok: false, preset: [0; K_PRESET], layer: [0; K_LAYER], extra: [0; 32], tex_hash: 0 },
    TemplateModel { ok: false, preset: [0; K_PRESET], layer: [0; K_LAYER], extra: [0; 32], tex_hash: 0 },
    TemplateModel { ok: false, preset: [0; K_PRESET], layer: [0; K_LAYER], extra: [0; 32], tex_hash: 0 },
]);

static NEXT_PRESET_ID: AtomicU32 = AtomicU32::new(0x4E49_4E4B);
static CONTENT_CTR: AtomicU64 = AtomicU64::new(0);

static PLAYER_ENTITY: AtomicUsize = AtomicUsize::new(0);
static COPY_ENTITY: AtomicUsize = AtomicUsize::new(0);
static PLAYER_OWNER: AtomicUsize = AtomicUsize::new(0);
static COPY_OWNER: AtomicUsize = AtomicUsize::new(0);
static PLAYER_WHO: AtomicUsize = AtomicUsize::new(JASON);

static WANT_PLAYER: [AtomicPtr<Slot>; CATS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; CATS];
static WANT_COPY: [AtomicPtr<Slot>; CATS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; CATS];
static WANT_OTHER: [AtomicPtr<Slot>; CATS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; CATS];
static SHOWN_PLAYER: [AtomicPtr<Slot>; CATS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; CATS];
static SHOWN_COPY: [AtomicPtr<Slot>; CATS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; CATS];

static GATE_BY: AtomicU64 = AtomicU64::new(0);
static GATE_LAST_MS: AtomicU64 = AtomicU64::new(0);

static ORIG_PICTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_LIST: AtomicUsize = AtomicUsize::new(0);
static ORIG_BUILD: AtomicUsize = AtomicUsize::new(0);
static ORIG_LEVEL: AtomicUsize = AtomicUsize::new(0);

enum InstalledHook {
    Link(u64),
    Patch(Patch),
}

static INSTALLED_HOOKS: Mutex<Vec<InstalledHook>> = Mutex::new(Vec::new());

thread_local! {
    static T_PED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static T_LISTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// ----------------------------------------------------------------------------------------------- helpers

#[inline]
fn get_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[inline]
fn get_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

#[inline]
fn put_u16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_f32(b: &mut [u8], at: usize, v: f32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn rd_ptr(a: usize) -> Option<usize> {
    if a < 0x1_0000 {
        return None;
    }
    crate::mem::u64(a).map(|v| v as usize).filter(|&v| v >= 0x1_0000)
}

fn call_site_ok(base: usize, rva: usize, sig: &[u8; 16]) -> bool {
    let mut b = [0u8; 16];
    (hook::original_bytes(base + rva, &mut b) && b == *sig)
        || (crate::mem::bytes(base + rva, &mut b) && hook::call_site_ok(&b, sig))
}

fn fresh_content() -> u64 {
    let step = CONTENT_CTR.fetch_add(1, Relaxed).wrapping_add(1);
    let seed = now_ms().wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ step.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut z = seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let out = z ^ (z >> 31);
    if out == 0 { 1 } else { out }
}

fn current_tid() -> u64 {
    thread_local! {
        static TID: u64 = {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            NEXT.fetch_add(1, Relaxed)
        };
    }
    TID.with(|t| *t)
}

/// Non-blocking / bounded spin gate matching `deri.h::Gate`.
struct SkinGate {
    held: bool,
}

impl SkinGate {
    fn acquire(wait_ms: i64) -> Option<Self> {
        if wait_ms < 0 {
            return Some(Self { held: false });
        }
        let me = current_tid();
        if GATE_BY.load(Acquire) == me {
            return Some(Self { held: false });
        }
        let end = now_ms().saturating_add(wait_ms as u64);
        loop {
            if GATE_BY.compare_exchange(0, me, AcqRel, Acquire).is_ok() {
                return Some(Self { held: true });
            }
            if now_ms() >= end {
                return None;
            }
            std::thread::yield_now();
        }
    }
}

impl Drop for SkinGate {
    fn drop(&mut self) {
        if self.held {
            GATE_BY.store(0, Release);
        }
    }
}

/// Temporarily disables texture-quality mip halving in the baker (`deri.h::Full`).
struct FullQualityGuard {
    at: Option<*mut u8>,
}

static FULL_LOCK: Mutex<(i32, u8)> = Mutex::new((0, 0));

impl FullQualityGuard {
    fn enter(enable: bool) -> Self {
        if !enable {
            return Self { at: None };
        }
        let base = BASE.load(Acquire);
        if base == 0 {
            return Self { at: None };
        }
        let Some(baker) = rd_ptr(base + D_BAKER) else {
            return Self { at: None };
        };
        let Some(most) = crate::mem::u16(baker + 0x60C) else {
            return Self { at: None };
        };
        if usize::from(most) != FINE_SIZE {
            return Self { at: None };
        }
        let Ok(mut g) = FULL_LOCK.lock() else {
            return Self { at: None };
        };
        if g.0 == 0 {
            let Some(steps) = crate::mem::u8(baker + 0x68C) else {
                return Self { at: None };
            };
            if steps > 4 {
                return Self { at: None };
            }
            g.1 = steps;
        }
        g.0 += 1;
        let ptr = (baker + 0x68C) as *mut u8;
        let _ = crate::guard::guarded(|| unsafe { std::ptr::write_volatile(ptr, 0) });
        Self { at: Some(ptr) }
    }
}

impl Drop for FullQualityGuard {
    fn drop(&mut self) {
        let Some(ptr) = self.at else { return };
        if let Ok(mut g) = FULL_LOCK.lock() {
            g.0 -= 1;
            if g.0 <= 0 {
                g.0 = 0;
                let before = g.1;
                let _ = crate::guard::guarded(|| unsafe {
                    if std::ptr::read_volatile(ptr) == 0 {
                        std::ptr::write_volatile(ptr, before);
                    }
                });
            }
        }
    }
}

struct NativeLockGuard {
    addr: usize,
    held: bool,
}

impl NativeLockGuard {
    fn acquire(base: usize) -> Option<Self> {
        let addr = base + D_NATIVELOCK;
        let f: unsafe extern "win64" fn(usize) = unsafe { std::mem::transmute(base + S_LOCK.rva) };
        crate::guard::guarded(|| unsafe { f(addr) }).ok()?;
        Some(Self { addr, held: true })
    }
}

impl Drop for NativeLockGuard {
    fn drop(&mut self) {
        if self.held {
            let base = BASE.load(Acquire);
            if base != 0 {
                let f: unsafe extern "win64" fn(usize) = unsafe { std::mem::transmute(base + S_UNLOCK.rva) };
                let _ = crate::guard::guarded(|| unsafe { f(self.addr) });
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------- game baker calls

fn slot_released(s: &Slot) -> bool {
    let n = (get_u32(&s.preset, 0xA4) as usize).min(K_LAYERS);
    if n == 0 {
        return true;
    }
    if (get_u32(&s.preset, 0xD8) & K_NO_HANDLE) != K_NO_HANDLE
        || (get_u32(&s.preset, 0xDC) & K_NO_HANDLE) != K_NO_HANDLE
    {
        return false;
    }
    for i in 0..n {
        for at in (0x120..=0x130).step_by(4) {
            if (get_u32(&s.layer[i], at) & K_PICTURE_MASK) != 0 {
                return false;
            }
        }
        if (get_u32(&s.layer[i], 0x134) & K_NO_HANDLE) != K_NO_HANDLE {
            return false;
        }
    }
    true
}

fn slot_in_use(s: *const Slot) -> bool {
    for c in 0..CATS {
        if WANT_PLAYER[c].load(Acquire) as *const Slot == s
            || WANT_COPY[c].load(Acquire) as *const Slot == s
            || WANT_OTHER[c].load(Acquire) as *const Slot == s
            || SHOWN_PLAYER[c].load(Acquire) as *const Slot == s
            || SHOWN_COPY[c].load(Acquire) as *const Slot == s
        {
            return true;
        }
    }
    !slot_released(unsafe { &*s })
}

#[repr(C)]
struct TexDesc {
    w: u16,
    h: u16,
    mips: u16,
    depth: u8,
    format: u8,
    a: u8,
    b: u8,
    c: u8,
    d: u8,
    e: u8,
    f: u8,
    g: [u8; 2],
}

#[repr(C)]
struct TexSource {
    px: *const u32,
    size: u64,
    none: [u64; 3],
}

#[repr(C, align(16))]
struct Clear48([u8; 0x30]);

fn make_texture(base: usize, px: &[u32], side: usize) -> usize {
    if base == 0 || px.len() != side * side || side == 0 || side > 4096 {
        return 0;
    }
    let desc = TexDesc {
        w: side as u16,
        h: side as u16,
        mips: 1,
        depth: 1,
        format: 0x1C, // DXGI_FORMAT_R8G8B8A8_UNORM
        a: 0xFF,
        b: 0,
        c: 1,
        d: 0,
        e: 0,
        f: 0,
        g: [0, 0],
    };
    let source = TexSource {
        px: px.as_ptr(),
        size: (px.len() * 4) as u64,
        none: [0; 3],
    };
    let mut clear = Clear48([0u8; 0x30]);
    type FnTex = unsafe extern "win64" fn(
        u64,
        *const TexDesc,
        u32,
        u32,
        *const TexSource,
        u32,
        u8,
        *mut Clear48,
        u64,
        *mut u8,
    ) -> usize;
    let f: FnTex = unsafe { std::mem::transmute(base + S_TEXTURE.rva) };
    match crate::guard::guarded(|| unsafe {
        f(0, &desc, 0, 2, &source, 8, 0, &mut clear, 0, std::ptr::null_mut())
    }) {
        Ok(ptr) => ptr,
        Err(_) => {
            FAULTS.fetch_add(1, Relaxed);
            0
        }
    }
}

fn let_go_texture(base: usize, texture: usize) {
    if base == 0 || texture < 0x1_0000 {
        return;
    }
    let f: unsafe extern "win64" fn(usize) = unsafe { std::mem::transmute(base + S_LETGO.rva) };
    if crate::guard::guarded(|| unsafe { f(texture) }).is_err() {
        FAULTS.fetch_add(1, Relaxed);
    }
}

fn owner_of(base: usize, look: usize) -> usize {
    if base == 0 || look < 0x1_0000 {
        return 0;
    }
    let f: unsafe extern "win64" fn(usize) -> usize = unsafe { std::mem::transmute(base + S_OWNER.rva) };
    crate::guard::guarded(|| unsafe { f(look) }).unwrap_or(0)
}

fn new_owner(base: usize, look: usize, rec: usize, ped: usize) -> usize {
    if base == 0 || look < 0x1_0000 || rec < 0x1_0000 || ped < 0x1_0000 {
        return 0;
    }
    let f: unsafe extern "win64" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(base + S_NEWOWNER.rva) };
    crate::guard::guarded(|| unsafe { f(look, rec, ped) }).unwrap_or(0)
}

fn apply_owner(base: usize, owner: usize) -> bool {
    if base == 0 || owner < 0x1_0000 {
        return false;
    }
    let f: unsafe extern "win64" fn(usize) = unsafe { std::mem::transmute(base + S_APPLY.rva) };
    match crate::guard::guarded(|| unsafe { f(owner) }) {
        Ok(()) => true,
        Err(_) => {
            FAULTS.fetch_add(1, Relaxed);
            false
        }
    }
}

fn bake_comp(base: usize, owner: usize, list: &mut DecorList, comp: u32, level: u32) {
    let _full = FullQualityGuard::enter(true);
    let f: unsafe extern "win64" fn(usize, *mut DecorList, u32, u32, *const u8) =
        unsafe { std::mem::transmute(base + S_BAKE.rva) };
    if crate::guard::guarded(|| unsafe { f(owner, list as *mut DecorList, comp, level, std::ptr::null()) }).is_err() {
        FAULTS.fetch_add(1, Relaxed);
    }
}

/// Fills a `Slot`'s preset and 3 layers from the matching `D_DECOR` template (`deri.h::fill`).
fn fill_slot(s: &mut Slot, m: &TemplateModel, cat: usize, ink: bool, dye: bool) {
    s.preset.copy_from_slice(&m.preset);
    let next_id = NEXT_PRESET_ID.fetch_add(1, Relaxed).wrapping_add(1);
    put_u32(&mut s.preset, 0x04, next_id);
    put_u64(&mut s.preset, 0xC0, fresh_content());
    put_u32(&mut s.preset, 0x0C, K_PARTS[cat].uv_set);
    let one: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    for (i, &v) in one.iter().enumerate() {
        put_f32(&mut s.preset, 0x20 + i * 4, v);
    }
    for at in [0x70usize, 0x78, 0x80, 0x88] {
        put_u64(&mut s.preset, at, 0);
    }
    let flags = get_u32(&s.preset, 8);
    if (flags & 1) != 0 {
        put_u32(&mut s.preset, 8, 1); // colour only: no gloss, no relief
    }
    put_u16(&mut s.preset, 0x96, FINE_SIZE as u16);
    s.preset[0xC8..0xD8].fill(0);
    put_u32(&mut s.preset, 0xD8, K_NO_HANDLE);
    put_u32(&mut s.preset, 0xDC, K_NO_HANDLE);

    let full_edge: [[f32; 4]; 4] = [
        [0.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 0.0],
        [1.0, 0.0, 0.0, 0.0],
    ];
    let dot_edge: [[f32; 4]; 4] = [
        [0.0, 0.0, 0.0, 0.002],
        [0.0, 0.002, 0.002, 0.002],
        [0.002, 0.002, 0.002, 0.0],
        [0.002, 0.0, 0.0, 0.0],
    ];
    let mm: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let any_tex = m.tex_hash;

    let layer_specs: [(f32, &[[f32; 4]; 4], u32); K_LAYERS] = [
        (if ink { 1.0 } else { 0.0 }, if ink { &full_edge } else { &dot_edge }, K_INK_COLOUR),
        (
            if dye { 1.0 } else { 0.0 },
            if dye { &full_edge } else { &dot_edge },
            if dye { 0 } else { K_INK_COLOUR },
        ),
        (0.0, &dot_edge, K_INK_COLOUR),
    ];

    for (idx, &(op, edge, tone)) in layer_specs.iter().enumerate() {
        let l = &mut s.layer[idx];
        l.copy_from_slice(&m.layer);
        put_u64(l, 0x08, any_tex);
        l[0x10..0x30].fill(0);
        l[0x30..0x50].fill(0);
        put_u32(l, 0x44, tone);
        for (row, vals) in edge.iter().enumerate() {
            for (col, &fv) in vals.iter().enumerate() {
                put_f32(l, 0x50 + (row * 4 + col) * 4, fv);
            }
        }
        put_u32(l, 0xD0, 0);
        put_f32(l, 0xD4, op);
        put_u32(l, 0xDC, K_PARTS[cat].uv_set);
        for (i, &fv) in mm.iter().enumerate() {
            put_f32(l, 0xE0 + i * 4, fv);
        }
        l[0x120..0x134].fill(0);
        put_u32(l, 0x134, K_NO_HANDLE);
        s.extra[idx].copy_from_slice(&m.extra);
    }

    let n = K_LAYERS as u32;
    put_u32(&mut s.preset, 0xA0, n);
    put_u32(&mut s.preset, 0xA4, n);
    put_u64(&mut s.preset, 0xA8, s.layer.as_ptr() as u64);
    put_u32(&mut s.preset, 0xB0, n);
    put_u32(&mut s.preset, 0xB4, n);
    put_u64(&mut s.preset, 0xB8, s.extra.as_ptr() as u64);
}

/// Reads the 4 template presets from `D_DECOR` (`deri.h::read_models`).
fn read_template_models(base: usize) -> bool {
    let Some(root) = rd_ptr(base + D_DECOR) else { return false };
    let Some(n) = crate::mem::u32(root + 0x0C) else { return false };
    let Some(arr) = rd_ptr(root + 0x10) else { return false };
    if !(100..=100_000).contains(&n) {
        return false;
    }
    let Ok(mut models) = MODELS.lock() else { return false };
    let mut all = true;
    for k in 0..=K_MAKEUP {
        if models[k].ok {
            continue;
        }
        let c = if k == K_MAKEUP { K_HEAD } else { k };
        let want_name = if k == K_MAKEUP { K_MAKEUP_MODEL } else { K_PARTS[c].model };
        let (mut lo, mut hi) = (0u32, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let Some(h) = crate::mem::u32(arr + mid as usize * K_PRESET + 4) else {
                return false;
            };
            if h < want_name {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut preset = [0u8; K_PRESET];
        let mut layer = [0u8; K_LAYER];
        let mut extra = [0u8; 32];
        let ok = lo < n
            && crate::mem::bytes(arr + lo as usize * K_PRESET, &mut preset)
            && get_u32(&preset, 4) == want_name
            && get_u32(&preset, 0x6C) == K_PARTS[c].category
            && get_u32(&preset, 0xA4) > 0
            && crate::mem::bytes(get_u64(&preset, 0xA8) as usize, &mut layer)
            && crate::mem::bytes(get_u64(&preset, 0xB8) as usize, &mut extra);
        if !ok {
            if k != K_MAKEUP {
                all = false;
            }
            continue;
        }
        let tex_hash = get_u64(&layer, 0x08);
        if tex_hash == 0 {
            if k != K_MAKEUP {
                all = false;
            }
            continue;
        }
        models[k] = TemplateModel { ok: true, preset, layer, extra, tex_hash };
    }
    all
}

fn tidy_ring(base: usize) {
    let Some(r) = RING.get() else { return };
    let now = now_ms();
    for side in r.slots.iter() {
        for part in side.iter() {
            for s in part.iter() {
                if s.texture.load(Acquire) == 0 && s.dye.load(Acquire) == 0 {
                    continue;
                }
                if slot_in_use(s as *const Slot) {
                    s.idle_ms.store(0, Relaxed);
                    continue;
                }
                let idle = s.idle_ms.load(Relaxed);
                if idle == 0 {
                    s.idle_ms.store(now.max(1), Relaxed);
                } else if now.saturating_sub(idle) > K_REST_MS {
                    let t1 = s.texture.swap(0, AcqRel);
                    let t2 = s.dye.swap(0, AcqRel);
                    if t1 != 0 {
                        let_go_texture(base, t1);
                    }
                    if t2 != 0 {
                        let_go_texture(base, t2);
                    }
                    s.idle_ms.store(0, Relaxed);
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------- hook callbacks (`deri.h`)

#[derive(Clone, Copy, PartialEq, Eq)]
enum PedKind {
    Nobody,
    Player,
    Copy,
    Other,
}

fn who_is(ped: usize) -> PedKind {
    if ped < 0x1_0000 {
        return PedKind::Nobody;
    }
    let parlor = crate::preview_copy::PARLOR_PED.load(Acquire);
    if parlor != 0 && ped == parlor {
        return PedKind::Nobody;
    }
    let copy = COPY_ENTITY.load(Acquire);
    if copy != 0 && ped == copy {
        return PedKind::Copy;
    }
    let player = PLAYER_ENTITY.load(Acquire);
    if player == 0 {
        return PedKind::Nobody;
    }
    if ped == player {
        return PedKind::Player;
    }
    let Some(rec) = rd_ptr(ped + 0x20) else { return PedKind::Nobody };
    let Some(model) = crate::mem::u32(rec + 0x174) else { return PedKind::Nobody };
    let who = PLAYER_WHO.load(Acquire).min(1);
    let models = [MODEL_JASON_JOAAT, MODEL_LUCIA_JOAAT];
    if model == models[who] {
        PedKind::Player
    } else if model == models[1 - who] {
        PedKind::Other
    } else {
        PedKind::Nobody
    }
}

fn want_array_for(kind: PedKind) -> Option<&'static [AtomicPtr<Slot>; CATS]> {
    match kind {
        PedKind::Player => Some(&WANT_PLAYER),
        PedKind::Copy => Some(&WANT_COPY),
        PedKind::Other => Some(&WANT_OTHER),
        PedKind::Nobody => None,
    }
}

fn merge_entries(in_list: &DecorList, out: &mut [DecorEntry; K_MAX_LIST], kind: PedKind) -> u32 {
    let Some(wants) = want_array_for(kind) else { return 0 };
    if in_list.n as usize > K_MAX_LIST - CATS {
        return 0;
    }
    let mut n = 0usize;
    if in_list.n > 0 {
        if in_list.at.is_null() {
            return 0;
        }
        let entries = in_list.at as *const DecorEntry;
        for i in 0..in_list.n as usize {
            let e = unsafe { *entries.add(i) };
            if !is_our_preset(e.preset) {
                out[n] = e;
                n += 1;
            }
        }
    }
    for c in 0..CATS {
        let s = wants[c].load(Acquire);
        if s.is_null() {
            continue;
        }
        let preset_bytes = unsafe { &(*s).preset };
        let slot_idx = get_u32(preset_bytes, 0x68);
        let mut at = n;
        for pass in 0..2 {
            if at != n {
                break;
            }
            for i in (0..n).rev() {
                let p = out[i].preset as usize;
                let Some(cat_i) = crate::mem::u32(p + 0x6C) else { continue };
                let Some(slot_i) = crate::mem::u32(p + 0x68) else { continue };
                if cat_i == K_PARTS[c].category && (pass != 0 || slot_i == slot_idx) {
                    at = i + 1;
                    break;
                }
            }
        }
        for i in (at..n).rev() {
            out[i + 1] = out[i];
        }
        out[at] = DecorEntry {
            preset: unsafe { (*s).preset.as_ptr() },
            weight: 1.0,
            zero: 0,
            extra: std::ptr::null(),
        };
        n += 1;
        match kind {
            PedKind::Player => SHOWN_PLAYER[c].store(s, Release),
            PedKind::Copy => SHOWN_COPY[c].store(s, Release),
            _ => {}
        }
    }
    n as u32
}

fn first_list_for(base: usize, ped: usize, kind: PedKind) {
    let orig_list = ORIG_LIST.load(Acquire);
    if base == 0 || orig_list == 0 || ped < 0x1_0000 {
        return;
    }
    let Some(look) = rd_ptr(ped + 0x28) else { return };
    if owner_of(base, look) != 0 {
        return;
    }
    let Some(rec) = rd_ptr(ped + 0x20) else { return };
    let owner = new_owner(base, look, rec, ped);
    if owner == 0 {
        return;
    }
    let empty = DecorList { at: std::ptr::null(), n: 0 };
    let mut out = [DecorEntry { preset: std::ptr::null(), weight: 0.0, zero: 0, extra: std::ptr::null() }; K_MAX_LIST];
    let n = merge_entries(&empty, &mut out, kind);
    if n > 0 {
        let mut l = DecorList { at: out.as_ptr() as *const u8, n };
        let _full = FullQualityGuard::enter(true);
        let f: unsafe extern "win64" fn(usize, *mut DecorList, u8) = unsafe { std::mem::transmute(orig_list) };
        let _ = crate::guard::guarded(|| unsafe { f(owner, &mut l, 0) });
    }
}

unsafe extern "win64" fn h_picture(reference: u32) -> usize {
    let orig = ORIG_PICTURE.load(Acquire);
    if !UNLOADING.load(Acquire) && (reference & K_PICTURE_MASK) != 0 {
        BUSY.fetch_add(1, AcqRel);
        let _busy = BusyGuard;
        if let Some(r) = RING.get() {
            let ref_bits = reference & K_PICTURE_MASK;
            for side in r.slots.iter() {
                for part in side.iter() {
                    for s in part.iter() {
                        for layer_i in 0..2 {
                            let tex = if layer_i == 0 {
                                s.texture.load(Acquire)
                            } else {
                                s.dye.load(Acquire)
                            };
                            if tex != 0 && (get_u32(&s.layer[layer_i], 0x120) & K_PICTURE_MASK) == ref_bits {
                                return tex;
                            }
                        }
                    }
                }
            }
        }
    }
    if orig == 0 {
        return 0;
    }
    let f: unsafe extern "win64" fn(u32) -> usize = unsafe { std::mem::transmute(orig) };
    unsafe { f(reference) }
}

unsafe extern "win64" fn h_list(owner: usize, list: *mut DecorList, level: u8) {
    let orig = ORIG_LIST.load(Acquire);
    if orig == 0 {
        return;
    }
    let f: unsafe extern "win64" fn(usize, *mut DecorList, u8) = unsafe { std::mem::transmute(orig) };
    if UNLOADING.load(Acquire) || list.is_null() {
        unsafe { f(owner, list, level) };
        return;
    }
    BUSY.fetch_add(1, AcqRel);
    let _busy = BusyGuard;
    let ped = T_PED.with(std::cell::Cell::get);
    let kind = who_is(ped);
    if kind != PedKind::Nobody {
        let _gate = SkinGate::acquire(5);
        if matches!(kind, PedKind::Player | PedKind::Copy) {
            GATE_LAST_MS.store(now_ms(), Release);
        }
        T_LISTED.with(|c| c.set(true));
        let mut out = [DecorEntry { preset: std::ptr::null(), weight: 0.0, zero: 0, extra: std::ptr::null() }; K_MAX_LIST];
        let merged = crate::guard::guarded(|| merge_entries(unsafe { &*list }, &mut out, kind)).unwrap_or(0);
        if merged > 0 {
            let mut l = DecorList { at: out.as_ptr() as *const u8, n: merged };
            let _full = FullQualityGuard::enter(true);
            unsafe { f(owner, &mut l, level) };
            return;
        }
    }
    unsafe { f(owner, list, level) };
}

unsafe extern "win64" fn h_build(ped: usize, ctx: usize, force: usize) -> usize {
    let orig = ORIG_BUILD.load(Acquire);
    if orig == 0 {
        return 0;
    }
    let f: unsafe extern "win64" fn(usize, usize, usize) -> usize = unsafe { std::mem::transmute(orig) };
    if UNLOADING.load(Acquire) {
        return unsafe { f(ped, ctx, force) };
    }
    BUSY.fetch_add(1, AcqRel);
    let _busy = BusyGuard;
    let prev_ped = T_PED.with(|c| c.replace(ped));
    let prev_listed = T_LISTED.with(|c| c.replace(false));
    let kind = who_is(ped);
    let mine = matches!(kind, PedKind::Player | PedKind::Copy);
    let _gate = SkinGate::acquire(if mine { 5 } else { -1 });
    if mine {
        GATE_LAST_MS.store(now_ms(), Release);
    }
    let ret = unsafe { f(ped, ctx, force) };
    if mine {
        GATE_LAST_MS.store(now_ms(), Release);
    }
    if !T_LISTED.with(std::cell::Cell::get) && kind != PedKind::Nobody && FAULTS.load(Relaxed) < 5 {
        let any = want_array_for(kind).is_some_and(|w| w.iter().any(|a| !a.load(Acquire).is_null()));
        if any {
            first_list_for(BASE.load(Acquire), ped, kind);
        }
    }
    T_PED.with(|c| c.set(prev_ped));
    T_LISTED.with(|c| c.set(prev_listed));
    ret
}

unsafe extern "win64" fn h_level(owner: usize, level: u32) {
    let orig = ORIG_LEVEL.load(Acquire);
    if orig == 0 {
        return;
    }
    let f: unsafe extern "win64" fn(usize, u32) = unsafe { std::mem::transmute(orig) };
    if UNLOADING.load(Acquire) || owner == 0 {
        unsafe { f(owner, level) };
        return;
    }
    BUSY.fetch_add(1, AcqRel);
    let _busy = BusyGuard;
    let is_ours = owner == PLAYER_OWNER.load(Acquire) || owner == COPY_OWNER.load(Acquire);
    if is_ours {
        let _gate = SkinGate::acquire(5);
        let _full = FullQualityGuard::enter(true);
        unsafe { f(owner, level) };
    } else {
        unsafe { f(owner, level) };
    }
}

// ----------------------------------------------------------------------------------------------- rebake & slot upload

#[derive(Default)]
struct RebakeTrack {
    wait: [u32; CATS],
    busy: [u32; CATS],
    last: [usize; CATS],
    without_owner: u32,
}

fn rebake_owner(
    base: usize,
    owner: usize,
    wants: &[AtomicPtr<Slot>; CATS],
    shown: &[AtomicPtr<Slot>; CATS],
    track: &mut RebakeTrack,
) {
    let Some(comps) = rd_ptr(owner + 0x128) else { return };
    let Some(n) = crate::mem::u32(owner + 0x124) else { return };
    if n > 64 {
        return;
    }
    let mut applied = false;
    for c in 0..CATS {
        let want = wants[c].load(Acquire);
        if want.is_null() {
            continue;
        }
        let mut i = 0u32;
        while i < n {
            if crate::mem::u32(comps + i as usize * 0x1F8 + 0x1E4) == Some(K_PARTS[c].category) {
                break;
            }
            i += 1;
        }
        let preset_bytes = unsafe { &(*want).preset };
        let slot_idx = get_u32(preset_bytes, 0x68);
        if i == n || slot_idx > 2 {
            continue;
        }
        let at = comps + i as usize * 0x1F8 + slot_idx as usize * 0xA0;
        let Some(have) = crate::mem::u32(at + 0x8C) else { continue };
        let held_ptr = crate::mem::u64(at + 0x90).unwrap_or(0) as usize;
        if have > 60 || (have > 0 && held_ptr < 0x1_0000) {
            continue;
        }
        let level = if have > 0 { crate::mem::u8(at + 0x9A).unwrap_or(0) } else { 0 };
        let mut flags = crate::mem::u8(at + 0x9D).unwrap_or(0);

        let want_preset_ptr = preset_bytes.as_ptr();
        let mut out = [DecorHeld { preset: std::ptr::null(), weight: 0.0, zero: 0 }; 64];
        let mut m = 0usize;
        let mut already_there = false;
        let mut put_in = false;
        for k in 0..have as usize {
            let mut raw = [0u8; 16];
            if !crate::mem::bytes(held_ptr + k * 16, &mut raw) {
                return;
            }
            let p = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as *const u8;
            let w = f32::from_le_bytes(raw[8..12].try_into().unwrap());
            let z = u32::from_le_bytes(raw[12..16].try_into().unwrap());
            if p == want_preset_ptr {
                already_there = true;
            }
            if !is_our_preset(p) {
                if m < 64 {
                    out[m] = DecorHeld { preset: p, weight: w, zero: z };
                    m += 1;
                }
            } else if !put_in && m < 64 {
                out[m] = DecorHeld { preset: want_preset_ptr, weight: 1.0, zero: 0 };
                m += 1;
                put_in = true;
            }
        }

        if (flags & 1) != 0 {
            if !applied && !apply_owner(base, owner) {
                return;
            }
            applied = true;
            flags = crate::mem::u8(at + 0x9D).unwrap_or(0);
        }
        if already_there {
            shown[c].store(want, Release);
            track.busy[c] = 0;
            continue;
        }
        if (flags & 1) != 0 {
            track.busy[c] += 1;
            if track.busy[c] < 60 {
                continue;
            }
        }
        track.busy[c] = 0;
        let want_addr = want as usize;
        if track.last[c] == want_addr && track.wait[c] > 0 {
            track.wait[c] -= 1;
            continue;
        }
        track.last[c] = want_addr;
        track.wait[c] = 20;
        if !put_in && m < 64 {
            out[m] = DecorHeld { preset: want_preset_ptr, weight: 1.0, zero: 0 };
            m += 1;
        }
        let mut l = DecorList { at: out.as_ptr() as *const u8, n: m as u32 };
        bake_comp(base, owner, &mut l, i, u32::from(level));
    }
}

#[derive(Clone, Default)]
struct PartPaint {
    px: Vec<u32>,
    dye: Vec<u32>,
    side: usize,
    id: u64,
}

#[derive(Clone)]
struct PendingBake {
    lead: usize,
    parts: [PartPaint; CATS],
    touch: bool,
}

fn upload_to_slots(
    base: usize,
    side: usize,
    paint: &[PartPaint; CATS],
    touch: bool,
    into: &[AtomicPtr<Slot>; CATS],
    shown: Option<&[AtomicPtr<Slot>; CATS]>,
    ring_turn: &mut [[usize; CATS]; 2],
) -> bool {
    let r = ring();
    let models = match MODELS.lock() {
        Ok(g) => g.clone(),
        Err(_) => return false,
    };
    let mut next: [*mut Slot; CATS] = [std::ptr::null_mut(); CATS];
    let mut allocated: Vec<(*mut Slot, usize, usize)> = Vec::new();
    for c in 0..CATS {
        let cur = into[c].load(Acquire);
        if !cur.is_null() && slot_side(cur) == side && unsafe { (*cur).id.load(Relaxed) } == paint[c].id {
            next[c] = cur;
            continue;
        }
        let has_ink = !paint[c].px.is_empty();
        let has_dye = !paint[c].dye.is_empty();
        let was_shown = shown.is_some_and(|sh| !sh[c].load(Acquire).is_null());
        if !(touch || has_ink || has_dye || was_shown) || !models[c].ok {
            continue;
        }
        let mut picked: *mut Slot = std::ptr::null_mut();
        for _ in 0..K_RING {
            let idx = (ring_turn[side][c] + 1) % K_RING;
            ring_turn[side][c] = idx;
            let cand = &r.slots[side][c][idx] as *const Slot as *mut Slot;
            let s = unsafe { &*cand };
            if s.texture.load(Acquire) == 0 && s.dye.load(Acquire) == 0 && !slot_in_use(cand) {
                picked = cand;
                break;
            }
        }
        if picked.is_null() {
            for (_, t1, t2) in allocated {
                if t1 != 0 { let_go_texture(base, t1); }
                if t2 != 0 { let_go_texture(base, t2); }
            }
            return false;
        }
        let t_black = if has_ink { make_texture(base, &paint[c].px, paint[c].side) } else { 0 };
        let t_dye = if has_dye && (t_black != 0 || !has_ink) {
            make_texture(base, &paint[c].dye, paint[c].side)
        } else {
            0
        };
        if (has_ink && t_black == 0) || (has_dye && t_dye == 0) {
            if t_black != 0 { let_go_texture(base, t_black); }
            for (_, t1, t2) in allocated {
                if t1 != 0 { let_go_texture(base, t1); }
                if t2 != 0 { let_go_texture(base, t2); }
            }
            return false;
        }
        let tmpl = if side == LUCIA && c == K_HEAD && models[K_MAKEUP].ok {
            &models[K_MAKEUP]
        } else {
            &models[c]
        };
        // SAFETY: `picked` is verified idle (`!slot_in_use` and textures == 0) and only mutated on the script thread.
        unsafe {
            fill_slot(&mut *picked, tmpl, c, has_ink, has_dye);
            (*picked).id.store(paint[c].id, Relaxed);
            (*picked).idle_ms.store(0, Relaxed);
            (*picked).dye.store(t_dye, Release);
            (*picked).texture.store(t_black, Release);
        }
        allocated.push((picked, t_black, t_dye));
        next[c] = picked;
    }
    for c in 0..CATS {
        into[c].store(next[c], Release);
    }
    true
}

// ----------------------------------------------------------------------------------------------- D_DECOR dynamic stock catalog scan

#[derive(Clone, Debug)]
struct RawDecorCandidate {
    tex_hash: u64,
    category: u32,
    preset_hash: u32,
    ink: [u32; 3],
}

fn scan_decor_candidates(base: usize) -> Vec<RawDecorCandidate> {
    let Some(root) = rd_ptr(base + D_DECOR) else { return Vec::new() };
    let Some(n) = crate::mem::u32(root + 0x0C) else { return Vec::new() };
    let Some(arr) = rd_ptr(root + 0x10) else { return Vec::new() };
    if !(100..=100_000).contains(&n) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut preset = [0u8; K_PRESET];
    let mut layer = [0u8; K_LAYER];
    for i in 0..n as usize {
        if !crate::mem::bytes(arr + i * K_PRESET, &mut preset) {
            break;
        }
        let cat = get_u32(&preset, 0x6C);
        if !K_PARTS.iter().any(|p| p.category == cat) {
            continue;
        }
        let layer_count = get_u32(&preset, 0xA4).min(8) as usize;
        let layer_arr = get_u64(&preset, 0xA8) as usize;
        if layer_count == 0 || layer_arr < 0x1_0000 {
            continue;
        }
        let preset_hash = get_u32(&preset, 4);
        for li in 0..layer_count {
            if !crate::mem::bytes(layer_arr + li * K_LAYER, &mut layer) {
                break;
            }
            let tex_hash = get_u64(&layer, 0x08);
            if tex_hash == 0 {
                continue;
            }
            let ink = [get_u32(&layer, 0x44), get_u32(&layer, 0x48), get_u32(&layer, 0x4C)];
            if !seen.insert((tex_hash, ink)) {
                continue;
            }
            out.push(RawDecorCandidate { tex_hash, category: cat, preset_hash, ink });
        }
    }
    out
}

fn category_group_name(cat: u32) -> &'static str {
    match cat {
        0x3817_131D => "Upper Body",
        0x4492_5BFD => "Legs",
        0x378A_D10C => "Head",
        _ => "In-Game",
    }
}

// ----------------------------------------------------------------------------------------------- background worker

struct WorkerBus {
    wake: (Mutex<bool>, Condvar),
    raw_candidates: Mutex<Option<Vec<RawDecorCandidate>>>,
    pending_copy: Mutex<Option<PendingBake>>,
    pending_worn: [Mutex<Option<PendingBake>>; 2],
}

static BUS: std::sync::OnceLock<WorkerBus> = std::sync::OnceLock::new();

fn bus() -> &'static WorkerBus {
    BUS.get_or_init(|| WorkerBus {
        wake: (Mutex::new(false), Condvar::new()),
        raw_candidates: Mutex::new(None),
        pending_copy: Mutex::new(None),
        pending_worn: [Mutex::new(None), Mutex::new(None)],
    })
}

fn wake_worker() {
    let b = bus();
    if let Ok(mut flag) = b.wake.0.lock() {
        *flag = true;
        b.wake.1.notify_one();
    }
}

struct CachedDesign {
    mask: Arc<Mask>,
    inks: Vec<InkInfo>,
    ratio: f32,
}

struct WorkerState {
    game_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
    meshes: Option<[Mesh; 2]>,
    draft_maps: [Option<[UvMap; CATS]>; 2],
    fine_maps: [Option<[UvMap; CATS]>; 2],
    ttpf: Option<TtpfIndex>,
    mask_cache: HashMap<String, CachedDesign>,
    lru: VecDeque<String>,
    user_files_seen: HashMap<PathBuf, u64>,
    last_user_scan: Instant,
    catalog_ready: bool,
    thumb_cursor: usize,
    last_ui_rev: u64,
    last_ui_change: Instant,
    draft_done_rev: u64,
    fine_done_rev: u64,
    last_worn_rev: u64,
    worn_initial_done: bool,
    paint_id_seq: u64,
}

impl WorkerState {
    fn new(game_dir: Option<PathBuf>, data_dir: Option<PathBuf>) -> Self {
        let user_dir = data_dir.as_ref().map(|d| d.join("tattoos").join("User"));
        if let Some(ref ud) = user_dir {
            let _ = std::fs::create_dir_all(ud);
            let mut g = ft::lock();
            g.user_dir = ud.display().to_string();
        }
        Self {
            game_dir,
            data_dir,
            user_dir,
            meshes: None,
            draft_maps: [None, None],
            fine_maps: [None, None],
            ttpf: None,
            mask_cache: HashMap::new(),
            lru: VecDeque::new(),
            user_files_seen: HashMap::new(),
            last_user_scan: Instant::now() - Duration::from_secs(10),
            catalog_ready: false,
            thumb_cursor: 0,
            last_ui_rev: u64::MAX,
            last_ui_change: Instant::now(),
            draft_done_rev: u64::MAX,
            fine_done_rev: u64::MAX,
            last_worn_rev: u64::MAX,
            worn_initial_done: false,
            paint_id_seq: 10,
        }
    }

    fn next_paint_id(&mut self) -> u64 {
        self.paint_id_seq = self.paint_id_seq.wrapping_add(1).max(2);
        self.paint_id_seq
    }

    fn load_or_build_meshes(&mut self) {
        if self.meshes.is_some() {
            return;
        }
        let cache_path = self.data_dir.as_ref().map(|d| d.join("villain-wear-body-uv.bin"));
        if let Some(ref p) = cache_path {
            if let Ok(bytes) = std::fs::read(p) {
                if let Some(pair) = Mesh::load_pair(&bytes) {
                    self.meshes = Some(pair);
                    ft::lock().mesh_ready = true;
                    crate::log(&format!("freeform_tattoo: loaded cached body UV mesh ({})", p.display()));
                    return;
                }
            }
        }
        let Some(ref game) = self.game_dir else {
            let mut g = ft::lock();
            g.reason = "Game directory not found for body UV mesh.".into();
            return;
        };
        match std::panic::catch_unwind(|| build_body_uv_bin(game)) {
            Ok(Ok(bytes)) => {
                if let Some(ref p) = cache_path {
                    let tmp = p.with_extension("tmp");
                    if std::fs::write(&tmp, &bytes).is_ok() {
                        let _ = std::fs::rename(&tmp, p);
                    }
                }
                if let Some(pair) = Mesh::load_pair(&bytes) {
                    self.meshes = Some(pair);
                    ft::lock().mesh_ready = true;
                    crate::log(&format!(
                        "freeform_tattoo: built body UV mesh ({} bytes) from {}",
                        bytes.len(),
                        game.display()
                    ));
                } else {
                    ft::lock().reason = "Built body UV mesh failed validation.".into();
                }
            }
            Ok(Err(e)) => {
                crate::log(&format!("freeform_tattoo: build_body_uv_bin failed: {e}"));
                ft::lock().reason = format!("Body UV mesh unavailable: {e}");
            }
            Err(_) => {
                crate::log("freeform_tattoo: build_body_uv_bin panicked");
                ft::lock().reason = "Body UV mesh builder faulted.".into();
            }
        }
    }

    fn ensure_ttpf(&mut self) {
        if self.ttpf.is_some() {
            return;
        }
        if let Some(ref game) = self.game_dir {
            let idx = TtpfIndex::open(game);
            crate::log(&format!("freeform_tattoo: indexed {} stock .ttpf texture entries", idx.len()));
            self.ttpf = Some(idx);
        }
    }

    fn ingest_stock_catalog(&mut self) {
        if self.catalog_ready {
            return;
        }
        let raw = bus().raw_candidates.lock().ok().and_then(|mut g| g.take());
        let Some(cands) = raw else { return };
        self.ensure_ttpf();
        let Some(ref ttpf) = self.ttpf else {
            self.catalog_ready = true;
            return;
        };
        let mut entries = Vec::new();
        let mut per_group: HashMap<&'static str, usize> = HashMap::new();
        for c in cands {
            if !ttpf.has(c.tex_hash) {
                continue;
            }
            let group = category_group_name(c.category);
            let num = per_group.entry(group).or_insert(0);
            *num += 1;
            let title = format!("{group} #{num}");
            let id = format!("g_{:016x}_{:08x}", c.tex_hash, c.preset_hash);
            entries.push(DesignEntry {
                id,
                title,
                group: group.to_string(),
                ratio: 1.0,
                is_user: false,
                tex_hash: c.tex_hash,
                recipe: TattooRecipe { ink: c.ink, ..TattooRecipe::default() },
                thumb_rgba: None,
                thumb_side: 0,
            });
        }
        let count = entries.len();
        {
            let mut g = ft::lock();
            let existing: HashSet<String> = g.designs.iter().map(|d| d.id.clone()).collect();
            for e in entries {
                if !existing.contains(&e.id) {
                    g.designs.push(e);
                }
            }
            g.rev = g.rev.wrapping_add(1);
        }
        self.catalog_ready = true;
        crate::log(&format!("freeform_tattoo: catalogued {count} in-game stock tattoos"));
    }

    fn scan_user_folder(&mut self) {
        if self.last_user_scan.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.last_user_scan = Instant::now();
        let Some(ref dir) = self.user_dir else { return };
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut added = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext_ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                e.eq_ignore_ascii_case("png")
                    || e.eq_ignore_ascii_case("bmp")
                    || e.eq_ignore_ascii_case("tga")
            });
            if !ext_ok {
                continue;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            if self.user_files_seen.get(&path) == Some(&mtime) {
                continue;
            }
            self.user_files_seen.insert(path.clone(), mtime);
            let Ok(bytes) = std::fs::read(&path) else { continue };
            if bytes.len() > 32 * 1024 * 1024 {
                continue;
            }
            let Some((w, h, rgba)) = decode_image_rgba(&bytes) else { continue };
            let Some(conv) = convert_rgba_to_tattoo(w, h, &rgba) else { continue };
            let Some(mut mask) = Mask::build(conv.ink, 1024) else { continue };
            if !conv.dye.is_empty() {
                let _ = mask.build_dye(conv.dye);
            }
            let inks = find_inks(&mask);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom")
                .to_string();
            let id = format!("u_{:016x}", fa::mm3_64(&stem));
            self.mask_cache.insert(
                id.clone(),
                CachedDesign { mask: Arc::new(mask), inks, ratio: conv.ratio },
            );
            added.push(DesignEntry {
                id,
                title: stem,
                group: "User".to_string(),
                ratio: conv.ratio,
                is_user: true,
                tex_hash: 0,
                recipe: TattooRecipe::default(),
                thumb_rgba: Some(Arc::new(conv.thumb_rgba)),
                thumb_side: conv.thumb_w,
            });
        }
        if !added.is_empty() {
            let mut g = ft::lock();
            for d in added {
                if let Some(slot) = g.designs.iter_mut().find(|x| x.id == d.id) {
                    *slot = d;
                } else {
                    g.designs.insert(0, d);
                }
            }
        }
    }

    /// Generates a small batch of stock tattoo thumbnails lazily in the background when idle.
    fn step_thumbnails(&mut self) {
        if !self.catalog_ready {
            return;
        }
        let Some(ref ttpf) = self.ttpf else { return };
        let batch: Vec<(usize, u64, TattooRecipe)> = {
            let g = ft::lock();
            let mut b = Vec::new();
            while self.thumb_cursor < g.designs.len() && b.len() < 4 {
                let i = self.thumb_cursor;
                self.thumb_cursor += 1;
                let d = &g.designs[i];
                if !d.is_user && d.thumb_rgba.is_none() && d.tex_hash != 0 {
                    b.push((i, d.tex_hash, d.recipe));
                }
            }
            b
        };
        if batch.is_empty() {
            return;
        }
        let mut built = Vec::new();
        for (idx, hash, recipe) in batch {
            if UNLOADING.load(Acquire) {
                return;
            }
            if let Some((rgba, ratio)) = ttpf.make_thumb(hash, &recipe, 96) {
                built.push((idx, Arc::new(rgba), ratio));
            }
        }
        if !built.is_empty() {
            let mut g = ft::lock();
            for (idx, rgba, ratio) in built {
                if let Some(d) = g.designs.get_mut(idx) {
                    d.thumb_rgba = Some(rgba);
                    d.thumb_side = 96;
                    d.ratio = ratio;
                }
            }
        }
    }

    fn resolve_design(&mut self, design_id: &str, pinned: &HashSet<String>) -> Option<(Arc<Mask>, Vec<InkInfo>, f32)> {
        if let Some(c) = self.mask_cache.get(design_id) {
            return Some((Arc::clone(&c.mask), c.inks.clone(), c.ratio));
        }
        let entry = {
            let g = ft::lock();
            g.designs.iter().find(|d| d.id == design_id).cloned()
        }?;
        if entry.is_user {
            return None;
        }
        self.ensure_ttpf();
        let ttpf = self.ttpf.as_ref()?;
        let (black, dye, ratio) = ttpf.make_tattoo(entry.tex_hash, &entry.recipe, 1024, 24)?;
        let mut mask = Mask::build(black, 1024)?;
        if !dye.is_empty() {
            let _ = mask.build_dye(dye);
        }
        let inks = find_inks(&mask);
        let arc = Arc::new(mask);
        self.mask_cache.insert(
            design_id.to_string(),
            CachedDesign { mask: Arc::clone(&arc), inks: inks.clone(), ratio },
        );
        self.lru.push_back(design_id.to_string());
        let mut tries = self.lru.len();
        while self.lru.len() > 24 && tries > 0 {
            tries -= 1;
            if let Some(old) = self.lru.pop_front() {
                if old == design_id || pinned.contains(&old) {
                    self.lru.push_back(old);
                } else {
                    self.mask_cache.remove(&old);
                }
            }
        }
        Some((arc, inks, ratio))
    }

    fn ensure_maps(&mut self, lead: usize, fine: bool) -> bool {
        let Some(ref meshes) = self.meshes else { return false };
        let l = lead.min(1);
        let slot = if fine { &mut self.fine_maps[l] } else { &mut self.draft_maps[l] };
        if slot.is_none() {
            let sz = if fine { FINE_SIZE } else { DRAFT_SIZE };
            let m = &meshes[l];
            *slot = Some([
                UvMap::build(m, 0, sz),
                UvMap::build(m, 1, sz),
                UvMap::build(m, 2, sz),
            ]);
        }
        true
    }

    fn process_pending_edit_motion(&mut self) -> bool {
        let Some(ref meshes) = self.meshes else { return false };
        let (lead, mut ed) = {
            let g = ft::lock();
            let Some(ref ed) = g.editing else { return false };
            (g.edit_lead.min(1), ed.clone())
        };
        let mesh = &meshes[lead];
        let mut dirty = false;

        // Initialise spot if unplaced (zero normal)
        if ed.tattoo.spot.n.x == 0.0 && ed.tattoo.spot.n.y == 0.0 && ed.tattoo.spot.n.z == 0.0 {
            let parts = mesh.parts_spots();
            let sp = parts
                .get(ed.tattoo.part_idx.min(PART_COUNT - 1))
                .copied()
                .or_else(|| mesh.start_spot())
                .unwrap_or_default();
            ed.tattoo.spot = sp;
            ed.tattoo.part_idx = mesh.where_idx(&ed.tattoo.spot);
            ed.tattoo.angle_deg = mesh.angle_at(&ed.tattoo.spot);
            ed.pending_part_jump = None;
            dirty = true;
        }
        if let Some(pidx) = ed.pending_part_jump.take() {
            let parts = mesh.parts_spots();
            if let Some(&sp) = parts.get(pidx.min(PART_COUNT - 1)) {
                ed.tattoo.spot = sp;
                if ed.tattoo.angle_deg.abs() > 0.05 {
                    mesh.set_angle(&mut ed.tattoo.spot, ed.tattoo.angle_deg);
                }
                ed.tattoo.part_idx = mesh.where_idx(&ed.tattoo.spot);
                dirty = true;
            }
        }
        if ed.pending_move[0] != 0.0 || ed.pending_move[1] != 0.0 {
            let [dx, dy] = ed.pending_move;
            ed.pending_move = [0.0, 0.0];
            mesh.walk_spot(&mut ed.tattoo.spot, dx, dy);
            ed.tattoo.part_idx = mesh.where_idx(&ed.tattoo.spot);
            ed.tattoo.angle_deg = mesh.angle_at(&ed.tattoo.spot);
            dirty = true;
        }
        if ed.pending_rotate_deg != 0.0 {
            let deg = ed.pending_rotate_deg;
            ed.pending_rotate_deg = 0.0;
            mesh.rotate_spot(&mut ed.tattoo.spot, deg);
            ed.tattoo.angle_deg = mesh.angle_at(&ed.tattoo.spot);
            dirty = true;
        }
        if dirty {
            let mut g = ft::lock();
            if let Some(ref mut cur) = g.editing {
                cur.tattoo.spot = ed.tattoo.spot;
                cur.tattoo.part_idx = ed.tattoo.part_idx;
                cur.tattoo.angle_deg = ed.tattoo.angle_deg;
                cur.pending_part_jump = None;
                cur.pending_move = [0.0, 0.0];
                cur.pending_rotate_deg = 0.0;
            }
        }
        dirty
    }

    fn rasterize_list(
        &mut self,
        lead: usize,
        items: &[PlacedTattoo],
        fine: bool,
        pinned: &HashSet<String>,
    ) -> Option<([PartPaint; CATS], Vec<InkInfo>, u32)> {
        if items.is_empty() {
            let id = self.next_paint_id();
            let side = if fine { FINE_SIZE } else { DRAFT_SIZE };
            return Some((
                std::array::from_fn(|_| PartPaint { px: Vec::new(), dye: Vec::new(), side, id }),
                Vec::new(),
                0,
            ));
        }
        if !self.ensure_maps(lead, fine) {
            return None;
        }
        let mut resolved: Vec<(Arc<Mask>, Vec<InkInfo>, f32)> = Vec::with_capacity(items.len());
        for t in items {
            if let Some(r) = self.resolve_design(&t.design_id, pinned) {
                resolved.push(r);
            } else {
                // Skip designs whose source texture isn't available yet
                resolved.push((Arc::new(Mask::build(vec![0; 64 * 64], 64)?), Vec::new(), 1.0));
            }
        }
        let l = lead.min(1);
        let meshes = self.meshes.as_ref()?;
        let mesh = &meshes[l];
        let maps = if fine { self.fine_maps[l].as_ref()? } else { self.draft_maps[l].as_ref()? };
        let side = if fine { FINE_SIZE } else { DRAFT_SIZE };
        let mut sheets = [Sheet::default(), Sheet::default(), Sheet::default()];
        let mut last_touched = 0u32;
        let mut last_inks = Vec::new();
        for (i, t) in items.iter().enumerate() {
            let (ref base_mask, ref inks, ratio) = resolved[i];
            let recolored = if tint_any(&t.tint) && !inks.is_empty() {
                recolor_mask(base_mask, inks, &t.tint)
            } else {
                None
            };
            let mask_ref: &Mask = recolored.as_ref().unwrap_or(base_mask.as_ref());
            let h = t.size * t.height_scale;
            let w = t.size * ratio.clamp(0.15, 6.0) * t.width_scale;
            let look = PaintLook {
                at: t.spot,
                w,
                h,
                opacity: t.opacity,
                flip: t.flip,
                wrap: t.wrap,
                mask: mask_ref,
                hide_mask: t.hide_mask,
            };
            let mut touched = 0u32;
            let _ = paint(mesh, maps, &look, &mut sheets, Some(&mut touched));
            last_touched = touched;
            last_inks = inks.clone();
        }
        let id = self.next_paint_id();
        let parts = std::array::from_fn(|c| PartPaint {
            px: sheets[c].pack_black(),
            dye: sheets[c].pack_dye(),
            side,
            id,
        });
        Some((parts, last_inks, last_touched))
    }

    fn step_bakes(&mut self) {
        if self.meshes.is_none() {
            return;
        }
        self.process_pending_edit_motion();

        let (rev, wear_rev, edit_lead, editing, kept_edit, worn_leads) = {
            let g = ft::lock();
            (
                g.rev,
                g.wear_rev,
                g.edit_lead.min(1),
                g.editing.clone(),
                g.leads[g.edit_lead.min(1)].kept.clone(),
                [g.leads[JASON].worn.clone(), g.leads[LUCIA].worn.clone()],
            )
        };
        let mut pinned = HashSet::new();
        for l in &worn_leads {
            for t in l {
                pinned.insert(t.design_id.clone());
            }
        }
        for t in &kept_edit {
            pinned.insert(t.design_id.clone());
        }
        if let Some(ref ed) = editing {
            pinned.insert(ed.tattoo.design_id.clone());
        }

        // 1. Confirmed worn tattoos for both leads (fine 2048) -> PLAYER_PED / OTHER
        if !self.worn_initial_done || wear_rev != self.last_worn_rev {
            self.worn_initial_done = true;
            self.last_worn_rev = wear_rev;
            for lead in [JASON, LUCIA] {
                if let Some((parts, _, _)) = self.rasterize_list(lead, &worn_leads[lead], true, &pinned) {
                    if let Ok(mut slot) = bus().pending_worn[lead].lock() {
                        *slot = Some(PendingBake { lead, parts, touch: !worn_leads[lead].is_empty() });
                    }
                }
            }
        }

        // 2. Live studio preview (`kept` + `editing`) -> COPY_PED (1024 draft immediately, 2048 fine after 250 ms idle)
        if rev != self.last_ui_rev {
            self.last_ui_rev = rev;
            self.last_ui_change = Instant::now();
        }
        let need_draft = self.draft_done_rev != rev;
        let need_fine = self.fine_done_rev != rev && self.last_ui_change.elapsed() >= Duration::from_millis(250);
        if need_draft || need_fine {
            let fine = need_fine && !need_draft;
            let mut list = kept_edit;
            if let Some(ref ed) = editing {
                if let Some(idx) = ed.existing_idx.filter(|&i| i < list.len()) {
                    list[idx] = ed.tattoo.clone();
                } else {
                    list.push(ed.tattoo.clone());
                }
            }
            let editing_active = editing.is_some();
            if let Some((parts, last_inks, last_touched)) = self.rasterize_list(edit_lead, &list, fine, &pinned) {
                if editing_active {
                    let mut g = ft::lock();
                    if let Some(ref mut cur) = g.editing {
                        if !last_inks.is_empty() {
                            cur.inks = last_inks;
                        }
                        cur.touched_regions = last_touched;
                    }
                }
                if let Ok(mut slot) = bus().pending_copy.lock() {
                    *slot = Some(PendingBake {
                        lead: edit_lead,
                        parts,
                        touch: editing_active || !list.is_empty(),
                    });
                }
                self.draft_done_rev = rev;
                if fine {
                    self.fine_done_rev = rev;
                }
            }
        }
    }
}

static WORKER_STARTED: AtomicBool = AtomicBool::new(false);

fn start_worker() {
    if WORKER_STARTED.swap(true, AcqRel) {
        return;
    }
    let game_dir = crate::platform::game_dir();
    let data_dir = crate::data_dir().map(Path::to_path_buf);
    let _ = std::thread::Builder::new().name("vw-freeform-ink".into()).spawn(move || {
        let mut ws = WorkerState::new(game_dir, data_dir);
        ws.load_or_build_meshes();
        while !UNLOADING.load(Acquire) {
            ws.ingest_stock_catalog();
            ws.scan_user_folder();
            ws.step_bakes();
            ws.step_thumbnails();
            let menu_open = crate::preview_copy::WANT.load(Relaxed);
            let wait = if menu_open { Duration::from_millis(25) } else { Duration::from_millis(200) };
            let b = bus();
            if let Ok(mut flag) = b.wake.0.lock() {
                if !*flag {
                    let _ = b.wake.1.wait_timeout(flag, wait);
                } else {
                    *flag = false;
                }
            }
        }
    });
}

// ----------------------------------------------------------------------------------------------- persistence & script state

struct ScriptState {
    checked: bool,
    disabled: bool,
    models_ok: bool,
    catalog_sent: bool,
    files_loaded: bool,
    saved_wear_rev: u64,
    last_ui_rev: u64,
    ring_turn: [[usize; CATS]; 2],
    player_track: RebakeTrack,
    copy_track: RebakeTrack,
    last_worn_paint: [Option<PendingBake>; 2],
    applied_player_lead: usize,
    applied_other_lead: usize,
}

impl Default for ScriptState {
    fn default() -> Self {
        Self {
            checked: false,
            disabled: false,
            models_ok: false,
            catalog_sent: false,
            files_loaded: false,
            saved_wear_rev: 0,
            last_ui_rev: 0,
            ring_turn: [[0; CATS]; 2],
            player_track: RebakeTrack::default(),
            copy_track: RebakeTrack::default(),
            last_worn_paint: [None, None],
            applied_player_lead: usize::MAX,
            applied_other_lead: usize::MAX,
        }
    }
}

static SCRIPT_ST: Mutex<ScriptState> = Mutex::new(ScriptState {
    checked: false,
    disabled: false,
    models_ok: false,
    catalog_sent: false,
    files_loaded: false,
    saved_wear_rev: 0,
    last_ui_rev: 0,
    ring_turn: [[0; CATS]; 2],
    player_track: RebakeTrack { wait: [0; CATS], busy: [0; CATS], last: [0; CATS], without_owner: 0 },
    copy_track: RebakeTrack { wait: [0; CATS], busy: [0; CATS], last: [0; CATS], without_owner: 0 },
    last_worn_paint: [None, None],
    applied_player_lead: usize::MAX,
    applied_other_lead: usize::MAX,
});

fn load_saved_files(st: &mut ScriptState) {
    let mut g = ft::lock();
    for lead in [JASON, LUCIA] {
        let fname = ft::file_name(lead);
        let text = crate::data_dir()
            .map(|d| d.join(fname))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .filter(|t| t.len() < 512 * 1024);
        if let Some(t) = text {
            let (items, bad) = ft::from_text(&t);
            if bad > 0 {
                crate::log(&format!("freeform_tattoo: skipped {bad} unreadable line(s) in {fname}"));
            }
            g.leads[lead].worn = items.clone();
            g.leads[lead].kept = items;
        }
    }
    st.saved_wear_rev = g.wear_rev;
    st.last_ui_rev = g.rev;
    st.files_loaded = true;
}

fn save_files_if_dirty(st: &mut ScriptState) {
    let (wear_rev, snaps) = {
        let g = ft::lock();
        if g.wear_rev == st.saved_wear_rev {
            return;
        }
        (g.wear_rev, [g.leads[JASON].worn.clone(), g.leads[LUCIA].worn.clone()])
    };
    let Some(dir) = crate::data_dir() else { return };
    for lead in [JASON, LUCIA] {
        let dst = dir.join(ft::file_name(lead));
        let tmp = dst.with_extension("tmp");
        let text = ft::to_text(&snaps[lead]);
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &dst);
        }
    }
    st.saved_wear_rev = wear_rev;
    wake_worker();
}

fn ped_lead(ped: usize) -> Option<usize> {
    let rec = rd_ptr(ped + 0x20)?;
    match crate::mem::u32(rec + 0x174)? {
        MODEL_JASON_JOAAT => Some(JASON),
        MODEL_LUCIA_JOAAT => Some(LUCIA),
        _ => None,
    }
}

fn drive_one_ped(
    base: usize,
    ped: usize,
    kind: PedKind,
    wants: &[AtomicPtr<Slot>; CATS],
    shown: &[AtomicPtr<Slot>; CATS],
    owner_slot: &AtomicUsize,
    track: &mut RebakeTrack,
) {
    if ped < 0x1_0000 {
        owner_slot.store(0, Release);
        return;
    }
    let look = rd_ptr(ped + 0x28).unwrap_or(0);
    let owner = if look != 0 { owner_of(base, look) } else { 0 };
    owner_slot.store(owner, Release);
    let any = wants.iter().any(|w| !w.load(Acquire).is_null());
    if !any || look == 0 || now_ms().saturating_sub(GATE_LAST_MS.load(Acquire)) < 60 {
        return;
    }
    let Some(_nlock) = NativeLockGuard::acquire(base) else { return };
    let Some(_gate) = SkinGate::acquire(0) else { return };
    if owner != 0 {
        track.without_owner = 0;
        rebake_owner(base, owner, wants, shown, track);
    } else {
        track.without_owner = track.without_owner.wrapping_add(1);
        if track.without_owner % 60 == 30 {
            first_list_for(base, ped, kind);
        }
    }
}

// ----------------------------------------------------------------------------------------------- Windows coexistence check

#[cfg(target_os = "windows")]
fn nosee_ink_loaded() -> bool {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let wide: Vec<u16> = "nosee_ink.asi\0".encode_utf16().collect();
    unsafe { !GetModuleHandleW(wide.as_ptr()).is_null() }
}

#[cfg(not(target_os = "windows"))]
fn nosee_ink_loaded() -> bool {
    false
}

// ----------------------------------------------------------------------------------------------- hook installation

fn place_one_hook(base: usize, site: &HookSite, detour: usize, original: &AtomicUsize) -> Result<InstalledHook, String> {
    if !call_site_ok(base, site.rva, &site.sig) {
        return Err(format!("{}: unexpected bytes at +{:#x}", site.name, site.rva));
    }
    let entry = base + site.rva;
    let pro = &site.sig[..site.prologue_len];
    if hook::host_has_detours() {
        let link = hook::join_chain(entry, pro, detour, original)?;
        return Ok(InstalledHook::Link(link));
    }
    let (patch, _chained) = hook::hook_entry_detour_chainable(entry, pro, detour, original, site.name)?;
    hook::write_live(std::slice::from_ref(&patch)).map_err(|f| format!("{} (modified={})", f.reason, f.modified))?;
    Ok(InstalledHook::Patch(patch))
}

fn disable_with(reason: &str) {
    let mut g = ft::lock();
    g.enabled = false;
    g.ready = false;
    g.reason = reason.to_string();
    crate::log(&format!("freeform_tattoo: disabled: {reason}"));
}

// ----------------------------------------------------------------------------------------------- public lifecycle API

/// Reads `freeform_tattoos = on|off` from config (default on).
pub fn configure(cfg_text: &str) {
    let on = ft::parse_config(cfg_text);
    ENABLED.store(on, Release);
    let mut g = ft::lock();
    g.enabled = on;
    if !on {
        g.ready = false;
        g.reason = "Turned off in villain-wear-render.txt (set freeform_tattoos = on).".into();
        crate::log("freeform_tattoo: off (freeform_tattoos = off in config)");
    } else {
        g.reason.clear();
        crate::log("freeform_tattoo: on (Nosee Ink GPL-3.0 freeform skin baker)");
    }
}

/// Early startup hook placement (called from `startup::configure_features`).
pub fn place_early(game: usize) {
    if game == 0 || !ENABLED.load(Acquire) || HOOKED.load(Acquire) {
        return;
    }
    if nosee_ink_loaded() {
        disable_with("Nosee Ink (nosee_ink.asi) is active; Villain Wear Freeform Tattoos stayed off to avoid conflicts.");
        return;
    }
    let call_sites: [(&str, &CallSite); 8] = [
        ("S_TEXTURE", &S_TEXTURE),
        ("S_LETGO", &S_LETGO),
        ("S_BAKE", &S_BAKE),
        ("S_APPLY", &S_APPLY),
        ("S_OWNER", &S_OWNER),
        ("S_NEWOWNER", &S_NEWOWNER),
        ("S_LOCK", &S_LOCK),
        ("S_UNLOCK", &S_UNLOCK),
    ];
    for (name, s) in call_sites {
        if !call_site_ok(game, s.rva, &s.sig) {
            disable_with(&format!("game routine {name} at +{:#x} does not match 1.0.2.1", s.rva));
            return;
        }
    }
    BASE.store(game, Release);
    let _ = ring(); // allocate static slot ring before installing hooks

    let specs: [(&HookSite, usize, &AtomicUsize); 4] = [
        (&S_PICTURE, h_picture as *const () as usize, &ORIG_PICTURE),
        (&S_LIST, h_list as *const () as usize, &ORIG_LIST),
        (&S_BUILD, h_build as *const () as usize, &ORIG_BUILD),
        (&S_LEVEL, h_level as *const () as usize, &ORIG_LEVEL),
    ];
    let mut installed = Vec::with_capacity(4);
    for (site, detour, orig) in specs {
        match place_one_hook(game, site, detour, orig) {
            Ok(h) => installed.push(h),
            Err(why) => {
                // Roll back any hooks already placed
                for prev in installed {
                    match prev {
                        InstalledHook::Link(l) => { let _ = hook::leave_chain(l); }
                        InstalledHook::Patch(p) => { let _ = hook::write_live(&[hook::undo(&p)]); }
                    }
                }
                disable_with(&format!("baker hook failed: {why}"));
                return;
            }
        }
    }
    if let Ok(mut g) = INSTALLED_HOOKS.lock() {
        *g = installed;
    }
    HOOKED.store(true, Release);
    start_worker();
    crate::log("freeform_tattoo: skin baker hooks in place (S_PICTURE, S_LIST, S_BUILD, S_LEVEL)");
}

/// Menu closed without Wear: revert uncommitted freeform tattoo edits on `COPY_PED`.
pub fn on_menu_closed() {
    if ft::revert_unworn_all() {
        wake_worker();
    }
}

/// Save-load reset: forgets stale ped/owner pointers so baker reattaches cleanly to the new world.
pub fn on_save_load() {
    PLAYER_ENTITY.store(0, Release);
    COPY_ENTITY.store(0, Release);
    PLAYER_OWNER.store(0, Release);
    COPY_OWNER.store(0, Release);
    for c in 0..CATS {
        SHOWN_PLAYER[c].store(std::ptr::null_mut(), Release);
        SHOWN_COPY[c].store(std::ptr::null_mut(), Release);
    }
    if let Ok(mut st) = SCRIPT_ST.try_lock() {
        st.player_track = RebakeTrack::default();
        st.copy_track = RebakeTrack::default();
        st.applied_player_lead = usize::MAX;
        st.applied_other_lead = usize::MAX;
    }
}

/// Loader-lock safe atomic shutdown flag (Windows `DLL_PROCESS_DETACH`).
pub fn mark_unloading() {
    UNLOADING.store(true, Release);
}

/// Full Linux teardown: unhooks all 4 skin-baker routines, drains in-flight callbacks, and releases textures.
pub fn unload() {
    mark_unloading();
    wake_worker();
    for c in 0..CATS {
        WANT_PLAYER[c].store(std::ptr::null_mut(), Release);
        WANT_COPY[c].store(std::ptr::null_mut(), Release);
        WANT_OTHER[c].store(std::ptr::null_mut(), Release);
    }
    if let Ok(mut hooks) = INSTALLED_HOOKS.try_lock() {
        for h in hooks.drain(..) {
            match h {
                InstalledHook::Link(l) => { let _ = hook::leave_chain(l); }
                InstalledHook::Patch(p) => { let _ = hook::write_live(&[hook::undo(&p)]); }
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(50);
    while BUSY.load(Acquire) > 0 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    HOOKED.store(false, Release);
}

/// Per-frame script-thread tick (`script_host.rs`).
pub fn tick() {
    if !ENABLED.load(Acquire) || UNLOADING.load(Acquire) || !HOOKED.load(Acquire) || FAULTS.load(Relaxed) >= 5 {
        return;
    }
    let base = game_base();
    if base == 0 {
        return;
    }
    let Ok(mut st) = SCRIPT_ST.try_lock() else { return };
    if st.disabled {
        return;
    }
    if !st.files_loaded {
        load_saved_files(&mut st);
        wake_worker();
    }
    if !st.models_ok {
        if read_template_models(base) {
            st.models_ok = true;
            ft::lock().ready = true;
            crate::log("freeform_tattoo: D_DECOR skin templates loaded; ready");
        } else {
            return;
        }
    }
    if !st.catalog_sent {
        let cands = scan_decor_candidates(base);
        if !cands.is_empty() {
            if let Ok(mut slot) = bus().raw_candidates.lock() {
                *slot = Some(cands);
            }
            st.catalog_sent = true;
            wake_worker();
        }
    }

    tidy_ring(base);

    // Sync active lead & copy pointers
    let player_ped = rd_ptr(base + RVA_PLAYER_PED).unwrap_or(0);
    let copy_ped = crate::preview_copy::COPY_PED.load(Acquire);
    PLAYER_ENTITY.store(player_ped, Release);
    COPY_ENTITY.store(if copy_ped != player_ped { copy_ped } else { 0 }, Release);

    let active_lead = ped_lead(copy_ped).or_else(|| ped_lead(player_ped)).unwrap_or(JASON);
    if let Some(pl) = ped_lead(player_ped) {
        PLAYER_WHO.store(pl, Release);
    }
    {
        let mut g = ft::lock();
        if g.edit_lead != active_lead {
            g.edit_lead = active_lead;
            g.rev = g.rev.wrapping_add(1);
        }
        if g.rev != st.last_ui_rev {
            st.last_ui_rev = g.rev;
            wake_worker();
        }
    }

    save_files_if_dirty(&mut st);

    // Consume new baked sheets from background worker and upload via S_TEXTURE
    for lead in [JASON, LUCIA] {
        let pending = bus().pending_worn[lead].try_lock().ok().and_then(|mut g| g.take());
        if let Some(p) = pending {
            st.last_worn_paint[lead] = Some(p);
            if lead == PLAYER_WHO.load(Acquire) {
                st.applied_player_lead = usize::MAX;
            } else {
                st.applied_other_lead = usize::MAX;
            }
        }
    }

    let st = &mut *st;
    let pwho = PLAYER_WHO.load(Acquire).min(1);
    let other_who = 1 - pwho;
    if st.applied_player_lead != pwho {
        if let Some(ref p) = st.last_worn_paint[pwho] {
            if upload_to_slots(base, p.lead, &p.parts, p.touch, &WANT_PLAYER, Some(&SHOWN_PLAYER), &mut st.ring_turn) {
                st.applied_player_lead = pwho;
            }
        }
    }
    if st.applied_other_lead != other_who {
        if let Some(ref p) = st.last_worn_paint[other_who] {
            if upload_to_slots(base, p.lead, &p.parts, p.touch, &WANT_OTHER, None, &mut st.ring_turn) {
                st.applied_other_lead = other_who;
            }
        }
    }

    if let Some(p) = bus().pending_copy.try_lock().ok().and_then(|mut g| g.take()) {
        let ok = upload_to_slots(base, p.lead, &p.parts, p.touch, &WANT_COPY, Some(&SHOWN_COPY), &mut st.ring_turn);
        if !ok {
            // Re-queue if ring was briefly full
            if let Ok(mut slot) = bus().pending_copy.lock() {
                *slot = Some(p);
            }
        }
    }

    if crate::vise_link::save_loading(base) || crate::vise_link::cutscene_playing() {
        return;
    }

    // Rebake both PLAYER_PED (worn) and COPY_PED (live preview)
    drive_one_ped(
        base,
        player_ped,
        PedKind::Player,
        &WANT_PLAYER,
        &SHOWN_PLAYER,
        &PLAYER_OWNER,
        &mut st.player_track,
    );
    if copy_ped != 0 && copy_ped != player_ped {
        drive_one_ped(
            base,
            copy_ped,
            PedKind::Copy,
            &WANT_COPY,
            &SHOWN_COPY,
            &COPY_OWNER,
            &mut st.copy_track,
        );
    } else {
        COPY_OWNER.store(0, Release);
    }
}

// ----------------------------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_prologues_are_instruction_aligned_and_within_sig() {
        for site in [&S_PICTURE, &S_LIST, &S_BUILD, &S_LEVEL] {
            assert!(site.prologue_len >= 5 && site.prologue_len <= site.sig.len(), "{}", site.name);
        }
        // S_PICTURE must stop before the RIP-relative `0F 84 8E 00 00 00` branch at byte 10
        assert_eq!(S_PICTURE.prologue_len, 10);
        assert_eq!(&S_PICTURE.sig[10..12], &[0x0F, 0x84]);
    }

    #[test]
    fn fill_slot_sets_valid_preset_layers_and_released_state() {
        let mut s = Slot::new();
        let mut tmpl = TemplateModel::default();
        tmpl.ok = true;
        tmpl.tex_hash = 0xDEAD_BEEF_CAFE_BABE;
        put_u32(&mut tmpl.preset, 0x08, 0x03);
        put_u32(&mut tmpl.preset, 0x6C, K_PARTS[0].category);

        fill_slot(&mut s, &tmpl, 0, true, true);

        assert_eq!(get_u32(&s.preset, 0x0C), K_PARTS[0].uv_set);
        assert_eq!(get_u32(&s.preset, 0x08), 1);
        assert_eq!(get_u32(&s.preset, 0xA4), K_LAYERS as u32);
        assert_eq!(get_u64(&s.preset, 0xA8), s.layer.as_ptr() as u64);
        assert_eq!(get_u64(&s.preset, 0xB8), s.extra.as_ptr() as u64);
        assert_eq!(get_u64(&s.layer[0], 0x08), tmpl.tex_hash);
        assert_eq!(get_u32(&s.layer[0], 0x44), K_INK_COLOUR);
        assert_eq!(get_u32(&s.layer[1], 0x44), 0); // dye layer has tone=0
        assert!(slot_released(&s), "freshly filled slot has no active picture refs");

        // Setting a picture ref in layer[0]+0x120 marks slot as busy until cleared
        put_u32(&mut s.layer[0], 0x120, 0x0000_0042);
        assert!(!slot_released(&s));
        put_u32(&mut s.layer[0], 0x120, 0x8000_0000);
        assert!(slot_released(&s));
    }

    #[test]
    fn category_group_names_cover_all_three_skin_parts() {
        assert_eq!(category_group_name(K_PARTS[0].category), "Upper Body");
        assert_eq!(category_group_name(K_PARTS[1].category), "Legs");
        assert_eq!(category_group_name(K_PARTS[2].category), "Head");
        assert_eq!(category_group_name(0), "In-Game");
    }
}
