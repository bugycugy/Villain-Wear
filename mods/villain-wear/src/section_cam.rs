//! The section camera: while the studio is open the picture the game is about to draw is replaced by ours, a camera
//! that frames the part of the body the open section is about (feet for shoes, wrist for watches ...), on the preview
//! copy (or the player when there is none). No script camera is made; the game's cameras keep running underneath and
//! are back the moment the studio closes.
//!
//! Ported from Modmee 0.26.2 (GPL-3.0, creator.inc "the view": cv_frame_cb, cv_hook_install, cv_hook2_install,
//! cc_cam_view). The game writes its final camera picture in one place (a 15-byte routine at S_CAM_FINAL_SET that
//! copies a frame into the final frame); a stub there runs the copy and then `frame_cb` on the final frame. A second
//! stub, where the game hands that final frame on each frame (S_CAM_TO_VIEW), writes ours over it just before.
//!
//! Threads: `frame_cb` runs on the game's camera threads; `tick` (targets, framing) runs on the script thread through
//! VISE. They share only atomics. The studio lamps (setting `studio_lights`) use the DRAW_LIGHT_WITH_RANGE native.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::*};
use std::sync::Mutex;

const S_CAM_FINAL_SET: (usize, [u8; 16]) =
    (0x05DB_2BD0, [0x48, 0x89, 0xca, 0x48, 0x8d, 0x0d, 0x66, 0xa3, 0x27, 0x04, 0xe9, 0xd1, 0xcc, 0x5f, 0xff, 0xcc]);
const S_CAM_TO_VIEW: (usize, [u8; 16]) =
    (0x00A8_1B08, [0x48, 0x8d, 0x15, 0x31, 0xb4, 0x5a, 0x09, 0x48, 0x89, 0xf9, 0xe8, 0x99, 0xdd, 0x92, 0x04, 0x48]);
/// The final camera frame and the routine that copies a frame into it (both referenced by the sites' own code).
const FINAL_RVA: usize = 0x0A02_CF40;
const COPY_RVA: usize = 0x053A_F8B0;

// Per-frame studio lamps from the camera hook (Modmee 0.43.7 `creator.inc` CvLamps, GPL-3.0-or-later):
// drawing `DRAW_LIGHT_WITH_RANGE` only on script ticks drops the lamps on every render frame with no tick (strobe).
// Calling the light routine directly under its own lock from the camera hand-over hook lights every rendered picture once.
const S_DRAW_LIGHT: (usize, [u8; 16]) =
    (0x03C0_7A90, [0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce, 0x78, 0x53, 0x48]);
const S_DRAW_LIGHT_FN: (usize, [u8; 16]) =
    (0x03C3_4B80, [0x48, 0x83, 0xec, 0x48, 0xc5, 0xf8, 0x28, 0x11, 0xc5, 0xfa, 0x10, 0x44, 0x24, 0x70, 0xc5, 0xfa]);
const S_LOCK_ENTER: (usize, [u8; 16]) =
    (0x0000_4B40, [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c, 0x48]);
const S_LOCK_LEAVE: (usize, [u8; 16]) =
    (0x04D9_DAB0, [0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a, 0x49, 0xb8, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff]);
const CVL_LOCK_RVA: usize = 0x0AAD_44E0;
const S_CVL_TID: (usize, [u8; 18]) =
    (0x0000_4B5E, [0x48, 0x8b, 0x00, 0x8b, 0xb8, 0x54, 0x14, 0x00, 0x00, 0x83, 0xff, 0xff, 0x0f, 0x84, 0x83, 0x00, 0x00, 0x00]);
const S_CVL_LAZY: (usize, [u8; 22]) =
    (0x0000_4BF3, [0x4c, 0x8d, 0xb0, 0x54, 0x14, 0x00, 0x00, 0xe8, 0xa1, 0x19, 0x0d, 0x01, 0x89, 0xc7, 0x41, 0x89, 0x06, 0xe9, 0x67, 0xff, 0xff, 0xff]);

const fn pack_rgb(rgb: [u8; 3]) -> u32 {
    ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

const fn unpack_rgb(v: u32) -> [u8; 3] {
    [((v >> 16) & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, (v & 0xFF) as u8]
}

const DEFAULT_LIGHT_SPEC: cac_core::camera::StudioLightingSpec = cac_core::camera::StudioLighting::NeutralStudio.spec();

static CVL_INIT: AtomicU8 = AtomicU8::new(0); // 0 untouched, 1 ok, 2 refused/faulted
static CVL_ARMED: AtomicBool = AtomicBool::new(false); // studio open & studio_lights enabled
static STUDIO_LIGHT_PRESET: AtomicU8 = AtomicU8::new(cac_core::camera::StudioLighting::NeutralStudio as u8);
static CVL_KEY_RGB: AtomicU32 = AtomicU32::new(pack_rgb(DEFAULT_LIGHT_SPEC.key_rgb));
static CVL_FILL_RGB: AtomicU32 = AtomicU32::new(pack_rgb(DEFAULT_LIGHT_SPEC.fill_rgb));
static CVL_KEY_INTENSITY: AtomicU32 = AtomicU32::new(DEFAULT_LIGHT_SPEC.key_intensity.to_bits());
static CVL_FILL_SCALE: AtomicU32 = AtomicU32::new(DEFAULT_LIGHT_SPEC.fill_scale.to_bits());
static CVL_FN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Switches the active Studio Lighting preset instantaneously across both camera-hook and script-tick lamp paths
/// and updates the live studio clock target (cleanly restoring the game clock in `World` mode or on studio close).
pub fn set_lighting_preset(preset: cac_core::camera::StudioLighting) {
    let spec = preset.spec();
    STUDIO_LIGHT_PRESET.store(preset as u8, Relaxed);
    CVL_KEY_RGB.store(pack_rgb(spec.key_rgb), Relaxed);
    CVL_FILL_RGB.store(pack_rgb(spec.fill_rgb), Relaxed);
    CVL_FILL_SCALE.store(spec.fill_scale.to_bits(), Relaxed);
    // Release-publish colour & fill scale before intensity so camera threads Acquire-loading intensity see consistent lamps.
    CVL_KEY_INTENSITY.store(spec.key_intensity.to_bits(), Release);
    crate::noon::set_target_clock(preset.clock());
    let cap = CAPTURE_CENTRED.load(Relaxed);
    if CVL_ARMED.load(Acquire) || cap {
        crate::studio_postfx::set_preset(CVL_ARMED.load(Acquire).then_some(preset), cap);
    }
}

/// Active Studio Lighting preset.
pub fn lighting_preset() -> cac_core::camera::StudioLighting {
    cac_core::camera::StudioLighting::from_index(STUDIO_LIGHT_PRESET.load(Relaxed))
}
static CVL_LOCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CVL_ENTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CVL_LEAVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CVL_LAZY_OK: AtomicBool = AtomicBool::new(false);
static CVL_TLS_SLOT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CVL_LAST_LIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CVL_LAST_VIEW_LIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CVL_HOOK_LOGGED: AtomicBool = AtomicBool::new(false);

/// Our picture is written (the studio is open and a target is framed).
static ON: AtomicBool = AtomicBool::new(false);
/// Hooks: 0 not tried, 1 in place, 2 refused (never tried again this run).
static HOOKED: AtomicU8 = AtomicU8::new(0);
static UNLOADING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicU32 = AtomicU32::new(0);
static PATCHES: Mutex<Vec<crate::hook::Patch>> = Mutex::new(Vec::new());
static FRAMES: AtomicU32 = AtomicU32::new(0);
/// Latest eased studio camera basis for in-game Sims 4 face sculpt projection (non-blocking `try_lock` from camera thread).
static LIVE_CAM: Mutex<Option<cac_body_pure::face_mesh::CamBasis>> = Mutex::new(None);
/// Latest preview-copy live head bone pose (or entity fallback) for Sims 4 face sculpt projection.
static LIVE_POSE: Mutex<Option<crate::cam_frame::LiveHeadPose>> = Mutex::new(None);

pub fn live_cam() -> Option<cac_body_pure::face_mesh::CamBasis> {
    ON.load(Acquire).then(|| LIVE_CAM.try_lock().ok().and_then(|g| *g)).flatten()
}

pub(crate) fn live_pose() -> Option<crate::cam_frame::LiveHeadPose> {
    ON.load(Acquire).then(|| LIVE_POSE.try_lock().ok().and_then(|g| *g)).flatten()
}

struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, AcqRel);
    }
}

/// Complete camera target + lens snapshot committed atomically so the camera thread never reads torn mixtures.
#[derive(Clone, Copy, Debug)]
struct CamTarget {
    tx: f32,
    ty: f32,
    tz: f32,
    head: f32,
    pitch: f32,
    dist: f32,
    fov: f32,
    side: f32,
    near: f32,
    far: f32,
}

static CAM_TARGET: Mutex<CamTarget> = Mutex::new(CamTarget {
    tx: 0.0,
    ty: 0.0,
    tz: 0.0,
    head: 0.0,
    pitch: 0.0,
    dist: 2.0,
    fov: 32.0,
    side: 0.0,
    near: 0.05,
    far: 0.0,
});

fn load_target() -> CamTarget {
    *CAM_TARGET.lock().unwrap_or_else(|e| e.into_inner())
}

fn store_target(t: CamTarget) {
    *CAM_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = t;
}

/// Card capture running: the target is centred in the game frame (no sideways shift). The shift only makes room for
/// our panel, which is not in the captured frame, and with it the crop reached the game's minimap in the bottom-left
/// corner (run 20, 12-10: a light-blue box in the upper and legs cards; no HUD-hide native is known, findings/C).
pub static CAPTURE_CENTRED: AtomicBool = AtomicBool::new(false);

static LAST_TARGET_LO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_TARGET_HI: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_PED_HEAD: Mutex<Option<((u64, u64), f32)>> = Mutex::new(None);
static COLLIDE_CACHE: Mutex<Option<([f32; 3], [f32; 3], f32, u64)>> = Mutex::new(None);

fn clear_live_pose() {
    if let Ok(mut lp) = LIVE_POSE.try_lock() {
        *lp = None;
    }
}

fn ld(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Relaxed))
}
fn st(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Relaxed);
}

/// Where the picture is between frames: it moves a part of the way to where it was asked to be each frame, so a
/// change of section glides instead of jumping (Modmee's ease 0.30).
struct Ease {
    h: f32,
    p: f32,
    d: f32,
    t: [f32; 3],
    last_ms: u64,
    primed: bool,
}
static EASE: Mutex<Ease> = Mutex::new(Ease { h: 0.0, p: 0.0, d: 0.0, t: [0.0; 3], last_ms: 0, primed: false });
const EASE_K: f32 = 0.30;
/// Set when the framed ped handle changes so `write_frame` snaps cleanly instead of gliding between models at the same spot.
static SNAP_NEXT: AtomicBool = AtomicBool::new(false);
/// Verified 1.0.2.1 `camFrame` cut flags (`Flag_HasCutPosition | Flag_HasCutOrientation` at `+0xA4`, low u16 of `m[41]`).
/// Tested by `0x0087_4E80` (`test byte ptr [rdi+0xA4], 0x0C`) to clear viewport history (`vp+0x8A0` bit 3), matching
/// `prev_view = cur_view` and resetting previous lens/FOV so camera cuts never smear TAA or motion blur.
const CAM_FRAME_CUT_FLAGS: u16 = 0x000C;
/// Queued on camera snaps (studio open, ped switch, far jump) and on studio close so the very next `S_CAM_TO_VIEW`
/// hand-over sets `CAM_FRAME_CUT_FLAGS` for one frame.
static CUT_PENDING: AtomicBool = AtomicBool::new(false);
/// Set when we wrote `CAM_FRAME_CUT_FLAGS` into `FINAL_RVA`, so the following `S_CAM_TO_VIEW` clears our bits once.
static CUT_BIT_WRITTEN: AtomicBool = AtomicBool::new(false);

