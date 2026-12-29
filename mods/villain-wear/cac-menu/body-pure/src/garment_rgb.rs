//! Live per-piece RGB garment dyeing: pure parameter-block builder, route classifier,
//! persistence format, and UI/DLL shared state.
//!
//! Adapted from Modmee Character Editor v0.37.1 (`garment_rgb.hpp`, `garment_rgb.inc`,
//! GPL-3.0-or-later, <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::sync::{Mutex, MutexGuard};

/// Shader parameter key for `tiletint` read by the `0xf00`-byte material block builder (`+0x4d36f0`).
pub const TILE_KEY: u32 = 0xf574_261b;
/// Shader parameter key for per-part shade colour (rewritten to 0.65x darkened RGB so stock shadows stop bleeding through).
pub const PARAM_PART_SHADE: u32 = 0x587b_7f6d;
/// Shader parameter key for 3-zone garment tint colour (`layer = 0..=2`, `part = 255` or `0..8`).
pub const PARAM_ZONE_COLOUR: u32 = 0x1c85_bdf6;
/// Entries written on the `Forced` / `Bare` routes: 8 sub-materials x 4 tile colour entries.
pub const FORCED_SLOTS: usize = 32;
pub const MAX_PARAMS: usize = 512;
pub const PRESET_SIZE: usize = 0x1d8;
pub const TABLE_SIZE: usize = 0x100;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parameter {
    pub key: u32,
    pub value: u32,
    pub layer: u8,
    pub part: u8,
    pub reserved: u16,
}

const _: () = assert!(std::mem::size_of::<Parameter>() == 12);

/// Dye route for a worn garment piece.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    /// Piece has a material preset with at least one live (alpha > 0) `tiletint` or `PARAM_ZONE_COLOUR` entry.
    #[default]
    Layered = 0,
    /// Piece has a material preset without a live tint entry; we inject 32 tile entries in a private copy.
    Forced = 1,
    /// Piece has no material preset at all; we build a private bare (or donor-borrowed) preset + 32 tile entries.
    Bare = 2,
}

impl Route {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Route::Layered),
            1 => Some(Route::Forced),
            2 => Some(Route::Bare),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Layered => "Layered",
            Route::Forced => "Forced",
            Route::Bare => "Bare",
        }
    }
}

