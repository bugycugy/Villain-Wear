//! Nosee Ink's two Vice City Tattoo Shops (Northside Suburbs & Beachside South Beach), ported to Villain Wear.
//!
//! Adapted from Nosee Ink 0.3.10 (`scripts/nosee_ink_studio.luau`, `scripts/nosee_ink.luau`,
//! `source/vicehook/nosee_ink_host.luau`) — GPL-3.0, NoseeMods <https://github.com/NoseeMods/nosee-ink>.
//! Async object/ped creation and RAGE 9 native ABIs follow Kerosene (`spawn.cpp`, MIT) and VISE (`vise_game.hpp`, MIT).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.
//!
//! Behaviour:
//! - Persistent tattoo-parlour blips at both shop entrances (`MAP::BLIP_ADD_FOR_COORDS`, `MAP::_BLIP_ADD_STYLE`,
//!   `MAP::BLIP_ADD_MODIFIER`), re-created automatically if cleared by a save load.
//! - A background worker caches the 4 `.zbn` walk-in collision patches (`sn_44_0`, `sn_44_2`, `sb_40_11`,
//!   `sb_40_16`) plus the emptied `prefab_am_fakeint_tattoo_5m.zdr` under `<data_dir>/villain-wear-shops/` via
//!   `cac_body_pure::freeform_assets::build_shop_patches(game_dir)` and registers them into the game's streaming
//!   system via `fur_copies::register_loose_file` (`RawStreamer` + `RegisterStreamingFile`) on both Linux and
//!   Windows. Once armed (`walk_in_ready()`), exterior doors are hidden, interior furniture streams in,
//!   sliding/hinged entrance doors open automatically within 2.4 m, and the Tattoo Artist + up to 2 patrons occupy
//!   the interior.
//! - If game files are unavailable or streaming registration fails, the shops run cleanly in storefront fallback
//!   mode: the Tattoo Artist stands outside beside the entrance and walking within 2.4 m triggers Freeform Ink.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};

use cac_core::people::model_key;

use crate::preview_copy::{
    self, Polled, Site, Spawn, base, current, exists, now_ms, player, rd, site_ok, spawn_begin, spawn_poll,
    spawn_poll_late, task_token_for, tls_block_for_slot, H,
};
use crate::vise_link::invoke;

/// Master switch (`tattoo_shops = on|off`, default on).
pub static ENABLED: AtomicBool = AtomicBool::new(true);

/// Loader-lock safe atomic unloading flag (set by `mark_unloading()` in `DLL_PROCESS_DETACH`).
static UNLOADING: AtomicBool = AtomicBool::new(false);

// ----------------------------------------------------------------------------------------------- verified 1.0.2.1 natives

mod nat {
    // Verified against mods/villain-wear/data/natives.1.0.2.1.json, mods/vise-bridge/sdk/include/vise_game.hpp,
    // mods/kerosene/upstream/src/{spawn,engine_vicehook}.cpp, src/{preview_copy,section_cam,noon,fur_hostility}.rs,
    // and nosee-ink-ref/source/vicehook/nosee_ink_host.luau.
    pub const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
    pub const GET_ENTITY_HEADING: u64 = 0x91D0_AAF8_3DCF_226A;
    pub const IS_ENTITY_DEAD: u64 = 0x18AF_B445_82A4_E077;
    pub const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
    pub const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
    pub const SET_ENTITY_VISIBLE: u64 = 0x37B2_7ED0_E86B_4B03;
    pub const SET_ENTITY_HEADING: u64 = 0xBA3B_9AE4_30D4_63F9;
    pub const SET_ENTITY_COORDS_NO_OFFSET: u64 = 0x53E2_5C7A_DC65_CCAE;
    pub const SET_ENTITY_COORDS_AND_HEADING_NO_OFFSET: u64 = 0xA3DF_0FC3_F6E7_1CA9;
    pub const SET_ENTITY_COLLISION: u64 = 0xF6BA_C473_0990_7DF6;
    pub const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xF7D1_A791_23E6_3D77;
    pub const CREATE_MODEL_HIDE: u64 = 0x04C3_BBD9_F967_B74C;
    pub const REMOVE_MODEL_HIDE: u64 = 0x8909_DEC5_C0C7_567A;

    pub const BLIP_ADD_FOR_COORDS: u64 = 0x0969_2FFD_AAB2_62AC;
    pub const BLIP_ADD_STYLE: u64 = 0x665C_250F_429D_2678;
    pub const BLIP_ADD_MODIFIER: u64 = 0x40E9_21D0_99D2_C9B5;
    // NOTE: `MAP::DOES_BLIP_EXIST` (`0xBF7F_4C4E_327D_05E8`) checks current-script-thread ownership
    // (`0x1420F47A0`) and false-negatives whenever `script_host` ticks on another script thread.
    // Use `GET_BLIP_COORDS` (`0x145E53670`, global blip pool lookup) for liveness checks instead.
    pub const GET_BLIP_COORDS: u64 = 0x6842_59FC_DFE3_CE68;
    pub const REMOVE_BLIP: u64 = 0xB855_5AB5_0D3C_3625;

    pub const DRAW_LIGHT_WITH_RANGE: u64 = 0xF206_D80B_2D26_1FB3;
    pub const GET_CLOCK_HOURS: u64 = 0x3D4E_6E66_37D3_0DF7;
    pub const GET_CLOCK_MINUTES: u64 = 0x47DC_2440_B1E9_DDCE;

    pub const REQUEST_MODEL: u64 = 0x9DB9_03CF_05D7_01C5;
    pub const HAS_MODEL_LOADED: u64 = 0x622A_2E49_ED7C_4747;
    pub const SET_MODEL_AS_NO_LONGER_NEEDED: u64 = 0xD742_B065_B526_9106;

    pub const CREATE_OBJECT_NO_OFFSET: u64 = 0xB5D9_3148_0F97_5EE7;
    pub const DELETE_OBJECT: u64 = 0x78DD_3D9C_6CE6_EBD9;
    pub const SET_OBJECT_TINT_INDEX: u64 = 0xACDB_2FCC_68E2_5FFA;

    pub const DELETE_PED: u64 = 0x066C_9A3A_33F1_0EBF;
    pub const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: u64 = 0x9268_240B_6075_56B2;
    pub const SET_PED_FLEE_ATTRIBUTES: u64 = 0x8371_2836_8F5D_2EEC;
    pub const SET_PED_COMBAT_ATTRIBUTES: u64 = 0xF86A_1FE6_6088_6B8C;
    pub const SET_PED_CAN_RAGDOLL: u64 = 0xA95A_B1D5_4ED7_C88F;
    pub const GET_PED_RELATIONSHIP_GROUP_HASH: u64 = 0x9D26_A0FB_8242_2FB7;
    pub const SET_PED_RELATIONSHIP_GROUP_HASH: u64 = 0x7D62_226D_37F5_8B53;

    pub const TASK_START_SCENARIO_AT_POSITION: u64 = 0xCB50_C32E_B2E0_9E03;
    pub const CLEAR_PED_TASKS_IMMEDIATELY: u64 = 0x834C_DF67_555C_B075;

    pub const IS_CONTROL_JUST_PRESSED: u64 = 0xE224_B6D0_A7FB_E8EF;
}

/// `BLIP_STYLE_STORE_TATTOO` (nosee_ink_studio.luau:804).
const STYLE_TATTOO: u32 = 0x3A9E_D049;
/// White blip colour modifier (nosee_ink_studio.luau:805).
const BLIP_MOD_WHITE: u32 = 0x3E77_2F40;
/// `SCRIPT_PAD_RIGHT` control action hash (nosee_ink.luau:2203).
const CTRL_SCRIPT_PAD_RIGHT: u32 = 0x82A9_B758;
/// Object create task type hash in script program task tables (kerosene/upstream/src/spawn.cpp:29).
const OBJECT_TASK_TYPE_HASH: u64 = 0x5A67_CA80_1EB4_3EC7;

/// Engine strong-handle pin / unpin sites (game_scarlett_master.exe 1.0.2.1, matching `preview_copy.rs`).
const S_TASK_PIN: Site = Site {
    rva: 0x0381_A110,
    bytes: [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x48, 0x89, 0xD7],
};
const S_TASK_UNPIN: Site = Site {
    rva: 0x0205_D410,
    bytes: [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x83, 0x39, 0x00],
};

// Distance & timing constants (matching nosee_ink_studio.luau).
const ENTER_SHOP_DIST_M: f32 = 110.0;
const LEAVE_SHOP_DIST_M: f32 = 130.0;
const PED_SPAWN_DIST_M: f32 = 100.0;
const PROP_SPAWN_DIST_M: f32 = 85.0;
const HIDE_DOOR_DIST_M: f32 = 60.0;
const LIGHT_DIST_M: f32 = 45.0;
const DOOR_TRIGGER_DIST_M: f32 = 2.4;
const STOREFRONT_TRIGGER_DIST_M: f32 = 2.4;
const PED_FREEZE_FAR_M: f32 = 65.0;
const PED_FREEZE_NEAR_M: f32 = 55.0;

const BLIP_CHECK_MS: u64 = 3_000;
const DOOR_HIDE_REFRESH_MS: u64 = 1_000;
const DIM_CHECK_MS: u64 = 200;
const PROP_STEP_MS: u64 = 50;
const PED_STEP_MS: u64 = 250;
const PED_CALM_MS: u64 = 2_000;
const MODEL_WAIT_MS: u64 = 8_000;
const SPAWN_TIMEOUT_MS: u64 = 15_000;
const PROMPT_TOAST_MS: u64 = 4_500;
const TRIGGER_COOLDOWN_MS: u64 = 1_500;
const MAX_PENDING_PROPS: usize = 6;
const MAX_PROP_TRIES: u8 = 3;
const MAX_PED_TRIES: u8 = 3;
const OWNER_LOST_MS: u64 = 60_000;

const PROMPT_MSG: &str = "Tattoo Shop: Press E / D-Pad Right for Freeform Ink";
const VK_E: u16 = b'E' as u16;
const VK_D: u16 = b'D' as u16;
const VK_RIGHT: u16 = 0x27;

// Scenario hashes from nosee_ink_studio.luau.
const SCEN_SHOPKEEPER_COUNTER: u32 = 0x42F0_5C9B;
const SCEN_SHOPKEEPER_OPEN: u32 = 0x2380_A8BF;
const SCEN_PATRON_SEAT_L: u32 = 0x6E4D_81EE;
const SCEN_PATRON_SEAT_R: u32 = 0xE401_DEB2;
const SCEN_PATRON_STAND_PHONE: u32 = 0xA987_83F1;
const SCEN_PATRON_ARMS_CROSSED: u32 = 0x2409_64F6;

const ARTIST_MODEL: &str = "s_m_x_dt_tattooparlour_casual_mixed_low_00";
const ARTIST_FALLBACK_MODEL: &str = "s_m_x_dt_tattoopatron_00";
const PATRON_F_MODEL: &str = "s_f_x_dt_tattoopatron_00";
const PATRON_M_MODEL: &str = "s_m_x_dt_tattoopatron_00";

// ----------------------------------------------------------------------------------------------- static shop layouts

#[derive(Clone, Copy)]
struct HiddenDoor {
    model: &'static str,
    pos: [f32; 3],
}

#[derive(Clone, Copy)]
struct LampSpec {
    deep: f32,
    side: f32,
    high: f32,
    power: f32,
    range: f32,
    rgb: [u8; 3],
}

#[derive(Clone, Copy)]
struct GlowSpec {
    deep: f32,
    side: f32,
    high: f32,
    phase: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DoorKind {
    None,
    /// Slides sideways by `offset_right` metres while stepping slightly inward behind the shopfront glass.
    Slide(f32),
    /// Swings up to ±88 degrees around its hinge away from the approaching player.
    Hinge,
}

#[derive(Clone, Copy)]
struct PropSpec {
    model: &'static str,
    right: f32,
    deep: f32,
    high: f32,
    head_deg: f32,
    tint: i32,
    door: DoorKind,
}

impl PropSpec {
    const fn item(model: &'static str, right: f32, deep: f32, high: f32, head_deg: f32, tint: i32) -> Self {
        Self { model, right, deep, high, head_deg, tint, door: DoorKind::None }
    }

    const fn slide_door(model: &'static str, right: f32, deep: f32, high: f32, head_deg: f32, slide: f32) -> Self {
        Self { model, right, deep, high, head_deg, tint: 0, door: DoorKind::Slide(slide) }
    }