/// Applies or clears `CAM_FRAME_CUT_FLAGS` in the low 16 bits of `m[41]` (`frame + 0xA4`), leaving the upper 16 bits
/// and all other flag bits untouched. `from_view = true` (`S_CAM_TO_VIEW`) consumes `CUT_PENDING` once per rendered
/// picture; `from_view = false` (`S_CAM_FINAL_SET`) mirrors a pending cut without consuming it so `S_CAM_TO_VIEW` sees it.
fn apply_cut_flags(m: &mut [f32], from_view: bool) {
    if m.len() <= 41 {
        return;
    }
    let set_cut = if from_view {
        if CUT_PENDING.swap(false, AcqRel) {
            Some(true)
        } else if CUT_BIT_WRITTEN.swap(false, AcqRel) {
            Some(false)
        } else {
            None
        }
    } else if CUT_PENDING.load(Acquire) {
        Some(true)
    } else {
        None
    };
    let Some(enable) = set_cut else { return };
    let bits = m[41].to_bits();
    let flags = (bits & 0xFFFF) as u16;
    let next = if enable {
        CUT_BIT_WRITTEN.store(true, Release);
        flags | CAM_FRAME_CUT_FLAGS
    } else {
        flags & !CAM_FRAME_CUT_FLAGS
    };
    m[41] = f32::from_bits((bits & 0xFFFF_0000) | u32::from(next));
}

/// Frame-rate independent easing share (Modmee 0.43.7 `core/ease.hpp`: `1 - (1 - share)^(min(dt, 0.25) * 60)`).
fn share_of(share: f32, dt_ms: u64) -> f32 {
    let dt = (dt_ms as f32 * 0.001).clamp(1.0 / 240.0, 0.25);
    1.0 - (1.0 - share).powf(dt * 60.0)
}

/// When the eased framing last moved more than `STILL_EPS_M` in one picture, and when a picture was last written
/// (GetTickCount64 ms). The card capture shoots only after the camera stood still a while (`still_ms`).
static LAST_MOVE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_WRITE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 2 mm at the target (about 0.4 card pixels in the head view).
const STILL_EPS_M: f32 = 0.002;

/// The card capture holds the framing still while it works (`hold`): the target is no longer re-read from the bones
/// each tick, so the copy's idle sway moves the copy, not the whole picture (run 12, 12-10: "base head failed
/// (unstable)" three times, the camera following the head bone by a few cm). `HELD_VIEW` = the view the held
/// framing belongs to (255 none yet).
static HOLD: AtomicBool = AtomicBool::new(false);
static HELD_VIEW: AtomicU8 = AtomicU8::new(255);
static HELD_AIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HELD_AIM_OVERRIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const SET_ENTITY_HEADING: u64 = 0xBA3B9AE430D463F9;
/// Turntable base heading (radians) latched when the studio opens so horizontal rotation spins the
/// preview character instead of orbiting the camera into nearby walls/furniture.
static TURNTABLE_BASE: AtomicU32 = AtomicU32::new(0);
static TURNTABLE_LOCKED: AtomicBool = AtomicBool::new(false);

/// The owner switched the section camera off from the menu (Numpad * or a long L3 press; owner 12-10 run 12: hair
/// partly missing while our camera draws). Until toggled again or the menu closes.
static USER_OFF: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    crate::mem::tick_ms()
}

fn site_bytes_eq(base: usize, rva: usize, expected: &[u8]) -> bool {
    let mut b = [0u8; 32];
    expected.len() <= b.len() && crate::mem::bytes(base + rva, &mut b[..expected.len()]) && b[..expected.len()] == *expected
}

fn cvl_init_once(base: usize) {
    if base == 0 || CVL_INIT.load(Acquire) != 0 {
        return;
    }
    if CVL_INIT.compare_exchange(0, 2, AcqRel, Acquire).is_err() {
        return;
    }
    let hd = base + S_DRAW_LIGHT.0;
    let fn_at = base + S_DRAW_LIGHT_FN.0;
    let en_at = base + S_LOCK_ENTER.0;
    let lv_at = base + S_LOCK_LEAVE.0;
    let lk_at = base + CVL_LOCK_RVA;
    let mut hb = [0u8; 16];
    let mut why: Option<&'static str> = None;
    let mut jumped = false;
    if !crate::mem::bytes(hd, &mut hb) {
        why = Some("handler unreadable");
    } else if hb != S_DRAW_LIGHT.1 {
        jumped = hb[0] == 0xe9 && hb[5..16] == S_DRAW_LIGHT.1[5..16];
        if !jumped {
            why = Some("handler prologue differs");
        }
    }
    let mut fn_b = [0u8; 16];
    let mut en_b = [0u8; 16];
    let mut lv_b = [0u8; 16];
    if why.is_none() && !(crate::mem::bytes(fn_at, &mut fn_b) && fn_b == S_DRAW_LIGHT_FN.1) {
        why = Some("light routine differs");
    }
    if why.is_none()
        && !(crate::mem::bytes(en_at, &mut en_b)
            && crate::hook::call_site_ok(&en_b, &S_LOCK_ENTER.1)
            && crate::mem::bytes(lv_at, &mut lv_b)
            && crate::hook::call_site_ok(&lv_b, &S_LOCK_LEAVE.1))
    {
        why = Some("lock routines differ");
    }
    let rel_target = |at: usize, next_off: usize| -> Option<usize> {
        let mut r = [0u8; 4];
        crate::mem::bytes(at, &mut r).then(|| (at + next_off).wrapping_add(i32::from_le_bytes(r) as isize as usize))
    };
    if why.is_none() {
        let mut b3 = [0u8; 3];
        if !(crate::mem::bytes(hd + 0x0f, &mut b3) && b3 == [0x48, 0x8d, 0x3d] && rel_target(hd + 0x12, 4) == Some(lk_at)) {
            why = Some("handler takes another lock");
        }
    }
    if why.is_none() && !(crate::mem::u8(hd + 0x19) == Some(0xe8) && rel_target(hd + 0x1a, 4) == Some(en_at)) {
        why = Some("handler enters lock differently");
    }
    if why.is_none() && !(crate::mem::u8(hd + 0x4f) == Some(0xe8) && rel_target(hd + 0x50, 4) == Some(fn_at)) {
        why = Some("handler calls another routine");
    }
    if why.is_none() && !(crate::mem::u8(hd + 0x5d) == Some(0xe9) && rel_target(hd + 0x5e, 4) == Some(lv_at)) {
        why = Some("handler leaves lock differently");
    }
    if let Some(w) = why {
        crate::log(&format!("studio_lights: hook lamps off ({w}) - falling back to script-tick lamps"));
        return;
    }
    CVL_LAZY_OK.store(site_bytes_eq(base, S_CVL_TID.0, &S_CVL_TID.1) && site_bytes_eq(base, S_CVL_LAZY.0, &S_CVL_LAZY.1), Release);
    CVL_LOCK.store(lk_at, Release);
    CVL_ENTER.store(en_at, Release);
    CVL_LEAVE.store(lv_at, Release);
    CVL_FN.store(fn_at, Release);
    CVL_INIT.store(1, Release);
    crate::log(&format!(
        "studio_lights: per-frame hook lamps ready (Modmee CvLamps method{})",
        if jumped { "; handler detoured, calling inner routine under lock" } else { "" }
    ));
}

fn cvl_title_tls_block() -> Option<usize> {
    #[cfg(target_os = "linux")]
    if let Some(blk) = crate::host().map(|h| h.memory().title_tls_block()).filter(|&b| b >= 0x1_0000) {
        return Some(blk);
    }
    crate::preview_copy::tls_block_for_slot(CVL_TLS_SLOT.load(Acquire))
}

fn cvl_game_thread() -> bool {
    let Some(blk) = cvl_title_tls_block() else { return false };
    let Some(idx_raw) = crate::mem::u32(blk + 0x1454) else { return false };
    if (idx_raw as i32) != -1 {
        return true;
    }
    CVL_LAZY_OK.load(Acquire) && crate::mem::u8(blk + 8).unwrap_or(0) != 0
}

fn cvl_draw_one(fn_at: usize, lock_at: usize, enter_at: usize, leave_at: usize, p: [f32; 3], c: [i32; 3], range: f32, inten: f32) -> bool {
    #[repr(C, align(16))]
    struct Pos4([f32; 4]);
    type LockFn = unsafe extern "win64" fn(usize);
    type DrawFn = unsafe extern "win64" fn(*const [f32; 4], i32, i32, i32, f32, f32);
    let pos = Pos4([p[0], p[1], p[2], 0.0]);
    // SAFETY: verified 1.0.2.1 `sysCriticalSectionToken::Lock`/`Unlock` and `DRAW_LIGHT_WITH_RANGE` inner routine,
    // called on a game thread under `guard::guarded`; `leave` always runs when `enter` succeeded.
    unsafe {
        let enter: LockFn = std::mem::transmute(enter_at);
        let leave: LockFn = std::mem::transmute(leave_at);
        let draw: DrawFn = std::mem::transmute(fn_at);
        if crate::guard::guarded(|| enter(lock_at)).is_err() {
            return false;
        }
        let ok = crate::guard::guarded(|| draw(&pos.0, c[0], c[1], c[2], range, inten)).is_ok();
        let _ = crate::guard::guarded(|| leave(lock_at));
        ok
    }
}

fn cvl_try_draw(t: [f32; 3], h: f32, from_view: bool) {
    if !CVL_ARMED.load(Acquire) {
        return;
    }
    let key = f32::from_bits(CVL_KEY_INTENSITY.load(Acquire));
    if !(key.is_finite() && key > 0.0) {
        return;
    }
    let fn_at = CVL_FN.load(Acquire);
    if fn_at == 0 {
        return;
    }
    let ms = now_ms();
    // Draw once per rendered frame from `S_CAM_TO_VIEW`; only allow `S_CAM_FINAL_SET` if `S_CAM_TO_VIEW` hasn't lit recently.
    if !from_view && ms.saturating_sub(CVL_LAST_VIEW_LIT_MS.load(Relaxed)) < 100 {
        return;
    }
    if !cvl_game_thread() {
        return;
    }
    let lock_at = CVL_LOCK.load(Acquire);
    let enter_at = CVL_ENTER.load(Acquire);
    let leave_at = CVL_LEAVE.load(Acquire);
    if lock_at == 0 || enter_at == 0 || leave_at == 0 {
        return;
    }
    let key_rgb = unpack_rgb(CVL_KEY_RGB.load(Relaxed));
    let fill_rgb = unpack_rgb(CVL_FILL_RGB.load(Relaxed));
    let fill_scale = f32::from_bits(CVL_FILL_SCALE.load(Relaxed));
    let fill_inten = if fill_scale.is_finite() && fill_scale > 0.0 { key * fill_scale } else { 0.0 };
    let spots = lamp_spots(t, h);
    let mut ok = cvl_draw_one(
        fn_at,
        lock_at,
        enter_at,
        leave_at,
        spots[0],
        [i32::from(key_rgb[0]), i32::from(key_rgb[1]), i32::from(key_rgb[2])],
        LAMP_RANGE,
        key,
    );
    if ok && fill_inten > 0.0 {
        ok = cvl_draw_one(
            fn_at,
            lock_at,
            enter_at,
            leave_at,
            spots[1],
            [i32::from(fill_rgb[0]), i32::from(fill_rgb[1]), i32::from(fill_rgb[2])],
            LAMP_RANGE,
            fill_inten,
        );
    }
    if ok {
        CVL_LAST_LIT_MS.store(ms, Relaxed);
        if from_view {
            CVL_LAST_VIEW_LIT_MS.store(ms, Relaxed);
        }
        if !CVL_HOOK_LOGGED.swap(true, Relaxed) {
            crate::log(&format!("studio_lights: first per-frame hook lamp drawn (from_view={from_view})"));
        }
    } else {
        CVL_FN.store(0, Release);
        crate::log("studio_lights: per-frame hook lamp faulted - falling back to script-tick lamps");
    }
}

