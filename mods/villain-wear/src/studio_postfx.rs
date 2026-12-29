//! Clean Studio Post-FX overrides for the final composite constant buffer (`b6`, 0x570 bytes).
//!
//! Verified directly against the 1.0.2.1 title executable:
//! - `0x00A9_E810` uploads the 0x570-byte post-FX composite CB passed in `rcx` (size `0x570`, hash `0x4EE7_C63F`,
//!   copied synchronously into the GPU ring by `0x00A9_EB60` -> `0x04E3_D460`).
//! - Its 14-byte entry prologue (`41 57 41 56 41 54 56 57 55 53 48 83 EC 30`) contains zero RIP-relative operands.
//! - While active (Studio open with `studio_lights` enabled and a non-`World` lighting preset, or during card capture),
//!   this entry hook copies the caller's CB into a 16-byte-aligned scratch slot, cleans distracting filmic artifacts
//!   (vignette, film grain, hash noise, scotopic blue shift, and excessive studio-lamp bloom), and points `rcx` at
//!   the scratch copy. The caller's buffer is never mutated, and when the studio closes or switches to `World`, the
//!   hook returns immediately on a single relaxed atomic load.

use std::cell::UnsafeCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::*};

use cac_core::camera::StudioLighting;

const S_COMPOSITE_CB: (usize, [u8; 14]) = (
    0x00A9_E810,
    [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30],
);

pub(crate) const CB6_SIZE: usize = 0x570;

// Verified composite CB (`b6`) scalar offsets:
const OFF_BLOOM_INTENSITY: usize = 0x50; // f32: postfx_intensity_bloom
const OFF_VIGNETTE_BLOOM: usize = 0x54; // f32: postfx_vignette_bloom_intensity
const OFF_GRAIN_STRENGTH: usize = 0x68; // f32: film grain strength
const OFF_HASH_NOISE_ENABLE: usize = 0x90; // u32: 8-tap hash noise enable flag
const OFF_SCREEN_VIGNETTE: usize = 0x22C; // f32: secondary screen vignette intensity
const OFF_TINT_VIGNETTE: usize = 0x26C; // f32: primary screen vignette tint intensity
const OFF_SCOTOPIC_INTENSITY: usize = 0x45C; // f32: dark-tone scotopic blue-shift intensity

const BLOOM_CAP_CLEAN: f32 = 0.08;
const BLOOM_CAP_WARM: f32 = 0.16;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Studio closed, `studio_lights` off, or `StudioLighting::World` — pass-through untouched.
    Off = 0,
    /// `NeutralStudio`, `DaylightNoon`, or card capture: zero vignette/grain/scotopic blue shift + gentle bloom cap.
    CleanStudio = 1,
    /// `GoldenHour`: zero vignette/grain + warm bloom cap.
    WarmStudio = 2,
    /// `NightNeon`: zero vignette/grain/scotopic blue shift; keeps full bloom so neon pops.
    NeonStudio = 3,
}

impl Mode {
    const fn from_u8(v: u8) -> Mode {
        match v {
            1 => Mode::CleanStudio,
            2 => Mode::WarmStudio,
            3 => Mode::NeonStudio,
            _ => Mode::Off,
        }
    }

    pub(crate) const fn for_preset(preset: Option<StudioLighting>, capture: bool) -> Mode {
        if capture {
            return Mode::CleanStudio;
        }
        match preset {
            None | Some(StudioLighting::World) => Mode::Off,
            Some(StudioLighting::DaylightNoon | StudioLighting::NeutralStudio) => Mode::CleanStudio,
            Some(StudioLighting::GoldenHour) => Mode::WarmStudio,
            Some(StudioLighting::NightNeon) => Mode::NeonStudio,
        }
    }
}

const SCRATCH_SLOTS: usize = 8;

#[repr(C, align(16))]
struct ScratchBuf([u8; CB6_SIZE]);

struct ScratchRing(UnsafeCell<[ScratchBuf; SCRATCH_SLOTS]>);
// SAFETY: each hook invocation claims a distinct rotating slot (`SCRATCH_NEXT % 8`) on the render thread;
// `0x00A9_E810` runs once per frame on the post-FX render pass and copies synchronously inside `0x00A9_EB60`.
unsafe impl Sync for ScratchRing {}