    const fn hinge_door(model: &'static str, right: f32, deep: f32, high: f32, head_deg: f32) -> Self {
        Self { model, right, deep, high, head_deg, tint: 0, door: DoorKind::Hinge }
    }
}

#[derive(Clone, Copy)]
struct PedSpec {
    model: &'static str,
    fallback_model: Option<&'static str>,
    is_artist: bool,
    /// Spawn spot `(right, deep, high)` relative to shop anchor.
    right: f32,
    deep: f32,
    high: f32,
    head_deg: f32,
    /// Scenario position `(right, deep, high)` relative to anchor (seat for seated patrons, standing spot otherwise).
    scen_right: f32,
    scen_deep: f32,
    scen_high: f32,
    scenario: u32,
    sitting: bool,
}

struct ShopSpec {
    name: &'static str,
    door: [f32; 3],
    anchor: [f32; 3],
    heading_deg: f32,
    inward: [f32; 2],
    room_side: f32,
    room_deep: f32,
    door_x: f32,
    door_back: f32,
    spot: [f32; 2],
    hidden_doors: &'static [HiddenDoor],
    lamps: &'static [LampSpec],
    glow: &'static [GlowSpec],
    decor: &'static [PropSpec],
    people: &'static [PedSpec],
    /// Storefront artist stand position `(right, deep, high, head_deg)` used when `!walk_in_ready()`.
    storefront_artist: [f32; 4],
}

/// Cool white work lights around each shop's tattoo stand spot (nosee_ink_studio.luau:280).
const WORK_OFFSETS: [[f32; 3]; 6] = [
    [-1.5, -1.1, 2.1],
    [-1.5, 1.1, 2.1],
    [1.4, -1.1, 2.2],
    [1.4, 1.1, 2.2],
    [-1.5, 0.0, 1.1],
    [0.0, 0.0, 2.7],
];
const WORK_POWER: f32 = 700.0;
const WORK_RANGE: f32 = 4.0;
const GLOW_POWER: f32 = 1500.0;
const GLOW_RANGE: f32 = 3.0;

// ---- Shop 1: Nosee Ink Northside (Suburbs) ------------------------------------------------------------------

const NORTHSIDE_HIDDEN: &[HiddenDoor] = &[
    HiddenDoor { model: "prop_am_door_com_06d_l", pos: [-1219.4, 684.4, 3.3] },
    HiddenDoor { model: "prop_am_door_com_06d_r", pos: [-1220.9, 683.2, 3.3] },
];

const NORTHSIDE_LAMPS: &[LampSpec] = &[
    LampSpec { deep: 1.3, side: -1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [206, 226, 255] },
    LampSpec { deep: 1.3, side: 1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [214, 232, 255] },
    LampSpec { deep: 3.6, side: -1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [206, 226, 255] },
    LampSpec { deep: 3.6, side: 1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [206, 226, 255] },
    LampSpec { deep: 5.9, side: -1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [214, 232, 255] },
    LampSpec { deep: 5.9, side: 1.25, high: 2.75, power: 2000.0, range: 6.0, rgb: [206, 226, 255] },
    LampSpec { deep: 2.9, side: 1.6, high: 1.6, power: 700.0, range: 3.0, rgb: [200, 222, 255] },
    LampSpec { deep: 5.2, side: -1.6, high: 1.6, power: 700.0, range: 3.0, rgb: [200, 222, 255] },
];

const NORTHSIDE_GLOW: &[GlowSpec] = &[
    GlowSpec { deep: 0.8, side: -2.2, high: 2.3, phase: 0.0 },
    GlowSpec { deep: 0.8, side: 2.2, high: 2.3, phase: 0.5 },
    GlowSpec { deep: 3.2, side: -2.2, high: 2.3, phase: 0.17 },
    GlowSpec { deep: 3.2, side: 2.2, high: 2.3, phase: 0.67 },
    GlowSpec { deep: 6.2, side: -2.2, high: 2.3, phase: 0.33 },
    GlowSpec { deep: 6.2, side: 2.2, high: 2.3, phase: 0.83 },
];

/// Northside Suburbs furniture plan (doors listed first so entrance doors spawn immediately).
const NORTHSIDE_DECOR: &[PropSpec] = &[
    // Interactive sliding entrance doors
    PropSpec::slide_door("prop_am_door_com_06a_l", -0.94, 0.0, 0.0, 0.0, -0.96),
    PropSpec::slide_door("prop_am_door_com_06a_r", 0.98, 0.0, 0.0, 0.0, 0.96),
    // Core studio furniture
    PropSpec::item("mint_mdnhc_counter_wood_ecl_01b", -1.35, 1.6, 0.0, 90.0, 0),
    PropSpec::item("prop_am_chair_tattoo_02a", -1.1, 4.35, 0.0, 18.0, 1),
    PropSpec::item("prop_am_sofa_07a_2s", 2.12, 2.6, 0.0, -90.0, 5),
    PropSpec::item("mint_mirror_wall_l_13a", 1.82, 7.05, 1.32, -180.0, 0),
    PropSpec::item("mint_mirror_wall_m_10a", 2.51, 4.45, 1.75, 90.0, 0),
    PropSpec::item("mint_mirror_wall_m_10a", -2.46, 4.45, 1.75, -90.0, 0),
    PropSpec::item("prop_am_tool_trolley_01a", 2.52, 4.45, 0.0, -90.0, 5),
    PropSpec::item("prop_am_tool_trolley_01a", -2.47, 4.45, 0.0, 90.0, 5),
    PropSpec::item("prop_am_shelves_wood_mod_01a", 0.42, 7.11, 0.0, 0.0, 0),
    PropSpec::item("prop_am_chair_office_08a", -1.2, 6.1, 0.0, -90.0, 7),
    PropSpec::item("prop_am_chair_stool_08a", 0.1, 5.1, 0.0, 30.0, 1),
    PropSpec::item("prop_am_chair_stool_08a", -1.75, 3.2, 0.0, -30.0, 1),
    PropSpec::item("prop_am_sign_neon_open_02a", 1.72, 0.2, 2.75, 0.0, 0),
    PropSpec::item("mint_rug_14a", 0.75, 1.45, 0.004, 90.0, 0),
    PropSpec::item("mint_mat_entrance_05a", 0.45, 4.35, 0.007, 0.0, 0),
    PropSpec::item("prop_am_table_drawing_01a", -2.05, 6.15, 0.0, 90.0, 0),
    PropSpec::item("prop_am_cart_medical_02a", -0.55, 6.82, 0.0, 0.0, 0),
    PropSpec::item("prop_am_arm_rest_01b", -0.38, 3.85, 0.0, 90.0, 0),
    // Lamps & lighting fixtures
    PropSpec::item("prop_am_light_pendant_mtl_01b", -1.05, 1.0, 6.26, 0.0, 0),
    PropSpec::item("prop_am_light_pendant_mtl_01b", -1.05, 2.2, 6.26, 0.0, 0),
    PropSpec::item("prop_am_light_track_01", 1.2, 4.4, 3.2, 90.0, 1),
    PropSpec::item("prop_am_light_track_01", -1.2, 4.4, 3.2, 90.0, 1),
    PropSpec::item("prop_am_light_track_01", 0.55, 1.75, 3.2, 90.0, 1),
    PropSpec::item("prop_am_light_floor_task_02a", -1.25, 5.6, 0.0, -18.0, 0),
    PropSpec::item("prop_am_light_floor_club_shade_06a", -2.2, 0.35, 0.0, 0.0, 0),
    PropSpec::item("prop_am_light_table_task_swing_03a", 2.14, 4.01, 1.059, -83.0, 0),
    PropSpec::item("prop_am_light_table_liquid_lamp_01a", -0.79, 1.86, 0.898, 0.0, 0),
    PropSpec::item("prop_am_light_table_liquid_lamp_01a", 0.95, 6.9, 1.975, 0.0, 0),
    PropSpec::item("prop_am_light_track_01_head", 1.2, 3.1, 2.57, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 1.2, 4.0, 2.57, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 1.2, 4.9, 2.57, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 1.2, 5.8, 2.57, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -1.2, 3.1, 2.57, -180.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -1.2, 4.0, 2.57, -90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -1.2, 4.9, 2.57, -180.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -1.2, 5.8, 2.57, -90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.55, 0.7, 2.57, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.55, 1.8, 2.57, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.55, 2.9, 2.57, -180.0, 3),
    // Wall art, displays, plants, audio
    PropSpec::item("mint_art_wall_tat_01a", -2.47, 1.6, 1.75, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_02e", 2.52, 3.3, 1.75, -90.0, 0),
    PropSpec::item("mint_art_wall_tat_02a", 2.52, 2.1, 1.75, -90.0, 0),
    PropSpec::item("mint_art_wall_tat_02b", -2.47, 5.75, 2.1, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_02c", -2.47, 6.45, 2.1, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_02f", -0.55, 7.11, 1.75, 0.0, 0),
    PropSpec::item("mint_art_wall_tat_02d", 2.52, 2.7, 1.75, -90.0, 0),
    PropSpec::item("mint_display_pawn_guitar_01a", 2.25, 1.2, 2.94, -90.0, 0),
    PropSpec::item("mint_skateboards_dsp_03a", 2.54, 1.2, 1.6, -90.0, 0),
    PropSpec::item("veg_pot_snakeplant_int_01", 2.12, 0.75, 0.0, 40.0, 0),
    PropSpec::item("veg_pot_snakeplant_int_02", 2.12, 5.75, 0.0, -74.0, 0),
    PropSpec::item("veg_pot_croton_int_02", -0.93, 0.7, 0.898, 28.0, 0),
    PropSpec::item("veg_pot_succulent_int_05", -0.83, 0.83, 0.899, 25.0, 0),
    PropSpec::item("veg_pot_succulent_int_01", -0.78, 0.67, 0.898, 25.0, 0),
    PropSpec::item("veg_pot_aspidistra_int_01", 0.75, 6.85, 1.975, 0.0, 0),
    PropSpec::item("prop_am_radio_01a", -0.72, 1.12, 0.898, 90.0, 0),
    PropSpec::item("prop_am_speaker_01a", 2.14, 6.72, 0.0, -40.0, 0),
    PropSpec::item("prop_am_stereo_01a", 2.14, 6.72, 0.796, -40.0, 0),
    PropSpec::item("prop_am_jukebox_03a", -2.47, 3.15, 0.35, 90.0, 0),
    // Tattoo machines, ink bottles, counter & studio clutter
    PropSpec::item("prop_am_tattoo_machine_01a", 2.13, 4.5, 1.067, 86.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 2.22, 4.67, 1.067, 160.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.78, 6.85, 1.621, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.29, 6.83, 0.921, 30.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.57, 6.83, 0.921, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.56, 6.86, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.34, 6.85, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_ink_03a", 2.4, 4.23, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_ink_02a", -2.29, 3.98, 1.071, 46.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", 2.42, 4.76, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", 2.42, 4.9, 1.07, -178.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", -2.31, 4.29, 1.071, 55.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", -2.31, 4.14, 1.071, 124.0, 0),
    PropSpec::item("prop_am_tattoo_clutter_01c", -2.15, 4.61, 1.07, 90.0, 0),
    PropSpec::item("prop_am_tattoo_needles_01b", -2.08, 4.72, 1.07, -24.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_01a", -2.16, 4.87, 1.071, 86.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_02a", 2.22, 4.83, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_02a", -2.25, 4.75, 1.071, 55.0, 0),
    PropSpec::item("prop_am_needle_bin_01a", 2.25, 3.68, 0.0, 0.0, 0),
    PropSpec::item("prop_am_bin_int_04a", -2.28, 2.95, 0.0, 90.0, 0),
    PropSpec::item("prop_am_pc_01a_batchlod", -0.95, 1.35, 0.898, -103.0, 0),
    PropSpec::item("prop_am_pc_mouse_01a", -1.22, 1.04, 0.9, -110.0, 0),
    PropSpec::item("prop_am_tablet_02a", -0.86, 2.28, 0.9, 90.0, 0),
    PropSpec::item("prop_am_tablet_01a", -0.99, 2.09, 0.594, -85.0, 0),
    PropSpec::item("prop_am_chip_n_pin_01a", -0.92, 2.5, 0.9, 100.0, 0),
    PropSpec::item("prop_am_receipt_printer_01a", -1.01, 2.0, 0.9, -90.0, 0),
    PropSpec::item("prop_am_notebook_03a", -0.99, 1.41, 0.594, -90.0, 0),
    PropSpec::item("prop_am_sketch_pad_01a", -1.01, 0.92, 0.594, -2.0, 0),
    PropSpec::item("prop_am_desktop_holder_03a", -1.2, 0.7, 0.9, -176.0, 0),
    PropSpec::item("prop_am_camera_digital_01a", -0.88, 1.7, 0.654, 128.0, 0),
    PropSpec::item("prop_am_camera_digital_02a", -1.06, 1.89, 0.64, 50.0, 0),
    PropSpec::item("prop_am_clock_wall_01a", -1.2, 7.11, 1.9, 0.0, 0),
    PropSpec::item("prop_am_bird_taxidermy_06a", 0.03, 6.85, 1.975, 0.0, 0),
    PropSpec::item("prop_am_books_cars_01a", 0.47, 6.86, 1.275, 0.0, 0),
    PropSpec::item("prop_am_magazine_pile_01a", 0.11, 6.85, 0.574, -95.0, 0),
    PropSpec::item("prop_am_magazine_pile_01a", 0.72, 6.87, 0.574, 80.0, 0),
    PropSpec::item("prop_am_plastic_wrap_01a", -2.42, 4.08, 1.07, 86.0, 0),
    PropSpec::item("prop_am_kitchen_roll_02a", -2.28, 4.85, 1.07, 86.0, 0),
    PropSpec::item("prop_am_tissue_box_01a", -2.28, 5.01, 1.07, -179.0, 0),
    PropSpec::item("prop_am_lotion_body_pharaoh_01a", 2.33, 4.99, 1.07, 160.0, 0),
    PropSpec::item("prop_am_jelly_tub_01a", 2.12, 4.9, 1.07, -78.0, 0),
    PropSpec::item("prop_am_jelly_tub_01a", -2.24, 3.9, 1.071, 30.0, 0),
    PropSpec::item("prop_am_spray_medical_01a", 2.12, 4.81, 1.07, 98.0, 0),
    PropSpec::item("prop_am_toiletroll_01a", 2.41, 4.56, 1.07, 160.0, 0),
    PropSpec::item("prop_am_jar_food_02a", -2.08, 5.0, 1.069, -80.0, 0),
    PropSpec::item("prop_am_pencil_01a", -2.08, 3.98, 1.071, -139.0, 0),
    PropSpec::item("prop_am_orn_spiritual_02a", 0.01, 6.86, 0.923, 12.0, 0),
    PropSpec::item("prop_am_orn_spiritual_01a", 0.82, 6.86, 0.917, -15.0, 0),
    PropSpec::item("prop_am_orn_pyramid_01a", 0.07, 6.86, 1.619, 0.0, 0),
    PropSpec::item("prop_am_orn_modern_04b", 0.41, 6.85, 1.975, 0.0, 0),
    PropSpec::item("gmt_acc_display_grillz_tray_01a", -0.49, 6.65, 0.953, -43.0, 1),
    PropSpec::item("gmt_acc_display_grillz_tray_01a", -0.68, 6.92, 0.953, 0.0, 1),
    PropSpec::item("gmt_acc_display_grillz_stand_01a", 2.17, 4.15, 1.07, -126.0, 0),
];

const NORTHSIDE_PEOPLE: &[PedSpec] = &[
    PedSpec {
        model: ARTIST_MODEL,
        fallback_model: Some(ARTIST_FALLBACK_MODEL),
        is_artist: true,
        right: -1.75,
        deep: 1.6,
        high: 1.0,
        head_deg: -90.0,
        scen_right: -1.75,
        scen_deep: 1.6,
        scen_high: 0.0,
        scenario: SCEN_SHOPKEEPER_COUNTER,
        sitting: false,
    },
    PedSpec {
        model: PATRON_F_MODEL,
        fallback_model: None,
        is_artist: false,
        right: 1.25,
        deep: 2.25,
        high: 1.0,
        head_deg: 90.0,
        scen_right: 1.95,
        scen_deep: 2.25,
        scen_high: 0.45,
        scenario: SCEN_PATRON_SEAT_L,
        sitting: true,
    },
    PedSpec {
        model: PATRON_M_MODEL,
        fallback_model: None,
        is_artist: false,
        right: 0.1,
        deep: 3.0,
        high: 1.0,
        head_deg: 90.0,
        scen_right: 1.95,
        scen_deep: 2.95,
        scen_high: 0.45,
        scenario: SCEN_PATRON_SEAT_R,
        sitting: true,
    },
];

// ---- Shop 2: Nosee Ink Beachside (South Beach) --------------------------------------------------------------

const BEACHSIDE_HIDDEN: &[HiddenDoor] = &[
    HiddenDoor { model: "prop_am_door_com_01a_l", pos: [1983.518, -150.622, 1.772] },
];

const BEACHSIDE_LAMPS: &[LampSpec] = &[
    LampSpec { deep: 1.5, side: -3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 1.5, side: 0.0, high: 2.95, power: 2400.0, range: 6.5, rgb: [214, 232, 255] },
    LampSpec { deep: 1.5, side: 3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 4.4, side: -3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 4.4, side: 0.0, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 4.4, side: 3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [214, 232, 255] },
    LampSpec { deep: 7.2, side: -3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [214, 232, 255] },
    LampSpec { deep: 7.2, side: 0.0, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 7.2, side: 3.3, high: 2.95, power: 2400.0, range: 6.5, rgb: [206, 226, 255] },
    LampSpec { deep: 5.7, side: -3.9, high: 1.6, power: 700.0, range: 3.0, rgb: [200, 222, 255] },
    LampSpec { deep: 5.7, side: 3.9, high: 1.6, power: 700.0, range: 3.0, rgb: [200, 222, 255] },
];

const BEACHSIDE_GLOW: &[GlowSpec] = &[
    GlowSpec { deep: 0.9, side: -4.6, high: 2.4, phase: 0.0 },
    GlowSpec { deep: 0.9, side: 4.6, high: 2.4, phase: 0.5 },
    GlowSpec { deep: 3.4, side: -4.6, high: 2.4, phase: 0.12 },
    GlowSpec { deep: 3.4, side: 4.6, high: 2.4, phase: 0.62 },
    GlowSpec { deep: 6.0, side: -4.6, high: 2.4, phase: 0.25 },
    GlowSpec { deep: 6.0, side: 4.6, high: 2.4, phase: 0.75 },
    GlowSpec { deep: 8.2, side: -2.6, high: 2.4, phase: 0.37 },
    GlowSpec { deep: 8.2, side: 1.8, high: 2.4, phase: 0.87 },
];

/// Beachside South Beach furniture plan (hinged entrance door listed first).
const BEACHSIDE_DECOR: &[PropSpec] = &[
    // Interactive hinged entrance door (`_r` model so hiding the map's `_l` door never hides ours)
    PropSpec::hinge_door("prop_am_door_com_01a_r", -2.418, 0.032, -0.058, 180.0),
    // Counter & reception
    PropSpec::item("mint_mdnhc_counter_wood_ecl_01b", -3.818, 2.5, 0.0, 90.0, 0),
    PropSpec::item("prop_am_sign_neon_open_02a", 1.9, 0.2, 3.0, 0.0, 0),
    // Two tattoo stations (left & right), seating, mirrors, trolleys, stools
    PropSpec::item("prop_am_chair_tattoo_02a", -3.568, 5.75, 0.0, 18.0, 1),
    PropSpec::item("prop_am_chair_tattoo_02a", 3.6, 5.75, 0.0, -18.0, 1),
    PropSpec::item("mint_mirror_wall_m_10a", -4.928, 5.85, 1.75, -90.0, 0),
    PropSpec::item("mint_mirror_wall_m_10a", 5.016, 5.85, 1.75, 90.0, 0),
    PropSpec::item("mint_mirror_wall_l_13a", 2.42, 8.54, 1.32, -180.0, 0),
    PropSpec::item("prop_am_tool_trolley_01a", -4.938, 5.85, 0.0, 90.0, 5),
    PropSpec::item("prop_am_tool_trolley_01a", 5.026, 5.85, 0.0, -90.0, 5),
    PropSpec::item("prop_am_chair_stool_08a", -2.368, 6.5, 0.0, 30.0, 1),
    PropSpec::item("prop_am_chair_stool_08a", -4.218, 4.6, 0.0, -30.0, 1),
    PropSpec::item("prop_am_chair_stool_08a", 2.35, 6.45, 0.0, -30.0, 1),
    PropSpec::item("prop_am_sofa_07a_3s", 4.62, 2.45, 0.0, -90.0, 5),
    PropSpec::item("prop_am_sofa_07a_1s", 3.3, 0.64, 0.0, 180.0, 5),
    PropSpec::item("prop_am_shelves_wood_mod_01a", -0.64, 8.6, 0.0, 0.0, 0),
    PropSpec::item("prop_am_shelves_wood_mod_01a", 0.64, 8.6, 0.0, 0.0, 0),
    PropSpec::item("prop_am_chair_office_08a", -3.668, 7.59, 0.0, -90.0, 7),
    PropSpec::item("prop_am_arm_rest_01b", -2.848, 5.25, 0.0, 90.0, 0),
    PropSpec::item("prop_am_arm_rest_01b", 2.88, 5.25, 0.0, -90.0, 0),
    PropSpec::item("mint_rug_14a", 2.9, 2.4, 0.004, 90.0, 0),
    PropSpec::item("mint_mat_entrance_05a", 0.0, 5.55, 0.007, 0.0, 0),
    PropSpec::item("prop_am_table_drawing_01a", -4.518, 7.64, 0.0, 90.0, 0),
    PropSpec::item("prop_am_cart_medical_02a", -2.05, 8.31, 0.0, 0.0, 0),
    // Lamps & lighting fixtures
    PropSpec::item("prop_am_light_pendant_mtl_01b", -3.518, 1.9, 6.51, 0.0, 0),
    PropSpec::item("prop_am_light_pendant_mtl_01b", -3.518, 3.1, 6.51, 0.0, 0),
    PropSpec::item("prop_am_light_floor_task_02a", -3.718, 7.0, 0.0, -18.0, 0),
    PropSpec::item("prop_am_light_floor_task_02a", 3.75, 7.0, 0.0, 18.0, 0),
    PropSpec::item("prop_am_light_table_task_swing_03a", 4.646, 5.41, 1.059, -83.0, 0),
    PropSpec::item("prop_am_light_floor_club_shade_06a", -4.668, 0.55, 0.0, 0.0, 0),
    PropSpec::item("prop_am_light_table_liquid_lamp_01a", -3.258, 2.76, 0.898, 0.0, 0),
    PropSpec::item("prop_am_light_table_liquid_lamp_01a", -0.11, 8.39, 1.975, 0.0, 0),
    PropSpec::item("prop_am_light_track_01", 3.706, 5.8, 3.45, 90.0, 1),
    PropSpec::item("prop_am_light_track_01", -3.668, 5.8, 3.45, 90.0, 1),
    PropSpec::item("prop_am_light_track_01", 0.6, 2.1, 3.45, 90.0, 1),
    PropSpec::item("prop_am_light_track_01_head", 3.706, 4.5, 2.82, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 3.706, 5.4, 2.82, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 3.706, 6.3, 2.82, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 3.706, 7.2, 2.82, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -3.668, 4.5, 2.82, -180.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -3.668, 5.4, 2.82, -90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -3.668, 6.3, 2.82, -180.0, 3),
    PropSpec::item("prop_am_light_track_01_head", -3.668, 7.2, 2.82, -90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.6, 1.05, 2.82, 0.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.6, 2.15, 2.82, 90.0, 3),
    PropSpec::item("prop_am_light_track_01_head", 0.6, 3.25, 2.82, -180.0, 3),
    // Wall art, displays, plants, audio
    PropSpec::item("mint_art_wall_tat_01a", -4.938, 2.5, 1.75, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_01a", 3.3, 0.078, 1.75, 180.0, 0),
    PropSpec::item("mint_art_wall_tat_02e", 5.026, 3.55, 1.75, -90.0, 0),
    PropSpec::item("mint_art_wall_tat_02a", 5.026, 2.35, 1.75, -90.0, 0),
    PropSpec::item("mint_art_wall_tat_02b", -4.938, 7.24, 2.1, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_02c", -4.938, 7.94, 2.1, 90.0, 0),
    PropSpec::item("mint_art_wall_tat_02f", -2.05, 8.6, 1.75, 0.0, 0),
    PropSpec::item("mint_art_wall_tat_02d", 5.026, 2.95, 1.75, -90.0, 0),
    PropSpec::item("mint_display_pawn_guitar_01a", 4.756, 1.4, 2.94, -90.0, 0),
    PropSpec::item("mint_skateboards_dsp_03a", 5.046, 1.4, 1.6, -90.0, 0),
    PropSpec::item("veg_pot_snakeplant_int_01", 4.626, 0.63, 0.0, 40.0, 0),
    PropSpec::item("veg_pot_snakeplant_int_02", 4.626, 7.35, 0.0, -74.0, 0),
    PropSpec::item("veg_pot_croton_int_02", -3.398, 1.6, 0.898, 28.0, 0),
    PropSpec::item("veg_pot_succulent_int_05", -3.298, 1.73, 0.899, 25.0, 0),
    PropSpec::item("veg_pot_succulent_int_01", -3.248, 1.57, 0.898, 25.0, 0),
    PropSpec::item("veg_pot_aspidistra_int_01", -0.31, 8.34, 1.975, 0.0, 0),
    PropSpec::item("veg_pot_aspidistra_int_01", 0.31, 8.34, 1.975, 0.0, 0),
    PropSpec::item("prop_am_radio_01a", -3.188, 2.02, 0.898, 90.0, 0),
    PropSpec::item("prop_am_speaker_01a", 4.646, 8.2, 0.0, -40.0, 0),
    PropSpec::item("prop_am_stereo_01a", 4.646, 8.2, 0.796, -40.0, 0),
    PropSpec::item("prop_am_jukebox_03a", -4.938, 4.4, 0.35, 90.0, 0),
    // Tattoo machines, ink bottles, counter & studio clutter
    PropSpec::item("prop_am_tattoo_machine_01a", 4.636, 5.9, 1.067, 86.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 4.726, 6.07, 1.067, 160.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", -0.28, 8.34, 1.621, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.28, 8.34, 1.621, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", -0.77, 8.32, 0.921, 30.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.77, 8.32, 0.921, 30.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", -0.49, 8.32, 0.921, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.49, 8.32, 0.921, 38.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", -0.5, 8.35, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.5, 8.35, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", -0.72, 8.34, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_machine_01a", 0.72, 8.34, 1.621, 40.0, 0),
    PropSpec::item("prop_am_tattoo_ink_03a", 4.906, 5.63, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_ink_02a", -4.758, 5.38, 1.071, 46.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", 4.926, 6.16, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", 4.926, 6.3, 1.07, -178.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", -4.778, 5.69, 1.071, 55.0, 0),
    PropSpec::item("prop_am_tattoo_ink_01a", -4.778, 5.54, 1.071, 124.0, 0),
    PropSpec::item("prop_am_tattoo_clutter_01c", -4.618, 6.01, 1.07, 90.0, 0),
    PropSpec::item("prop_am_tattoo_needles_01b", -4.548, 6.12, 1.07, -24.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_01a", -4.628, 6.27, 1.071, 86.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_02a", 4.726, 6.23, 1.07, -89.0, 0),
    PropSpec::item("prop_am_tattoo_spraybottle_02a", -4.718, 6.15, 1.071, 55.0, 0),
    PropSpec::item("prop_am_needle_bin_01a", 4.756, 5.08, 0.0, 0.0, 0),
    PropSpec::item("prop_am_bin_int_04a", -4.748, 4.35, 0.0, 90.0, 0),
    PropSpec::item("prop_am_pc_01a_batchlod", -3.418, 2.25, 0.898, -103.0, 0),
    PropSpec::item("prop_am_pc_mouse_01a", -3.688, 1.94, 0.9, -110.0, 0),
    PropSpec::item("prop_am_tablet_02a", -3.328, 3.18, 0.9, 90.0, 0),
    PropSpec::item("prop_am_tablet_01a", -3.458, 2.99, 0.594, -85.0, 0),
    PropSpec::item("prop_am_chip_n_pin_01a", -3.388, 3.4, 0.9, 100.0, 0),
    PropSpec::item("prop_am_receipt_printer_01a", -3.478, 2.9, 0.9, -90.0, 0),
    PropSpec::item("prop_am_notebook_03a", -3.458, 2.31, 0.594, -90.0, 0),
    PropSpec::item("prop_am_sketch_pad_01a", -3.478, 1.82, 0.594, -2.0, 0),
    PropSpec::item("prop_am_desktop_holder_03a", -3.668, 1.6, 0.9, -176.0, 0),
    PropSpec::item("prop_am_camera_digital_01a", -3.348, 2.6, 0.654, 128.0, 0),
    PropSpec::item("prop_am_camera_digital_02a", -3.528, 2.79, 0.64, 50.0, 0),
    PropSpec::item("prop_am_clock_wall_01a", -2.95, 8.6, 1.9, 0.0, 0),
    PropSpec::item("prop_am_bird_taxidermy_06a", -1.03, 8.34, 1.975, 0.0, 0),
    PropSpec::item("prop_am_books_cars_01a", -0.59, 8.35, 1.275, 0.0, 0),
    PropSpec::item("prop_am_books_cars_01a", 0.59, 8.35, 1.275, 0.0, 0),
    PropSpec::item("prop_am_magazine_pile_01a", -0.95, 8.34, 0.574, -95.0, 0),
    PropSpec::item("prop_am_magazine_pile_01a", -0.34, 8.36, 0.574, 80.0, 0),
    PropSpec::item("prop_am_plastic_wrap_01a", -4.888, 5.48, 1.07, 86.0, 0),
    PropSpec::item("prop_am_kitchen_roll_02a", -4.748, 6.25, 1.07, 86.0, 0),
    PropSpec::item("prop_am_tissue_box_01a", -4.748, 6.41, 1.07, -179.0, 0),
    PropSpec::item("prop_am_lotion_body_pharaoh_01a", 4.836, 6.39, 1.07, 160.0, 0),
    PropSpec::item("prop_am_jelly_tub_01a", 4.626, 6.3, 1.07, -78.0, 0),
    PropSpec::item("prop_am_jelly_tub_01a", -4.708, 5.3, 1.071, 30.0, 0),
    PropSpec::item("prop_am_spray_medical_01a", 4.626, 6.21, 1.07, 98.0, 0),
    PropSpec::item("prop_am_toiletroll_01a", 4.916, 5.96, 1.07, 160.0, 0),
    PropSpec::item("prop_am_jar_food_02a", -4.548, 6.4, 1.069, -80.0, 0),
    PropSpec::item("prop_am_pencil_01a", -4.548, 5.38, 1.071, -139.0, 0),
    PropSpec::item("prop_am_orn_spiritual_02a", -1.05, 8.35, 0.923, 12.0, 0),
    PropSpec::item("prop_am_orn_spiritual_01a", -0.24, 8.35, 0.917, -15.0, 0),
    PropSpec::item("prop_am_orn_pyramid_01a", -0.99, 8.35, 1.619, 0.0, 0),
    PropSpec::item("prop_am_orn_pyramid_01a", 0.99, 8.35, 1.619, 0.0, 0),
    PropSpec::item("prop_am_orn_modern_04b", -0.65, 8.34, 1.975, 0.0, 0),
    PropSpec::item("prop_am_orn_modern_04b", 0.65, 8.34, 1.975, 0.0, 0),
    PropSpec::item("gmt_acc_display_grillz_tray_01a", -1.99, 8.14, 0.953, -43.0, 1),
    PropSpec::item("gmt_acc_display_grillz_tray_01a", -2.18, 8.41, 0.953, 0.0, 1),
    PropSpec::item("gmt_acc_display_grillz_stand_01a", 4.676, 5.55, 1.07, -126.0, 0),
];

const BEACHSIDE_PEOPLE: &[PedSpec] = &[
    PedSpec {
        model: ARTIST_MODEL,
        fallback_model: Some(ARTIST_FALLBACK_MODEL),
        is_artist: true,
        right: -4.22,
        deep: 2.5,
        high: 1.0,
        head_deg: -90.0,
        scen_right: -4.22,
        scen_deep: 2.5,
        scen_high: 0.0,
        scenario: SCEN_SHOPKEEPER_COUNTER,
        sitting: false,
    },
    PedSpec {
        model: PATRON_F_MODEL,
        fallback_model: None,
        is_artist: false,
        right: 3.75,
        deep: 1.75,
        high: 1.0,
        head_deg: 90.0,
        scen_right: 4.45,
        scen_deep: 1.75,
        scen_high: 0.45,
        scenario: SCEN_PATRON_SEAT_L,
        sitting: true,
    },
    PedSpec {
        model: PATRON_M_MODEL,
        fallback_model: None,
        is_artist: false,
        right: 3.0,
        deep: 3.15,
        high: 1.0,
        head_deg: 90.0,
        scen_right: 4.45,
        scen_deep: 3.15,
        scen_high: 0.45,
        scenario: SCEN_PATRON_SEAT_R,
        sitting: true,
    },
];

const SHOPS: [ShopSpec; 2] = [
    ShopSpec {
        name: "Nosee Ink Northside",
        door: [-1220.1, 683.8, 3.3],
        anchor: [-1220.1049, 683.7845, 3.3016],
        heading_deg: 220.177,
        inward: [0.645, -0.764],
        room_side: 2.6,
        room_deep: 7.2,
        door_x: 0.0,
        door_back: 0.09,
        spot: [0.45, 4.1],
        hidden_doors: NORTHSIDE_HIDDEN,
        lamps: NORTHSIDE_LAMPS,
        glow: NORTHSIDE_GLOW,
        decor: NORTHSIDE_DECOR,
        people: NORTHSIDE_PEOPLE,
        storefront_artist: [-1.45, -1.25, 0.0, 180.0],
    },
    ShopSpec {
        name: "Nosee Ink Beachside",
        door: [1981.1, -150.6, 1.8],
        anchor: [1981.1, -150.59, 1.83],
        heading_deg: 180.0,
        inward: [0.0, -1.0],
        room_side: 5.1,
        room_deep: 8.7,
        door_x: -1.92,
        door_back: 0.15,
        spot: [0.0, 5.3],
        hidden_doors: BEACHSIDE_HIDDEN,
        lamps: BEACHSIDE_LAMPS,
        glow: BEACHSIDE_GLOW,
        decor: BEACHSIDE_DECOR,
        people: BEACHSIDE_PEOPLE,
        storefront_artist: [-3.25, -1.25, 0.0, 180.0],
    },
];

// ----------------------------------------------------------------------------------------------- cross-platform RawStreamer shop patches

/// Whether walk-in `.zbn` collision & emptied `.zdr` overrides are registered so the player can walk inside both shops.
pub fn walk_in_ready() -> bool {
    stream_patches::ready()
}

mod stream_patches {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

    pub(super) const PATCH_NAMES: [&str; 5] = [
        "sn_44_0.zbn",
        "sn_44_2.zbn",
        "sb_40_11.zbn",
        "sb_40_16.zbn",
        "prefab_am_fakeint_tattoo_5m.zdr",
    ];
    const SHOPS_DIR: &str = "villain-wear-shops";
    const MAX_REG_TRIES: u32 = 300;

    static STARTED: AtomicBool = AtomicBool::new(false);
    static FILES_READY: AtomicBool = AtomicBool::new(false);
    static STREAM_READY: AtomicBool = AtomicBool::new(false);
    static REG_DONE: AtomicBool = AtomicBool::new(false);
    static STOPPING: AtomicBool = AtomicBool::new(false);
    static REG_TRIES: AtomicU32 = AtomicU32::new(0);
    static PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn ready() -> bool {
        STREAM_READY.load(Acquire) && !STOPPING.load(Acquire)
    }

    pub(super) fn mark_stopping() {
        STOPPING.store(true, Release);
    }

    pub(super) fn shutdown() {
        STOPPING.store(true, Release);
        STREAM_READY.store(false, Release);
    }

    pub(super) fn cached_paths(dir: &Path) -> Option<Vec<PathBuf>> {
        let mut out = Vec::with_capacity(PATCH_NAMES.len());
        for name in PATCH_NAMES {
            let p = dir.join(name);
            let mut hdr = [0u8; 4];
            let ok = std::fs::File::open(&p)
                .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut hdr))
                .is_ok()
                && &hdr == b"RSC8";
            if !ok {
                return None;
            }
            out.push(p);
        }
        Some(out)
    }

    pub(super) fn write_patch_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
        let dst = dir.join(name);
        let tmp = dir.join(format!("{name}.tmp"));
        std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("rename {}: {e}", dst.display())
        })?;
        Ok(dst)
    }

