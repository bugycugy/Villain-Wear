//! Dress gate, state shared between the menu's wear (player_wear), the take-off paths (undress) and the dressing hook
//! (pswap/wears.rs `dress_gate`). The rules are `dress_gate_logic`. Port of Modmee 0.41.1 dressgate.inc (KLVS and
//! Z-ROX, GPL-3.0-or-later). Render config `dress_gate = on|off` (default on).
//!
//! The set is what Villain Wear last put on the played character through the menu, with the pieces the title had
//! worn before it (the base of each kind). Anything that takes clothes off again (Take Off Everything, Stay
//! Undressed, a removed card, a Restore, a save load) drops the set, so the gate never puts back what was taken off.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::Mutex;

pub const LEADS: usize = 2;

static ON: AtomicBool = AtomicBool::new(false);
static GEN: AtomicU32 = AtomicU32::new(0);
/// Per-lead active generation (0: no set for this lead). Read lock-free by the dress hook so lock contention never
/// reads as 0 and wipes the active set.
static LIVE_GEN: [AtomicU32; LEADS] = [AtomicU32::new(0), AtomicU32::new(0)];

#[derive(Clone)]
struct Published {
    generation: u32,
    pairs: Vec<(u32, u32)>,
    before: Vec<u32>,
    story: u32,
}

static PUBLISHED: Mutex<[Option<Published>; LEADS]> = Mutex::new([None, None]);

/// Start-up: on unless `dress_gate = off` in the render config.
pub fn configure(cfg: &str) {
    ON.store(crate::startup::swap_flag(cfg, &["dress_gate"]), Relaxed);
    if ON.load(Relaxed) {
        crate::log("dress gate: on (the title's own dressing of the played character keeps the worn look)");
    }
}

pub fn on() -> bool {
    ON.load(Relaxed)
}

/// player_wear: a look went on the played character, lead `lead` (0 Lucia, 1 Jason), over the items the character wore
/// before it (`before`) and active story outfit `story` (0: none).
pub fn publish(pairs: &[(u32, u32)], before: &[u32], lead: usize, story: u32) {
    if !on() || pairs.is_empty() || lead >= LEADS {
        return;
    }
    if let Ok(mut p) = PUBLISHED.lock() {
        let g = GEN.fetch_add(1, Relaxed).wrapping_add(1).max(1);
        p[lead] = Some(Published { generation: g, pairs: pairs.to_vec(), before: before.to_vec(), story });
        LIVE_GEN[lead].store(g, Release);
    }
}

/// A dress of the title took pieces off that `lead`'s set holds (the wheel's take-off): they leave the set, so the gate
/// never puts them back. Returns the new generation when the set changed.
pub fn release(lead: usize, items: &[u32]) -> Option<u32> {
    if lead >= LEADS || items.is_empty() {
        return None;
    }
    let mut p = PUBLISHED.lock().ok()?;
    let s = p[lead].as_mut()?;
    let had = s.pairs.len();
    s.pairs.retain(|&(i, _)| !items.contains(&i));
    if s.pairs.len() == had {
        return None;
    }
    let g = GEN.fetch_add(1, Relaxed).wrapping_add(1).max(1);
    s.generation = g;
    LIVE_GEN[lead].store(g, Release);
    Some(g)
}

/// Clears the set of `lead` alone (e.g. Restore, Full reset, Take Off Everything on that lead).
pub fn clear_lead(lead: usize) {
    if lead >= LEADS {
        return;
    }
    if let Ok(mut p) = PUBLISHED.lock() {
        if p[lead].take().is_some() {
            LIVE_GEN[lead].store(0, Release);
            GEN.fetch_add(1, Relaxed);
        }
    }
}

/// Something took clothes off, or the session changed: no set for either lead.
pub fn clear() {
    if let Ok(mut p) = PUBLISHED.lock() {
        let mut any = false;
        for lead in 0..LEADS {
            if p[lead].take().is_some() {
                LIVE_GEN[lead].store(0, Release);
                any = true;
            }
        }
        if any {
            GEN.fetch_add(1, Relaxed);
        }
    }
}

/// The published set for `lead` when it is newer than `seen`.
pub fn take_if_new(lead: usize, seen: u32) -> Option<(u32, Vec<(u32, u32)>, Vec<u32>, u32)> {
    if lead >= LEADS {
        return None;
    }
    let p = PUBLISHED.try_lock().ok()?;
    p[lead].as_ref().filter(|s| s.generation != seen).map(|s| (s.generation, s.pairs.clone(), s.before.clone(), s.story))
}

/// The active generation for `lead` (0: no set). Lock-free.
pub fn generation_for(lead: usize) -> u32 {
    LIVE_GEN.get(lead).map_or(0, |g| g.load(Acquire))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leads_are_isolated_and_clear_lead_keeps_other_lead() {
        ON.store(true, Relaxed);
        clear();
        publish(&[(100, 1), (200, 1)], &[1, 2], 0, 0xAAAA);
        publish(&[(300, 2)], &[3], 1, 0xBBBB);
        let g0 = generation_for(0);
        let g1 = generation_for(1);
        assert!(g0 != 0 && g1 != 0 && g0 != g1);
        let (got_g0, p0, b0, s0) = take_if_new(0, 0).unwrap();
        assert_eq!((got_g0, p0, b0, s0), (g0, vec![(100, 1), (200, 1)], vec![1, 2], 0xAAAA));
        assert!(take_if_new(0, g0).is_none());
        let g0_rel = release(0, &[100]).unwrap();
        assert!(g0_rel != g0 && generation_for(0) == g0_rel && generation_for(1) == g1);
        let (_, p0_after, _, _) = take_if_new(0, g0).unwrap();
        assert_eq!(p0_after, vec![(200, 1)]);
        clear_lead(0);
        assert_eq!(generation_for(0), 0);
        assert_eq!(generation_for(1), g1, "clearing Lucia keeps Jason's set");
        clear();
        assert_eq!(generation_for(1), 0);
    }
}
