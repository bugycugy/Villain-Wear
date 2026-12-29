//! Menu calm, live part (owner run 38, 12-11: "clicking seemed to cause a fight, why aren't npcs frozen?"). Rules,
//! exclusions and tests: menu_calm_logic.rs (dll/probe-pure). Config `menu_calm = on|off` (villain-wear-render.txt,
//! default on).
//!
//! On the game's script thread (VISE tick, after fur_hostility), every 500 ms while the menu is open
//! (preview_copy::WANT): the ambient human peds near the player get SET_BLOCKING_OF_NON_TEMPORARY_EVENTS TRUE, once
//! each, and keep what they were doing (12-20: clearing their tasks and freezing them left them replaying one
//! animation); every handle is recorded. On close, a fault, config off or DLL stop: SET_BLOCKING_OF_NON_TEMPORARY_EVENTS
//! FALSE on exactly the recorded handles that still exist and are still street peds (a mission's ped keeps its own). Probe events `menu_calm_on` / `menu_calm_off` carry the counts.
//!
//! Exclusions reuse fur_hostility's facts and natives (its `nat` and `story`): the player, IS_PED_A_PLAYER, the
//! secondary player ped (other protagonist), preview_copy::own_peds (copy and parlor ped; a scan is skipped when that
//! list cannot be read), peds fur_hostility has tasked, non-humans (furry_aggro's predators), dead peds, story
//! characters, population types outside 1..=5, peds in a vehicle.
//!
//! Natives (all inside guard::guarded). Shared with fur_hostility.rs (cited there): PLAYER_PED_ID,
//! GET_IS_LOADING_SCREEN_ACTIVE, GET_PED_NEARBY_PEDS, DOES_ENTITY_EXIST, IS_ENTITY_A_PED, IS_PED_A_PLAYER,
//! IS_ENTITY_DEAD, IS_PED_HUMAN, GET_ENTITY_COORDS, GET_ENTITY_POPULATION_TYPE, IS_PED_IN_ANY_VEHICLE,
//! VI_GET_SECONDARY_PLAYER_PED, CLEAR_PED_TASKS. New here (VISE MIT, ~/third-party/upstream-review-20261210/vise/docs):
//! - FREEZE_ENTITY_POSITION 0x294E68AB82610485, h,b: natives-verified-1.0.2.1.md:98 (CORRECTION row; also used by
//!   preview_copy.rs, anim_play.rs, photo_spot.rs);
//! - SET_BLOCKING_OF_NON_TEMPORARY_EVENTS 0x9268240B607556B2, h,b: re-shards/sweep-ped-entity-player-1.0.2.1.md:391
//!   (corroborated; also target.rs / preview_copy.rs calm on the copy).
//! Not used: SET_EVERYONE_IGNORE_PLAYER 0x76DA47ADCB9CF589 / SET_POLICE_IGNORE_PLAYER 0x3CDC5451252F7504
//! (natives-verified:150/154, h,b) have no verified getter, so a mission's own setting could not be given back
//! exactly; SET_PLAYER_INVINCIBLE is mislabeled in the VISE profile (natives-verified:18).
//!
//! UNVERIFIED in game: that frozen ambient peds hold still without sliding, that blocking events stops a fight from
//! starting, and that the ambient AI takes the peds back after the release.

use std::collections::HashMap;
use std::sync::atomic::Ordering::*;
use std::sync::{Mutex, OnceLock};

use crate::fur_hostility::nat;
use crate::menu_calm_logic::{self as cl, Act, Cand};
use crate::preview_copy::{base, H};
use crate::vise_link::invoke;

