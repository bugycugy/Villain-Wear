//! Noon while the studio is open (owner 2026-12-10: "lock time to noon for best lighting"): the clock is set to
//! 12:00 when the menu opens and read back every second: it is set again only once it has moved a minute, and the
//! time it had is put back when the menu closes.
//! SET_CLOCK_TIME only; PAUSE_CLOCK is not used (VISE's vise-menu notes a null-handler fault in it on 1.0.2.1).
//! Hashes from the Kerosene SDK natives.h (MIT): SET_CLOCK_TIME, GET_CLOCK_HOURS / MINUTES / SECONDS.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::{Acquire, Relaxed, Release}};
use std::sync::Mutex;

use crate::vise_link::invoke;

const SET_CLOCK_TIME: u64 = 0x04D21127C5AD3A60;
const GET_CLOCK_HOURS: u64 = 0x3D4E6E6637D30DF7;
const GET_CLOCK_MINUTES: u64 = 0x47DC2440B1E9DDCE;
const GET_CLOCK_SECONDS: u64 = 0x9D4A0F7F49EFE541;
const HOLD_MS: u64 = 1_000;

pub static ENABLED: AtomicBool = AtomicBool::new(false);
/// Hour held while on (`noon_hour = 0..23` in villain-wear-render.txt, default 12; owner 12-16: 11:00 for captures).
pub static HOUR: AtomicU32 = AtomicU32::new(12);
/// Minute held while on (`0..=59`, default `0`; updated live by Studio Lighting presets such as 17:45 / 22:30).
pub static MINUTE: AtomicU8 = AtomicU8::new(0);
/// Studio Lighting override state: `0` = defer to config `ENABLED`, `1` = World (inactive, restore game clock),
/// `2` = active preset clock (`HOUR:MINUTE`).
static PRESET_MODE: AtomicU8 = AtomicU8::new(0);

/// Reads `noon_hour` (worker thread, from probe_live::configure).
pub fn configure(cfg_text: &str) {
    let h = crate::probe_logic::config_value(cfg_text, "noon_hour").and_then(|v| v.trim().parse::<u32>().ok()).filter(|h| *h < 24);
    HOUR.store(h.unwrap_or(12), Relaxed);
    MINUTE.store(0, Relaxed);
}

/// Switches the live studio clock target from a Studio Lighting preset (lock-free, callable from any thread).
/// `None` (`StudioLighting::World`) disables clock hold so the next script tick restores the original world clock;
/// `Some((hour, minute))` holds that clock time while the studio is open without ever calling `PAUSE_CLOCK`.
pub fn set_target_clock(clock: Option<(u8, u8)>) {
    match clock {
        None => {
            PRESET_MODE.store(1, Release);
        }
        Some((h, m)) => {
            HOUR.store(u32::from(h.min(23)), Relaxed);
            MINUTE.store(m.min(59), Relaxed);
            PRESET_MODE.store(2, Release);
        }
    }
}

fn preset_clock_wanted() -> bool {
    match PRESET_MODE.load(Acquire) {
        1 => false,
        2 => true,
        _ => ENABLED.load(Relaxed),
    }
}

/// Currently configured target clock `(hour, minute)`, or `None` when clock holding is inactive (`World` / disabled).
pub fn target_clock() -> Option<(u8, u8)> {
    preset_clock_wanted().then(|| (HOUR.load(Relaxed).min(23) as u8, MINUTE.load(Relaxed).min(59)))
}

/// The photo session (photo_spot.rs) holds noon while it stands at the photo spot, also with noon off in the config.
pub static SESSION: AtomicBool = AtomicBool::new(false);

struct St {
    saved: Option<(u32, u32, u32)>,
    last_ms: u64,
    last_target: Option<(u32, u32)>,
}
static ST: Mutex<St> = Mutex::new(St { saved: None, last_ms: 0, last_target: None });

fn clock() -> Option<(u32, u32, u32)> {
    let g = |h| invoke(h, &[]).map(|r| r[0] as u32);
    let (h, m, s) = (g(GET_CLOCK_HOURS)?, g(GET_CLOCK_MINUTES)?, g(GET_CLOCK_SECONDS)?);
    (h < 24 && m < 60 && s < 60).then_some((h, m, s))
}

