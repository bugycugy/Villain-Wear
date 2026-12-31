//! Shop probe (diagnostic, log only, `shop_probe = on`, default off). In-world shops (the held-button prompt on a clerk or a
//! counter that opens the game's own shop) need to know what the game itself sets up at a real store. While the player
//! stands at a real clothing, hair or tattoo counter, this logs the entity the game picks as the player's interaction
//! target, its model hash and where it and the player are, once per new target. It changes nothing in the game.
//!
//! Script thread only (the script host's tick); every native runs inside `guard::guarded`; a fault switches the probe
//! off for the session. The interaction-target native is looked up by its VISE name (`PLAYER::GET_PLAYER_INTERACTION_TARGET_ENTITY`,
//! signature `i32 player, Entity* out, bool, bool -> bool`, as the game's own call sites and Nosee Ink use it; read from the
//! decompile of program 08D17348 and `data/ghidra/function_status.tsv` native_PLAYER_GET_PLAYER_INTERACTION_TARGET_ENTITY).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

use crate::vise_link::invoke;

const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77; // () -> Ped (as dnd.rs, preview_copy.rs)
const GET_PLAYER_INDEX: u64 = 0x26A8_372B_B81C_7A4F; // () -> int (as anim_wheel.rs)
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9; // (Entity, bool) -> Vector3 (as anim_play.rs)
const GET_ENTITY_MODEL: u64 = 0x6DEF_2C9A_2589_560C; // (Entity) -> model key (as fur_hostility.rs)
const TARGET_NATIVE: &str = "PLAYER::GET_PLAYER_INTERACTION_TARGET_ENTITY";

/// Reads at most this often.
const POLL_MS: u64 = 400;
/// A heartbeat line (where the player is) at most this often, so a run with no target still tells where it stood.
const BEAT_MS: u64 = 30_000;
/// The probe writes at most this many lines in a session.
const MAX_LINES: u32 = 300;

static ON: AtomicBool = AtomicBool::new(false);
static OFF_FAULT: AtomicBool = AtomicBool::new(false);
static LAST_POLL: AtomicU64 = AtomicU64::new(0);
static LAST_BEAT: AtomicU64 = AtomicU64::new(0);
static LINES: AtomicU64 = AtomicU64::new(0);
static LAST_TARGET: Mutex<Option<(u64, u64)>> = Mutex::new(None);

pub fn configure(on: bool) {
    ON.store(on, Relaxed);
    if on {
        crate::log("shop_probe: on (log only): logs the player's interaction target at real shop counters");
    }
}

/// Whether a target is worth a new line: it is a real entity and not the one logged last.
pub(crate) fn is_new_target(last: Option<(u64, u64)>, now: Option<(u64, u64)>) -> bool {
    match now {
        Some(h) if (h.0 | h.1) != 0 => last != Some(h),
        _ => false,
    }
}

fn vec3(r: [u64; 4]) -> [f32; 3] {
    [f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32), f32::from_bits(r[1] as u32)]
}

fn say(msg: String) {
    if LINES.fetch_add(1, Relaxed) < u64::from(MAX_LINES) {
        crate::log(&format!("shop_probe: {msg}"));
        crate::probe_live::emit_ext("shop_probe", &[("detail", msg)]);
    }
}

fn call(hash: u64, args: &[u64]) -> Result<Option<[u64; 4]>, String> {
    crate::guard::guarded(|| invoke(hash, args)).map_err(|f| format!("fault {:#x} at {:#x}", f.code, f.address))
}

pub fn tick() {
    if !ON.load(Relaxed) || OFF_FAULT.load(Relaxed) {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) || crate::vise_link::cutscene_playing() {
        return;
    }
    let now = crate::preview_copy::now_ms();
    if now.saturating_sub(LAST_POLL.load(Relaxed)) < POLL_MS {
        return;
    }
    LAST_POLL.store(now, Relaxed);
    if let Err(e) = step(now) {
        OFF_FAULT.store(true, Relaxed);
        say(format!("off for this session: {e}"));
    }
}

fn step(now: u64) -> Result<(), String> {
    let Some(me) = call(PLAYER_PED_ID, &[])?.map(|r| (r[0], r[1])).filter(|h| (h.0 | h.1) != 0) else { return Ok(()) };
    let player_pos = call(GET_ENTITY_COORDS, &[me.0, me.1, 1])?.map(vec3);
    let at = |p: Option<[f32; 3]>| p.map_or("?".to_string(), |p| format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2]));
    if now.saturating_sub(LAST_BEAT.load(Relaxed)) >= BEAT_MS {
        LAST_BEAT.store(now, Relaxed);
        say(format!("player at {}", at(player_pos)));
    }
    let Some(target_fn) = crate::vise_link::resolve(TARGET_NATIVE) else {
        if LAST_BEAT.load(Relaxed) == now {
            say(format!("{TARGET_NATIVE} not offered by the host: nothing to read"));
        }
        return Ok(());
    };
    let index = call(GET_PLAYER_INDEX, &[])?.map_or(0, |r| r[0] as u32 as u64);
    let mut out = [0u64; 4];
    let ok = call(target_fn, &[index, out.as_mut_ptr() as u64, 1, 1])?.is_some_and(|r| (r[0] & 1) != 0);
    let target = ok.then_some((out[0], out[1]));
    let mut last = LAST_TARGET.lock().map_err(|_| "lock".to_string())?;
    if !is_new_target(*last, target) {
        if target.is_none() {
            *last = None;
        }
        return Ok(());
    }
    *last = target;
    let (t0, t1) = target.unwrap_or((0, 0));
    let model = call(GET_ENTITY_MODEL, &[t0, t1])?.map_or(0, |r| r[0]);
    let pos = call(GET_ENTITY_COORDS, &[t0, t1, 1])?.map(vec3);
    let dist = match (player_pos, pos) {
        (Some(a), Some(b)) => Some(((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()),
        _ => None,
    };
    say(format!(
        "interaction target ent=({t0:#x},{t1:#x}) model={model:#x} at {} dist={} player at {}",
        at(pos),
        dist.map_or("?".to_string(), |d| format!("{d:.2} m")),
        at(player_pos)
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_logged_once_and_again_only_when_it_changes() {
        assert!(!is_new_target(None, None));
        assert!(!is_new_target(None, Some((0, 0))), "a null handle is no target");
        assert!(is_new_target(None, Some((0x1234, 0x2))));
        assert!(!is_new_target(Some((0x1234, 0x2)), Some((0x1234, 0x2))), "the same one is not logged again");
        assert!(is_new_target(Some((0x1234, 0x2)), Some((0x1235, 0x2))));
    }

    #[test]
    fn a_vector_is_read_from_the_two_return_cells() {
        let r = [u64::from(1.5f32.to_bits()) | (u64::from((-2.0f32).to_bits()) << 32), u64::from(3.25f32.to_bits()), 0, 0];
        assert_eq!(vec3(r), [1.5, -2.0, 3.25]);
    }
}