    pub(super) fn begin(game_dir: PathBuf, data_dir: PathBuf) {
        if STOPPING.load(Acquire) || STARTED.swap(true, AcqRel) {
            return;
        }
        let cache_dir = data_dir.join(SHOPS_DIR);
        let spawned = std::thread::Builder::new().name("vw-tattoo-shops".into()).spawn(move || {
            if STOPPING.load(Acquire) {
                return;
            }
            if let Some(paths) = cached_paths(&cache_dir) {
                if let Ok(mut g) = PATHS.lock() {
                    *g = paths;
                }
                FILES_READY.store(true, Release);
                crate::log(&format!(
                    "tattoo_shops: {} cached walk-in patch file(s) ready in {}",
                    PATCH_NAMES.len(),
                    cache_dir.display()
                ));
                return;
            }
            let built = std::panic::catch_unwind(|| {
                cac_body_pure::freeform_assets::build_shop_patches(&game_dir)
            })
            .unwrap_or_else(|_| Err("build_shop_patches panicked".into()));
            if STOPPING.load(Acquire) {
                return;
            }
            match built {
                Ok(items) if items.len() == PATCH_NAMES.len() => {
                    let mut paths = Vec::with_capacity(items.len());
                    for (name, bytes) in items {
                        match write_patch_atomic(&cache_dir, &name, &bytes) {
                            Ok(p) => paths.push(p),
                            Err(e) => {
                                crate::log(&format!("tattoo_shops: failed to cache {name}: {e}; storefront mode active"));
                                return;
                            }
                        }
                    }
                    let count = paths.len();
                    if let Ok(mut g) = PATHS.lock() {
                        *g = paths;
                    }
                    FILES_READY.store(true, Release);
                    crate::log(&format!(
                        "tattoo_shops: built & cached {count} walk-in shop patch files in {}",
                        cache_dir.display()
                    ));
                }
                Ok(items) => {
                    crate::log(&format!(
                        "tattoo_shops: expected {} shop patches, got {}; storefront mode active",
                        PATCH_NAMES.len(),
                        items.len()
                    ));
                }
                Err(e) => {
                    crate::log(&format!("tattoo_shops: build_shop_patches failed ({e}); storefront mode active"));
                }
            }
        });
        if spawned.is_err() {
            crate::log("tattoo_shops: failed to spawn shop patch worker; storefront mode active");
        }
    }