const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
/// `ENTITY::IS_ENTITY_POSITION_FROZEN(Entity) -> BOOL` (Modmee 0.43.7 `creator.inc:8968`, close-unfreeze watchdog).
const IS_ENTITY_POSITION_FROZEN: u64 = 0xA848_BFF0_F7C2_B682;
const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: u64 = 0x9268_240B_6075_56B2;
/// `PAD::DISABLE_CONTROL_ACTION(int group, u32 action_hash, BOOL disable_related)` (`natives.1.0.2.1.json:15800`).
/// Per-frame and auto-expires at end of frame (port of Modmee 0.43.7 `creator.inc:14685-14790` `cc_menu_controls()`,
/// GPL-3.0-or-later, credit "KLVS and Z-ROX").
const DISABLE_CONTROL_ACTION: u64 = 0xF863_0943_0166_4992;
const CLOSE_GRACE_MS: u64 = 400;
const MAX_ARRAY: u64 = 512;
const MAX_EXAMINED: usize = 64;
const LOG_PER_EVENT: u32 = 40;

/// Lowercase ASCII Jenkins one-at-a-time hash matching Modmee 0.43.7 `cc_input_hash` (KLVS and Z-ROX).
const fn joaat(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut h: u32 = 0;
    let mut i = 0;
    while i < b.len() {
        let c = if b[i] >= b'A' && b[i] <= b'Z' { b[i] + 32 } else { b[i] };
        h = h.wrapping_add(c as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

const _: () = assert!(joaat("input_map") == 0xE31C_6A41);

/// Group 0 gameplay/combat/grapple/interaction actions disabled every frame while the Wear menu is open.
const GROUP0_OPEN_ACTIONS: &[u32] = &[
    joaat("input_attack"),
    joaat("input_attack2"),
    joaat("input_aim"),
    joaat("input_melee_attack"),
    joaat("input_melee_attack_light"),
    joaat("input_melee_attack_heavy"),
    joaat("input_melee_attack_alternate"),
    joaat("input_melee_block"),
    joaat("input_melee_grapple"),
    joaat("input_melee_grapple_attack"),
    joaat("input_melee_grapple_choke"),
    joaat("input_melee_grapple_stand_switch"),
    joaat("input_melee_grapple_breakout"),
    joaat("input_context"),
    joaat("input_context_secondary"),
    joaat("input_context_a"),
    joaat("input_context_b"),
    joaat("input_enter"),
    joaat("input_veh_exit"),
    joaat("input_veh_attack"),
    joaat("input_veh_attack2"),
    joaat("input_veh_aim"),
    joaat("input_sprint"),
    joaat("input_jump"),
    joaat("input_duck"),
    joaat("input_cover"),
    joaat("input_reload"),
    joaat("input_move_lr"),
    joaat("input_move_ud"),
    joaat("input_phone"),
    joaat("input_open_wheel_menu"),
    joaat("input_character_wheel"),
    joaat("input_show_switch_character"),
    joaat("input_switch_character"),
    joaat("input_switch_character_alt"),
    joaat("input_map"),
    joaat("input_frontend_pause"),
    joaat("input_frontend_pause_alternate"),
    joaat("input_frontend_up"),
    joaat("input_frontend_down"),
    joaat("input_frontend_left"),
    joaat("input_frontend_right"),
    joaat("input_frontend_accept"),
    joaat("input_frontend_cancel"),
    joaat("input_next_camera"),
    joaat("input_next_camera_alt"),
    joaat("input_look_behind"),
];

/// Group 0 camera look axes disabled while open only when the section camera is active (when section cam is off,
/// right-drag may still orbit the game camera on Windows).
const GROUP0_LOOK_ACTIONS: &[u32] = &[joaat("input_look_lr"), joaat("input_look_ud")];

/// Group 2 menu/script actions disabled every frame while open (Modmee 0.43.7 `creator.inc:14767-14780` `menu[]`,
/// GPL-3.0-or-later, credit "KLVS and Z-ROX").
const GROUP2_OPEN_ACTIONS: &[u32] = &[
    joaat("input_game_menu_up"),
    joaat("input_game_menu_down"),
    joaat("input_game_menu_left"),
    joaat("input_game_menu_right"),
    joaat("input_game_menu_accept"),
    joaat("input_game_menu_cancel"),
    joaat("input_game_menu_tab_left"),
    joaat("input_game_menu_tab_right"),
    joaat("input_game_menu_tab_left_secondary"),
    joaat("input_game_menu_tab_right_secondary"),
    joaat("input_game_menu_select"),
    joaat("input_game_menu_ls"),
    joaat("input_game_menu_rs"),
    joaat("input_script_pad_up"),
    joaat("input_script_pad_down"),
    joaat("input_script_pad_left"),
    joaat("input_script_pad_right"),
    joaat("input_script_rup"),
    joaat("input_script_rdown"),
    joaat("input_script_rleft"),
    joaat("input_script_rright"),
    joaat("input_script_lb"),
    joaat("input_script_rb"),
    joaat("input_script_lt"),
    joaat("input_script_rt"),
    joaat("input_script_ls"),
    joaat("input_script_rs"),
    joaat("input_script_select"),
    joaat("input_frontend_select"),
    joaat("input_frontend_pause"),
    joaat("input_frontend_pause_alternate"),
    joaat("input_map"),
];

/// Combat/grapple/cancel actions disabled in group 0 (`disable_related = 0`) for `CLOSE_GRACE_MS` right after close.
const GROUP0_CLOSE_GRACE_ACTIONS: &[u32] = &[
    joaat("input_attack"),
    joaat("input_attack2"),
    joaat("input_melee_attack"),
    joaat("input_melee_attack_light"),
    joaat("input_melee_attack_heavy"),
    joaat("input_melee_attack_alternate"),
    joaat("input_melee_grapple"),
    joaat("input_melee_grapple_attack"),
    joaat("input_context_b"),
    joaat("input_frontend_cancel"),
];

/// Cancel actions disabled in group 2 (`disable_related = 0`) for `CLOSE_GRACE_MS` right after close.
const GROUP2_CLOSE_GRACE_ACTIONS: &[u32] = &[
    joaat("input_game_menu_cancel"),
    joaat("input_script_rright"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlMode {
    None,
    Open,
    PostCloseGrace,
}

#[derive(Clone, Copy, Debug, Default)]
struct ControlSuppress {
    was_open: bool,
    grace_until: u64,
    faulted: bool,
    last_ok: Option<bool>,
}

impl ControlSuppress {
    fn reset(&mut self) {
        self.was_open = false;
        self.grace_until = 0;
    }

    fn step(&mut self, open: bool, now: u64) -> ControlMode {
        if self.faulted {
            self.reset();
            return ControlMode::None;
        }
        if open {
            self.was_open = true;
            self.grace_until = 0;
            ControlMode::Open
        } else {
            if self.was_open {
                self.was_open = false;
                self.grace_until = now.saturating_add(CLOSE_GRACE_MS);
            }
            if self.grace_until != 0 && now < self.grace_until {
                ControlMode::PostCloseGrace
            } else {
                self.grace_until = 0;
                ControlMode::None
            }
        }
    }
}

static CFG: OnceLock<cl::Config> = OnceLock::new();
static STATE: Mutex<Option<State>> = Mutex::new(None);

struct UnfreezeWatch {
    ped: H,
    next_ms: u64,
    step: u8,
}

struct State {
    m: cl::Machine,
    next_scan: u64,
    stopped: bool,
    logged: HashMap<&'static str, u32>,
    /// Calm acts that failed (refused or faulted) since the menu opened, for the off line.
    failed: u32,
    /// Player ped made invincible while the menu is open, plus whether it was already frozen at open.
    calmed_player: Option<(H, bool)>,
    /// Post-close watchdog (Modmee 0.43.7 `cc_unfreeze_tick`): checks 1/2/3 s after close that a player who
    /// opened the menu unfrozen was not left frozen in place.
    unfreeze: Option<UnfreezeWatch>,
    /// Per-frame `PAD::DISABLE_CONTROL_ACTION` menu input suppression + 400 ms post-close grace window.
    ctrl: ControlSuppress,
}

#[derive(Debug)]
#[allow(dead_code)] // read through Debug in the fault line
enum Bad {
    Fault(&'static str, crate::guard::Fault),
    Refused(&'static str),
}

type R<T> = Result<T, Bad>;

fn call(name: &'static str, hash: u64, args: &[u64]) -> R<[u64; 4]> {
    match crate::guard::guarded(|| invoke(hash, args)) {
        Ok(Some(r)) => Ok(r),
        Ok(None) => Err(Bad::Refused(name)),
        Err(f) => Err(Bad::Fault(name, f)),
    }
}

fn yes(name: &'static str, hash: u64, args: &[u64]) -> R<bool> {
    call(name, hash, args).map(|r| r[0] as u32 != 0)
}

fn log_ev(st: &mut State, ev: &'static str, kv: Vec<(&'static str, String)>) {
    let n = st.logged.entry(ev).or_insert(0);
    *n += 1;
    if *n > LOG_PER_EVENT {
        return;
    }
    let line = kv.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ");
    crate::log(&format!("{ev}: {line}"));
    crate::probe_live::emit_ext(ev, &kv.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>());
}

/// Main thread at load.
pub fn configure(cfg_text: &str) {
    let (cfg, warnings) = cl::Config::parse(cfg_text);
    for w in warnings {
        crate::log(&format!("menu_calm_config: {w}"));
    }
    crate::log(&format!(
        "menu_calm: {} (config menu_calm = on|off, default on): while the menu is open, ambient people within {} m ignore events and carry on; given back on close",
        if cfg.on { "on" } else { "OFF" },
        cl::RADIUS_M
    ));
    let _ = CFG.set(cfg);
}

/// Save-load began: drop stale player and ambient calm handles without calling entity natives.
pub fn on_save_load() {
    if let Ok(mut slot) = STATE.lock() {
        if let Some(st) = slot.as_mut() {
            st.calmed_player = None;
            st.unfreeze = None;
            st.ctrl.reset();
            st.next_scan = 0;
            st.failed = 0;
            let _ = st.m.release_all("save_load");
        }
    }
}

/// Per-frame `PAD::DISABLE_CONTROL_ACTION` suppression while the menu is open (and 400 ms post-close grace for
/// combat/grapple/cancel actions). Always runs regardless of `menu_calm = off` so menu clicks never trigger melee or
/// grapples (port of Modmee 0.43.7 `creator.inc:14685-14790` `cc_menu_controls()`, GPL-3.0-or-later, credit "KLVS and Z-ROX").
fn suppress_menu_controls(ctrl: &mut ControlSuppress, open: bool, now: u64) {
    let mode = ctrl.step(open, now);
    if mode == ControlMode::None {
        return;
    }
    if base() == 0 || !crate::vise_link::attached() {
        return;
    }
    if yes("GET_IS_LOADING_SCREEN_ACTIVE", nat::GET_IS_LOADING_SCREEN_ACTIVE, &[]).unwrap_or(true) {
        return;
    }
    let mut ok = true;
    let mut disable = |group: u64, action: u32, related: u64| -> bool {
        match call("DISABLE_CONTROL_ACTION", DISABLE_CONTROL_ACTION, &[group, u64::from(action), related]) {
            Ok(_) => true,
            Err(Bad::Refused(_)) => {
                ok = false;
                true
            }
            Err(Bad::Fault(_, f)) => {
                ok = false;
                ctrl.faulted = true;
                crate::log(&format!("menu_calm_controls: DISABLE_CONTROL_ACTION faulted ({f:?}); off for this session"));
                false
            }
        }
    };
    match mode {
        ControlMode::None => return,
        ControlMode::Open => {
            for &action in GROUP0_OPEN_ACTIONS {
                if !disable(0, action, 1) {
                    return;
                }
            }
            if crate::section_cam::active() {
                for &action in GROUP0_LOOK_ACTIONS {
                    if !disable(0, action, 1) {
                        return;
                    }
                }
            }
            for &action in GROUP2_OPEN_ACTIONS {
                if !disable(2, action, 1) {
                    return;
                }
            }
        }
        ControlMode::PostCloseGrace => {
            for &action in GROUP0_CLOSE_GRACE_ACTIONS {
                if !disable(0, action, 0) {
                    return;
                }
            }
            for &action in GROUP2_CLOSE_GRACE_ACTIONS {
                if !disable(2, action, 0) {
                    return;
                }
            }
        }
    }
    if ctrl.last_ok != Some(ok) {
        ctrl.last_ok = Some(ok);
        crate::log(&format!("menu_calm_controls: PAD::DISABLE_CONTROL_ACTION accepted={ok}"));
    }
}

/// Script thread (VISE tick), every tick.
pub fn tick() {
    let now = crate::preview_copy::now_ms();
    let Ok(mut slot) = STATE.try_lock() else { return };
    let st = slot.get_or_insert_with(|| State {
        m: cl::Machine::new(),
        next_scan: 0,
        stopped: false,
        logged: HashMap::new(),
        failed: 0,
        calmed_player: None,
        unfreeze: None,
        ctrl: ControlSuppress::default(),
    });
    if st.stopped {
        return;
    }
    if crate::gate_feed::SHUTDOWN.load(Relaxed) {
        st.stopped = true;
        st.ctrl.reset();
        release_player(st, now);
        st.unfreeze = None;
        let acts = st.m.release_all("dll_stopping");
        run(st, &acts);
        return;
    }
    let open = crate::preview_copy::WANT.load(Relaxed);
    // Per-frame input safety: runs every single tick while open (and during post-close grace) even when
    // `menu_calm = off` or nearby-ped scanning is throttled/faulted.
    suppress_menu_controls(&mut st.ctrl, open, now);
    let Some(cfg) = CFG.get() else { return };
    if st.m.disabled {
        return;
    }
    // closing is acted on at once (the next tick), not at the next scan; reopening also scans immediately
    if !open || !cfg.on {
        st.next_scan = 0;
        release_player(st, now);
        unfreeze_watchdog_tick(st, now);
        let acts = st.m.plan(cfg, open, &[]);
        run(st, &acts);
        return;
    }
    st.unfreeze = None;
    if now < st.next_scan {
        return;
    }
    st.next_scan = now + cl::SCAN_MS;
    match scan(st) {
        Ok(Some((me, cands))) => {
            calm_player(st, me, now);
            let acts = st.m.plan(cfg, true, &cands);
            run(st, &acts);
        }
        Ok(None) => {} // not now (loading, no player, our own peds unreadable): look again later
        Err(b) => {
            release_player(st, now);
            let acts = st.m.fault();
            run(st, &acts);
            log_ev(st, "menu_calm_fault", vec![("detail", format!("{b:?}; off for this session"))]);
        }
    }
}

/// Protects the hidden player ped while the Wear menu is open without freezing or blocking player events
/// (freezing the player while hidden behind the preview copy can leave the player stuck in place after close).
fn calm_player(st: &mut State, me: H, now: u64) {
    if st.calmed_player.is_some_and(|(h, _)| h == me) {
        return;
    }
    release_player(st, now);
    let was_frozen = yes("IS_ENTITY_POSITION_FROZEN", IS_ENTITY_POSITION_FROZEN, &[me.0, me.1]).unwrap_or(false);
    let _ = call("SET_ENTITY_INVINCIBLE", SET_ENTITY_INVINCIBLE, &[me.0, me.1, 1]);
    st.calmed_player = Some((me, was_frozen));
}

fn release_player(st: &mut State, now: u64) {
    let Some((h, was_frozen_at_open)) = st.calmed_player.take() else { return };
    let alive = yes("DOES_ENTITY_EXIST", nat::DOES_ENTITY_EXIST, &[h.0, h.1]).unwrap_or(false);
    if alive {
        let _ = call("SET_ENTITY_INVINCIBLE", SET_ENTITY_INVINCIBLE, &[h.0, h.1, 0]);
        let _ = call("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[h.0, h.1, 0]);
        if !was_frozen_at_open && !crate::world_freeze::SESSION.load(Relaxed) {
            if yes("IS_ENTITY_POSITION_FROZEN", IS_ENTITY_POSITION_FROZEN, &[h.0, h.1]).unwrap_or(false) {
                let _ = call("FREEZE_ENTITY_POSITION", FREEZE_ENTITY_POSITION, &[h.0, h.1, 0]);
                crate::log("menu_calm: player was frozen on close; sent FREEZE_ENTITY_POSITION(0)");
            }
            st.unfreeze = Some(UnfreezeWatch { ped: h, next_ms: now.saturating_add(1_000), step: 0 });
        }
    }
}

fn unfreeze_watchdog_tick(st: &mut State, now: u64) {
    let Some(w) = st.unfreeze.as_mut() else { return };
    if now < w.next_ms {
        return;
    }
    if crate::world_freeze::SESSION.load(Relaxed) || crate::model_swap::BUSY.load(Relaxed) {
        st.unfreeze = None;
        return;
    }
    let me = call("PLAYER_PED_ID", nat::PLAYER_PED_ID, &[]).ok().map(|r| (r[0], r[1]));
    if me != Some(w.ped) || !yes("DOES_ENTITY_EXIST", nat::DOES_ENTITY_EXIST, &[w.ped.0, w.ped.1]).unwrap_or(false) {
        st.unfreeze = None;
        return;
    }
    if yes("IS_ENTITY_POSITION_FROZEN", IS_ENTITY_POSITION_FROZEN, &[w.ped.0, w.ped.1]).unwrap_or(false) {
        let _ = call("FREEZE_ENTITY_POSITION", FREEZE_ENTITY_POSITION, &[w.ped.0, w.ped.1, 0]);
        let _ = call("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[w.ped.0, w.ped.1, 0]);
        w.step += 1;
        crate::log(&format!("menu_calm: post-close watchdog step {} saw player frozen; sent FREEZE_ENTITY_POSITION(0)", w.step));
        if w.step >= 3 {
            st.unfreeze = None;
        } else {
            w.next_ms = now.saturating_add(1_000);
        }
    } else {
        st.unfreeze = None;
    }
}

fn run(st: &mut State, acts: &[Act]) {
    for a in acts {
        match *a {
            Act::On => {
                st.failed = 0;
                log_ev(st, "menu_calm_on", vec![("radius_m", format!("{}", cl::RADIUS_M))]);
            }
            Act::Calm(h) => {
                // a refusal or fault on one ped costs only that ped (it stays recorded: the release is harmless).
                // Events only (owner 12-20: cleared and frozen people stood replaying one animation): they keep what
                // they were doing and do not react to the menu's clicks; no task is cleared, no position frozen.
                let ok = call("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[h.0, h.1, 1]).is_ok();
                if !ok {
                    st.failed += 1;
                }
                let n = st.m.calmed().len();
                log_ev(st, "menu_calm_ped", vec![("ped", hx(h)), ("ok", ok.to_string()), ("calmed", n.to_string())]);
            }
            Act::Release(h) => {
                let alive = yes("DOES_ENTITY_EXIST", nat::DOES_ENTITY_EXIST, &[h.0, h.1]).unwrap_or(false);
                // a ped a mission, a scene or the story took over while the menu was open keeps its own setting
                if alive && crate::fur_hostility::still_street(h) {
                    let _ = call("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[h.0, h.1, 0]);
                }
            }
            Act::Off(why, n) => {
                let failed = st.failed;
                log_ev(st, "menu_calm_off", vec![("why", why.to_string()), ("released", n.to_string()), ("failed", failed.to_string())]);
            }
        }
    }
}

fn hx(h: H) -> String {
    format!("{:x}:{:x}", h.0, h.1)
}

fn coords(h: H) -> R<[f32; 3]> {
    let r = call("GET_ENTITY_COORDS", nat::GET_ENTITY_COORDS, &[h.0, h.1, 0])?;
    Ok(crate::furry_aggro_logic::coords_from_cells(r[0], r[1]))
}

/// The player handle and nearby peds' facts, or None when this scan should be skipped.
fn scan(st: &mut State) -> R<Option<(H, Vec<Cand>)>> {
    if base() == 0 || !crate::vise_link::attached() || crate::model_swap::BUSY.load(Relaxed) {
        return Ok(None);
    }
    if yes("GET_IS_LOADING_SCREEN_ACTIVE", nat::GET_IS_LOADING_SCREEN_ACTIVE, &[])? {
        return Ok(None);
    }
    let r = call("PLAYER_PED_ID", nat::PLAYER_PED_ID, &[])?;
    let me: H = (r[0], r[1]);
    if (me.0 | me.1) == 0 {
        return Ok(None);
    }
    // our own peds and fur_hostility's: a list that cannot be read now skips the scan (never calm the copy by accident)
    let Some(ours) = crate::preview_copy::own_peds_checked() else { return Ok(None) };
    let Some(fur) = crate::fur_hostility::tasked_peds() else { return Ok(None) };
    let pos = coords(me)?;
    #[repr(C, align(16))]
    struct Buf([u64; 8]);
    let mut buf = Buf([0u64; 8]);
    call("GET_PED_NEARBY_PEDS", nat::GET_PED_NEARBY_PEDS, &[me.0, me.1, buf.0.as_mut_ptr() as u64, 0xFFFF_FFFF])?;
    // SAFETY: our own buffer; the game wrote its first cell behind the compiler's back
    let arr = unsafe { std::ptr::read_volatile(buf.0.as_ptr()) } as usize;
    let count = if arr < 0x10000 { None } else { crate::mem::u64(arr + 0x10) };
    let Some(count) = count.filter(|c| *c <= MAX_ARRAY) else {
        log_ev(st, "menu_calm_nearby_unreadable", vec![("array", format!("0x{arr:x}"))]);
        return Ok(Some((me, Vec::new())));
    };
    let partner = match call("VI_GET_SECONDARY_PLAYER_PED", nat::GET_SECONDARY_PLAYER_PED, &[]) {
        Ok(r) => Some((r[0], r[1])).filter(|h| (h.0 | h.1) != 0),
        Err(Bad::Refused(_)) => None,
        Err(b) => return Err(b),
    };
    let mut out: Vec<Cand> = Vec::new();
    for i in 0..(count as usize).min(MAX_EXAMINED) {
        let (Some(a), Some(b)) = (crate::mem::u64(arr + 0x28 + i * 16), crate::mem::u64(arr + 0x30 + i * 16)) else { break };
        let h: H = (a, b);
        if (a | b) == 0 || h == me || out.iter().any(|c| c.h == h) {
            continue;
        }
        if !yes("DOES_ENTITY_EXIST", nat::DOES_ENTITY_EXIST, &[a, b])? || !yes("IS_ENTITY_A_PED", nat::IS_ENTITY_A_PED, &[a, b])? {
            continue;
        }
        let mut c = Cand::street(h, crate::furry_aggro_logic::dist2(pos, coords(h)?).sqrt());
        c.ours = ours.contains(&h);
        c.fur_tasked = fur.contains(&h);
        c.player_or_protagonist = Some(h) == partner || yes("IS_PED_A_PLAYER", nat::IS_PED_A_PLAYER, &[a, b])?;
        if c.dist_m > cl::RADIUS_M || c.ours || c.fur_tasked || c.player_or_protagonist {
            out.push(c);
            continue;
        }
        c.dead = yes("IS_ENTITY_DEAD", nat::IS_ENTITY_DEAD, &[a, b])?;
        if c.dead {
            out.push(c);
            continue;
        }
        c.human = yes("IS_PED_HUMAN", nat::IS_PED_HUMAN, &[a, b])?;
        c.in_combat = yes("IS_PED_IN_COMBAT", nat::IS_PED_IN_COMBAT, &[a, b, me.0, me.1]).unwrap_or(false);
        if !c.human && !c.in_combat {
            out.push(c);
            continue;
        }
        let pop = call("GET_ENTITY_POPULATION_TYPE", nat::GET_ENTITY_POPULATION_TYPE, &[a, b])?[0] as u32;
        c.street = (1..=5).contains(&pop);
        let candidate = (c.human && c.street) || c.in_combat;
        c.story = candidate && crate::fur_hostility::is_story_ped(h).unwrap_or(true);
        c.in_vehicle = candidate && !c.story && yes("IS_PED_IN_ANY_VEHICLE", nat::IS_PED_IN_ANY_VEHICLE, &[a, b, 0, 0, 0])?;
        out.push(c);
    }
    Ok(Some((me, out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn joaat_matches_modmee_input_map_hash_and_is_case_insensitive() {
        assert_eq!(joaat("input_map"), 0xE31C_6A41);
        assert_eq!(joaat("INPUT_MAP"), 0xE31C_6A41);
        assert_eq!(joaat("Input_Melee_Grapple"), joaat("input_melee_grapple"));
    }

    #[test]
    fn control_action_tables_are_non_empty_and_unique() {
        for (name, tbl) in [
            ("GROUP0_OPEN_ACTIONS", GROUP0_OPEN_ACTIONS),
            ("GROUP0_LOOK_ACTIONS", GROUP0_LOOK_ACTIONS),
            ("GROUP2_OPEN_ACTIONS", GROUP2_OPEN_ACTIONS),
            ("GROUP0_CLOSE_GRACE_ACTIONS", GROUP0_CLOSE_GRACE_ACTIONS),
            ("GROUP2_CLOSE_GRACE_ACTIONS", GROUP2_CLOSE_GRACE_ACTIONS),
        ] {
            assert!(!tbl.is_empty(), "{name} must not be empty");
            assert!(tbl.iter().all(|&h| h != 0), "{name} must not contain zero hashes");
            let uniq: HashSet<u32> = tbl.iter().copied().collect();
            assert_eq!(uniq.len(), tbl.len(), "{name} must not contain duplicate action hashes");
        }
        assert!(GROUP0_OPEN_ACTIONS.contains(&joaat("input_melee_grapple")));
        assert!(GROUP0_OPEN_ACTIONS.contains(&joaat("input_attack")));
        assert!(GROUP0_CLOSE_GRACE_ACTIONS.contains(&joaat("input_melee_grapple")));
        assert!(GROUP2_OPEN_ACTIONS.contains(&joaat("input_game_menu_cancel")));
        assert!(GROUP2_CLOSE_GRACE_ACTIONS.contains(&joaat("input_game_menu_cancel")));
    }

    #[test]
    fn post_close_grace_window_suppresses_for_400ms_and_expires_cleanly() {
        let mut s = ControlSuppress::default();
        // Starts closed: no suppression.
        assert_eq!(s.step(false, 100), ControlMode::None);
        // Opens: full menu control suppression every frame.
        assert_eq!(s.step(true, 1_000), ControlMode::Open);
        assert_eq!(s.step(true, 1_016), ControlMode::Open);
        // Closes at t = 2000: enters 400 ms post-close grace window [2000, 2400).
        assert_eq!(s.step(false, 2_000), ControlMode::PostCloseGrace);
        assert_eq!(s.step(false, 2_399), ControlMode::PostCloseGrace);
        // At t = 2400: grace window expires and does not re-arm while closed.
        assert_eq!(s.step(false, 2_400), ControlMode::None);
        assert_eq!(s.step(false, 2_500), ControlMode::None);
        // Reopening during grace window immediately returns to Open and resets grace.
        assert_eq!(s.step(true, 3_000), ControlMode::Open);
        assert_eq!(s.step(false, 3_100), ControlMode::PostCloseGrace);
        assert_eq!(s.step(true, 3_200), ControlMode::Open);
        // Save-load/shutdown reset drops active grace window.
        assert_eq!(s.step(false, 4_000), ControlMode::PostCloseGrace);
        s.reset();
        assert_eq!(s.step(false, 4_050), ControlMode::None);
        // Fault disables permanently for the session.
        s.faulted = true;
        assert_eq!(s.step(true, 5_000), ControlMode::None);
    }
}