unsafe extern "win64" fn frame_cb_common(frame: *mut f32, from_view: bool) {
    if UNLOADING.load(Acquire) || frame.is_null() {
        return;
    }
    let on = ON.load(Acquire);
    let return_cut = !on && from_view && CUT_PENDING.load(Acquire);
    if !on && !return_cut {
        return;
    }
    BUSY.fetch_add(1, AcqRel);
    let _busy = BusyGuard;
    if UNLOADING.load(Acquire) {
        return;
    }
    let on = ON.load(Acquire);
    if !on && !(from_view && CUT_PENDING.load(Acquire)) {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let _ = crate::guard::guarded(|| {
            // SAFETY: the game's final camera frame (at least 0x2c floats, Modmee reads that many), ours to change here.
            let m = unsafe { std::slice::from_raw_parts_mut(frame, 0x2c) };
            if on {
                if let Some((t, h)) = write_frame(m) {
                    apply_cut_flags(m, from_view);
                    cvl_try_draw(t, h, from_view);
                }
            } else if CUT_PENDING.swap(false, AcqRel) && m.len() > 41 {
                // Studio just closed: mark one returning gameplay frame as a camera cut without touching gameplay
                // transform/lens; the game's own camera copy overwrites FINAL_RVA on the next gameplay frame.
                CUT_BIT_WRITTEN.store(false, Release);
                let bits = m[41].to_bits();
                let next = ((bits & 0xFFFF) as u16) | CAM_FRAME_CUT_FLAGS;
                m[41] = f32::from_bits((bits & 0xFFFF_0000) | u32::from(next));
            }
        });
    });
}

/// Called by `S_CAM_FINAL_SET` stub with the game's final frame (floats).
unsafe extern "win64" fn frame_cb_final(frame: *mut f32) {
    unsafe { frame_cb_common(frame, false) };
}

/// Called by `S_CAM_TO_VIEW` stub with the game's final frame (floats) once per rendered picture.
unsafe extern "win64" fn frame_cb_view(frame: *mut f32) {
    unsafe { frame_cb_common(frame, true) };
}