    /// Script-thread tick: once patch files are cached on disk and RawStreamer is ready, registers all 5 loose
    /// shop files via `fur_copies::register_loose_file`.
    pub(super) fn tick_register() {
        if REG_DONE.load(Acquire) || STOPPING.load(Acquire) || !FILES_READY.load(Acquire) {
            return;
        }
        let base = crate::script_host::base();
        if base == 0 {
            return;
        }
        #[cfg(target_os = "linux")]
        if !crate::fur_larp::settled() {
            return;
        }
        let tries = REG_TRIES.fetch_add(1, Relaxed);
        if tries > MAX_REG_TRIES {
            REG_DONE.store(true, Release);
            crate::log("tattoo_shops: RawStreamer did not become ready in time; storefront mode active");
            return;
        }
        let paths = match PATHS.lock() {
            Ok(g) if !g.is_empty() => g.clone(),
            _ => return,
        };
        let mut ok_count = 0usize;
        for p in &paths {
            match crate::fur_copies::register_loose_file(base, p) {
                Ok(_slot) => ok_count += 1,
                Err(e) if e.contains("not ready") => {
                    // RawStreamer not initialised yet — retry next script tick.
                    return;
                }
                Err(e) => {
                    crate::log(&format!(
                        "tattoo_shops: register_loose_file({}) failed ({e}); storefront mode active",
                        p.display()
                    ));
                    REG_DONE.store(true, Release);
                    return;
                }
            }
        }
        if ok_count == paths.len() {
            STREAM_READY.store(true, Release);
            REG_DONE.store(true, Release);
            crate::log(&format!(
                "tattoo_shops: registered {ok_count} walk-in shop patch files via RawStreamer"
            ));
        }
    }
}

// ----------------------------------------------------------------------------------------------- geometry & lighting math

