//! Self-validating one-shot ped motion-history reset for instant studio swaps and cuts.
//!
//! Verified directly against the 1.0.2.1 title executable:
//! - Global render frame counter at RVA `0x077A_E494`, returned by `0x04EE_1290` (`mov eax, [rip+0x28cd1fe]; ret`).
//! - Skinned draw handler at `ped + 0x28`:
//!   - `dh + 0x10` (`u32`): last-frame-updated stamp checked in `0x04EE_B710` against `counter - 1`. When unequal,
//!     the handler copies the new current world matrix into the previous world matrix (`prev = cur`) and restamps it
//!     on the same frame.
//!   - `dh + 0x1B0 + 0x20` (`dh + 0x1D0`) and `dh + 0x1D8 + 0x20` (`dh + 0x1F8`): `u32` bone-palette frame stamps
//!     checked in `0x0007_9D80` (`0x0007_A023`) against `counter - 1`. When unequal, the builder sets the previous
//!     bone palette equal to the current bone palette and restamps the live frame counter on the same frame.
//!
//! Clearing a stamp only when its live value matches the recent frame counter guarantees we never clobber an
//! unrelated draw-handler layout and that normal temporal motion vectors resume automatically on the very next frame.

use std::sync::atomic::{AtomicU8, Ordering::*};

const RVA_FRAME_COUNTER: usize = 0x077A_E494;
const S_FRAME_COUNTER_GET: (usize, [u8; 7]) = (0x04EE_1290, [0x8B, 0x05, 0xFE, 0xD1, 0x8C, 0x02, 0xC3]);

const PED_DRAW_HANDLER_OFF: usize = 0x28;
const STAMP_OFFSETS: [usize; 3] = [0x10, 0x1D0, 0x1F8];
/// Maximum frame lag accepted as proof that a dword at a draw-handler stamp offset is the live frame counter.
const MAX_STAMP_LAG: u32 = 8;

/// Verification cache: `0` untouched, `1` verified, `2` refused.
static VERIFIED: AtomicU8 = AtomicU8::new(0);

fn site_verified(base: usize) -> bool {
    match VERIFIED.load(Acquire) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    if base == 0 {
        return false;
    }
    let mut b = [0u8; 7];
    let ok = crate::mem::bytes(base + S_FRAME_COUNTER_GET.0, &mut b) && b == S_FRAME_COUNTER_GET.1;
    VERIFIED.store(if ok { 1 } else { 2 }, Release);
    ok
}

/// Returns whether `stamp` looks like a live frame stamp written within the last `MAX_STAMP_LAG` frames of `counter`.
#[inline]
pub(crate) fn stamp_is_recent(stamp: u32, counter: u32) -> bool {
    stamp != 0 && counter != 0 && counter.wrapping_sub(stamp) <= MAX_STAMP_LAG
}

/// Invalidates one frame of object-transform and bone-palette history on `ped`'s draw handler so an instant size
/// jump, mesh/face swap, or large studio turntable flip does not produce a 1-frame TAA/motion-blur smear.
///
/// Memory-only and guarded; returns the number of verified frame stamps cleared (`0..=3`).
pub(crate) fn reset_ped(base: usize, ped: usize) -> usize {
    if ped < 0x1_0000 || (ped & 7) != 0 || !site_verified(base) {
        return 0;
    }
    let Some(counter) = crate::mem::u32(base + RVA_FRAME_COUNTER) else {
        return 0;
    };
    if counter == 0 {
        return 0;
    }
    let Some(dh) = crate::mem::u64(ped + PED_DRAW_HANDLER_OFF).map(|v| v as usize) else {
        return 0;
    };
    if dh < 0x1_0000 || (dh & 7) != 0 {
        return 0;
    }
    let mut cleared = 0usize;
    for off in STAMP_OFFSETS {
        let Some(cur) = crate::mem::u32(dh + off) else {
            continue;
        };
        if !stamp_is_recent(cur, counter) {
            continue;
        }
        // SAFETY: just read a verified recent frame stamp from this aligned draw-handler slot; write is guarded.
        if crate::guard::guarded(|| unsafe { std::ptr::write_unaligned((dh + off) as *mut u32, 0) }).is_ok() {
            cleared += 1;
        }
    }
    cleared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_is_recent_accepts_live_and_wrapping_counters_only() {
        assert!(stamp_is_recent(100, 100));
        assert!(stamp_is_recent(99, 100));
        assert!(stamp_is_recent(92, 100));
        assert!(!stamp_is_recent(91, 100));
        assert!(!stamp_is_recent(101, 100));
        assert!(!stamp_is_recent(0, 100));
        assert!(!stamp_is_recent(100, 0));
        // Wrap-around across u32::MAX -> 2.
        assert!(stamp_is_recent(u32::MAX, 2));
        assert!(stamp_is_recent(u32::MAX - 5, 2));
        assert!(!stamp_is_recent(u32::MAX - 7, 2));
    }

    #[test]
    fn reset_ped_ignores_null_or_unaligned_pointers() {
        assert_eq!(reset_ped(0, 0), 0);
        assert_eq!(reset_ped(0x10000, 0x12345), 0);
    }
}