/// Swaps R and B channels between `0x00RRGGBB` and `0x00BBGGRR` (parameter value layout, LE `[R, G, B, A]`).
#[inline]
pub const fn unpack_rgb(v: u32) -> u32 {
    ((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff)
}

#[inline]
pub const fn rgb_to_u32(rgb: [u8; 3]) -> u32 {
    ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

#[inline]
pub const fn u32_to_rgb(v: u32) -> [u8; 3] {
    [((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8]
}

/// Darkened shade colour (65% brightness per channel) for `PARAM_PART_SHADE`,
/// matching `cac_core::mat_override::shade_for`.
#[inline]
pub const fn shade_for(rgb: [u8; 3]) -> [u8; 3] {
    [
        ((rgb[0] as u16 * 65) / 100) as u8,
        ((rgb[1] as u16 * 65) / 100) as u8,
        ((rgb[2] as u16 * 65) / 100) as u8,
    ]
}

/// Darkened 24-bit `0x00RRGGBB` shade colour (65% per channel).
#[inline]
pub const fn shade_rgb(rgb: u32) -> u32 {
    rgb_to_u32(shade_for(u32_to_rgb(rgb)))
}

#[inline]
fn valid_layer_part(p: &Parameter) -> bool {
    (p.layer <= 3 || p.layer == 255) && (p.part < 8 || p.part == 255)
}

/// True for a live `tiletint` (`TILE_KEY`) or 3-zone (`PARAM_ZONE_COLOUR`) parameter
/// with non-zero strength/alpha byte in a valid layer/part slot.
#[inline]
pub fn usable(p: &Parameter) -> bool {
    (p.key == TILE_KEY || p.key == PARAM_ZONE_COLOUR) && (p.value >> 24) != 0 && valid_layer_part(p)
}

/// True for any `tiletint` parameter in a valid layer/part slot regardless of strength byte.
#[inline]
pub fn tile_slot(p: &Parameter) -> bool {
    p.key == TILE_KEY && valid_layer_part(p)
}

/// True for a live `PARAM_ZONE_COLOUR` parameter in a valid layer/part slot.
#[inline]
pub fn zone_slot(p: &Parameter) -> bool {
    p.key == PARAM_ZONE_COLOUR && (p.value >> 24) != 0 && valid_layer_part(p)
}

/// True for a live `PARAM_PART_SHADE` parameter in a valid layer/part slot.
#[inline]
pub fn shade_slot(p: &Parameter) -> bool {
    p.key == PARAM_PART_SHADE && (p.value >> 24) != 0 && valid_layer_part(p)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoneScheme {
    /// Multi-zone `PARAM_ZONE_COLOUR` garment keyed by distinct `layer` values (`0..4`).
    ZoneLayers([u8; 4], usize),
    /// Multi-part `TILE_KEY` garment keyed by distinct `part` values (`0..8`).
    TileParts([u8; 8], usize),
    /// Single-zone / whole-piece garment.
    Single,
}

fn detect_zone_scheme(params: &[Parameter]) -> ZoneScheme {
    let mut layers = [0u8; 4];
    let mut n_layers = 0usize;
    for p in params {
        if zone_slot(p) && p.layer < 4 && !layers[..n_layers].contains(&p.layer) {
            layers[n_layers] = p.layer;
            n_layers += 1;
        }
    }
    if n_layers > 1 {
        layers[..n_layers].sort_unstable();
        return ZoneScheme::ZoneLayers(layers, n_layers);
    }

    let mut parts = [0u8; 8];
    let mut n_parts = 0usize;
    for p in params {
        if p.key == TILE_KEY && usable(p) && p.part < 8 && !parts[..n_parts].contains(&p.part) {
            parts[n_parts] = p.part;
            n_parts += 1;
        }
    }
    if n_parts > 1 {
        parts[..n_parts].sort_unstable();
        return ZoneScheme::TileParts(parts, n_parts);
    }

    ZoneScheme::Single
}

/// Returns the 0-based zone index of `p` under `scheme`, or `None` if `p` is wildcard/whole-piece.
fn zone_of_param(scheme: ZoneScheme, p: &Parameter) -> Option<u8> {
    match scheme {
        ZoneScheme::ZoneLayers(layers, n) => {
            if (p.key == PARAM_ZONE_COLOUR || p.key == PARAM_PART_SHADE) && p.layer < 4 {
                layers[..n].iter().position(|&l| l == p.layer).map(|i| i as u8)
            } else {
                None
            }
        }
        ZoneScheme::TileParts(parts, n) => {
            if (p.key == TILE_KEY || p.key == PARAM_PART_SHADE) && p.part < 8 {
                parts[..n].iter().position(|&pt| pt == p.part).map(|i| i as u8)
            } else {
                None
            }
        }
        ZoneScheme::Single => Some(0),
    }
}

/// Number of distinct dyeable zones/parts in `params` (`1` for whole-piece/forced/bare garments,
/// `2..=8` for multi-zone `PARAM_ZONE_COLOUR` or multi-part `TILE_KEY` garments).
pub fn zone_count(params: &[Parameter]) -> u8 {
    match detect_zone_scheme(params) {
        ZoneScheme::ZoneLayers(_, n) => n as u8,
        ZoneScheme::TileParts(_, n) => n as u8,
        ZoneScheme::Single => 1,
    }
}

/// Returns the starting RGB (`0x00RRGGBB`) for a piece, or `None` if uncolourable on `route`.
pub fn base_colour(params: &[Parameter], route: Route) -> Option<u32> {
    base_colour_for_zone(params, route, None)
}

/// Returns the starting RGB (`0x00RRGGBB`) for a specific 0-based zone (`None` = whole piece / first live tint).
pub fn base_colour_for_zone(params: &[Parameter], route: Route, zone: Option<u8>) -> Option<u32> {
    if let Some(z) = zone {
        let scheme = detect_zone_scheme(params);
        if let Some(p) = params.iter().find(|p| usable(p) && zone_of_param(scheme, p) == Some(z)) {
            return Some(unpack_rgb(p.value));
        }
    }
    if let Some(p) = params.iter().find(|p| usable(p)) {
        return Some(unpack_rgb(p.value));
    }
    if route != Route::Forced && route != Route::Bare {
        return None;
    }
    match params.iter().find(|p| tile_slot(p)) {
        Some(p) => Some(unpack_rgb(p.value)),
        None => Some(0x808080),
    }
}

/// Builds the forced/bare parameter list: preserves all non-`tiletint` entries in ascending key order,
/// rewrites any live `PARAM_PART_SHADE` entries to 0.65x darkened shade (preserving alpha),
/// and inserts 32 `tiletint` entries (`part 0..8` x `layer 0..4`) at `TILE_KEY`'s sorted position.
/// Returns `None` if the resulting list would exceed `MAX_PARAMS` (512).
pub fn with_block(input: &[Parameter], rgb: u32) -> Option<Vec<Parameter>> {
    if rgb > 0x00ff_ffff {
        return None;
    }
    let sh_packed = unpack_rgb(shade_rgb(rgb));
    let mut out = Vec::with_capacity(input.len() + FORCED_SLOTS);
    let mut at = 0usize;
    while at < input.len() && input[at].key < TILE_KEY {
        let mut p = input[at];
        if shade_slot(&p) {
            p.value = (p.value & 0xff00_0000) | sh_packed;
        }
        out.push(p);
        at += 1;
    }
    let val = 0xff00_0000 | unpack_rgb(rgb);
    for part in 0..8u8 {
        for layer in 0..4u8 {
            out.push(Parameter { key: TILE_KEY, value: val, layer, part, reserved: 0 });
        }
    }
    for &p in &input[at..] {
        if p.key != TILE_KEY {
            let mut p = p;
            if shade_slot(&p) {
                p.value = (p.value & 0xff00_0000) | sh_packed;
            }
            out.push(p);
        }
    }
    (out.len() <= MAX_PARAMS).then_some(out)
}

/// Private copy of a garment's preset, parameter table, and parameter list passed to `+0x4d36f0`.
/// Never modifies the game's original preset or shared renderer allocations.
#[repr(C, align(16))]
pub struct PresetCopy {
    pub preset: [u8; PRESET_SIZE],
    pub table: [u8; TABLE_SIZE],
    pub params: Vec<Parameter>,
}

impl Default for PresetCopy {
    fn default() -> Self {
        Self { preset: [0u8; PRESET_SIZE], table: [0u8; TABLE_SIZE], params: Vec::new() }
    }
}

impl PresetCopy {
    /// Prepares a `Layered` or `Forced` private preset copy from raw preset & table bytes,
    /// dyeing the whole garment to `rgb` (rewriting `TILE_KEY`, `PARAM_ZONE_COLOUR`, and
    /// `PARAM_PART_SHADE` at 0.65x while preserving each entry's original alpha byte).
    pub fn prepare_preset(
        &mut self,
        route: Route,
        src_preset: &[u8; PRESET_SIZE],
        src_table: &[u8; TABLE_SIZE],
        orig_table_ptr: u64,
        orig_colours_ptr: u64,
        orig_flags: u32,
        orig_params: &[Parameter],
        rgb: u32,
    ) -> bool {
        self.prepare_preset_zones(
            route,
            src_preset,
            src_table,
            orig_table_ptr,
            orig_colours_ptr,
            orig_flags,
            orig_params,
            Some(rgb),
            &[],
        )
    }

    /// Prepares a `Layered` or `Forced` private preset copy targeting either a single 0-based zone
    /// (`zone = Some(z)`) or the whole garment (`zone = None`).
    pub fn prepare_preset_zone(
        &mut self,
        route: Route,
        src_preset: &[u8; PRESET_SIZE],
        src_table: &[u8; TABLE_SIZE],
        orig_table_ptr: u64,
        orig_colours_ptr: u64,
        orig_flags: u32,
        orig_params: &[Parameter],
        rgb: u32,
        zone: Option<u8>,
    ) -> bool {
        match zone {
            None => self.prepare_preset_zones(
                route,
                src_preset,
                src_table,
                orig_table_ptr,
                orig_colours_ptr,
                orig_flags,
                orig_params,
                Some(rgb),
                &[],
            ),
            Some(z) => self.prepare_preset_zones(
                route,
                src_preset,
                src_table,
                orig_table_ptr,
                orig_colours_ptr,
                orig_flags,
                orig_params,
                None,
                &[(z, rgb)],
            ),
        }
    }

    /// Prepares a `Layered` or `Forced` private preset copy with an optional whole-garment RGB
    /// (`whole_rgb`) and zero or more per-zone RGB overrides (`zone_rgbs: &[(zone_idx, 0x00RRGGBB)]`).
    /// Rewrites live `TILE_KEY` & `PARAM_ZONE_COLOUR` entries and darkens matching `PARAM_PART_SHADE`
    /// entries to 0.65x per channel while preserving each parameter's original alpha byte.
    pub fn prepare_preset_zones(
        &mut self,
        route: Route,
        src_preset: &[u8; PRESET_SIZE],
        src_table: &[u8; TABLE_SIZE],
        orig_table_ptr: u64,
        orig_colours_ptr: u64,
        orig_flags: u32,
        orig_params: &[Parameter],
        whole_rgb: Option<u32>,
        zone_rgbs: &[(u8, u32)],
    ) -> bool {
        if orig_params.len() > MAX_PARAMS {
            return false;
        }
        if whole_rgb.is_some_and(|c| c > 0x00ff_ffff) || zone_rgbs.iter().any(|&(_, c)| c > 0x00ff_ffff) {
            return false;
        }
        if whole_rgb.is_none() && zone_rgbs.is_empty() {
            return false;
        }
        let forced = route == Route::Forced;
        if !forced && orig_params.is_empty() {
            return false;
        }
        // Verify preset/table header pointers match snapshot
        let p_table = u64::from_le_bytes(src_preset[8..16].try_into().unwrap());
        let t_flags = u32::from_le_bytes(src_table[4..8].try_into().unwrap());
        let t_size = u32::from_le_bytes(src_table[0x7c..0x80].try_into().unwrap()) as usize;
        let t_colours = u64::from_le_bytes(src_table[0x80..0x88].try_into().unwrap());
        if p_table != orig_table_ptr || t_flags != orig_flags || t_size != orig_params.len() || t_colours != orig_colours_ptr {
            return false;
        }
        self.preset = *src_preset;
        self.table = *src_table;
        if forced {
            let Some(rgb) = whole_rgb.or_else(|| zone_rgbs.first().map(|&(_, c)| c)) else { return false };
            let Some(out) = with_block(orig_params, rgb) else { return false };
            self.params = out;
            let sz = self.params.len() as u32;
            self.table[0x7c..0x80].copy_from_slice(&sz.to_le_bytes());
        } else {
            self.params = orig_params.to_vec();
            let scheme = detect_zone_scheme(&self.params);
            let mut found = false;
            for p in &mut self.params {
                let effective = zone_of_param(scheme, p)
                    .and_then(|z| zone_rgbs.iter().rev().find(|&&(zi, _)| zi == z).map(|&(_, c)| c))
                    .or(whole_rgb);
                if usable(p) {
                    if let Some(c) = effective {
                        p.value = (p.value & 0xff00_0000) | unpack_rgb(c);
                        found = true;
                    }
                } else if shade_slot(p) {
                    if let Some(c) = effective {
                        p.value = (p.value & 0xff00_0000) | unpack_rgb(shade_rgb(c));
                    }
                }
            }
            if !found {
                return false;
            }
        }
        self.rebind_pointers();
        true
    }

    /// Prepares a `Bare` private preset copy (zeroed or borrowed from a donor preset).
    pub fn prepare_bare(
        &mut self,
        donor: Option<(&[u8; PRESET_SIZE], &[u8; TABLE_SIZE], &[Parameter])>,
        rgb: u32,
    ) -> bool {
        if rgb > 0x00ff_ffff {
            return false;
        }
        self.preset.fill(0);
        self.table.fill(0);
        let donor_params: &[Parameter] = if let Some((dp, dt, dparams)) = donor {
            self.preset = *dp;
            self.table = *dt;
            dparams
        } else {
            &[]
        };
        let Some(out) = with_block(donor_params, rgb) else { return false };
        self.params = out;
        let sz = self.params.len() as u32;
        self.table[0x7c..0x80].copy_from_slice(&sz.to_le_bytes());
        self.rebind_pointers();
        true
    }

    /// Re-points `preset+8 -> &self.table` and `table+0x80 -> self.params.as_ptr()`.
    /// Must be called after `self` is in its final memory address before passing `preset_ptr()` to the game.
    pub fn rebind_pointers(&mut self) {
        let tbl_ptr = self.table.as_ptr() as usize as u64;
        let par_ptr = self.params.as_ptr() as usize as u64;
        self.preset[8..16].copy_from_slice(&tbl_ptr.to_le_bytes());
        self.table[0x80..0x88].copy_from_slice(&par_ptr.to_le_bytes());
    }

    pub fn preset_ptr(&self) -> usize {
        self.preset.as_ptr() as usize
    }
}

// ----------------------------------------------------------------------------------------------- persistence

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedDye {
    pub model: u64,
    pub item: u32,
    pub place: u32,
    pub flags: u32,
    pub route: Route,
    /// Optional 0-based zone index (`None` = whole garment).
    pub zone: Option<u8>,
    pub rgb: [u8; 3],
}

pub fn format_saved(entries: &[SavedDye]) -> String {
    let mut out = String::from(
        "# Villain Wear garment dye colours\n# format: dye <model_hex> <item_hex> <place_hex> <flags_hex> <route> <rrggbb> [z<zone>]\n",
    );
    for e in entries {
        match e.zone {
            None => out.push_str(&format!(
                "dye {:016x} {:08x} {:08x} {:08x} {} {:02x}{:02x}{:02x}\n",
                e.model, e.item, e.place, e.flags, e.route as u8, e.rgb[0], e.rgb[1], e.rgb[2]
            )),
            Some(z) => out.push_str(&format!(
                "dye {:016x} {:08x} {:08x} {:08x} {} {:02x}{:02x}{:02x} z{}\n",
                e.model, e.item, e.place, e.flags, e.route as u8, e.rgb[0], e.rgb[1], e.rgb[2], z
            )),
        }
    }
    out
}

pub fn parse_saved(text: &str) -> Vec<SavedDye> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        let (tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s, zone) = match parts[..] {
            [tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s] => (tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s, None),
            [tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s, z_s] => {
                let Some(rest) = z_s.strip_prefix('z') else { continue };
                let Ok(z) = rest.parse::<u8>() else { continue };
                if z >= 8 {
                    continue;
                }
                (tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s, Some(z))
            }
            _ => continue,
        };
        if tag != "dye" || rgb_s.len() != 6 {
            continue;
        }
        let (Ok(model), Ok(item), Ok(place), Ok(flags), Ok(rt_u), Ok(rgb_u)) = (
            u64::from_str_radix(m_s, 16),
            u32::from_str_radix(it_s, 16),
            u32::from_str_radix(pl_s, 16),
            u32::from_str_radix(fl_s, 16),
            rt_s.parse::<u8>(),
            u32::from_str_radix(rgb_s, 16),
        ) else {
            continue;
        };
        let Some(route) = Route::from_u8(rt_u) else { continue };
        if model == 0 || item == 0 || item == u32::MAX {
            continue;
        }
        let entry = SavedDye { model, item, place, flags, route, zone, rgb: u32_to_rgb(rgb_u) };
        out.retain(|e: &SavedDye| {
            !(e.model == model
                && e.item == item
                && e.place == place
                && e.flags == flags
                && e.route == route
                && e.zone == zone)
        });
        out.push(entry);
    }
    out
}

// ----------------------------------------------------------------------------------------------- shared UI/DLL state

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WornPieceInfo {
    pub slot: u32,
    pub item: u32,
    pub place: u32,
    pub label: String,
    pub route: Route,
    pub base_rgb: [u8; 3],
    pub dyed_rgb: Option<[u8; 3]>,
    /// Distinct dyeable zone/part count (`1` for whole-piece garments, `2..=8` for multi-zone/multi-part).
    pub zones: u8,
    /// Active UI zone selector (`None` = All zones, `Some(0..zones)` = specific zone).
    pub selected_zone: Option<u8>,
}

/// Per-zone stock and dyed RGB cache for multi-zone UI switching without waiting for the next DLL scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PieceZoneState {
    pub item: u32,
    pub base_rgbs: Vec<[u8; 3]>,
    pub whole_dyed: Option<[u8; 3]>,
    pub zone_dyed: Vec<Option<[u8; 3]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DyeAction {
    Set { slot: u32, item: u32, rgb: [u8; 3], zone: Option<u8> },
    /// On the preview copy only, saved when the look is worn (Random's dyes, owner 12-17: they were saved at once).
    Try { slot: u32, item: u32, rgb: [u8; 3] },
    Restore { slot: u32, item: u32, zone: Option<u8> },
    RestoreAll,
}

#[derive(Clone, Debug, Default)]
pub struct GarmentDyeShared {
    pub enabled: bool,
    /// Active character model hash published by the DLL for `pieces`.
    pub model: u64,
    pub pieces: Vec<WornPieceInfo>,
    pub selected: usize,
    pub rev: u64,
    pub pending: Option<DyeAction>,
    /// The tried dyes: Some(true) saves them (Wear), Some(false) drops them (not worn).
    pub trials: Option<bool>,
    /// Mirror of persisted per-model dyes published by the DLL for Saved Looks snapshots.
    pub saved_entries: Vec<SavedDye>,
    /// Per-zone base/dyed colours for multi-zone pieces currently shown in `pieces`.
    pub zone_state: Vec<PieceZoneState>,
    /// Queued Saved Looks garment dye restore `(model, Vec<(item, 0x00RRGGBB)>)` drained by the DLL tick.
    pub pending_look_dyes: Option<(u64, Vec<(u32, u32)>)>,
}

impl GarmentDyeShared {
    /// Captures active garment dyes for `model` as sorted `(item, 0x00RRGGBB)` pairs for Saved Looks.
    /// Overlays live UI piece dyes onto persisted `saved_entries` when `model == 0 || self.model == model`.
    pub fn snapshot_for_look(&self, model: u64) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        for e in &self.saved_entries {
            if model != 0 && e.model != model {
                continue;
            }
            if e.item == 0 || e.item == u32::MAX {
                continue;
            }
            let rgb = rgb_to_u32(e.rgb);
            if let Some(slot) = out.iter_mut().find(|(it, _)| *it == e.item) {
                if e.zone.is_none() {
                    slot.1 = rgb;
                }
            } else {
                out.push((e.item, rgb));
            }
        }
        if model == 0 || self.model == model {
            for p in &self.pieces {
                if p.item == 0 || p.item == u32::MAX {
                    continue;
                }
                if let Some(rgb) = p.dyed_rgb {
                    let v = rgb_to_u32(rgb);
                    if let Some(slot) = out.iter_mut().find(|(it, _)| *it == p.item) {
                        slot.1 = v;
                    } else {
                        out.push((p.item, v));
                    }
                } else {
                    let any_zone_dyed = self
                        .zone_state
                        .iter()
                        .find(|zs| zs.item == p.item)
                        .is_some_and(|zs| zs.whole_dyed.is_some() || zs.zone_dyed.iter().any(|z| z.is_some()));
                    if !any_zone_dyed {
                        out.retain(|(it, _)| *it != p.item);
                    }
                }
            }
        }
        out.sort_unstable_by_key(|&(item, _)| item);
        out
    }

    /// Applies Saved Looks garment dyes `(item, 0x00RRGGBB)` for `model` and queues DLL sync.
    /// An empty `dyes` slice restores stock colours for `model`. Returns `false` when `model == 0`.
    pub fn apply_look_dyes(&mut self, model: u64, dyes: &[(u32, u32)]) -> bool {
        if model == 0 {
            return false;
        }
        let mut clean: Vec<(u32, u32)> = Vec::with_capacity(dyes.len());
        for &(item, rgb24) in dyes {
            if item == 0 || item == u32::MAX || rgb24 > 0x00ff_ffff {
                continue;
            }
            if let Some(slot) = clean.iter_mut().find(|(it, _)| *it == item) {
                slot.1 = rgb24;
            } else {
                clean.push((item, rgb24));
            }
        }
        self.saved_entries.retain(|e| e.model != model);
        for &(item, rgb24) in &clean {
            let rgb = u32_to_rgb(rgb24);
            let (place, route) = self
                .pieces
                .iter()
                .find(|p| p.item == item)
                .map_or((0, Route::Layered), |p| (p.place, p.route));
            self.saved_entries.push(SavedDye {
                model,
                item,
                place,
                flags: 0,
                route,
                zone: None,
                rgb,
            });
        }
        if self.model == model || self.model == 0 {
            for p in &mut self.pieces {
                let rgb = clean.iter().find(|&&(it, _)| it == p.item).map(|&(_, v)| u32_to_rgb(v));
                p.dyed_rgb = rgb;
                p.selected_zone = None;
            }
            for zs in &mut self.zone_state {
                let rgb = clean.iter().find(|&&(it, _)| it == zs.item).map(|&(_, v)| u32_to_rgb(v));
                zs.whole_dyed = rgb;
                for z in &mut zs.zone_dyed {
                    *z = None;
                }
            }
        }
        self.pending_look_dyes = Some((model, clean));
        self.rev += 1;
        true
    }
}

static SHARED: Mutex<GarmentDyeShared> = Mutex::new(GarmentDyeShared {
    enabled: false,
    model: 0,
    pieces: Vec::new(),
    selected: 0,
    rev: 0,
    pending: None,
    trials: None,
    saved_entries: Vec::new(),
    zone_state: Vec::new(),
    pending_look_dyes: None,
});

pub fn lock() -> MutexGuard<'static, GarmentDyeShared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Captures active garment dyes for `model` as sorted `(item, 0x00RRGGBB)` pairs.
pub fn snapshot_for_look(model: u64) -> Vec<(u32, u32)> {
    lock().snapshot_for_look(model)
}

/// Applies Saved Looks garment dyes `(item, 0x00RRGGBB)` for `model` and queues DLL sync.
pub fn apply_look_dyes(model: u64, dyes: &[(u32, u32)]) -> bool {
    lock().apply_look_dyes(model, dyes)
}

/// UI: switches the active zone (`None` = All, `Some(z)` = 0-based zone) on the selected piece.
pub fn ui_select_zone(zone: Option<u8>) -> bool {
    let mut g = lock();
    if !g.enabled || g.pieces.is_empty() {
        return false;
    }
    let idx = g.selected.min(g.pieces.len() - 1);
    let zones = g.pieces[idx].zones;
    let clamped = zone.filter(|&z| zones > 1 && z < zones);
    if g.pieces[idx].selected_zone == clamped {
        return false;
    }
    let item = g.pieces[idx].item;
    g.pieces[idx].selected_zone = clamped;
    if let Some(zs) = g.zone_state.iter().find(|z| z.item == item).cloned() {
        match clamped {
            None => {
                if let Some(&b) = zs.base_rgbs.first() {
                    g.pieces[idx].base_rgb = b;
                }
                g.pieces[idx].dyed_rgb = zs.whole_dyed.or_else(|| zs.zone_dyed.iter().flatten().next().copied());
            }
            Some(z) => {
                let zi = z as usize;
                if let Some(&b) = zs.base_rgbs.get(zi) {
                    g.pieces[idx].base_rgb = b;
                }
                g.pieces[idx].dyed_rgb = zs.zone_dyed.get(zi).copied().flatten().or(zs.whole_dyed);
            }
        }
    }
    true
}

/// UI: requests dyeing the selected piece (or its active `selected_zone`) to `rgb`.
pub fn ui_set_selected(rgb: [u8; 3]) -> bool {
    let mut g = lock();
    if !g.enabled || g.pieces.is_empty() {
        return false;
    }
    let idx = g.selected.min(g.pieces.len() - 1);
    if g.pieces[idx].dyed_rgb == Some(rgb) {
        return false;
    }
    g.pieces[idx].dyed_rgb = Some(rgb);
    let (slot, item, zone) = (g.pieces[idx].slot, g.pieces[idx].item, g.pieces[idx].selected_zone);
    if let Some(zs) = g.zone_state.iter_mut().find(|z| z.item == item) {
        match zone {
            None => {
                zs.whole_dyed = Some(rgb);
                for z in &mut zs.zone_dyed {
                    *z = None;
                }
            }
            Some(z) => {
                let zi = z as usize;
                if zi < zs.zone_dyed.len() {
                    zs.zone_dyed[zi] = Some(rgb);
                }
            }
        }
    }
    g.pending = Some(DyeAction::Set { slot, item, rgb, zone });
    g.rev += 1;
    true
}

/// UI: restores the selected piece (or its active `selected_zone`) to its stock colour.
pub fn ui_restore_selected() -> bool {
    let mut g = lock();
    if !g.enabled || g.pieces.is_empty() {
        return false;
    }
    let idx = g.selected.min(g.pieces.len() - 1);
    let (slot, item, zone) = (g.pieces[idx].slot, g.pieces[idx].item, g.pieces[idx].selected_zone);
    let fallback_dyed = if let Some(zs) = g.zone_state.iter_mut().find(|z| z.item == item) {
        match zone {
            None => {
                zs.whole_dyed = None;
                for z in &mut zs.zone_dyed {
                    *z = None;
                }
                None
            }
            Some(z) => {
                let zi = z as usize;
                if zi < zs.zone_dyed.len() {
                    zs.zone_dyed[zi] = None;
                }
                zs.whole_dyed
            }
        }
    } else {
        None
    };
    g.pieces[idx].dyed_rgb = fallback_dyed;
    g.pending = Some(DyeAction::Restore { slot, item, zone });
    g.rev += 1;
    true
}

/// UI: restores all worn pieces to stock colours.
pub fn ui_restore_all() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    for p in &mut g.pieces {
        p.dyed_rgb = None;
        p.selected_zone = None;
    }
    for zs in &mut g.zone_state {
        zs.whole_dyed = None;
        for z in &mut zs.zone_dyed {
            *z = None;
        }
    }
    g.pending = Some(DyeAction::RestoreAll);
    g.rev += 1;
    true
}

/// Quick garment dye swatches (name, RGB).
pub const PRESETS: [(&str, [u8; 3]); 12] = [
    ("Jet Black", [0x14, 0x14, 0x16]),
    ("Pure White", [0xee, 0xee, 0xf2]),
    ("Crimson", [0xc8, 0x1e, 0x28]),
    ("Hot Pink", [0xe8, 0x38, 0x98]),
    ("Sunset Orange", [0xe8, 0x6c, 0x18]),
    ("Gold", [0xdc, 0xb0, 0x24]),
    ("Emerald", [0x1e, 0x9c, 0x58]),
    ("Teal", [0x18, 0x98, 0xa8]),
    ("Royal Blue", [0x24, 0x54, 0xd8]),
    ("Violet", [0x78, 0x32, 0xc8]),
    ("Tan", [0xb8, 0x96, 0x6c]),
    ("Olive", [0x58, 0x68, 0x38]),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_preset_headers(n_params: usize) -> ([u8; PRESET_SIZE], [u8; TABLE_SIZE]) {
        let mut src_preset = [0u8; PRESET_SIZE];
        let mut src_table = [0u8; TABLE_SIZE];
        src_preset[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        src_table[4..8].copy_from_slice(&0x42u32.to_le_bytes());
        src_table[0x7c..0x80].copy_from_slice(&(n_params as u32).to_le_bytes());
        src_table[0x80..0x88].copy_from_slice(&0x2000u64.to_le_bytes());
        (src_preset, src_table)
    }

    #[test]
    fn with_block_preserves_key_order_and_replaces_tile_entries() {
        let input = vec![
            Parameter { key: 0x1000_0000, value: 1, layer: 0, part: 0, reserved: 0 },
            Parameter { key: TILE_KEY, value: 0x0011_2233, layer: 0, part: 0, reserved: 0 },
            Parameter { key: 0xffff_0000, value: 2, layer: 0, part: 0, reserved: 0 },
        ];
        let out = with_block(&input, 0x123456).unwrap();
        assert_eq!(out.len(), 2 + FORCED_SLOTS);
        assert_eq!(out[0].key, 0x1000_0000);
        assert_eq!(out[1].key, TILE_KEY);
        assert_eq!(out[1].value, 0xff56_3412); // BGR + alpha 0xff
        assert_eq!(out[1].part, 0);
        assert_eq!(out[1].layer, 0);
        assert_eq!(out[32].part, 7);
        assert_eq!(out[32].layer, 3);
        assert_eq!(out[33].key, 0xffff_0000);
        assert!(out.windows(2).all(|w| w[0].key <= w[1].key));
    }

    #[test]
    fn base_colour_and_preset_copy_all_routes() {
        let live_param = Parameter { key: TILE_KEY, value: 0xff33_2211, layer: 0, part: 0, reserved: 0 };
        assert_eq!(base_colour(&[live_param], Route::Layered), Some(0x112233));
        assert_eq!(base_colour(&[], Route::Layered), None);
        assert_eq!(base_colour(&[], Route::Forced), Some(0x808080));
        assert_eq!(base_colour(&[], Route::Bare), Some(0x808080));

        let (src_preset, src_table) = mk_preset_headers(1);

        // Layered route
        let mut copy = PresetCopy::default();
        assert!(copy.prepare_preset(Route::Layered, &src_preset, &src_table, 0x1000, 0x2000, 0x42, &[live_param], 0xabcdef));
        assert_eq!(copy.params.len(), 1);
        assert_eq!(copy.params[0].value, 0xffef_cdab);

        // Forced route
        let mut copy_f = PresetCopy::default();
        assert!(copy_f.prepare_preset(Route::Forced, &src_preset, &src_table, 0x1000, 0x2000, 0x42, &[live_param], 0x010203));
        assert_eq!(copy_f.params.len(), FORCED_SLOTS);
        assert_eq!(u32::from_le_bytes(copy_f.table[0x7c..0x80].try_into().unwrap()) as usize, FORCED_SLOTS);

        // Bare route
        let mut copy_b = PresetCopy::default();
        assert!(copy_b.prepare_bare(None, 0xff0080));
        assert_eq!(copy_b.params.len(), FORCED_SLOTS);
        assert_eq!(copy_b.params[0].value, 0xff80_00ff);
    }

    #[test]
    fn part_shade_rewritten_to_65pct_preserving_alpha() {
        let params = vec![
            Parameter {
                key: PARAM_PART_SHADE,
                value: u32::from_le_bytes([0x80, 0x60, 0x40, 0x80]),
                layer: 0,
                part: 0,
                reserved: 0,
            },
            Parameter {
                key: TILE_KEY,
                value: u32::from_le_bytes([0xaa, 0xbb, 0xcc, 0xfe]),
                layer: 0,
                part: 0,
                reserved: 0,
            },
        ];
        let (src_preset, src_table) = mk_preset_headers(params.len());
        let mut copy = PresetCopy::default();
        let target = [100u8, 150, 200];
        assert!(copy.prepare_preset(
            Route::Layered,
            &src_preset,
            &src_table,
            0x1000,
            0x2000,
            0x42,
            &params,
            rgb_to_u32(target),
        ));
        let sh = shade_for(target);
        assert_eq!(sh, [65, 97, 130]);
        assert_eq!(copy.params[0].value.to_le_bytes(), [sh[0], sh[1], sh[2], 0x80]);
        assert_eq!(copy.params[1].value.to_le_bytes(), [100, 150, 200, 0xfe]);

        // Also verified on Forced route (`with_block`)
        let forced = with_block(&params[..1], rgb_to_u32(target)).unwrap();
        assert_eq!(forced[0].key, PARAM_PART_SHADE);
        assert_eq!(forced[0].value.to_le_bytes(), [sh[0], sh[1], sh[2], 0x80]);
        assert_eq!(forced.len(), 1 + FORCED_SLOTS);
    }

    #[test]
    fn zone_colour_recognized_natively_and_supports_whole_or_per_zone() {
        let params = vec![
            Parameter {
                key: PARAM_ZONE_COLOUR,
                value: u32::from_le_bytes([0xaa, 0x9d, 0x81, 0xff]),
                layer: 0,
                part: 255,
                reserved: 0,
            },
            Parameter {
                key: PARAM_ZONE_COLOUR,
                value: u32::from_le_bytes([0x79, 0x6c, 0x54, 0xff]),
                layer: 1,
                part: 255,
                reserved: 0,
            },
            Parameter {
                key: PARAM_ZONE_COLOUR,
                value: u32::from_le_bytes([0x5d, 0x5d, 0x5d, 0xff]),
                layer: 2,
                part: 255,
                reserved: 0,
            },
            Parameter {
                key: PARAM_PART_SHADE,
                value: u32::from_le_bytes([0x40, 0x30, 0x20, 0xff]),
                layer: 1,
                part: 255,
                reserved: 0,
            },
        ];
        assert!(params.iter().any(usable));
        assert_eq!(zone_count(&params), 3);
        assert_eq!(base_colour_for_zone(&params, Route::Layered, Some(0)), Some(0xaa9d81));
        assert_eq!(base_colour_for_zone(&params, Route::Layered, Some(1)), Some(0x796c54));
        assert_eq!(base_colour_for_zone(&params, Route::Layered, Some(2)), Some(0x5d5d5d));

        let (src_preset, src_table) = mk_preset_headers(params.len());

        // Single zone (Zone 2 -> index 1)
        let mut copy_z = PresetCopy::default();
        assert!(copy_z.prepare_preset_zone(
            Route::Layered,
            &src_preset,
            &src_table,
            0x1000,
            0x2000,
            0x42,
            &params,
            0x2454d8,
            Some(1),
        ));
        assert_eq!(copy_z.params[0].value.to_le_bytes(), [0xaa, 0x9d, 0x81, 0xff]);
        assert_eq!(copy_z.params[1].value.to_le_bytes(), [0x24, 0x54, 0xd8, 0xff]);
        assert_eq!(copy_z.params[2].value.to_le_bytes(), [0x5d, 0x5d, 0x5d, 0xff]);
        let sh1 = shade_for([0x24, 0x54, 0xd8]);
        assert_eq!(copy_z.params[3].value.to_le_bytes(), [sh1[0], sh1[1], sh1[2], 0xff]);

        // Whole garment (None = all zones)
        let mut copy_all = PresetCopy::default();
        assert!(copy_all.prepare_preset(
            Route::Layered,
            &src_preset,
            &src_table,
            0x1000,
            0x2000,
            0x42,
            &params,
            0xc81e28,
        ));
        for i in 0..3 {
            assert_eq!(copy_all.params[i].value.to_le_bytes(), [0xc8, 0x1e, 0x28, 0xff]);
        }
        let sh_all = shade_for([0xc8, 0x1e, 0x28]);
        assert_eq!(copy_all.params[3].value.to_le_bytes(), [sh_all[0], sh_all[1], sh_all[2], 0xff]);
    }

    #[test]
    fn multi_part_tile_key_zone_count_and_per_part_dye() {
        let params = vec![
            Parameter { key: PARAM_PART_SHADE, value: u32::from_le_bytes([10, 10, 10, 0xff]), layer: 0, part: 0, reserved: 0 },
            Parameter { key: PARAM_PART_SHADE, value: u32::from_le_bytes([20, 20, 20, 0xff]), layer: 0, part: 2, reserved: 0 },
            Parameter { key: TILE_KEY, value: u32::from_le_bytes([100, 100, 100, 0xff]), layer: 0, part: 0, reserved: 0 },
            Parameter { key: TILE_KEY, value: u32::from_le_bytes([200, 200, 200, 0xff]), layer: 0, part: 2, reserved: 0 },
        ];
        assert_eq!(zone_count(&params), 2);
        let (src_preset, src_table) = mk_preset_headers(params.len());
        let mut copy = PresetCopy::default();
        // Zone 0 -> part 0, Zone 1 -> part 2
        assert!(copy.prepare_preset_zones(
            Route::Layered,
            &src_preset,
            &src_table,
            0x1000,
            0x2000,
            0x42,
            &params,
            None,
            &[(1, 0x102030)],
        ));
        // Part 0 untouched
        assert_eq!(copy.params[0].value.to_le_bytes(), [10, 10, 10, 0xff]);
        assert_eq!(copy.params[2].value.to_le_bytes(), [100, 100, 100, 0xff]);
        // Part 2 dyed + shaded
        let sh = shade_for([0x10, 0x20, 0x30]);
        assert_eq!(copy.params[1].value.to_le_bytes(), [sh[0], sh[1], sh[2], 0xff]);
        assert_eq!(copy.params[3].value.to_le_bytes(), [0x10, 0x20, 0x30, 0xff]);
    }

    #[test]
    fn saved_dye_round_trip() {
        let entries = vec![
            SavedDye {
                model: 0x1234,
                item: 0xaaaa,
                place: 0xbbbb,
                flags: 0x10,
                route: Route::Layered,
                zone: None,
                rgb: [0x11, 0x22, 0x33],
            },
            SavedDye {
                model: 0x5678,
                item: 0xcccc,
                place: 0xdddd,
                flags: 0,
                route: Route::Bare,
                zone: None,
                rgb: [0xff, 0x00, 0x80],
            },
            SavedDye {
                model: 0x1234,
                item: 0xaaaa,
                place: 0xbbbb,
                flags: 0x10,
                route: Route::Layered,
                zone: Some(2),
                rgb: [0x24, 0x54, 0xd8],
            },
        ];
        let text = format_saved(&entries);
        assert_eq!(parse_saved(&text), entries);
    }

    #[test]
    fn look_snapshot_and_apply_round_trip() {
        let mut shared = GarmentDyeShared {
            enabled: true,
            model: 0x6b13,
            pieces: vec![
                WornPieceInfo {
                    slot: 0,
                    item: 0x2000,
                    place: 0x10,
                    label: "Jacket".into(),
                    route: Route::Layered,
                    base_rgb: [128, 128, 128],
                    dyed_rgb: Some([0xc8, 0x1e, 0x28]),
                    zones: 3,
                    selected_zone: None,
                },
                WornPieceInfo {
                    slot: 1,
                    item: 0x1000,
                    place: 0x20,
                    label: "Pants".into(),
                    route: Route::Forced,
                    base_rgb: [64, 64, 64],
                    dyed_rgb: None,
                    zones: 1,
                    selected_zone: None,
                },
            ],
            saved_entries: vec![
                SavedDye {
                    model: 0x6b13,
                    item: 0x3000,
                    place: 0x30,
                    flags: 0,
                    route: Route::Bare,
                    zone: None,
                    rgb: [0x1e, 0x9c, 0x58],
                },
                SavedDye {
                    model: 0xfbf1,
                    item: 0x9999,
                    place: 0x40,
                    flags: 0,
                    route: Route::Layered,
                    zone: None,
                    rgb: [0x24, 0x54, 0xd8],
                },
            ],
            ..GarmentDyeShared::default()
        };

        let snap = shared.snapshot_for_look(0x6b13);
        assert_eq!(snap, vec![(0x2000, 0xc81e28), (0x3000, 0x1e9c58)]);
        assert_eq!(shared.snapshot_for_look(0xfbf1), vec![(0x9999, 0x2454d8)]);

        // Clear Lucia's dyes
        assert!(shared.apply_look_dyes(0x6b13, &[]));
        assert_eq!(shared.snapshot_for_look(0x6b13), Vec::<(u32, u32)>::new());
        assert_eq!(shared.pieces[0].dyed_rgb, None);
        // Jason untouched
        assert_eq!(shared.snapshot_for_look(0xfbf1), vec![(0x9999, 0x2454d8)]);

        // Restore snapshot
        assert!(shared.apply_look_dyes(0x6b13, &snap));
        assert_eq!(shared.snapshot_for_look(0x6b13), snap);
        assert_eq!(shared.pieces[0].dyed_rgb, Some([0xc8, 0x1e, 0x28]));
        assert_eq!(shared.pending_look_dyes, Some((0x6b13, snap)));
        assert!(!shared.apply_look_dyes(0, &[]));
    }
}