/// Packed 16-byte RAGE 9 Vector3 (`x | y << 32`, `z`), matching `section_cam.rs` and `preview_copy.rs`.
#[inline]
fn v3_arg(p: [f32; 3]) -> [u64; 2] {
    [u64::from(p[0].to_bits()) | (u64::from(p[1].to_bits()) << 32), u64::from(p[2].to_bits())]
}

#[inline]
fn v3_from_ret(r: [u64; 4]) -> Option<[f32; 3]> {
    let p = [
        f32::from_bits(r[0] as u32),
        f32::from_bits((r[0] >> 32) as u32),
        f32::from_bits(r[1] as u32),
    ];
    p.iter().all(|v| v.is_finite()).then_some(p)
}

#[inline]
fn wrap_rad(rad: f32) -> f32 {
    rad.sin().atan2(rad.cos())
}

#[inline]
fn dist_xy(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Shop-local `(right, deep, high)` to world `[x, y, z]` using `shop.anchor` and `shop.heading_deg`.
fn local_to_world(shop: &ShopSpec, right: f32, deep: f32, high: f32) -> [f32; 3] {
    let turn = shop.heading_deg.to_radians();
    let (s, c) = turn.sin_cos();
    [
        shop.anchor[0] + right * c - deep * s,
        shop.anchor[1] + right * s + deep * c,
        shop.anchor[2] + high,
    ]
}

/// World `[x, y]` to shop-local `(right, deep)` relative to `shop.anchor`.
fn world_to_local(shop: &ShopSpec, x: f32, y: f32) -> (f32, f32) {
    let turn = shop.heading_deg.to_radians();
    let (s, c) = turn.sin_cos();
    let dx = x - shop.anchor[0];
    let dy = y - shop.anchor[1];
    (dx * c + dy * s, -dx * s + dy * c)
}

/// Light placement `(deep, side, high)` relative to `shop.door` along `shop.inward` (nosee_ink_studio.luau:526).
fn light_world(shop: &ShopSpec, deep: f32, side: f32, high: f32) -> [f32; 3] {
    let d = shop.inward;
    [
        shop.door[0] + d[0] * deep + d[1] * side,
        shop.door[1] + d[1] * deep - d[0] * side,
        shop.door[2] + high,
    ]
}

/// Full-saturation RGB from hue phase `h` in `[0, 1)` (nosee_ink_studio.luau:534).
fn hue_rgb(h: f32) -> [u8; 3] {
    let ch = |shift: f32| {
        let m = (h * 6.0 + shift).rem_euclid(6.0);
        let k = (m - 3.0).abs() - 1.0;
        (k.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8
    };
    [ch(0.0), ch(4.0), ch(2.0)]
}

/// Night-time exterior dimming target `0.05..=1.0` so the lit studio never blows out when viewed from the dark
/// street (nosee_ink_studio.luau:508-521).
fn night_dim_target(shop: &ShopSpec, me: [f32; 3], hour: u32, minute: u32) -> f32 {
    let t = hour as f32 + minute as f32 / 60.0;
    let night = (if t >= 12.0 { (t - 18.0) / 2.0 } else { (7.0 - t) / 1.5 }).clamp(0.0, 1.0);
    let dx = me[0] - shop.door[0];
    let dy = me[1] - shop.door[1];
    let d = shop.inward;
    let deep = dx * d[0] + dy * d[1];
    let side = (dx * d[1] - dy * d[0]).abs();
    if deep < 0.0 || side > 6.0 {
        let away = ((-deep).max(side - 6.0) - 2.0).max(0.0);
        let low = if away < 3.0 {
            0.3f32.powf(away / 3.0)
        } else {
            0.3 * (0.05f32 / 0.3).powf(((away - 3.0) / 12.0).min(1.0))
        };
        low.powf(night)
    } else {
        1.0
    }
}

/// Animated door position and heading (`open` in `0.0..=1.0`, `hinge_side` = `+1` inward / `-1` outward).
fn door_pose(
    base_pos: [f32; 3],
    base_head: f32,
    door: DoorKind,
    door_back: f32,
    open: f32,
    hinge_side: f32,
) -> ([f32; 3], f32) {
    let o = open.clamp(0.0, 1.0);
    let ease = o * o * (3.0 - 2.0 * o);
    match door {
        DoorKind::Hinge => {
            let head = wrap_rad(base_head + hinge_side * ease * 88.0f32.to_radians());
            (base_pos, head)
        }
        DoorKind::Slide(way) => {
            let back = door_back * (o * 8.0).min(1.0);
            let (s, c) = base_head.sin_cos();
            let pos = [
                base_pos[0] + c * way * ease - s * back,
                base_pos[1] + s * way * ease + c * back,
                base_pos[2],
            ];
            (pos, base_head)
        }
        DoorKind::None => (base_pos, base_head),
    }
}

/// True when `me` is inside the Freeform Ink trigger zone for `shop` (whole room in walk-in mode, or within
/// `STOREFRONT_TRIGGER_DIST_M` of the exterior doorway in storefront fallback mode).
fn player_in_trigger_zone(shop: &ShopSpec, me: [f32; 3], walk_in: bool) -> bool {
    if walk_in {
        let (right, deep) = world_to_local(shop, me[0], me[1]);
        let dz = me[2] - shop.anchor[2];
        right.abs() < shop.room_side + 0.15
            && deep > 0.0
            && deep < shop.room_deep + 0.2
            && dz > -1.0
            && dz < 2.6
    } else {
        let dz = (me[2] - shop.door[2]).abs();
        dist_xy(me, shop.door) <= STOREFRONT_TRIGGER_DIST_M && dz < 2.0
    }
}

// ----------------------------------------------------------------------------------------------- async object spawning

#[derive(Clone, Copy)]
struct ObjSpawn {
    holder: [u64; 4],
    strong: u32,
    slot: usize,
    owner: usize,
    since: u64,
}

fn strong_target(slot: usize, strong: u32) -> Option<usize> {
    let blk = tls_block_for_slot(slot)?;
    let heap = rd(blk + 0x1470)?;
    let slots = rd(heap + 0x1610)?;
    let stride = crate::mem::u32(heap + 0x161C)? as usize;
    if !(8..=0x1000).contains(&stride) {
        return None;
    }
    rd(slots + ((strong as usize >> 4) & 0xFF_FFFF) * stride).map(|t| t & 0x00FF_FFFF_FFFF_FFFF)
}

/// Starts an async object creation via `OBJECT::CREATE_OBJECT_NO_OFFSET` (`0xB5D931480F975EE7`), using the
/// binary-verified 11-cell ABI (with unread cell[5] = 0 and script object task token `0x5A67CA801EB43EC7`).
fn obj_spawn_begin(model: u64, pos: [f32; 3], now: u64) -> Result<Option<ObjSpawn>, String> {
    let b = base();
    let Some((prog, slot)) = (b != 0).then(current).flatten() else {
        return Ok(None);
    };
    let token = task_token_for(prog, OBJECT_TASK_TYPE_HASH);
    if token == 0 {
        return Ok(None);
    }
    if !site_ok(b, &S_TASK_PIN) || !site_ok(b, &S_TASK_UNPIN) {
        return Err("task pin/unpin sites mismatch".into());
    }
    let [xy, z] = v3_arg(pos);
    // Exact 11-cell ABI (vise_game.hpp:3597 & kerosene/upstream/src/spawn.cpp:186):
    // [model, pos_xy, pos_z, is_network=0, script_host_obj=1, pad_28=0, dynamic=0, force=0, flags=0, cancel=0, token]
    let args = [model, xy, z, 0, 1, 0, 0, 0, 0, 0, u64::from(token)];
    let Some(r) = invoke(nat::CREATE_OBJECT_NO_OFFSET, &args) else {
        return Err("CREATE_OBJECT_NO_OFFSET refused".into());
    };
    let task = r[0] as usize;
    if crate::mem::u64(task).is_none() {
        return Err(format!("bad object task ptr {task:#x}"));
    }
    let mut holder = [0u64; 4];
    let pin: extern "win64" fn(*mut [u64; 4], usize) = unsafe { std::mem::transmute(b + S_TASK_PIN.rva) };
    // SAFETY: byte-checked engine pin routine with our 32-byte holder and valid task pointer, guarded.
    if crate::guard::guarded(|| pin(&mut holder, task)).is_err() || holder[0] as u32 == 0 {
        return Err("failed to pin object spawn task".into());
    }
    Ok(Some(ObjSpawn { holder, strong: holder[0] as u32, slot, owner: prog, since: now }))
}

fn obj_spawn_poll(sp: &ObjSpawn, now: u64) -> Polled {
    let b = base();
    if let Some(at) = strong_target(sp.slot, sp.strong) {
        let q: Vec<u64> = (0..8).map_while(|i| crate::mem::u64(at + i * 8)).collect();
        if q.len() == 8 {
            let status = (q[2] >> 16) & 0xFF;
            if status >= 5 {
                let unpin: extern "win64" fn(*mut [u64; 4], usize) =
                    unsafe { std::mem::transmute(b + S_TASK_UNPIN.rva) };
                let mut holder = sp.holder;
                // SAFETY: byte-checked engine unpin routine on a completed task holder, guarded.
                let _ = crate::guard::guarded(|| unpin(&mut holder, 0));
                if status != 5 || q[4] != 0 || (q[5] | q[6]) == 0 {
                    return Polled::Failed(format!("status={status} err={:#x}", q[4]));
                }
                return Polled::Done((q[5], q[6]));
            }
        }
    }
    if now.saturating_sub(sp.since) > SPAWN_TIMEOUT_MS {
        return Polled::Failed("object spawn timed out (left pinned)".into());
    }
    Polled::Wait
}

fn obj_spawn_poll_late(sp: &ObjSpawn) -> Option<Result<H, String>> {
    let b = base();
    if b == 0 {
        return None;
    }
    let at = strong_target(sp.slot, sp.strong)?;
    let q: Vec<u64> = (0..8).map_while(|i| crate::mem::u64(at + i * 8)).collect();
    if q.len() < 8 {
        return None;
    }
    let status = (q[2] >> 16) & 0xFF;
    if status < 5 {
        return None;
    }
    let unpin: extern "win64" fn(*mut [u64; 4], usize) = unsafe { std::mem::transmute(b + S_TASK_UNPIN.rva) };
    let mut holder = sp.holder;
    let _ = crate::guard::guarded(|| unpin(&mut holder, 0));
    if status == 5 && q[4] == 0 && (q[5] | q[6]) != 0 {
        Some(Ok((q[5], q[6])))
    } else {
        Some(Err(format!("status={status} err={:#x}", q[4])))
    }
}

// ----------------------------------------------------------------------------------------------- native helpers

fn entity_coords(h: H) -> Option<[f32; 3]> {
    let r = crate::guard::guarded(|| invoke(nat::GET_ENTITY_COORDS, &[h.0, h.1, 1])).ok()??;
    v3_from_ret(r)
}

fn entity_dead(h: H) -> bool {
    crate::guard::guarded(|| invoke(nat::IS_ENTITY_DEAD, &[h.0, h.1]))
        .ok()
        .flatten()
        .is_some_and(|r| r[0] & 1 == 1)
}

fn delete_object(h: H) {
    if (h.0 | h.1) == 0 || !exists(h) {
        return;
    }
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_AS_MISSION_ENTITY, &[h.0, h.1, 1, 1]));
    #[repr(C, align(16))]
    struct HandleCell([u64; 2]);
    let mut cell = HandleCell([h.0, h.1]);
    let _ = crate::guard::guarded(|| invoke(nat::DELETE_OBJECT, &[cell.0.as_mut_ptr() as u64]));
}

fn delete_ped(h: H) {
    if (h.0 | h.1) == 0 || !exists(h) {
        return;
    }
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_AS_MISSION_ENTITY, &[h.0, h.1, 1, 1]));
    #[repr(C, align(16))]
    struct HandleCell([u64; 2]);
    let mut cell = HandleCell([h.0, h.1]);
    let _ = crate::guard::guarded(|| invoke(nat::DELETE_PED, &[cell.0.as_mut_ptr() as u64]));
}

fn remove_blip(id: i32) {
    if id == 0 {
        return;
    }
    #[repr(C, align(16))]
    struct BlipCell([u64; 2]);
    let mut cell = BlipCell([id as u32 as u64, 0]);
    let _ = crate::guard::guarded(|| invoke(nat::REMOVE_BLIP, &[cell.0.as_mut_ptr() as u64]));
}

/// Maximum distance (m) between `GET_BLIP_COORDS` and a shop's door for the blip to still be ours
/// (rejects `(0, 0, 0)` absent blips and handles recycled to unrelated world blips).
const BLIP_MATCH_RADIUS: f32 = 10.0;

fn blip_coords_match(pos: [f32; 3], expected: [f32; 3]) -> bool {
    if !pos.iter().all(|v| v.is_finite()) {
        return false;
    }
    if pos[0] == 0.0 && pos[1] == 0.0 && pos[2] == 0.0 {
        return false;
    }
    dist_xy(pos, expected) <= BLIP_MATCH_RADIUS && (pos[2] - expected[2]).abs() <= BLIP_MATCH_RADIUS
}

/// Thread-independent blip liveness check via `MAP::GET_BLIP_COORDS` (`0x145E53670` -> global blip
/// pool `0x1415446d0`), which writes `(0, 0, 0)` when the blip is absent and the world position when alive.
fn blip_alive(id: i32, expected: [f32; 3]) -> bool {
    if id == 0 {
        return false;
    }
    let id_arg = id as u32 as u64;
    match crate::guard::guarded(|| invoke(nat::GET_BLIP_COORDS, &[id_arg])).ok().flatten().and_then(v3_from_ret) {
        Some(p) => blip_coords_match(p, expected),
        None => true,
    }
}