fn set(h: u32, m: u32, s: u32) {
    let _ = invoke(SET_CLOCK_TIME, &[h as u64, m as u64, s as u64, 1]);
}

/// On the script thread (VISE tick). `open`: the studio is showing.
pub fn tick(open: bool) {
    let Ok(mut st) = ST.try_lock() else { return };
    let want = open && (preset_clock_wanted() || SESSION.load(Relaxed));
    if !want {
        st.last_target = None;
        if let Some((h, m, s)) = st.saved.take() {
            set(h, m, s);
            crate::preview_copy::note("noon_off", &format!("clock_back_to_{h:02}:{m:02}:{s:02}"));
        }
        return;
    }
    let now = crate::preview_copy::now_ms();
    if st.saved.is_none() {
        let Some(c) = clock() else { return };
        st.saved = Some(c);
        st.last_ms = 0;
        st.last_target = None;
        crate::preview_copy::note("noon_on", &format!("was_{:02}:{:02}:{:02}", c.0, c.1, c.2));
    }
    let target = (HOUR.load(Relaxed).min(23), u32::from(MINUTE.load(Relaxed).min(59)));
    if st.last_target != Some(target) || now.saturating_sub(st.last_ms) >= HOLD_MS {
        st.last_ms = now;
        st.last_target = Some(target);
        // read the clock first and write only once it left the held minute (a clock that cannot be read is left alone);
        // the hour alone would let the light drift through the whole hour and then jump back
        if needs_write(clock(), target.0, target.1) {
            set(target.0, target.1, 0);
        }
    }
}

/// The clock is set only when it was read and is no longer in the held hour:minute.
fn needs_write(cur: Option<(u32, u32, u32)>, target_hour: u32, target_minute: u32) -> bool {
    cur.is_some_and(|(h, m, _)| h != target_hour || m != target_minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_when_the_hour_or_minute_differs() {
        assert!(!needs_write(Some((12, 0, 40)), 12, 0));
        assert!(needs_write(Some((12, 1, 0)), 12, 0), "a minute past: set again, the light does not drift");
        assert!(needs_write(Some((13, 0, 0)), 12, 0));
        assert!(!needs_write(Some((17, 45, 59)), 17, 45));
        assert!(needs_write(Some((17, 46, 0)), 17, 45));
        assert!(!needs_write(Some((22, 30, 12)), 22, 30));
        assert!(needs_write(Some((22, 31, 0)), 22, 30));
        assert!(!needs_write(None, 12, 0));
    }

    #[test]
    fn set_target_clock_switches_presets_and_restores_world_mode() {
        let prev_en = ENABLED.load(Relaxed);
        let prev_h = HOUR.load(Relaxed);
        let prev_m = MINUTE.load(Relaxed);
        let prev_mode = PRESET_MODE.load(Acquire);

        ENABLED.store(true, Relaxed);
        set_target_clock(Some((12, 0)));
        assert_eq!(target_clock(), Some((12, 0)));
        assert_eq!((HOUR.load(Relaxed), MINUTE.load(Relaxed)), (12, 0));

        set_target_clock(Some((17, 45)));
        assert_eq!(target_clock(), Some((17, 45)));
        assert_eq!((HOUR.load(Relaxed), MINUTE.load(Relaxed)), (17, 45));

        set_target_clock(Some((22, 30)));
        assert_eq!(target_clock(), Some((22, 30)));
        assert_eq!((HOUR.load(Relaxed), MINUTE.load(Relaxed)), (22, 30));

        // World mode disables clock hold even when config `ENABLED` was true.
        set_target_clock(None);
        assert_eq!(target_clock(), None);

        // Preset clock activates even when config `ENABLED` was false, and clamps out-of-range inputs.
        ENABLED.store(false, Relaxed);
        set_target_clock(Some((29, 99)));
        assert_eq!(target_clock(), Some((23, 59)));

        ENABLED.store(prev_en, Relaxed);
        HOUR.store(prev_h, Relaxed);
        MINUTE.store(prev_m, Relaxed);
        PRESET_MODE.store(prev_mode, Release);
    }
}