fn write_frame(m: &mut [f32]) -> Option<([f32; 3], f32)> {
    let tgt = load_target();
    let (wh, wp, wd, fov) = (tgt.head, tgt.pitch, tgt.dist, tgt.fov);
    let wt = [tgt.tx, tgt.ty, tgt.tz];
    if !(wh + wp + wd + fov + wt[0] + wt[1] + wt[2]).is_finite() || wd <= 0.1 || !(5.0..=90.0).contains(&fov) {
        return None;
    }
    // Never skip writing `m` on contention (which leaks a single frame of game camera = flicker),
    // and deduplicate easing so `EASE` steps at most once per millisecond even when both camera hooks fire.
    let (h, p, d, t) = {
        let mut e = EASE.lock().unwrap_or_else(|err| err.into_inner());
        let ms = now_ms();
        let dt_ms = ms.saturating_sub(e.last_ms);
        let far_jump = (0..3).map(|i| (wt[i] - e.t[i]).powi(2)).sum::<f32>() >= 1.0;
        let snap = !e.primed || dt_ms > 400 || far_jump || SNAP_NEXT.swap(false, Relaxed);
        if snap {
            CUT_PENDING.store(true, Release);
        }
        if !snap && ms <= e.last_ms {
            LAST_WRITE_MS.store(ms, Relaxed);
            (e.h, e.p, e.d, e.t)
        } else {
            e.last_ms = ms;
            e.primed = true;
            let k = if snap { 1.0 } else { share_of(EASE_K, dt_ms.max(1)) };
            let dh = (wh - e.h + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            // how far this picture moves the camera: the turn and tilt at the target's distance, the dolly, the target
            let step = (dh * k * e.d).abs().max(((wp - e.p) * k * e.d).abs()).max(((wd - e.d) * k).abs()).max((0..3).map(|i| ((wt[i] - e.t[i]) * k).abs()).fold(0.0, f32::max));
            if snap || !(step < STILL_EPS_M) {
                LAST_MOVE_MS.store(ms, Relaxed);
            }
            LAST_WRITE_MS.store(ms, Relaxed);
            e.h = if snap { wh } else { e.h + dh * k };
            e.p += (wp - e.p) * k;
            e.d += (wd - e.d) * k;
            for i in 0..3 {
                e.t[i] += (wt[i] - e.t[i]) * k;
            }
            (e.h, e.p, e.d, e.t)
        }
    };
    // from the target to the camera; the camera looks back along it
    let out = [p.cos() * h.cos(), p.cos() * h.sin(), p.sin()];
    let f = [-out[0], -out[1], -out[2]];
    let mut r = [f[1], -f[0], 0.0f32]; // forward x up(0,0,1)
    let rl = (r[0] * r[0] + r[1] * r[1]).sqrt();
    if rl <= 1e-4 {
        return None;
    }
    r[0] /= rl;
    r[1] /= rl;
    let u = [r[1] * f[2] - r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
    let sd = tgt.side * d;
    // the frame's position is relative to a world origin packed in m[15] (two i16, 32 m units)
    let w = m[15].to_bits();
    let (ox, oy) = (32.0 * (w & 0xffff) as u16 as i16 as f32, 32.0 * (w >> 16) as u16 as i16 as f32);
    for i in 0..3 {
        m[i] = r[i];
        m[4 + i] = f[i];
        m[8 + i] = u[i];
    }
    m[12] = t[0] + out[0] * d + r[0] * sd - ox;
    m[13] = t[1] + out[1] * d + r[1] * sd - oy;
    m[14] = t[2] + out[2] * d;
    if let Ok(mut lc) = LIVE_CAM.try_lock() {
        let aspect = f32::from_bits(STAGE_ASPECT.load(Relaxed));
        let aspect = if aspect.is_finite() && aspect > 0.2 { aspect } else { 16.0 / 9.0 };
        *lc = Some(cac_body_pure::face_mesh::CamBasis {
            pos: [t[0] + out[0] * d + r[0] * sd, t[1] + out[1] * d + r[1] * sd, t[2] + out[2] * d],
            right: r,
            forward: f,
            up: u,
            fov_deg: fov,
            aspect,
        });
    }
    m[20] = fov;
    // near plane capped at 0.25 m so extended limbs/weapons are never clipped at View::Whole
    m[21] = tgt.near.min((d - 0.9).clamp(0.015, 0.25));
    if tgt.far > 0.5 {
        m[22] = tgt.far;
    }
    // Portrait blur uses Modmee's live DOF ramp (1.5 m near, 90 m far, spring 100) so the background actually blurs;
    // when off, keep the parlor-calibrated pinhole (f/3000, 0.1 m near, 200 m far, spring 10) for razor-sharp shots.
    let portrait = PORTRAIT.load(Relaxed);
    for v in &mut m[16..20] {
        *v = 0.5;
    }
    m[23] = 1.0;
    m[24] = if portrait { 1.5 } else { 0.1 };
    m[25] = 1.0;
    m[26] = if portrait { 90.0 } else { 200.0 };
    m[27] = 1.0;
    let (fnum, focus) = lens_focus(portrait, d, sd);
    m[28] = fnum;
    m[29] = focus;
    m[30] = 1.0;
    m[31] = if portrait { 100.0 } else { 10.0 };
    m[32] = 300.0;
    for v in &mut m[33..=40] {
        *v = 0.0;
    }
    FRAMES.fetch_add(1, Relaxed);
    Some((t, h))
}

fn put(c: &mut Vec<u8>, b: &[u8]) {
    c.extend_from_slice(b);
}
fn imm(c: &mut Vec<u8>, v: u64) {
    c.extend_from_slice(&v.to_le_bytes());
}

fn site_ok(base: usize, s: &(usize, [u8; 16])) -> bool {
    let mut b = [0u8; 16];
    crate::mem::bytes(base + s.0, &mut b) && b == s.1
}

/// At start (configure): places the stubs when the camera is on, so no menu opening pays for it.
pub fn place_early(game: usize) {
    if ENABLED.load(Relaxed) {
        ensure_hooks(game);
    }
}

/// Puts both stubs in place once per run (on the first studio opening that wants the camera). Returns whether they are.
fn ensure_hooks(base: usize) -> bool {
    if UNLOADING.load(Acquire) {
        return false;
    }
    match HOOKED.load(Acquire) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    let r = install(base);
    match &r {
        Ok(()) => {
            HOOKED.store(1, Release);
            crate::preview_copy::note("cam_hooked", "final frame and hand-over stubs in place");
        }
        Err(e) => {
            HOOKED.store(2, Release);
            crate::preview_copy::note("cam_refused", e);
        }
    }
    r.is_ok()
}

fn install(base: usize) -> Result<(), String> {
    if UNLOADING.load(Acquire) {
        return Err("unloading".into());
    }
    if base == 0 || !site_ok(base, &S_CAM_FINAL_SET) || !site_ok(base, &S_CAM_TO_VIEW) {
        return Err("the game's camera routines are not what this build expects".into());
    }
    let (fin, cp, cb_final, cb_view) = (
        (base + FINAL_RVA) as u64,
        (base + COPY_RVA) as u64,
        frame_cb_final as unsafe extern "win64" fn(*mut f32) as usize as u64,
        frame_cb_view as unsafe extern "win64" fn(*mut f32) as usize as u64,
    );
    // 1: the whole 15-byte routine (rcx = the frame to copy): copy it into the final frame, then ours over it
    let mut s1 = Vec::new();
    put(&mut s1, &[0x48, 0x83, 0xEC, 0x28]); // sub rsp, 28h
    put(&mut s1, &[0x48, 0x89, 0xCA]); // mov rdx, rcx
    put(&mut s1, &[0x48, 0xB9]);
    imm(&mut s1, fin); // mov rcx, final
    put(&mut s1, &[0x48, 0xB8]);
    imm(&mut s1, cp); // mov rax, copy
    put(&mut s1, &[0xFF, 0xD0]); // call rax
    put(&mut s1, &[0x48, 0xB9]);
    imm(&mut s1, fin); // mov rcx, final
    put(&mut s1, &[0x48, 0xB8]);
    imm(&mut s1, cb_final); // mov rax, frame_cb_final
    put(&mut s1, &[0xFF, 0xD0]); // call rax
    put(&mut s1, &[0x48, 0x83, 0xC4, 0x28, 0xC3]); // add rsp, 28h; ret
    let at1 = base + S_CAM_FINAL_SET.0;
    let stub1 = crate::hook::place(at1, &s1)?;
    // 2: mid-routine (lea rdx,[final]; mov rcx,rdi; call copy): ours over the final frame first, then those three
    let at2 = base + S_CAM_TO_VIEW.0;
    let mut s2 = Vec::new();
    put(&mut s2, &[0x48, 0xB9]);
    imm(&mut s2, fin); // mov rcx, final
    put(&mut s2, &[0x48, 0xB8]);
    imm(&mut s2, cb_view); // mov rax, frame_cb_view
    put(&mut s2, &[0xFF, 0xD0]); // call rax
    put(&mut s2, &[0x48, 0xBA]);
    imm(&mut s2, fin); // mov rdx, final
    put(&mut s2, &[0x48, 0x89, 0xF9]); // mov rcx, rdi
    put(&mut s2, &[0x48, 0xB8]);
    imm(&mut s2, cp); // mov rax, copy
    put(&mut s2, &[0xFF, 0xD0]); // call rax
    put(&mut s2, &[0xFF, 0x25, 0, 0, 0, 0]);
    imm(&mut s2, (at2 + 15) as u64); // jmp back after the three
    let stub2 = crate::hook::place(at2, &s2)?;
    let jump = |to: usize, pad: u8| {
        let mut j = vec![0xFF, 0x25, 0, 0, 0, 0];
        j.extend_from_slice(&(to as u64).to_le_bytes());
        j.push(pad);
        j
    };
    let patches = vec![
        crate::hook::Patch { at: at1, expected: S_CAM_FINAL_SET.1[..15].to_vec(), new: jump(stub1, 0xCC), what: "camera final frame" },
        crate::hook::Patch { at: at2, expected: S_CAM_TO_VIEW.1[..15].to_vec(), new: jump(stub2, 0x90), what: "camera hand-over" },
    ];
    crate::hook::write_live(&patches).map_err(|e| e.reason)?;
    if UNLOADING.load(Acquire) {
        let undo: Vec<crate::hook::Patch> = patches.iter().map(crate::hook::undo).collect();
        let _ = crate::hook::write_live(&undo);
        return Err("unloading".into());
    }
    if let Ok(mut g) = PATCHES.lock() {
        *g = patches;
    }
    Ok(())
}

/// Restores both camera stubs and waits briefly for any in-flight camera callback to exit before unload.
pub fn unload() {
    UNLOADING.store(true, Release);
    ON.store(false, Release);
    CUT_PENDING.store(false, Release);
    CUT_BIT_WRITTEN.store(false, Release);
    CVL_ARMED.store(false, Release);
    crate::studio_postfx::set_preset(None, false);
    CVL_FN.store(0, Release);
    HOOKED.store(2, Release);
    clear_live_pose();
    if let Ok(mut lc) = LIVE_CAM.try_lock() {
        *lc = None;
    }
    let undo: Vec<crate::hook::Patch> = PATCHES
        .try_lock()
        .map(|p| p.iter().map(crate::hook::undo).collect())
        .unwrap_or_default();
    if !undo.is_empty() && crate::hook::write_live(&undo).is_ok() {
        if let Ok(mut p) = PATCHES.try_lock() {
            p.clear();
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    while BUSY.load(Acquire) != 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// A framing: what is looked at and from where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    Whole,
    Upper,
    Legs,
    Feet,
    Head,
    Face,
    Neck,
    Ear,
    Wrist,
    Hand,
    Hips,
    /// The nail salon's camera (owner 12-11): straight down over both hands, fov 14 (nails_cam_logic.rs).
    Nails,
    /// Hats and helmets (owner 12-12: "the hat isn't the focus ... the hat camera should be raised a bit"). Last, so
    /// the views' numbers (card capture codes) stay as they were.
    Hat,
    /// A watch: the left wrist, from the left (owner 12-12).
    LeftWrist,
    /// Tight front pelvis close-up framing (M12).
    PelvisClose,
    /// Mascot/fur tails: rear 3/4 pelvis view (B09).
    Tail,
    // Menu-only views (view_code's 4-bit card code stops at 16, so card capture never uses these; see `menu_view_of`).
    /// Tied-back hair (bun, ponytail, updo): the back of the head.
    HairBack,
    /// Toenails: a close-up of both feet from above and in front.
    FeetClose,
    /// Torso tattoos: chest and belly, close.
    TattooTorso,
    /// Back tattoos: the back, close, from behind.
    TattooBack,
    /// Arm tattoos: the arm on the side `WANT_FACING` turns to.
    TattooArm,
    /// Leg tattoos: the leg on the side `WANT_FACING` turns to (front or back).
    TattooLeg,
}

/// The framing a catalog category is about (owner 2026-12-10: "shoes should bring me to foot cam", "showing the wrist
/// when looking at watches").
pub fn view_of(category: &str) -> View {
    // an item's tattoo category ("Left Arm Tattoos") frames as its area chip ("Left Arm")
    if let Some(area) = category.strip_suffix(" Tattoos") {
        return view_of(area);
    }
    if let Some(v) = cac_core::addon::category_view(category).and_then(view_from) {
        return v;
    }
    match category {
        "Shoes" | "Socks" | "Feet" | "Toenails" | "Pedicure" => View::Feet,
        "Pants" | "Shorts" | "Skirts" | "Leggings" => View::Legs,
        "Underwear" | "Bikini Bottoms & Leggings" => View::Hips,
        "Bags" => View::Whole,
        "Watches" | "Left Wrist" | "Right Wrist" => View::LeftWrist,
        "Bracelets" => View::Wrist,
        // owner 12-10 (run 11): gloves gave the watch view; a glove is the whole hand
        "Gloves" => View::Hand,
        "Rings" => View::Hand,
        "Nails" | "Fingernails" | "Manicure" => View::Nails,
        "Piercings & Earrings" | "Headphones & Earbuds" => View::Ear,
        "Necklaces & Chains" => View::Neck,
        // the Hair tab's colour wheel chip (owner 12-12: "hair color editing should give me a head cam")
        "Hats & Caps" | "Helmets" => View::Hat,
        "Glasses" | "Masks" | "Hairstyles" | "Hair Color" | "Any colour" => View::Head,
        "Makeup" | "Lipstick" | "Eyeshadow" | "Eyeliner" | "Blush" | "Brows" | "Lashes" | "Eyebrows" | "Face Piercings" | "Facial Hair" | "Facial Hair & Brow Color" | "Grills" | "Grillz Color" => View::Face,
        // tattoo area chips (ui models::chip_of)
        "Left Leg" | "Right Leg" | "Back of Left Leg" | "Back of Right Leg" => View::Legs,
        "Neck" => View::Neck,
        "Face" => View::Face,
        "Bras & Bikinis" => View::Whole,
        "Tails" => View::Tail,
        "Outfits" | "Outfits & Uniforms" | "Dresses & Jumpsuits" | "Coveralls & Unitards" | "Bodysuits & Swimsuits" | "Animal Suits" | "Full Suits" | "Tattoos" => View::Whole,
        _ => View::Upper,
    }
}

/// The menu's framing of a category (or of the pseudo categories the overlay passes for a hovered item: `"Tied Hair"`,
/// `"Toenails"`): `view_of`, except the views only the menu knows (tied-back hair from behind, a toenail close-up,
/// a tattoo zone's own camera). Card capture keeps `view_of`.
pub fn menu_view_of(category: &str) -> View {
    let area = category.strip_suffix(" Tattoos").unwrap_or(category);
    match area {
        "Tied Hair" => View::HairBack,
        "Toenails" | "Pedicure" => View::FeetClose,
        "Torso" | "Chest" | "Stomach" => View::TattooTorso,
        "Back" => View::TattooBack,
        "Left Arm" | "Right Arm" => View::TattooArm,
        "Left Leg" | "Right Leg" | "Back of Left Leg" | "Back of Right Leg" => View::TattooLeg,
        _ => view_of(category),
    }
}

/// The pseudo category a hovered hairstyle frames by: `"Tied Hair"` for a tied-back style, else none.
pub fn hair_part(name: &str) -> Option<&'static str> {
    crate::parlor_logic::tied_hair(name).then_some("Tied Hair")
}

/// The framing of a whole tab ("All" chosen, no single category), by the tab's label (owner 2026-12-10: Hair with
/// "All" kept the last view, only "Hairstyles" brought the head in).
pub fn view_of_tab(tab: &str) -> View {
    match tab {
        "Hair" | "Headwear" => View::Head,
        // owner 12-13: the Eyes tab frames the face close-up, as the face jewelry does
        "Face" | "Eyes" | "Makeup & Nails" => View::Face,
        "Clothing" => View::Upper,
        _ => View::Whole,
    }
}

/// The section the studio shows: 255 none (closed, or the camera not wanted). Set by the overlay each tick.
pub static WANT_VIEW: AtomicU8 = AtomicU8::new(255);

pub fn view_index(v: View) -> u8 {
    v as u8
}

pub fn view_from(i: u8) -> Option<View> {
    use View::*;
    [Whole, Upper, Legs, Feet, Head, Face, Neck, Ear, Wrist, Hand, Hips, Nails, Hat, LeftWrist, PelvisClose, Tail, HairBack, FeetClose, TattooTorso, TattooBack, TattooArm, TattooLeg].get(i as usize).copied()
}

pub static ENABLED: AtomicBool = AtomicBool::new(false);

/// Portrait blur (setting `studio_portrait`): the lens f-number of the picture's depth-of-field block, m[28], with the
/// focus distance m[29] already on the section's target. Modmee's own-DOF block (creator.inc:2742-2743) writes the same
/// two words, f/3.5 and the orbit distance, clamped 1..32; no native is involved (the frame is ours), so the unverified
/// camera natives of findings/EG section 12 rank 2 are not used. Off: the pinhole f/3000 of the parlor calibration.
const PORTRAIT_FNUM: f32 = 2.8;
static PORTRAIT: AtomicBool = AtomicBool::new(false);
/// The distance at which `PORTRAIT_FNUM` suits the picture (the upper-body view, 1.9 m, cc_cam_view). Nearer, the depth
/// of field of a fixed f-number shrinks with the square of the distance (to a few centimetres at a face close-up, so the
/// character itself went soft, owner 12-20); the f-number rises with the square of the shortfall so the section keeps
/// the same depth of sharpness. Capped at 32, the top of Modmee's clamp, past which it is a pinhole for any view.
const PORTRAIT_REF_DIST: f32 = 1.9;
/// Close-up f-number cap: stops down gently enough to keep the face crisp without hitting pinhole f/16..f/32.
const PORTRAIT_FNUM_MAX: f32 = 6.5;

/// The depth-of-field words of the picture, m[28] (f-number) and m[29] (focus distance), for a camera `d` metres from the
/// target with the frame shifted `sd` sideways. Off: the pinhole and the radial distance of the parlor calibration. On:
/// the focus sits on the section along the view axis, 10 cm short of the target, and the f-number scales gently with
/// `sqrt(ref / d)` up to `PORTRAIT_FNUM_MAX` so close-ups stay sharp without killing background blur.
fn lens_focus(portrait: bool, d: f32, sd: f32) -> (f32, f32) {
    let short = (d - 0.10).max(0.05);
    if !portrait {
        return (3000.0, (short * short + sd * sd).sqrt());
    }
    let k = (PORTRAIT_REF_DIST / d.max(0.05)).sqrt();
    ((PORTRAIT_FNUM * k).clamp(PORTRAIT_FNUM, PORTRAIT_FNUM_MAX), short)
}
/// Head look-at toward the camera stays off: TASK_LOOK_AT_ENTITY (0x794E332BFAC1C285) has 8 argument cells in the
/// handler table and nothing in the title, Modmee, Kerosene or the native dumps names its parameters.
const LOOK_AT_VERIFIED: bool = false;

/// The side the section is seen from (radians around the character from its front; f32 bits), set with WANT_VIEW by
/// the overlay (owner 12-10 run 11: back tattoos "doesn't bring me to the back view like it should").
pub static WANT_FACING: AtomicU32 = AtomicU32::new(0);
/// The studio's stage (between the rail and the panel) as the overlay laid it out this frame: its horizontal centre
/// as a share of the screen width, and the screen's aspect (f32 bits; 0 = not known, the view's own share is used).
pub static STAGE_CX: AtomicU32 = AtomicU32::new(0);
pub static STAGE_ASPECT: AtomicU32 = AtomicU32::new(0);
/// The card capture's aim bone (owner 12-11: a tattoo's own place): low 32 bits the bone id, high 32 the distance (f32
/// bits); 0 = the view's own framing. Seen from the front plus `WANT_FACING`.
pub static AIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The menu's aim while a tattoo is hovered (same word as `AIM`); `AIM` takes it when the card capture is idle.
pub static MENU_AIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The menu's parlor override while a tattoo is hovered (same word as `AIM_OVERRIDE`).
pub static MENU_AIM_OVERRIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Fine-grained parlor tattoo azimuth, distance, vertical offset & raw-joint override, packed into a `u64`
/// (0 = legacy quadrant/view default):
/// bit 0 = valid flag, bits 1..33 = azimuth in milliradians (`i32` as `u32`, 0 = front, + = ped left, - = ped right),
/// bits 33..49 = distance in millimetres (`u16`, 0 = keep bone/view distance),
/// bits 49..57 = vertical target offset in centimetres (`i8` as `u8`, 0 = none),
/// bit 57 = raw bone joint flag (1 = aim directly at bone joint without `limb_end` lerp).
pub static AIM_OVERRIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_FACING: AtomicU32 = AtomicU32::new(0);
static LAST_AIM_OVERRIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
pub fn pack_aim_override(az_rad: f32, dist_m: Option<f32>) -> u64 {
    pack_aim_override_ext(az_rad, dist_m, 0.0, false)
}

/// Packs azimuth, optional distance, vertical offset (`dz_m` metres), and `raw_bone` flag for `AIM_OVERRIDE`.
pub fn pack_aim_override_ext(az_rad: f32, dist_m: Option<f32>, dz_m: f32, raw_bone: bool) -> u64 {
    let mrad = (az_rad * 1000.0).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32 as u32;
    let dmm = dist_m
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(0u16, |d| (d * 1000.0).round().clamp(1.0, u16::MAX as f32) as u16);
    let dz_cm = if dz_m.is_finite() {
        (dz_m * 100.0).round().clamp(i8::MIN as f32, i8::MAX as f32) as i8 as u8
    } else {
        0u8
    };
    1u64
        | (u64::from(mrad) << 1)
        | (u64::from(dmm) << 33)
        | (u64::from(dz_cm) << 49)
        | (u64::from(raw_bone) << 57)
}

/// Unpacks `AIM_OVERRIDE` into `(az_rad, Option<dist_m>)`, or `None` when unset (legacy quadrant/view default).
pub fn unpack_aim_override(v: u64) -> Option<(f32, Option<f32>)> {
    let (az, dist, _, _) = unpack_aim_override_ext(v)?;
    Some((az, dist))
}

/// Unpacks `AIM_OVERRIDE` into `(az_rad, Option<dist_m>, dz_m, raw_bone)`, or `None` when unset.
pub fn unpack_aim_override_ext(v: u64) -> Option<(f32, Option<f32>, f32, bool)> {
    if v & 1 == 0 {
        return None;
    }
    let mrad = ((v >> 1) & 0xFFFF_FFFF) as u32 as i32;
    let dmm = ((v >> 33) & 0xFFFF) as u16;
    let dz_cm = ((v >> 49) & 0xFF) as u8 as i8;
    let raw_bone = ((v >> 57) & 1) != 0;
    let az_rad = mrad as f32 / 1000.0;
    let dist_m = (dmm != 0).then(|| f32::from(dmm) / 1000.0);
    let dz_m = f32::from(dz_cm) / 100.0;
    Some((az_rad, dist_m, dz_m, raw_bone))
}

/// The side a category is shown from: the back for back tattoos, the arm's own side for arm tattoos, else the front.
/// Left = the character's left; the sign follows the frame's heading (positive turns counter-clockwise, z up: from the
/// front towards the character's left). UNVERIFIED in game: the two arms may come out swapped.
pub fn facing_of(category: &str) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    match category {
        "Back" | "Back of Left Leg" | "Back of Right Leg" | "Back Tattoos" | "Back of Left Leg Tattoos" | "Back of Right Leg Tattoos" => PI,
        // bags hang on the back (12-14 capture: 199 of 202 Bags cards from the front showed no bag at all)
        "Bags" => PI,
        // watches and left-wrist bracelets sit on the left wrist; right-wrist bangles/bracelets on the right wrist
        "Left Arm" | "Left Arm Tattoos" | "Watches" | "Left Wrist" => FRAC_PI_2,
        "Right Arm" | "Right Arm Tattoos" | "Right Wrist" => -FRAC_PI_2,
        _ => 0.0,
    }
}
static LAST_VIEW: AtomicU8 = AtomicU8::new(255);

/// The player's own turn of the section camera (right stick, mouse drag) and zoom (triggers, wheel): yaw and pitch
/// offsets in radians, zoom a distance factor. Back to none on each new section.
static USER_YAW: AtomicU32 = AtomicU32::new(0);
static USER_CAM_YAW: AtomicU32 = AtomicU32::new(0);
static USER_PITCH: AtomicU32 = AtomicU32::new(0);
static USER_ZOOM: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0
static USER_Z: AtomicU32 = AtomicU32::new(0);

/// Whether the section camera is drawing now (the overlay then sends the stick and triggers here, not to the menu).
pub fn active() -> bool {
    ON.load(Relaxed)
}

/// Turns the section camera by (dyaw, dpitch) radians and scales its distance by `zoom` (above 1 farther).
pub fn orbit(dyaw: f32, dpitch: f32, zoom: f32) {
    if !(dyaw.is_finite() && dpitch.is_finite() && zoom.is_finite() && zoom > 0.0) {
        return;
    }
    st(&USER_YAW, (ld(&USER_YAW) + dyaw).rem_euclid(std::f32::consts::TAU));
    st(&USER_PITCH, (ld(&USER_PITCH) + dpitch).clamp(-0.6, 1.1));
    st(&USER_ZOOM, (ld(&USER_ZOOM) * zoom).clamp(0.08, 2.5));
}

/// Moves the physical section camera around the character in the world by `dyaw` radians (positive = right).
pub fn orbit_cam(dyaw: f32) {
    if !dyaw.is_finite() || dyaw == 0.0 {
        return;
    }
    st(&USER_CAM_YAW, (ld(&USER_CAM_YAW) + dyaw).rem_euclid(std::f32::consts::TAU));
}

/// Moves the section camera's target vertically by `dz` metres (positive = up, clamped to ±0.90 m).
pub fn pan_z(dz: f32) {
    if !dz.is_finite() || dz == 0.0 {
        return;
    }
    st(&USER_Z, (ld(&USER_Z) + dz).clamp(-0.90, 0.90));
}

/// A framing button of the camera widget: this view (index) in place of the section's own, while the section stays
/// the one it was chosen on (`OVERRIDE_ON`); 255 none.
static OVERRIDE: AtomicU8 = AtomicU8::new(255);
static OVERRIDE_ON: AtomicU8 = AtomicU8::new(255);
/// The next change of view comes from the widget: the turn and zoom are kept.
static KEEP_ORBIT: AtomicBool = AtomicBool::new(false);

/// Maps a core [`cac_core::camera::FramingPreset`] to the section camera's [`View`].
pub fn view_for_framing(preset: cac_core::camera::FramingPreset) -> View {
    match preset {
        cac_core::camera::FramingPreset::FullBody => View::Whole,
        cac_core::camera::FramingPreset::UpperBody => View::Upper,
        cac_core::camera::FramingPreset::Lower => View::Legs,
        cac_core::camera::FramingPreset::Face => View::Face,
        cac_core::camera::FramingPreset::Feet => View::Feet,
    }
}

/// Applies a Studio Bar camera preset (`Full`, `Face`, `Back`, `Lower`) via [`widget_input`]:
/// clears stray zoom/pitch/vertical-pan, switches to the requested framing (`Lower` -> `View::Legs`, `Back` ->
/// `View::Whole` at yaw `PI`), and preserves the requested yaw across the view transition.
pub fn apply_studio_camera(framing: cac_core::camera::FramingPreset, back: bool) {
    let view = view_for_framing(framing);
    let yaw = if back { std::f32::consts::PI } else { 0.0 };
    widget_input(true, Some(view), Some(yaw), 0.0, 0.0, 1.0);
}

/// The camera widget's input (`cac_ui::app::SectionCamInput`), applied in order: reset, framing, angle, then the turn.
pub fn widget_input(reset: bool, frame: Option<View>, yaw_to: Option<f32>, dyaw: f32, dpitch: f32, zoom: f32) {
    if reset {
        OVERRIDE.store(255, Relaxed);
        orbit_reset();
    }
    if let Some(v) = frame {
        OVERRIDE_ON.store(WANT_VIEW.load(Relaxed), Relaxed);
        OVERRIDE.store(view_index(v), Relaxed);
        KEEP_ORBIT.store(LAST_VIEW.load(Relaxed) != view_index(v), Relaxed);
    }
    if let Some(y) = yaw_to.filter(|y| y.is_finite()) {
        st(&USER_YAW, y.rem_euclid(std::f32::consts::TAU));
        st(&USER_CAM_YAW, 0.0);
    }
    orbit(dyaw, dpitch, zoom);
}

/// The view to frame: the widget's framing while its section is still open, else the section's own.
fn wanted_view() -> u8 {
    let want = WANT_VIEW.load(Relaxed);
    let o = OVERRIDE.load(Relaxed);
    if o != 255 && OVERRIDE_ON.load(Relaxed) == want && want != 255 {
        return o;
    }
    if o != 255 {
        OVERRIDE.store(255, Relaxed);
    }
    want
}

pub(crate) fn orbit_reset() {
    st(&USER_YAW, 0.0);
    st(&USER_CAM_YAW, 0.0);
    st(&USER_PITCH, 0.0);
    st(&USER_ZOOM, 1.0);
    st(&USER_Z, 0.0);
}

/// Clears any manual camera-widget framing override and resets user orbit/zoom (e.g. entering Models browser).
pub fn reset_view_orbit() {
    OVERRIDE.store(255, Relaxed);
    orbit_reset();
}

#[cfg(feature = "testkit")]
/// As `orbit_reset`, and the wanted side (`WANT_FACING`) is applied again on the next tick even when it did not change
/// (the card capture's reset must not lose a tattoo's turn).
pub(crate) fn orbit_reset_refacing() {
    orbit_reset();
    LAST_FACING.store(u32::MAX, Relaxed);
}

#[cfg(feature = "testkit")]
/// The card capture's hold (see `HOLD`): on, the framing of the view shown now is kept as it is; off, the camera
/// follows the bones again from the next tick.
pub fn hold(on: bool) {
    // Always invalidate HELD_VIEW / HELD_AIM on hold transitions so a new capture shot on the same View (e.g. front->back)
    // re-reads cam_frame, WANT_FACING, AIM and AIM_OVERRIDE on the next tick.
    HELD_VIEW.store(255, Relaxed);
    HELD_AIM.store(u64::MAX, Relaxed);
    HELD_AIM_OVERRIDE.store(u64::MAX, Relaxed);
    HOLD.store(on, Release);
}

/// Save load starting: immediately disable `ON` and `HOLD` and clear all per-session camera/pose/aim/turntable caches.
pub fn on_save_load() {
    if ON.swap(false, Release) {
        CUT_PENDING.store(true, Release);
    }
    CVL_ARMED.store(false, Release);
    crate::studio_postfx::set_preset(None, false);
    CVL_LAST_LIT_MS.store(0, Relaxed);
    CVL_LAST_VIEW_LIT_MS.store(0, Relaxed);
    HOLD.store(false, Release);
    HELD_VIEW.store(255, Relaxed);
    HELD_AIM.store(0, Relaxed);
    HELD_AIM_OVERRIDE.store(0, Relaxed);
    TURNTABLE_LOCKED.store(false, Relaxed);
    LAST_VIEW.store(255, Relaxed);
    OVERRIDE.store(255, Relaxed);
    OVERRIDE_ON.store(255, Relaxed);
    KEEP_ORBIT.store(false, Relaxed);
    SNAP_NEXT.store(true, Relaxed);
    AIM.store(0, Relaxed);
    MENU_AIM.store(0, Relaxed);
    AIM_OVERRIDE.store(0, Relaxed);
    MENU_AIM_OVERRIDE.store(0, Relaxed);
    LAST_FACING.store(0, Relaxed);
    LAST_AIM_OVERRIDE.store(0, Relaxed);
    LAST_TARGET_LO.store(0, Relaxed);
    LAST_TARGET_HI.store(0, Relaxed);
    orbit_reset();
    if let Ok(mut e) = EASE.lock() {
        e.primed = false;
        e.last_ms = 0;
    }
    if let Ok(mut lc) = LIVE_CAM.lock() {
        *lc = None;
    }
    if let Ok(mut lp) = LIVE_POSE.lock() {
        *lp = None;
    }
    if let Ok(mut lph) = LAST_PED_HEAD.lock() {
        *lph = None;
    }
    if let Ok(mut cc) = COLLIDE_CACHE.lock() {
        *cc = None;
    }
}

#[cfg(feature = "testkit")]
/// How long the camera's picture has stood still (ms), None while it is not drawing or moved in the last picture.
pub fn still_ms() -> Option<u64> {
    let now = now_ms();
    if !ON.load(Relaxed) || now.saturating_sub(LAST_WRITE_MS.load(Relaxed)) > 400 {
        return None;
    }
    Some(now.saturating_sub(LAST_MOVE_MS.load(Relaxed)))
}

/// The owner's live switch (menu open): flips the camera off or back on; returns whether it is on now.
pub fn toggle_user() -> bool {
    !USER_OFF.fetch_xor(true, Relaxed)
}

/// The menu closed: the next opening has the camera again.
pub fn user_reset() {
    USER_OFF.store(false, Relaxed);
}

/// Whether the owner left the camera on (it may still be off for other reasons).
pub fn user_on() -> bool {
    !USER_OFF.load(Relaxed)
}

/// `SHAPETEST::START_EXPENSIVE_SYNCHRONOUS_SHAPE_TEST_LOS_PROBE` / `GET_SHAPE_TEST_RESULT` (natives.1.0.2.1.json)
const START_LOS_PROBE: u64 = 0x5CE1_AA79_C886_F927;
const GET_SHAPE_RESULT: u64 = 0xAEF7_04E2_1217_5383;

/// Packed 16-byte RAGE 9 Vector3 (`x | y << 32`, `z`), matching `photo_spot.rs`.
fn v3_arg(p: [f32; 3]) -> [u64; 2] {
    [u64::from(p[0].to_bits()) | (u64::from(p[1].to_bits()) << 32), u64::from(p[2].to_bits())]
}

/// GRAPHICS::DRAW_LIGHT_WITH_RANGE(Vector3 pos, int r, int g, int b, float range, float intensity), 0xF206D80B2D261FB3:
/// the argument order and types are those of Modmee's caller (creator.inc:9062-9081, single.inc:690-696) and of the
/// vicehook header (natives.h:1668). It draws for one frame, so it is called every tick and nothing is restored; with
/// the studio closed no lamp is drawn. Key lamp warm, fill lamp cool, at Modmee's offsets and values (1600, range 6).
/// The neutral timecycle modifier of findings/EG rank 7 (SET_TRANSITION_TIMECYCLE_MODIFIER, 0x0B7E27F3006D85F6) is not
/// used: it takes a modifier's hash and no source here names a neutral one, so the title's colour grade is untouched.
const DRAW_LIGHT_WITH_RANGE: u64 = 0xF206_D80B_2D26_1FB3;
/// Range in metres of both studio lamps (intensity and colour come from the active `StudioLighting` atomics).
const LAMP_RANGE: f32 = 8.0;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
const GET_ENTITY_HEADING: u64 = 0x91D0_AAF8_3DCF_226A;

/// The lamp positions around the target (x, y, z), seen from heading `head`: key at +0.5 rad, fill at -0.9 rad.
fn lamp_spots(t: [f32; 3], head: f32) -> [[f32; 3]; 2] {
    let (h, h2) = (head + 0.5, head - 0.9);
    [[t[0] + h.cos() * 1.6, t[1] + h.sin() * 1.6, t[2] + 0.7], [t[0] + h2.cos() * 1.8, t[1] + h2.sin() * 1.8, t[2] + 0.15]]
}

/// Where the lamps aim: the section camera's own target and heading while it draws, else the framed ped itself (chest
/// height, lamps on the side it faces), so the lamps do not depend on the camera being on, hooked or held.
fn lamp_aim(cam: Option<([f32; 3], f32)>, ped: Option<([f32; 3], f32)>) -> Option<([f32; 3], f32)> {
    cam.or_else(|| ped.map(|(at, heading)| ([at[0], at[1], at[2] + 0.9], heading + std::f32::consts::FRAC_PI_2)))
}

/// Draws both lamps for this frame on `h` (the previewed ped). DRAW_LIGHT_WITH_RANGE lasts one frame: this runs on
/// every script tick while the studio is open and nothing is restored. Skipped when `key_intensity <= 0.0` (`World`).
fn draw_lamps(h: Option<crate::preview_copy::H>) {
    static SAID: AtomicBool = AtomicBool::new(false);
    let key = f32::from_bits(CVL_KEY_INTENSITY.load(Acquire));
    if !(key.is_finite() && key > 0.0) {
        return;
    }
    let cam = ON.load(Relaxed).then(|| {
        let tgt = load_target();
        ([tgt.tx, tgt.ty, tgt.tz], tgt.head)
    });
    let ped = || {
        let h = h?;
        let at = crate::vise_link::invoke(GET_ENTITY_COORDS, &[h.0, h.1, 0])?;
        let heading = f32::from_bits(crate::vise_link::invoke(GET_ENTITY_HEADING, &[h.0, h.1])?[0] as u32);
        let at = [f32::from_bits(at[0] as u32), f32::from_bits((at[0] >> 32) as u32), f32::from_bits(at[1] as u32)];
        (at.iter().all(|v| v.is_finite()) && heading.is_finite()).then_some((at, heading))
    };
    let Some((t, head)) = lamp_aim(cam, if cam.is_some() { None } else { ped() }) else { return };
    let key_rgb = unpack_rgb(CVL_KEY_RGB.load(Relaxed));
    let fill_rgb = unpack_rgb(CVL_FILL_RGB.load(Relaxed));
    let fill_scale = f32::from_bits(CVL_FILL_SCALE.load(Relaxed));
    let fill_inten = if fill_scale.is_finite() && fill_scale > 0.0 { key * fill_scale } else { 0.0 };
    let spots = lamp_spots(t, head);
    let lamps = [
        (spots[0], [u64::from(key_rgb[0]), u64::from(key_rgb[1]), u64::from(key_rgb[2])], key),
        (spots[1], [u64::from(fill_rgb[0]), u64::from(fill_rgb[1]), u64::from(fill_rgb[2])], fill_inten),
    ];
    for (p, c, k) in lamps {
        if !(k.is_finite() && k > 0.0) {
            continue;
        }
        let [a, b] = v3_arg(p);
        let r = crate::guard::guarded(|| {
            crate::vise_link::invoke(DRAW_LIGHT_WITH_RANGE, &[a, b, c[0], c[1], c[2], u64::from(LAMP_RANGE.to_bits()), u64::from(k.to_bits())])
        });
        if !SAID.swap(true, Relaxed) {
            crate::log(&format!("studio_lights: first lamp at ({:.2},{:.2},{:.2}) camera_aim={} native_ok={}", p[0], p[1], p[2], cam.is_some(), matches!(r, Ok(Some(_)))));
        }
    }
}

/// Raycasts from `target` toward `cam_pos` against static world geometry only (flag 1, ignoring peds, vehicles,
/// foliage and props so outdoor bushes/chairs never collapse full-body framing into the character's gut).
/// Returns the safe distance (pulled 0.18 m in front of any hit, clamped to `min_dist`) or `dist` if clear.
fn collide_dist(target: [f32; 3], cam_pos: [f32; 3], dist: f32, min_dist: f32) -> f32 {
    let now = now_ms();
    if let Ok(g) = COLLIDE_CACHE.lock() {
        if let Some((ct, cc, cd, at)) = *g {
            let moved = (target[0] - ct[0]).abs() + (target[1] - ct[1]).abs() + (target[2] - ct[2]).abs()
                + (cam_pos[0] - cc[0]).abs() + (cam_pos[1] - cc[1]).abs() + (cam_pos[2] - cc[2]).abs();
            if moved < 0.01 && now.saturating_sub(at) < 100 {
                return cd.max(min_dist).min(dist);
            }
        }
    }
    let [a1, b1] = v3_arg(target);
    let [a2, b2] = v3_arg(cam_pos);
    let Ok(Some(r)) = crate::guard::guarded(|| {
        crate::vise_link::invoke(
            START_LOS_PROBE,
            &[
                a1, b1, a2, b2,
                1,    // static world geometry only (ignores peds, vehicles, foliage/props)
                0, 0, // ignoreEntity (128-bit Entity)
                4,    // options
            ],
        )
    }) else {
        return dist;
    };
    let handle = r[0];
    if handle == 0 {
        return dist;
    }
    #[repr(C, align(16))]
    struct Out {
        hit: [u32; 4],
        end: [f32; 4],
        norm: [f32; 4],
        ent: [u64; 2],
    }
    let mut o = Out { hit: [0; 4], end: [0.0; 4], norm: [0.0; 4], ent: [0; 2] };
    let Ok(Some(sr)) = crate::guard::guarded(|| {
        crate::vise_link::invoke(
            GET_SHAPE_RESULT,
            &[
                handle,
                std::ptr::addr_of_mut!(o.hit) as u64,
                std::ptr::addr_of_mut!(o.end) as u64,
                std::ptr::addr_of_mut!(o.norm) as u64,
                std::ptr::addr_of_mut!(o.ent) as u64,
            ],
        )
    }) else {
        return dist;
    };
    let status = sr[0] as u32;
    let mut out = dist;
    if status == 2 && (o.hit[0] & 1) != 0 {
        let dx = o.end[0] - target[0];
        let dy = o.end[1] - target[1];
        let dz = o.end[2] - target[2];
        let hd = (dx * dx + dy * dy + dz * dz).sqrt();
        if hd.is_finite() && hd < dist {
            out = (hd - 0.18).max(min_dist).min(dist);
        }
    }
    if let Ok(mut g) = COLLIDE_CACHE.lock() {
        *g = Some((target, cam_pos, out, now));
    }
    out
}

/// Nail cards on the player in the salon (`card_capture_target = player`): the game's own camera passes through, ours
/// never writes a frame.
pub static GAME_CAMERA: AtomicBool = AtomicBool::new(false);

/// On the script thread (VISE tick): frames the preview copy (else the player) for the wanted section.
pub fn tick(base: usize, target: Option<(u64, u64)>) {
    let raw_view = wanted_view();
    let want = view_from(raw_view).filter(|_| ENABLED.load(Relaxed) && !USER_OFF.load(Relaxed) && !GAME_CAMERA.load(Relaxed));
    if want.is_none() && (target.is_none() || raw_view == 255) {
        CVL_ARMED.store(false, Release);
        crate::studio_postfx::set_preset(None, false);
        if ON.swap(false, Relaxed) {
            CUT_PENDING.store(true, Release);
            LAST_VIEW.store(255, Relaxed);
            TURNTABLE_LOCKED.store(false, Relaxed);
        }
        clear_live_pose();
        return;
    }
    let settings = cac_core::menu_settings::snapshot().0;
    let portrait = settings.on(cac_core::menu_settings::STUDIO_PORTRAIT);
    if PORTRAIT.swap(portrait, Relaxed) != portrait && portrait && !LOOK_AT_VERIFIED {
        crate::log("studio_portrait: blur on; head look-at off (TASK_LOOK_AT_ENTITY arguments are not verifiable)");
    }
    // Studio lamps: when the camera hook is active, draw them once per rendered picture directly from `frame_cb_view`
    // (eliminating the script-tick dropout strobe); fall back to `DRAW_LIGHT_WITH_RANGE` on script ticks only when the
    // hook is off, refused, or has not lit a picture in the last 250 ms. In `World` mode (`key_intensity <= 0.0`) both
    // paths skip drawing while keeping `CVL_ARMED` live so switching back to a lit preset responds on the next frame.
    let want_lamps = (target.is_some() || ON.load(Relaxed)) && raw_view != 255 && !GAME_CAMERA.load(Relaxed) && settings.on(cac_core::menu_settings::STUDIO_LIGHTS);
    crate::studio_postfx::set_preset(want_lamps.then(lighting_preset), CAPTURE_CENTRED.load(Relaxed));
    if want_lamps {
        cvl_init_once(base);
        CVL_TLS_SLOT.store(crate::preview_copy::tls_slot(), Release);
        CVL_ARMED.store(true, Release);
        let key_intensity = f32::from_bits(CVL_KEY_INTENSITY.load(Acquire));
        let hook_fresh = ON.load(Relaxed)
            && CVL_FN.load(Acquire) != 0
            && now_ms().saturating_sub(CVL_LAST_LIT_MS.load(Relaxed)) < 250;
        if key_intensity.is_finite() && key_intensity > 0.0 && !hook_fresh {
            draw_lamps(target);
        }
    } else {
        CVL_ARMED.store(false, Release);
    }
    // While preview_copy is transitioning between models (Releasing/Loading/Spawning/Setup), hold the current studio
    // framing steady instead of turning ON off or snapping to the hidden player.
    if want.is_some() && target.is_none() && crate::preview_copy::transitioning() && ON.load(Relaxed) {
        clear_live_pose();
        return;
    }
    let (Some(view), Some(h)) = (want, target) else {
        if ON.swap(false, Relaxed) {
            CUT_PENDING.store(true, Release);
        }
        LAST_VIEW.store(255, Relaxed);
        TURNTABLE_LOCKED.store(false, Relaxed);
        clear_live_pose();
        return;
    };
    if !ensure_hooks(base) {
        return;
    }
    let cur_facing = WANT_FACING.load(Relaxed);
    let cur_aim = AIM.load(Relaxed);
    let cur_ovr = AIM_OVERRIDE.load(Relaxed);
    let pose_ready = crate::anim_play::pose_settled(h);
    // held by the card capture and this view/facing/aim already framed (after any held pose settled): keep the picture where it is
    if HOLD.load(Acquire)
        && pose_ready
        && HELD_VIEW.load(Relaxed) == view as u8
        && LAST_VIEW.load(Relaxed) == view as u8
        && ON.load(Relaxed)
        && cur_facing == LAST_FACING.load(Relaxed)
        && cur_aim == HELD_AIM.load(Relaxed)
        && cur_ovr == HELD_AIM_OVERRIDE.load(Relaxed)
    {
        return;
    }
    let Some(f) = crate::cam_frame::framing(h, view) else {
        if ON.swap(false, Release) {
            CUT_PENDING.store(true, Release);
        }
        clear_live_pose();
        return;
    };
    if HOLD.load(Acquire) && pose_ready {
        HELD_VIEW.store(view as u8, Relaxed);
        HELD_AIM.store(cur_aim, Relaxed);
        HELD_AIM_OVERRIDE.store(cur_ovr, Relaxed);
    } else {
        HELD_VIEW.store(255, Relaxed);
    }
    let shown = LAST_VIEW.swap(view as u8, Relaxed);
    let turned = LAST_FACING.swap(cur_facing, Relaxed) != cur_facing;
    let ovr_changed = LAST_AIM_OVERRIDE.swap(cur_ovr, Relaxed) != cur_ovr;
    let lo_diff = LAST_TARGET_LO.swap(h.0, Relaxed) != h.0;
    let hi_diff = LAST_TARGET_HI.swap(h.1, Relaxed) != h.1;
    let ped_changed = (lo_diff || hi_diff) && !HOLD.load(Acquire) && !CAPTURE_CENTRED.load(Relaxed);
    if ped_changed {
        OVERRIDE.store(255, Relaxed);
        SNAP_NEXT.store(true, Relaxed);
        let copy_ped = crate::preview_copy::COPY_PED.load(Acquire);
        if copy_ped != 0 {
            crate::ped_history::reset_ped(base, copy_ped);
        }
        clear_live_pose();
    }
    if (shown != view as u8 || turned || ovr_changed || ped_changed) && !KEEP_ORBIT.swap(false, Relaxed) {
        orbit_reset();
        if unpack_aim_override(cur_ovr).is_none() {
            st(&USER_YAW, f32::from_bits(cur_facing).rem_euclid(std::f32::consts::TAU));
        }
    }
    let tz = f.target[2] + ld(&USER_Z);
    // Scale minimum USER_ZOOM so close views (View::Face, View::Nails) never drop below 0.15 m and snap back to game camera.
    let min_zoom = (0.15 / f.dist.max(0.15)).clamp(0.08, 1.0);
    let mut zoom = ld(&USER_ZOOM);
    if zoom < min_zoom {
        zoom = min_zoom;
        st(&USER_ZOOM, zoom);
    }
    let dist = (f.dist * zoom).max(0.15);
    let user_yaw = ld(&USER_YAW);
    let cam_head = if CAPTURE_CENTRED.load(Relaxed) {
        TURNTABLE_LOCKED.store(false, Relaxed);
        clear_live_pose();
        f.head + user_yaw
    } else {
        // Turntable mode: latch the initial clear camera heading so right-stick / mouse turn rotates the
        // preview character in place while left-stick horizontal can optionally orbit the physical camera
        // around the character (clamped by `collide_dist` against walls/furniture). Only rotate the preview
        // copy (never the live player ped), and only invoke SET_ENTITY_HEADING when the heading changes.
        if !TURNTABLE_LOCKED.swap(true, Relaxed) {
            st(&TURNTABLE_BASE, f.front);
            if let Ok(mut lp) = LAST_PED_HEAD.lock() {
                *lp = None;
            }
        }
        let base_head = ld(&TURNTABLE_BASE);
        let ch = (base_head + ld(&USER_CAM_YAW)).rem_euclid(std::f32::consts::TAU);
        let copy_ped = crate::preview_copy::COPY_PED.load(Acquire);
        if copy_ped != 0 {
            let view_off = f.head - f.front;
            let ped_heading = (base_head - std::f32::consts::FRAC_PI_2 - view_off - user_yaw).rem_euclid(std::f32::consts::TAU);
            let prev_head = LAST_PED_HEAD.lock().ok().and_then(|lp| *lp);
            let need = prev_head.is_none_or(|(lh, la)| lh != h || (la - ped_heading).abs() > 1e-4);
            if need {
                let big_turn = prev_head.is_some_and(|(lh, la)| {
                    if lh != h {
                        return true;
                    }
                    let d = (ped_heading - la + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                    d.abs() >= std::f32::consts::FRAC_PI_4
                });
                let _ = crate::vise_link::invoke(SET_ENTITY_HEADING, &[h.0, h.1, u64::from(ped_heading.to_bits())]);
                if big_turn {
                    crate::ped_history::reset_ped(base, copy_ped);
                }
                if let Ok(mut lp) = LAST_PED_HEAD.lock() {
                    *lp = Some((h, ped_heading));
                }
                // Wait 1 tick before reading live bones so pre-turn bone positions are never published after SET_ENTITY_HEADING.
            } else if let Some(pose) = crate::cam_frame::head_pose(h, ped_heading) {
                if let Ok(mut lp) = LIVE_POSE.try_lock() {
                    *lp = Some(pose);
                }
            }
        } else {
            clear_live_pose();
        }
        ch
    };
    // the nail salon view looks 85 degrees down (nails_cam_logic.rs): its own higher limit; every other view 1.2 rad
    let top = if f.pitch > 1.2 { 1.5 } else { 1.2 };
    let pitch = (f.pitch + ld(&USER_PITCH)).clamp(-0.6, top);
    let (cx, aspect) = (f32::from_bits(STAGE_CX.load(Relaxed)), f32::from_bits(STAGE_ASPECT.load(Relaxed)));
    let side = if CAPTURE_CENTRED.load(Relaxed) {
        0.0
    } else if cx > 0.0 && aspect > 0.0 {
        cac_ui::theme::stage_side(cx, aspect, f.fov)
    } else {
        f.side
    };
    // Camera collision: raycast from target to desired camera position and pull in front of static world walls.
    let safe_dist = if CAPTURE_CENTRED.load(Relaxed) {
        dist
    } else {
        let out = [pitch.cos() * cam_head.cos(), pitch.cos() * cam_head.sin(), pitch.sin()];
        let fvec = [-out[0], -out[1], -out[2]];
        let rl = (fvec[1] * fvec[1] + fvec[0] * fvec[0]).sqrt().max(1e-4);
        let rvec = [fvec[1] / rl, -fvec[0] / rl, 0.0];
        let sd = side * dist;
        let cam_pos = [
            f.target[0] + out[0] * dist + rvec[0] * sd,
            f.target[1] + out[1] * dist + rvec[1] * sd,
            tz + out[2] * dist,
        ];
        let min_dist = if view == View::Whole { 1.4 } else { 0.15 };
        collide_dist([f.target[0], f.target[1], tz], cam_pos, dist, min_dist)
    }
    .max(0.15);
    let near = (safe_dist - 0.9).clamp(0.05, 0.25);
    let far = (safe_dist + 2.5).max(30.0);
    store_target(CamTarget {
        tx: f.target[0],
        ty: f.target[1],
        tz,
        head: cam_head,
        pitch,
        dist: safe_dist,
        fov: f.fov,
        side,
        near,
        far,
    });
    if shown != view as u8 {
        crate::preview_copy::note("cam_view", &format!("{view:?} target=({:.2},{:.2},{:.2}) dist={:.2} frames_so_far={}", f.target[0], f.target[1], f.target[2], f.dist, frames()));
    }
    ON.store(true, Release);
}

#[cfg(feature = "testkit")]
/// The lens now: sideways shift (share of the distance) and vertical field of view in degrees (card capture crop).
pub fn lens() -> (f32, f32) {
    let t = load_target();
    (t.side, t.fov)
}

pub fn frames() -> u32 {
    FRAMES.load(Relaxed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn lamps_sit_around_the_target_at_modmee_offsets() {
        let l = super::lamp_spots([10.0, 20.0, 30.0], 0.0);
        assert!((l[0][0] - (10.0 + 0.5f32.cos() * 1.6)).abs() < 1e-5 && (l[0][2] - 30.7).abs() < 1e-5);
        assert!((l[1][1] - (20.0 + (-0.9f32).sin() * 1.8)).abs() < 1e-5 && (l[1][2] - 30.15).abs() < 1e-5);
    }

    #[test]
    fn portrait_lens_is_a_real_f_number_and_the_default_stays_a_pinhole() {
        use std::sync::atomic::Ordering::Relaxed;
        assert!((1.0..=32.0).contains(&super::PORTRAIT_FNUM));
        let mut m = [0.0f32; 41];
        super::PORTRAIT.store(false, Relaxed);
        super::write_frame(&mut m);
        assert_eq!((m[24], m[26], m[28], m[31]), (0.1, 200.0, 3000.0, 10.0));
        super::PORTRAIT.store(true, Relaxed);
        super::write_frame(&mut m);
        assert_eq!((m[24], m[26], m[28], m[31]), (1.5, 90.0, super::PORTRAIT_FNUM, 100.0));
        super::PORTRAIT.store(false, Relaxed);
        assert!(!super::LOOK_AT_VERIFIED);
    }
    #[test]
    fn lamps_follow_the_camera_target_else_the_ped_and_never_nothing_when_a_ped_reads() {
        let cam = Some(([1.0, 2.0, 3.0], 0.25));
        let ped = Some(([10.0, 20.0, 30.0], 1.0));
        assert_eq!(super::lamp_aim(cam, ped), cam);
        let (at, head) = super::lamp_aim(None, ped).unwrap();
        assert_eq!(at, [10.0, 20.0, 30.9]);
        assert!((head - (1.0 + std::f32::consts::FRAC_PI_2)).abs() < 1e-6);
        assert_eq!(super::lamp_aim(None, None), None);
    }

    #[test]
    fn lamp_levels_stay_below_flooding() {
        assert!(super::LAMP_RANGE >= 6.0);
        for preset in cac_core::camera::StudioLighting::ALL {
            let s = preset.spec();
            assert!(s.key_intensity <= 1000.0, "{preset:?} floods");
            if preset == cac_core::camera::StudioLighting::World {
                assert_eq!(s.key_intensity, 0.0);
            } else {
                assert!(s.key_intensity * s.fill_scale >= 100.0, "{preset:?} fill too dim");
            }
        }
    }

    #[test]
    fn set_lighting_preset_updates_atomics_and_clock() {
        let prev = super::lighting_preset();
        for preset in cac_core::camera::StudioLighting::ALL {
            super::set_lighting_preset(preset);
            let spec = preset.spec();
            assert_eq!(super::lighting_preset(), preset);
            assert_eq!(super::unpack_rgb(super::CVL_KEY_RGB.load(Relaxed)), spec.key_rgb);
            assert_eq!(super::unpack_rgb(super::CVL_FILL_RGB.load(Relaxed)), spec.fill_rgb);
            assert_eq!(f32::from_bits(super::CVL_KEY_INTENSITY.load(Acquire)), spec.key_intensity);
            assert_eq!(f32::from_bits(super::CVL_FILL_SCALE.load(Relaxed)), spec.fill_scale);
            assert_eq!(crate::noon::target_clock(), preset.clock());
        }
        super::set_lighting_preset(prev);
    }

    #[test]
    fn studio_bar_lower_and_back_presets_drive_widget_input_cleanly() {
        use cac_core::camera::FramingPreset;
        let prev_want = WANT_VIEW.swap(view_index(View::Upper), Relaxed);
        let prev_last = LAST_VIEW.swap(view_index(View::Upper), Relaxed);
        orbit(1.2, 0.4, 0.6);
        pan_z(0.3);

        // Lower framing switches to View::Legs at front yaw with clean zoom/pitch/pan.
        apply_studio_camera(FramingPreset::Lower, false);
        assert_eq!(wanted_view(), view_index(View::Legs));
        assert_eq!(ld(&USER_YAW), 0.0);
        assert_eq!(ld(&USER_CAM_YAW), 0.0);
        assert_eq!(ld(&USER_PITCH), 0.0);
        assert_eq!(ld(&USER_ZOOM), 1.0);
        assert_eq!(ld(&USER_Z), 0.0);
        assert!(KEEP_ORBIT.load(Relaxed));

        // Back switches to View::Whole at yaw PI and clears stray orbit/zoom.
        LAST_VIEW.store(view_index(View::Legs), Relaxed);
        orbit(0.5, 0.3, 0.5);
        apply_studio_camera(FramingPreset::FullBody, true);
        assert_eq!(wanted_view(), view_index(View::Whole));
        assert!((ld(&USER_YAW) - PI).abs() < 1e-5);
        assert_eq!(ld(&USER_CAM_YAW), 0.0);
        assert_eq!(ld(&USER_PITCH), 0.0);
        assert_eq!(ld(&USER_ZOOM), 1.0);
        assert!(KEEP_ORBIT.load(Relaxed));

        OVERRIDE.store(255, Relaxed);
        KEEP_ORBIT.store(false, Relaxed);
        WANT_VIEW.store(prev_want, Relaxed);
        LAST_VIEW.store(prev_last, Relaxed);
        orbit_reset();
    }

    #[test]
    fn portrait_keeps_the_section_sharp_up_close_and_blurs_far_views() {
        let (n_face, f_face) = super::lens_focus(true, 0.5, 0.15);
        let (n_up, f_up) = super::lens_focus(true, 1.9, 0.5);
        let (n_whole, _) = super::lens_focus(true, 3.7, 1.0);
        assert_eq!(n_up, super::PORTRAIT_FNUM);
        assert_eq!(n_whole, super::PORTRAIT_FNUM);
        assert!(n_face > n_up && n_face <= super::PORTRAIT_FNUM_MAX, "close-up stops down gently without pinhole: {n_face}");
        // focus on the section along the axis, 10 cm short of the target, whatever the sideways shift
        assert!((f_face - 0.4).abs() < 1e-6 && (f_up - 1.8).abs() < 1e-6);
        let mut last = f32::MAX;
        for d in [0.2f32, 0.4, 0.8, 1.2, 1.9, 3.0] {
            let n = super::lens_focus(true, d, 0.0).0;
            assert!(n <= last);
            last = n;
        }
        // off: the pinhole and the old radial focus
        let (n, f) = super::lens_focus(false, 1.0, 0.4);
        assert_eq!(n, 3000.0);
        assert!((f - (0.81f32 + 0.16).sqrt()).abs() < 1e-6);
    }

    #[test]
    fn menu_views_for_hair_toenails_and_tattoo_zones() {
        use super::{hair_part, menu_view_of, view_from, view_index, View};
        assert_eq!(hair_part("Messy Bun"), Some("Tied Hair"));
        assert_eq!(hair_part("Long Straight"), None);
        assert_eq!(menu_view_of("Tied Hair"), View::HairBack);
        assert_eq!(menu_view_of("Toenails"), View::FeetClose);
        assert_eq!(menu_view_of("Back Tattoos"), View::TattooBack);
        assert_eq!(menu_view_of("Torso"), View::TattooTorso);
        assert_eq!(menu_view_of("Left Arm Tattoos"), View::TattooArm);
        assert_eq!(menu_view_of("Back of Right Leg"), View::TattooLeg);
        // everything else is as before
        assert_eq!(menu_view_of("Shoes"), View::Feet);
        assert_eq!(menu_view_of("Hairstyles"), View::Head);
        assert_eq!(menu_view_of("Neck Tattoos"), View::Neck);
        // card capture is untouched, and the new views stay out of its 4-bit view code
        assert_eq!(view_of("Back Tattoos"), View::Upper);
        for v in [View::HairBack, View::FeetClose, View::TattooTorso, View::TattooBack, View::TattooArm, View::TattooLeg] {
            assert_eq!(view_from(view_index(v)), Some(v));
            assert!(view_index(v) >= 16);
        }
    }

    use super::*;
    use std::f32::consts::{FRAC_PI_2, PI, TAU};

    #[test]
    fn orbit_cam_wraps_and_resets_on_preset_and_reset() {
        orbit_reset();
        assert_eq!(ld(&USER_CAM_YAW), 0.0);

        // Positive and negative wrapping into [0, TAU), ignoring non-finite / zero deltas.
        orbit_cam(0.0);
        orbit_cam(f32::NAN);
        orbit_cam(f32::INFINITY);
        assert_eq!(ld(&USER_CAM_YAW), 0.0);

        orbit_cam(-FRAC_PI_2);
        assert!((ld(&USER_CAM_YAW) - (TAU - FRAC_PI_2)).abs() < 1e-5);

        orbit_cam(TAU + FRAC_PI_2);
        assert!(ld(&USER_CAM_YAW).abs() < 1e-5 || (ld(&USER_CAM_YAW) - TAU).abs() < 1e-5);

        // Angle preset via widget_input sets USER_YAW and clears USER_CAM_YAW.
        orbit_cam(FRAC_PI_2);
        assert!((ld(&USER_CAM_YAW) - FRAC_PI_2).abs() < 1e-5);
        widget_input(false, None, Some(PI), 0.0, 0.0, 1.0);
        assert!((ld(&USER_YAW) - PI).abs() < 1e-5);
        assert_eq!(ld(&USER_CAM_YAW), 0.0);

        // orbit_reset clears both camera orbit and character turn.
        orbit_cam(1.0);
        assert!((ld(&USER_CAM_YAW) - 1.0).abs() < 1e-5);
        orbit_reset();
        assert_eq!(ld(&USER_CAM_YAW), 0.0);
        assert_eq!(ld(&USER_YAW), 0.0);
    }

    #[test]
    fn cut_flags_set_on_snap_preserve_upper_bits_and_clear_next_frame() {
        CUT_PENDING.store(false, Release);
        CUT_BIT_WRITTEN.store(false, Release);
        let mut m = [0.0f32; 0x2c];
        // Populate upper 16 bits and an unrelated lower flag bit (0x0001) to prove only 0x000C is touched.
        m[41] = f32::from_bits(0xABCD_0001);

        // No cut pending: untouched.
        apply_cut_flags(&mut m, true);
        assert_eq!(m[41].to_bits(), 0xABCD_0001);

        // Pending cut: S_CAM_FINAL_SET mirrors 0x000C without consuming CUT_PENDING.
        CUT_PENDING.store(true, Release);
        apply_cut_flags(&mut m, false);
        assert_eq!(m[41].to_bits(), 0xABCD_000D);
        assert!(CUT_PENDING.load(Acquire));

        // S_CAM_TO_VIEW consumes CUT_PENDING and keeps 0x000C for this rendered picture.
        m[41] = f32::from_bits(0xABCD_0001);
        apply_cut_flags(&mut m, true);
        assert_eq!(m[41].to_bits(), 0xABCD_000D);
        assert!(!CUT_PENDING.load(Acquire));
        assert!(CUT_BIT_WRITTEN.load(Acquire));

        // Next rendered picture (smooth frame): clears only 0x000C, preserves upper bits and 0x0001.
        apply_cut_flags(&mut m, true);
        assert_eq!(m[41].to_bits(), 0xABCD_0001);
        assert!(!CUT_BIT_WRITTEN.load(Acquire));
    }
}