fn create_shop_blip(pos: [f32; 3]) -> i32 {
    let [xy, z] = v3_arg(pos);
    let Some(r) = crate::guard::guarded(|| invoke(nat::BLIP_ADD_FOR_COORDS, &[u64::from(STYLE_TATTOO), xy, z]))
        .ok()
        .flatten()
    else {
        return 0;
    };
    let id = r[0] as i32;
    if id == 0 {
        return 0;
    }
    let id_arg = id as u32 as u64;
    let _ = crate::guard::guarded(|| invoke(nat::BLIP_ADD_STYLE, &[id_arg, u64::from(STYLE_TATTOO)]));
    let _ = crate::guard::guarded(|| invoke(nat::BLIP_ADD_MODIFIER, &[id_arg, u64::from(BLIP_MOD_WHITE)]));
    id
}

fn hide_model(model: u64, pos: [f32; 3]) {
    let [xy, z] = v3_arg(pos);
    let rad = u64::from(1.0f32.to_bits());
    let _ = crate::guard::guarded(|| invoke(nat::REMOVE_MODEL_HIDE, &[xy, z, rad, model, 1, 0]));
    let _ = crate::guard::guarded(|| invoke(nat::CREATE_MODEL_HIDE, &[xy, z, rad, model, 1, 0]));
}

fn unhide_model(model: u64, pos: [f32; 3]) {
    let [xy, z] = v3_arg(pos);
    let rad = u64::from(1.0f32.to_bits());
    let _ = crate::guard::guarded(|| invoke(nat::REMOVE_MODEL_HIDE, &[xy, z, rad, model, 1, 0]));
}

fn request_model(model: u64) {
    let _ = crate::guard::guarded(|| invoke(nat::REQUEST_MODEL, &[model]));
}

fn has_model_loaded(model: u64) -> bool {
    crate::guard::guarded(|| invoke(nat::HAS_MODEL_LOADED, &[model]))
        .ok()
        .flatten()
        .is_some_and(|r| r[0] & 1 == 1)
}

fn release_model(model: u64) {
    let _ = crate::guard::guarded(|| invoke(nat::SET_MODEL_AS_NO_LONGER_NEEDED, &[model]));
}

fn draw_light(pos: [f32; 3], rgb: [u8; 3], range: f32, intensity: f32) -> bool {
    if !(intensity.is_finite() && intensity > 0.0) {
        return true;
    }
    let [xy, z] = v3_arg(pos);
    matches!(
        crate::guard::guarded(|| invoke(
            nat::DRAW_LIGHT_WITH_RANGE,
            &[
                xy,
                z,
                u64::from(rgb[0]),
                u64::from(rgb[1]),
                u64::from(rgb[2]),
                u64::from(range.to_bits()),
                u64::from(intensity.to_bits()),
            ],
        )),
        Ok(Some(_))
    )
}

fn befriend_ped(h: H, me: H) {
    let _ = crate::guard::guarded(|| invoke(nat::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[h.0, h.1, 1]));
    let _ = crate::guard::guarded(|| invoke(nat::SET_PED_FLEE_ATTRIBUTES, &[h.0, h.1, 0, 0]));
    let _ = crate::guard::guarded(|| invoke(nat::SET_PED_COMBAT_ATTRIBUTES, &[h.0, h.1, 46, 0]));
    if let Ok(Some(r)) = crate::guard::guarded(|| invoke(nat::GET_PED_RELATIONSHIP_GROUP_HASH, &[me.0, me.1])) {
        let group = r[0] as u32;
        if group != 0 {
            let _ = crate::guard::guarded(|| invoke(nat::SET_PED_RELATIONSHIP_GROUP_HASH, &[h.0, h.1, u64::from(group)]));
        }
    }
}

fn start_ped_scenario(h: H, scenario: u32, pos: [f32; 3], head_rad: f32, sitting: bool) {
    let [xy, z] = v3_arg(pos);
    let _ = crate::guard::guarded(|| {
        invoke(
            nat::TASK_START_SCENARIO_AT_POSITION,
            &[
                h.0,
                h.1,
                u64::from(scenario),
                xy,
                z,
                u64::from(head_rad.to_bits()),
                (-1i32) as u32 as u64,
                u64::from(sitting),
                1, // teleport into position
                0,
                u64::from(0.0f32.to_bits()),
                0,
            ],
        )
    });
}

// ----------------------------------------------------------------------------------------------- runtime state

struct PropInst {
    model: u64,
    pos: [f32; 3],
    head_rad: f32,
    tint: i32,
    door: DoorKind,
    req_at: Option<u64>,
    spawning: Option<ObjSpawn>,
    h: Option<H>,
    owner: usize,
    tries: u8,
    given_up: bool,
    door_open_applied: f32,
}

struct PedInst {
    model: u64,
    fallback_model: Option<u64>,
    used_fallback: bool,
    is_artist: bool,
    pos: [f32; 3],
    head_rad: f32,
    scen_pos: [f32; 3],
    scenario: u32,
    sitting: bool,
    req_at: Option<u64>,
    spawning: Option<Spawn>,
    h: Option<H>,
    owner: usize,
    tries: u8,
    given_up: bool,
    frozen: bool,
    next_calm_ms: u64,
}

struct PendingDelete {
    h: H,
    owner: usize,
    is_ped: bool,
    queued_ms: u64,
}

struct State {
    last_tick_ms: u64,
    blips: [i32; 2],
    next_blip_ms: u64,
    hides_active: [bool; 2],
    next_hide_ms: u64,
    active_shop: Option<usize>,
    active_walk_in: bool,
    dim_now: f32,
    dim_to: f32,
    next_dim_ms: u64,
    glow_time: f32,
    lamp_faulted: bool,
    props: Vec<PropInst>,
    next_prop_ms: u64,
    peds: Vec<PedInst>,
    next_ped_ms: u64,
    door_open: f32,
    door_hinge_side: f32,
    in_trigger_shop: Option<usize>,
    next_toast_ms: u64,
    trigger_cooldown_until: u64,
    prev_e_down: bool,
    pending_deletes: Vec<PendingDelete>,
    late_objs: Vec<ObjSpawn>,
    late_peds: Vec<Spawn>,
}

impl State {
    const fn new() -> Self {
        Self {
            last_tick_ms: 0,
            blips: [0, 0],
            next_blip_ms: 0,
            hides_active: [false, false],
            next_hide_ms: 0,
            active_shop: None,
            active_walk_in: false,
            dim_now: 1.0,
            dim_to: 1.0,
            next_dim_ms: 0,
            glow_time: 0.0,
            lamp_faulted: false,
            props: Vec::new(),
            next_prop_ms: 0,
            peds: Vec::new(),
            next_ped_ms: 0,
            door_open: 0.0,
            door_hinge_side: 1.0,
            in_trigger_shop: None,
            next_toast_ms: 0,
            trigger_cooldown_until: 0,
            prev_e_down: false,
            pending_deletes: Vec::new(),
            late_objs: Vec::new(),
            late_peds: Vec::new(),
        }
    }

    fn queue_cleanup_active(&mut self, now: u64) {
        for p in self.props.drain(..) {
            if let Some(h) = p.h {
                self.pending_deletes.push(PendingDelete { h, owner: p.owner, is_ped: false, queued_ms: now });
            } else if let Some(sp) = p.spawning {
                self.late_objs.push(sp);
            }
            if p.req_at.is_some() && p.h.is_none() {
                release_model(p.model);
            }
        }
        for p in self.peds.drain(..) {
            if let Some(h) = p.h {
                self.pending_deletes.push(PendingDelete { h, owner: p.owner, is_ped: true, queued_ms: now });
            } else if let Some(sp) = p.spawning {
                self.late_peds.push(sp);
            }
            if p.req_at.is_some() && p.h.is_none() {
                release_model(p.model);
            }
        }
        self.door_open = 0.0;
        self.door_hinge_side = 1.0;
    }

    fn reset_for_save_load(&mut self) {
        self.blips = [0, 0];
        self.next_blip_ms = 0;
        self.hides_active = [false, false];
        self.next_hide_ms = 0;
        self.active_shop = None;
        self.active_walk_in = false;
        self.dim_now = 1.0;
        self.dim_to = 1.0;
        self.next_dim_ms = 0;
        self.props.clear();
        self.peds.clear();
        self.pending_deletes.clear();
        self.late_objs.clear();
        self.late_peds.clear();
        self.door_open = 0.0;
        self.door_hinge_side = 1.0;
        self.in_trigger_shop = None;
        self.next_toast_ms = 0;
        self.prev_e_down = false;
    }
}

static ST: Mutex<State> = Mutex::new(State::new());

// ----------------------------------------------------------------------------------------------- public lifecycle API

/// Parses `tattoo_shops = on|off` via `cac_body_pure::freeform_tattoo::parse_shops_config` and
/// launches the background shop patch cache worker (both Linux & Windows).
pub fn configure(cfg_text: &str) {
    let on = cac_body_pure::freeform_tattoo::parse_shops_config(cfg_text);
    ENABLED.store(on, Release);
    cac_body_pure::freeform_tattoo::lock().shops_enabled = on;
    crate::log(&format!(
        "tattoo_shops: {} (2 locations: {} & {})",
        if on { "on" } else { "OFF" },
        SHOPS[0].name,
        SHOPS[1].name
    ));
    if !on {
        return;
    }
    match (crate::platform::game_dir(), crate::data_dir()) {
        (Some(game), Some(data)) => stream_patches::begin(game, data.to_path_buf()),
        _ => crate::log("tattoo_shops: game_dir or data_dir unavailable; shops stay in storefront fallback mode"),
    }
}

/// Save-load reset: forgets stale handles so blips, model hides, furniture and staff rebuild cleanly in the new world.
pub fn on_save_load() {
    if let Ok(mut st) = ST.lock() {
        st.reset_for_save_load();
    }
}

/// Loader-lock safe atomic shutdown flag (for Windows `DLL_PROCESS_DETACH`).
pub fn mark_unloading() {
    UNLOADING.store(true, Release);
    stream_patches::mark_stopping();
}

/// Full teardown: disables patch registration and cleans up blips, hides, props and peds if on the script thread.
pub fn unload() {
    mark_unloading();
    stream_patches::shutdown();
    if let Ok(mut st) = ST.try_lock() {
        if crate::script_host::on_script_turn() && crate::vise_link::attached() {
            for b in st.blips.iter_mut() {
                if *b != 0 {
                    remove_blip(*b);
                    *b = 0;
                }
            }
            for (i, active) in st.hides_active.iter_mut().enumerate() {
                if *active {
                    for d in SHOPS[i].hidden_doors {
                        unhide_model(model_key(d.model), d.pos);
                    }
                    *active = false;
                }
            }
            let cur_prog = current().map(|(p, _)| p).unwrap_or(0);
            for p in st.props.drain(..) {
                if let Some(h) = p.h {
                    if p.owner == 0 || p.owner == cur_prog {
                        delete_object(h);
                    }
                }
            }
            for p in st.peds.drain(..) {
                if let Some(h) = p.h {
                    if p.owner == 0 || p.owner == cur_prog {
                        delete_ped(h);
                    }
                }
            }
            for d in st.pending_deletes.drain(..) {
                if d.owner == 0 || d.owner == cur_prog {
                    if d.is_ped { delete_ped(d.h) } else { delete_object(d.h) };
                }
            }
        }
        st.reset_for_save_load();
    }
}

// ----------------------------------------------------------------------------------------------- script-thread tick

/// Per-frame script-thread tick (called from `script_host.rs`).
pub fn tick() {
    if !ENABLED.load(Acquire)
        || UNLOADING.load(Acquire)
        || !crate::vise_link::attached()
        || !crate::script_host::on_script_turn()
    {
        return;
    }
    let Ok(mut st) = ST.try_lock() else { return };
    stream_patches::tick_register();
    let now = now_ms();
    let dt = if st.last_tick_ms == 0 {
        0.016
    } else {
        ((now.saturating_sub(st.last_tick_ms)) as f32 * 0.001).clamp(0.001, 0.2)
    };
    st.last_tick_ms = now;

    // Drain any queued deletes or late-arriving timed-out spawns belonging to the current script.
    let cur_prog = current().map(|(p, _)| p).unwrap_or(0);
    drain_cleanup(&mut st, cur_prog, now);

    let Some(me_ped) = player() else { return };
    let Some(me_pos) = entity_coords(me_ped) else { return };

    // 1. Persistent map blips at both shop doors.
    tick_blips(&mut st, now);

    // 2. Active shop selection with 110 m enter / 130 m leave hysteresis.
    let walk_in = walk_in_ready();
    let want_shop = select_active_shop(st.active_shop, me_pos);
    if want_shop != st.active_shop || (want_shop.is_some() && walk_in != st.active_walk_in) {
        st.queue_cleanup_active(now);
        st.active_shop = want_shop;
        st.active_walk_in = walk_in;
        if let Some(idx) = want_shop {
            init_shop_entities(&mut st, idx, walk_in);
        }
    }

    // 3. Exterior closed-door model hides when walk-in collisions are active (within 60 m, refreshed every 1 s).
    tick_door_hides(&mut st, me_pos, walk_in, now);

    let Some(shop_idx) = st.active_shop else {
        st.in_trigger_shop = None;
        st.prev_e_down = false;
        return;
    };
    let shop = &SHOPS[shop_idx];
    let dist = dist_xy(me_pos, shop.door);

    // 4. Interior lamps, slow-cycling wall glow (skipped while studio is open), and work lights (< 45 m).
    if dist < LIGHT_DIST_M {
        tick_lights(&mut st, shop, me_pos, now, dt);
    }

    // 5. Interior furniture props + animated sliding/hinged doors (walk-in mode, < 85 m).
    if walk_in && dist < PROP_SPAWN_DIST_M {
        tick_props(&mut st, shop, me_pos, now, dt);
    }

    // 6. Tattoo Artist + up to 2 seated/standing Patrons (< 100 m).
    if dist < PED_SPAWN_DIST_M {
        tick_peds(&mut st, me_ped, me_pos, now);
    }

    // 7. Shop Entry Trigger (E / D-Pad Right -> `crate::overlay::request_open_tattoos()`).
    tick_entry_trigger(&mut st, shop_idx, me_pos, walk_in, now);
}