static SCRATCH: ScratchRing = ScratchRing(UnsafeCell::new([const { ScratchBuf([0; CB6_SIZE]) }; SCRATCH_SLOTS]));
static SCRATCH_NEXT: AtomicUsize = AtomicUsize::new(0);

static MODE: AtomicU8 = AtomicU8::new(Mode::Off as u8);
/// Hook state: `0` untouched, `1` installed, `2` refused/unloaded.
static HOOKED: AtomicU8 = AtomicU8::new(0);
static UNLOADING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicU32 = AtomicU32::new(0);
static PATCH: Mutex<Option<crate::hook::Patch>> = Mutex::new(None);
static FIRST_LOGGED: AtomicBool = AtomicBool::new(false);

struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, AcqRel);
    }
}

/// Updates the active Studio Post-FX mode (lock-free, callable from script or UI thread).
pub(crate) fn set_preset(preset: Option<StudioLighting>, capture: bool) {
    MODE.store(Mode::for_preset(preset, capture) as u8, Release);
}

#[cfg(test)]
pub(crate) fn current_mode() -> Mode {
    Mode::from_u8(MODE.load(Acquire))
}

#[inline]
fn read_f32(buf: &[u8; CB6_SIZE], off: usize) -> f32 {
    f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn write_f32(buf: &mut [u8; CB6_SIZE], off: usize, v: f32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_u32(buf: &mut [u8; CB6_SIZE], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// Applies Studio Post-FX cleanup to a copied `0x570`-byte `b6` composite CB. Returns `true` when active.
pub(crate) fn apply_to_cb(buf: &mut [u8; CB6_SIZE], mode: Mode) -> bool {
    if mode == Mode::Off {
        return false;
    }
    // Always suppress vignette and film/hash grain in active studio presets for crisp garment/skin inspection.
    write_f32(buf, OFF_VIGNETTE_BLOOM, 0.0);
    write_f32(buf, OFF_GRAIN_STRENGTH, 0.0);
    write_u32(buf, OFF_HASH_NOISE_ENABLE, 0);
    write_f32(buf, OFF_SCREEN_VIGNETTE, 0.0);
    write_f32(buf, OFF_TINT_VIGNETTE, 0.0);

    match mode {
        Mode::Off => return false,
        Mode::CleanStudio => {
            let bloom = read_f32(buf, OFF_BLOOM_INTENSITY);
            if bloom.is_finite() && bloom > BLOOM_CAP_CLEAN {
                write_f32(buf, OFF_BLOOM_INTENSITY, BLOOM_CAP_CLEAN);
            }
            write_f32(buf, OFF_SCOTOPIC_INTENSITY, 0.0);
        }
        Mode::WarmStudio => {
            let bloom = read_f32(buf, OFF_BLOOM_INTENSITY);
            if bloom.is_finite() && bloom > BLOOM_CAP_WARM {
                write_f32(buf, OFF_BLOOM_INTENSITY, BLOOM_CAP_WARM);
            }
        }
        Mode::NeonStudio => {
            // Preserve bloom for neon glow while disabling dark blue-grey scotopic desaturation.
            write_f32(buf, OFF_SCOTOPIC_INTENSITY, 0.0);
        }
    }
    true
}

unsafe extern "win64" fn before_upload(regs: *mut crate::hook::Regs) {
    let mode = Mode::from_u8(MODE.load(Relaxed));
    if mode == Mode::Off || UNLOADING.load(Acquire) || regs.is_null() {
        return;
    }
    BUSY.fetch_add(1, AcqRel);
    let _busy = BusyGuard;
    if UNLOADING.load(Acquire) {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `regs` points to the saved Win64 register frame on the hook thunk's stack.
        let src = unsafe { (*regs).rcx as usize };
        if src < 0x1_0000 {
            return;
        }
        let slot = SCRATCH_NEXT.fetch_add(1, Relaxed) & (SCRATCH_SLOTS - 1);
        // SAFETY: rotating 8-slot 16-byte-aligned scratch ring; render thread only, copied synchronously by 0xA9E810.
        let dst = unsafe { &mut (&mut *SCRATCH.0.get())[slot].0 };
        if !crate::mem::bytes(src, dst) {
            return;
        }
        if apply_to_cb(dst, mode) {
            unsafe {
                (*regs).rcx = dst.as_mut_ptr() as u64;
            }
            if !FIRST_LOGGED.swap(true, Relaxed) {
                crate::log(&format!("studio_postfx: active on composite CB ({mode:?})"));
            }
        }
    });
}

/// Places the chainable entry hook on `0x00A9_E810` during startup.
pub(crate) fn place_early(base: usize) {
    if base == 0 || UNLOADING.load(Acquire) || HOOKED.load(Acquire) != 0 {
        return;
    }
    let entry = base + S_COMPOSITE_CB.0;
    match crate::hook::hook_entry_chainable(entry, &S_COMPOSITE_CB.1, before_upload, "studio postfx composite CB") {
        Ok((patch, chained)) => {
            if let Err(e) = crate::hook::write_live(std::slice::from_ref(&patch)) {
                HOOKED.store(2, Release);
                crate::log(&format!("studio_postfx: hook skipped ({})", e.reason));
                return;
            }
            if UNLOADING.load(Acquire) {
                let _ = crate::hook::write_live(&[crate::hook::undo(&patch)]);
                HOOKED.store(2, Release);
                return;
            }
            if let Ok(mut g) = PATCH.lock() {
                *g = Some(patch);
            }
            HOOKED.store(1, Release);
            crate::log(&format!(
                "studio_postfx: composite CB hook ready{}",
                if chained { " (chained)" } else { "" }
            ));
        }
        Err(e) => {
            HOOKED.store(2, Release);
            crate::log(&format!("studio_postfx: hook refused ({e})"));
        }
    }
}

/// Loader-lock-safe shutdown flag for Windows `DLL_PROCESS_DETACH`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn mark_unloading() {
    UNLOADING.store(true, Release);
    MODE.store(Mode::Off as u8, Release);
    HOOKED.store(2, Release);
}

/// Restores the `0x00A9_E810` entry patch and waits briefly for any in-flight callback to exit.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn unload() {
    mark_unloading();
    let undo = PATCH.try_lock().ok().and_then(|p| p.as_ref().map(crate::hook::undo));
    if let Some(u) = undo {
        if crate::hook::write_live(&[u]).is_ok() {
            if let Ok(mut p) = PATCH.try_lock() {
                *p = None;
            }
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    while BUSY.load(Acquire) != 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cb() -> [u8; CB6_SIZE] {
        let mut buf = [0u8; CB6_SIZE];
        write_f32(&mut buf, OFF_BLOOM_INTENSITY, 0.35);
        write_f32(&mut buf, OFF_VIGNETTE_BLOOM, 0.25);
        write_f32(&mut buf, OFF_GRAIN_STRENGTH, 0.40);
        write_u32(&mut buf, OFF_HASH_NOISE_ENABLE, 1);
        write_f32(&mut buf, OFF_SCREEN_VIGNETTE, 0.60);
        write_f32(&mut buf, OFF_TINT_VIGNETTE, 0.30);
        write_f32(&mut buf, OFF_SCOTOPIC_INTENSITY, 0.70);
        // Sentinel unrelated field (exposure tweak at 0x428) must remain untouched.
        write_f32(&mut buf, 0x428, 1.25);
        buf
    }

    #[test]
    fn mode_off_leaves_cb_bit_identical() {
        let orig = sample_cb();
        let mut buf = orig;
        assert!(!apply_to_cb(&mut buf, Mode::Off));
        assert_eq!(buf, orig);
    }

    #[test]
    fn clean_studio_clears_vignette_grain_scotopic_and_caps_bloom() {
        let mut buf = sample_cb();
        assert!(apply_to_cb(&mut buf, Mode::CleanStudio));
        assert_eq!(read_f32(&buf, OFF_BLOOM_INTENSITY), BLOOM_CAP_CLEAN);
        assert_eq!(read_f32(&buf, OFF_VIGNETTE_BLOOM), 0.0);
        assert_eq!(read_f32(&buf, OFF_GRAIN_STRENGTH), 0.0);
        assert_eq!(u32::from_le_bytes(buf[OFF_HASH_NOISE_ENABLE..OFF_HASH_NOISE_ENABLE + 4].try_into().unwrap()), 0);
        assert_eq!(read_f32(&buf, OFF_SCREEN_VIGNETTE), 0.0);
        assert_eq!(read_f32(&buf, OFF_TINT_VIGNETTE), 0.0);
        assert_eq!(read_f32(&buf, OFF_SCOTOPIC_INTENSITY), 0.0);
        assert_eq!(read_f32(&buf, 0x428), 1.25, "exposure tweak must stay untouched");

        // Low bloom already below cap stays untouched (never boosted).
        write_f32(&mut buf, OFF_BLOOM_INTENSITY, 0.03);
        assert!(apply_to_cb(&mut buf, Mode::CleanStudio));
        assert_eq!(read_f32(&buf, OFF_BLOOM_INTENSITY), 0.03);
    }

    #[test]
    fn warm_and_neon_modes_match_preset_intent() {
        let mut warm = sample_cb();
        assert!(apply_to_cb(&mut warm, Mode::WarmStudio));
        assert_eq!(read_f32(&warm, OFF_BLOOM_INTENSITY), BLOOM_CAP_WARM);
        assert_eq!(read_f32(&warm, OFF_TINT_VIGNETTE), 0.0);
        assert_eq!(read_f32(&warm, OFF_SCOTOPIC_INTENSITY), 0.70, "warm mode keeps scotopic untouched");

        let mut neon = sample_cb();
        assert!(apply_to_cb(&mut neon, Mode::NeonStudio));
        assert_eq!(read_f32(&neon, OFF_BLOOM_INTENSITY), 0.35, "neon mode preserves full bloom");
        assert_eq!(read_f32(&neon, OFF_TINT_VIGNETTE), 0.0);
        assert_eq!(read_f32(&neon, OFF_SCOTOPIC_INTENSITY), 0.0);
    }

    #[test]
    fn preset_mapping_respects_world_and_capture() {
        assert_eq!(Mode::for_preset(None, false), Mode::Off);
        assert_eq!(Mode::for_preset(Some(StudioLighting::World), false), Mode::Off);
        assert_eq!(Mode::for_preset(Some(StudioLighting::DaylightNoon), false), Mode::CleanStudio);
        assert_eq!(Mode::for_preset(Some(StudioLighting::NeutralStudio), false), Mode::CleanStudio);
        assert_eq!(Mode::for_preset(Some(StudioLighting::GoldenHour), false), Mode::WarmStudio);
        assert_eq!(Mode::for_preset(Some(StudioLighting::NightNeon), false), Mode::NeonStudio);
        assert_eq!(Mode::for_preset(Some(StudioLighting::World), true), Mode::CleanStudio);
    }

    #[test]
    fn scratch_buffers_are_16_byte_aligned() {
        assert_eq!(std::mem::align_of::<ScratchBuf>(), 16);
        assert_eq!(std::mem::size_of::<ScratchBuf>(), CB6_SIZE);
    }

    #[test]
    fn set_preset_updates_atomic_mode() {
        let prev = current_mode();
        set_preset(Some(StudioLighting::NeutralStudio), false);
        assert_eq!(current_mode(), Mode::CleanStudio);
        set_preset(Some(StudioLighting::GoldenHour), false);
        assert_eq!(current_mode(), Mode::WarmStudio);
        set_preset(Some(StudioLighting::NightNeon), false);
        assert_eq!(current_mode(), Mode::NeonStudio);
        set_preset(Some(StudioLighting::World), false);
        assert_eq!(current_mode(), Mode::Off);
        set_preset(Some(StudioLighting::World), true);
        assert_eq!(current_mode(), Mode::CleanStudio);
        set_preset(None, false);
        assert_eq!(current_mode(), Mode::Off);
        MODE.store(prev as u8, Release);
    }
}