fn select_active_shop(current_shop: Option<usize>, me: [f32; 3]) -> Option<usize> {
    if let Some(idx) = current_shop {
        if dist_xy(me, SHOPS[idx].door) <= LEAVE_SHOP_DIST_M {
            return Some(idx);
        }
    }
    let mut best: Option<(usize, f32)> = None;
    for (i, s) in SHOPS.iter().enumerate() {
        let d = dist_xy(me, s.door);
        if d <= ENTER_SHOP_DIST_M && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

fn init_shop_entities(st: &mut State, shop_idx: usize, walk_in: bool) {
    let shop = &SHOPS[shop_idx];
    let turn_rad = shop.heading_deg.to_radians();
    st.props.clear();
    if walk_in {
        st.props.reserve(shop.decor.len());
        for d in shop.decor {
            st.props.push(PropInst {
                model: model_key(d.model),
                pos: local_to_world(shop, d.right, d.deep, d.high),
                head_rad: wrap_rad(turn_rad + d.head_deg.to_radians()),
                tint: d.tint,
                door: d.door,
                req_at: None,
                spawning: None,
                h: None,
                owner: 0,
                tries: 0,
                given_up: false,
                door_open_applied: -1.0,
            });
        }
    }

    st.peds.clear();
    if walk_in {
        for p in shop.people {
            st.peds.push(PedInst {
                model: model_key(p.model),
                fallback_model: p.fallback_model.map(model_key),
                used_fallback: false,
                is_artist: p.is_artist,
                pos: local_to_world(shop, p.right, p.deep, p.high),
                head_rad: wrap_rad(turn_rad + p.head_deg.to_radians()),
                scen_pos: local_to_world(shop, p.scen_right, p.scen_deep, p.scen_high),
                scenario: p.scenario,
                sitting: p.sitting,
                req_at: None,
                spawning: None,
                h: None,
                owner: 0,
                tries: 0,
                given_up: false,
                frozen: false,
                next_calm_ms: 0,
            });
        }
    } else {
        // Storefront fallback mode: place only the Tattoo Artist beside the entrance door on the sidewalk.
        let sf = shop.storefront_artist;
        let spot = local_to_world(shop, sf[0], sf[1], sf[2]);
        let head = wrap_rad(turn_rad + sf[3].to_radians());
        st.peds.push(PedInst {
            model: model_key(ARTIST_MODEL),
            fallback_model: Some(model_key(ARTIST_FALLBACK_MODEL)),
            used_fallback: false,
            is_artist: true,
            pos: [spot[0], spot[1], spot[2] + 1.0],
            head_rad: head,
            scen_pos: spot,
            scenario: SCEN_SHOPKEEPER_OPEN,
            sitting: false,
            req_at: None,
            spawning: None,
            h: None,
            owner: 0,
            tries: 0,
            given_up: false,
            frozen: false,
            next_calm_ms: 0,
        });
    }
    st.next_prop_ms = 0;
    st.next_ped_ms = 0;
    st.door_open = 0.0;
    st.door_hinge_side = 1.0;
}

fn drain_cleanup(st: &mut State, cur_prog: usize, now: u64) {
    // Poll late-arriving timed-out spawns so completed tasks are always unpinned and deleted.
    st.late_objs.retain(|sp| match obj_spawn_poll_late(sp) {
        None => true,
        Some(Ok(h)) => {
            st.pending_deletes.push(PendingDelete { h, owner: sp.owner, is_ped: false, queued_ms: now });
            false
        }
        Some(Err(_)) => false,
    });
    st.late_peds.retain(|sp| match spawn_poll_late(sp) {
        None => true,
        Some(Ok(h)) => {
            st.pending_deletes.push(PendingDelete { h, owner: sp.owner, is_ped: true, queued_ms: now });
            false
        }
        Some(Err(_)) => false,
    });
    if cur_prog == 0 {
        return;
    }
    st.pending_deletes.retain(|d| {
        if d.owner == 0 || d.owner == cur_prog {
            if d.is_ped {
                delete_ped(d.h);
            } else {
                delete_object(d.h);
            }
            false
        } else {
            // Forget handles whose owning script never returned (e.g. after a mission or save transition).
            now.saturating_sub(d.queued_ms) < OWNER_LOST_MS
        }
    });
}

fn tick_blips(st: &mut State, now: u64) {
    if now < st.next_blip_ms {
        return;
    }
    st.next_blip_ms = now + BLIP_CHECK_MS;
    for (i, shop) in SHOPS.iter().enumerate() {
        if st.blips[i] != 0 && !blip_alive(st.blips[i], shop.door) {
            st.blips[i] = 0;
        }
        if st.blips[i] == 0 {
            let id = create_shop_blip(shop.door);
            if id != 0 {
                st.blips[i] = id;
                crate::log(&format!("tattoo_shops: map blip created for {} (id={id})", shop.name));
            }
        }
    }
}

fn tick_door_hides(st: &mut State, me: [f32; 3], walk_in: bool, now: u64) {
    if !walk_in {
        for (i, active) in st.hides_active.iter_mut().enumerate() {
            if *active {
                for d in SHOPS[i].hidden_doors {
                    unhide_model(model_key(d.model), d.pos);
                }
                *active = false;
            }
        }
        return;
    }
    if now < st.next_hide_ms {
        return;
    }
    st.next_hide_ms = now + DOOR_HIDE_REFRESH_MS;
    for (i, shop) in SHOPS.iter().enumerate() {
        if dist_xy(me, shop.door) < HIDE_DOOR_DIST_M {
            for d in shop.hidden_doors {
                hide_model(model_key(d.model), d.pos);
            }
            st.hides_active[i] = true;
        }
    }
}

fn tick_lights(st: &mut State, shop: &ShopSpec, me: [f32; 3], now: u64, dt: f32) {
    if st.lamp_faulted {
        return;
    }
    if now >= st.next_dim_ms {
        st.next_dim_ms = now + DIM_CHECK_MS;
        let hour = crate::guard::guarded(|| invoke(nat::GET_CLOCK_HOURS, &[]))
            .ok()
            .flatten()
            .map(|r| r[0] as u32)
            .filter(|&h| h < 24);
        let min = crate::guard::guarded(|| invoke(nat::GET_CLOCK_MINUTES, &[]))
            .ok()
            .flatten()
            .map(|r| r[0] as u32)
            .filter(|&m| m < 60)
            .unwrap_or(0);
        st.dim_to = hour.map_or(1.0, |h| night_dim_target(shop, me, h, min));
    }
    let rate = if st.dim_to > st.dim_now { 4.0 } else { 0.6 };
    let ratio = (st.dim_to / st.dim_now.max(1e-4)).max(1e-4);
    st.dim_now = (st.dim_now * ratio.powf((dt * rate).min(1.0))).clamp(0.05, 1.0);
    let dim_scale = if st.dim_now > 0.99 { 1.0 } else { st.dim_now };

    for l in shop.lamps {
        let pos = light_world(shop, l.deep, l.side, l.high);
        if !draw_light(pos, l.rgb, l.range, l.power * dim_scale) {
            st.lamp_faulted = true;
            return;
        }
    }

    st.glow_time = (st.glow_time + dt) % 24.0;
    let studio_open = crate::input::hooks::studio_open() || preview_copy::WANT.load(Relaxed);
    if !studio_open {
        for g in shop.glow {
            let pos = light_world(shop, g.deep, g.side, g.high);
            let rgb = hue_rgb((g.phase + st.glow_time / 24.0).fract());
            if !draw_light(pos, rgb, GLOW_RANGE, GLOW_POWER * dim_scale) {
                st.lamp_faulted = true;
                return;
            }
        }
    }

    for w in WORK_OFFSETS {
        let pos = light_world(shop, shop.spot[1] + w[0], shop.spot[0] + w[1], w[2]);
        if !draw_light(pos, [226, 238, 255], WORK_RANGE, WORK_POWER * dim_scale) {
            st.lamp_faulted = true;
            return;
        }
    }
}

fn tick_props(st: &mut State, shop: &ShopSpec, me: [f32; 3], now: u64, dt: f32) {
    // Poll active async object spawns every tick so props settle without delay.
    let mut pending = 0usize;
    for p in &mut st.props {
        let Some(sp) = p.spawning else { continue };
        match obj_spawn_poll(&sp, now) {
            Polled::Wait => {
                pending += 1;
            }
            Polled::Done(h) => {
                p.spawning = None;
                p.h = Some(h);
                p.owner = sp.owner;
                if p.req_at.take().is_some() {
                    release_model(p.model);
                }
                let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_AS_MISSION_ENTITY, &[h.0, h.1, 1, 1]));
                let [xy, z] = v3_arg(p.pos);
                let placed = matches!(
                    crate::guard::guarded(|| invoke(
                        nat::SET_ENTITY_COORDS_AND_HEADING_NO_OFFSET,
                        &[h.0, h.1, xy, z, u64::from(p.head_rad.to_bits()), 0, 0, u64::from(0.0f32.to_bits())],
                    )),
                    Ok(Some(_))
                );
                if !placed {
                    let _ = crate::guard::guarded(|| {
                        invoke(nat::SET_ENTITY_HEADING, &[h.0, h.1, u64::from(p.head_rad.to_bits())])
                    });
                }
                let _ = crate::guard::guarded(|| invoke(nat::FREEZE_ENTITY_POSITION, &[h.0, h.1, 1]));
                if p.tint != 0 {
                    let _ = crate::guard::guarded(|| {
                        invoke(nat::SET_OBJECT_TINT_INDEX, &[h.0, h.1, p.tint as u32 as u64])
                    });
                }
            }
            Polled::Failed(_) => {
                p.spawning = None;
                st.late_objs.push(sp);
                if p.tries >= MAX_PROP_TRIES {
                    p.given_up = true;
                    if p.req_at.take().is_some() {
                        release_model(p.model);
                    }
                }
            }
        }
    }

    // Stream & spawn at most one new prop per 50 ms step so frame time stays flat.
    if now >= st.next_prop_ms {
        st.next_prop_ms = now + PROP_STEP_MS;
        let mut spawned_this_tick = false;
        let mut requested = pending;
        for p in &mut st.props {
            if p.h.is_some() || p.spawning.is_some() || p.given_up {
                continue;
            }
            if p.req_at.is_none() {
                if requested >= MAX_PENDING_PROPS {
                    break;
                }
                request_model(p.model);
                p.req_at = Some(now);
                requested += 1;
                continue;
            }
            requested += 1;
            if spawned_this_tick {
                continue;
            }
            let ready = has_model_loaded(p.model)
                || p.req_at.is_some_and(|t| now.saturating_sub(t) > MODEL_WAIT_MS);
            if !ready {
                continue;
            }
            // Never spawn solid furniture right on top of the player (doors are exempt so the entrance works).
            if p.door == DoorKind::None && dist_xy(me, p.pos) < 0.9 {
                continue;
            }
            match obj_spawn_begin(p.model, p.pos, now) {
                Ok(Some(sp)) => {
                    p.spawning = Some(sp);
                    p.tries += 1;
                    spawned_this_tick = true;
                }
                Ok(None) => break, // current script lacks object task token; retry next tick
                Err(_) => {
                    p.tries += 1;
                    if p.tries >= MAX_PROP_TRIES {
                        p.given_up = true;
                        if p.req_at.take().is_some() {
                            release_model(p.model);
                        }
                    }
                }
            }
        }
    }

    // Smoothly slide / swing the entrance doors when the player approaches within 2.4 m.
    let door_world = local_to_world(shop, shop.door_x, 0.0, 0.0);
    let near_door = dist_xy(me, door_world) <= DOOR_TRIGGER_DIST_M && (me[2] - shop.anchor[2]).abs() < 2.2;
    if near_door && st.door_open == 0.0 {
        let (_, deep) = world_to_local(shop, me[0], me[1]);
        st.door_hinge_side = if deep < 0.0 { 1.0 } else { -1.0 };
    }
    let target = if near_door { 1.0 } else { 0.0 };
    if (st.door_open - target).abs() > 1e-4 {
        let step = if target > st.door_open { dt * 2.0 } else { -dt };
        st.door_open = (st.door_open + step).clamp(0.0, 1.0);
    } else {
        st.door_open = target;
    }

    for p in &mut st.props {
        if p.door == DoorKind::None {
            continue;
        }
        let Some(h) = p.h else { continue };
        if (p.door_open_applied - st.door_open).abs() < 1e-4 {
            continue;
        }
        let (pos, head) = door_pose(p.pos, p.head_rad, p.door, shop.door_back, st.door_open, st.door_hinge_side);
        let [xy, z] = v3_arg(pos);
        let _ = crate::guard::guarded(|| {
            invoke(
                nat::SET_ENTITY_COORDS_AND_HEADING_NO_OFFSET,
                &[h.0, h.1, xy, z, u64::from(head.to_bits()), 0, 0, u64::from(0.0f32.to_bits())],
            )
        });
        let solid = u64::from(st.door_open == 0.0);
        let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_COLLISION, &[h.0, h.1, solid, solid, 0]));
        p.door_open_applied = st.door_open;
    }
}

fn tick_peds(st: &mut State, me_ped: H, me_pos: [f32; 3], now: u64) {
    // Poll active async ped spawns every tick.
    for p in &mut st.peds {
        let Some(sp) = p.spawning else { continue };
        match spawn_poll(&sp, now) {
            Polled::Wait => {}
            Polled::Done(h) => {
                p.spawning = None;
                p.h = Some(h);
                p.owner = sp.owner;
                p.frozen = false;
                p.next_calm_ms = now + PED_CALM_MS;
                if p.req_at.take().is_some() {
                    release_model(p.model);
                }
                settle_ped(p, h, me_ped);
            }
            Polled::Failed(_) => {
                p.spawning = None;
                st.late_peds.push(sp);
                handle_ped_spawn_failure(p);
            }
        }
    }

    if now < st.next_ped_ms {
        return;
    }
    st.next_ped_ms = now + PED_STEP_MS;

    let mut spawned_this_tick = false;
    for p in &mut st.peds {
        if let Some(h) = p.h {
            if !exists(h) || entity_dead(h) {
                if exists(h) {
                    st.pending_deletes.push(PendingDelete { h, owner: p.owner, is_ped: true, queued_ms: now });
                }
                p.h = None;
                p.owner = 0;
                p.tries = 0;
                p.given_up = false;
                continue;
            }
            // Freeze far away before the interior floor loads; unfreeze once player approaches.
            if let Some(pos) = entity_coords(h) {
                let d = dist_xy(me_pos, pos);
                let want_freeze = if p.frozen { d > PED_FREEZE_NEAR_M } else { d > PED_FREEZE_FAR_M };
                if want_freeze != p.frozen {
                    p.frozen = want_freeze;
                    let _ = crate::guard::guarded(|| {
                        invoke(nat::FREEZE_ENTITY_POSITION, &[h.0, h.1, u64::from(p.frozen)])
                    });
                }
            }
            if now >= p.next_calm_ms {
                p.next_calm_ms = now + PED_CALM_MS;
                befriend_ped(h, me_ped);
                let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_VISIBLE, &[h.0, h.1, 1]));
            }
            continue;
        }
        if p.spawning.is_some() || p.given_up {
            continue;
        }
        if p.req_at.is_none() {
            request_model(p.model);
            p.req_at = Some(now);
            continue;
        }
        if spawned_this_tick {
            continue;
        }
        let waited = p.req_at.map_or(0, |t| now.saturating_sub(t));
        if !has_model_loaded(p.model) {
            if waited > MODEL_WAIT_MS {
                handle_ped_spawn_failure(p);
            }
            continue;
        }
        if dist_xy(me_pos, p.pos) < 1.2 {
            continue;
        }
        match spawn_begin(p.model, v3_arg(p.pos), p.head_rad.to_bits()) {
            Ok(Some(sp)) => {
                p.spawning = Some(sp);
                p.tries += 1;
                spawned_this_tick = true;
            }
            Ok(None) => break, // wait for a script with a ped task token
            Err(_) => {
                p.tries += 1;
                handle_ped_spawn_failure(p);
            }
        }
    }
}

fn handle_ped_spawn_failure(p: &mut PedInst) {
    if p.req_at.take().is_some() {
        release_model(p.model);
    }
    if p.tries >= MAX_PED_TRIES {
        if p.is_artist && !p.used_fallback {
            if let Some(fb) = p.fallback_model {
                p.model = fb;
                p.used_fallback = true;
                p.tries = 0;
                return;
            }
        }
        p.given_up = true;
    }
}

fn settle_ped(p: &PedInst, h: H, me_ped: H) {
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_VISIBLE, &[h.0, h.1, 1]));
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_AS_MISSION_ENTITY, &[h.0, h.1, 1, 1]));
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_INVINCIBLE, &[h.0, h.1, 1]));
    let _ = crate::guard::guarded(|| invoke(nat::SET_PED_CAN_RAGDOLL, &[h.0, h.1, 0]));
    let _ = crate::guard::guarded(|| invoke(nat::CLEAR_PED_TASKS_IMMEDIATELY, &[h.0, h.1, 1, 1]));
    befriend_ped(h, me_ped);
    let [xy, z] = v3_arg(p.pos);
    let _ = crate::guard::guarded(|| {
        invoke(nat::SET_ENTITY_COORDS_NO_OFFSET, &[h.0, h.1, xy, z, 0, 0, 0, u64::from(0.0f32.to_bits())])
    });
    let _ = crate::guard::guarded(|| invoke(nat::SET_ENTITY_HEADING, &[h.0, h.1, u64::from(p.head_rad.to_bits())]));
    start_ped_scenario(h, p.scenario, p.scen_pos, p.head_rad, p.sitting);
}

fn tick_entry_trigger(st: &mut State, shop_idx: usize, me: [f32; 3], walk_in: bool, now: u64) {
    let menu_open = crate::input::hooks::studio_open() || preview_copy::WANT.load(Relaxed);
    let busy = menu_open || crate::vise_link::cutscene_playing();
    let in_zone = !busy && player_in_trigger_zone(&SHOPS[shop_idx], me, walk_in);
    let e_down = crate::input::hooks::real_key_down(VK_E);
    let e_pressed = e_down && !st.prev_e_down;
    st.prev_e_down = e_down;

    if !in_zone {
        st.in_trigger_shop = None;
        return;
    }
    if st.in_trigger_shop != Some(shop_idx) {
        st.in_trigger_shop = Some(shop_idx);
        st.next_toast_ms = 0; // show prompt immediately upon entering zone
    }
    if now < st.trigger_cooldown_until {
        return;
    }
    if now >= st.next_toast_ms {
        st.next_toast_ms = now + PROMPT_TOAST_MS;
        crate::platform::host_toast(PROMPT_MSG, 2_800);
    }

    let pad_pressed = !crate::input::hooks::real_key_down(VK_D)
        && !crate::input::hooks::real_key_down(VK_RIGHT)
        && crate::guard::guarded(|| invoke(nat::IS_CONTROL_JUST_PRESSED, &[0, u64::from(CTRL_SCRIPT_PAD_RIGHT)]))
            .ok()
            .flatten()
            .is_some_and(|r| r[0] & 1 == 1);

    if e_pressed || pad_pressed {
        st.trigger_cooldown_until = now + TRIGGER_COOLDOWN_MS;
        crate::log(&format!(
            "tattoo_shops: entering Freeform Ink at {} via {}",
            SHOPS[shop_idx].name,
            if e_pressed { "E" } else { "D-Pad Right" }
        ));
        crate::overlay::request_open_tattoos();
    }
}

// ----------------------------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shop_local_and_world_transforms_round_trip_and_match_inward() {
        for shop in &SHOPS {
            for &(r, d, h) in &[(0.0, 0.0, 0.0), (1.25, 3.5, 1.8), (-2.1, 6.4, 0.45)] {
                let w = local_to_world(shop, r, d, h);
                let (r2, d2) = world_to_local(shop, w[0], w[1]);
                assert!((r2 - r).abs() < 1e-4, "{}: r {r} -> {r2}", shop.name);
                assert!((d2 - d).abs() < 1e-4, "{}: d {d} -> {d2}", shop.name);
                assert!((w[2] - (shop.anchor[2] + h)).abs() < 1e-4);
            }
            // Light world coordinates along `inward` agree with `local_to_world` within ~3 cm (door vs anchor offset).
            let l_in = light_world(shop, 4.0, 1.5, 2.0);
            let a_in = local_to_world(shop, 1.5, 4.0, 2.0);
            assert!(dist_xy(l_in, a_in) < 0.05, "{}: light vs anchor mismatch", shop.name);
        }
    }

    #[test]
    fn trigger_zone_respects_walk_in_vs_storefront_bounds() {
        let north = &SHOPS[0];
        let inside = local_to_world(north, 0.45, 4.1, 0.5);
        assert!(player_in_trigger_zone(north, inside, true));
        assert!(!player_in_trigger_zone(north, inside, false));

        let outside_front = local_to_world(north, 0.0, -1.5, 0.0);
        assert!(!player_in_trigger_zone(north, outside_front, true));
        assert!(player_in_trigger_zone(north, outside_front, false));

        let far_away = local_to_world(north, 0.0, -5.0, 0.0);
        assert!(!player_in_trigger_zone(north, far_away, true));
        assert!(!player_in_trigger_zone(north, far_away, false));
    }

    #[test]
    fn night_dimming_keeps_interior_and_daytime_bright_and_dims_distant_night() {
        let north = &SHOPS[0];
        let inside = local_to_world(north, 0.0, 3.0, 0.0);
        let outside_far = local_to_world(north, 0.0, -15.0, 0.0);
        assert!((night_dim_target(north, inside, 23, 0) - 1.0).abs() < 1e-5);
        assert!((night_dim_target(north, outside_far, 13, 0) - 1.0).abs() < 1e-5);
        let night_far = night_dim_target(north, outside_far, 23, 0);
        assert!(night_far < 0.15 && night_far >= 0.049, "got {night_far}");
    }

    #[test]
    fn hue_cycle_hits_primary_corners() {
        assert_eq!(hue_rgb(0.0), [255, 0, 0]);
        assert_eq!(hue_rgb(1.0 / 3.0), [0, 255, 0]);
        assert_eq!(hue_rgb(2.0 / 3.0), [0, 0, 255]);
    }

    #[test]
    fn door_pose_slides_and_swings_smoothly() {
        let (p0, h0) = door_pose([10.0, 20.0, 3.0], 0.0, DoorKind::Slide(0.96), 0.09, 0.0, 1.0);
        assert_eq!(p0, [10.0, 20.0, 3.0]);
        assert_eq!(h0, 0.0);
        let (p1, _) = door_pose([10.0, 20.0, 3.0], 0.0, DoorKind::Slide(0.96), 0.09, 1.0, 1.0);
        assert!((p1[0] - 10.96).abs() < 1e-4);
        assert!((p1[1] - 20.09).abs() < 1e-4);

        let (hp, hh) = door_pose([10.0, 20.0, 3.0], 0.0, DoorKind::Hinge, 0.15, 1.0, 1.0);
        assert_eq!(hp, [10.0, 20.0, 3.0]);
        assert!((hh - 88.0f32.to_radians()).abs() < 1e-4);
    }

    #[test]
    fn v3_arg_round_trips_through_v3_from_ret() {
        let p = [-1220.1049f32, 683.7845, 3.3016];
        let [xy, z] = v3_arg(p);
        assert_eq!(v3_from_ret([xy, z, 0, 0]), Some(p));
    }

    #[test]
    fn blip_coords_match_accepts_shop_door_and_rejects_absent_or_recycled() {
        for shop in &SHOPS {
            assert!(blip_coords_match(shop.door, shop.door), "{}: exact door", shop.name);
            let near = [shop.door[0] + 1.5, shop.door[1] - 2.0, shop.door[2] + 0.5];
            assert!(blip_coords_match(near, shop.door), "{}: nearby", shop.name);
            assert!(!blip_coords_match([0.0, 0.0, 0.0], shop.door), "{}: zero = absent", shop.name);
            assert!(!blip_coords_match([f32::NAN, 0.0, 0.0], shop.door), "{}: NaN", shop.name);
            let far = [shop.door[0] + 50.0, shop.door[1], shop.door[2]];
            assert!(!blip_coords_match(far, shop.door), "{}: recycled distant blip", shop.name);
        }
    }

    #[test]
    fn both_shops_have_doors_first_and_valid_model_keys() {
        assert_eq!(SHOPS[0].decor[0].door, DoorKind::Slide(-0.96));
        assert_eq!(SHOPS[0].decor[1].door, DoorKind::Slide(0.96));
        assert_eq!(SHOPS[1].decor[0].door, DoorKind::Hinge);
        for shop in &SHOPS {
            for d in shop.decor {
                assert_ne!(model_key(d.model), 0);
            }
            for p in shop.people {
                assert_ne!(model_key(p.model), 0);
            }
            for h in shop.hidden_doors {
                assert_ne!(model_key(h.model), 0);
            }
        }
    }

    #[test]
    fn stream_patches_atomic_cache_validates_rsc8_headers() {
        let dir = std::env::temp_dir().join(format!("vw-shop-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(stream_patches::cached_paths(&dir).is_none());
        for name in stream_patches::PATCH_NAMES {
            let p = stream_patches::write_patch_atomic(&dir, name, b"RSC8\x00\x00\x00\x00").unwrap();
            assert!(p.is_file());
        }
        let paths = stream_patches::cached_paths(&dir).expect("all 5 cached RSC8 files valid");
        assert_eq!(paths.len(), 5);
        // Corrupt one header -> cache misses
        std::fs::write(dir.join(stream_patches::PATCH_NAMES[0]), b"NOPE").unwrap();
        assert!(stream_patches::cached_paths(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
