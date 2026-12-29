//! Clothing, Headwear, and Accessories "Garment Dye" panel: live per-piece (and per-zone) RGB
//! dyeing using Villain Wear's HSV spectrum colour wheel + preset swatches over
//! `cac_body_pure::garment_rgb`.
//!
//! Adapted from Modmee Character Editor v0.37.1 (`garment_rgb.inc`, GPL-3.0-or-later,
//! <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use cac_body_pure::garment_rgb as gd;

use crate::app::Key;
use crate::canvas::{Color, Rect};
use crate::gfx::{Align, Gfx};
use crate::spectrum_wheel::{self as sw, WheelGeo};
use crate::text::Weight;
use crate::theme::*;

/// Chip name in the Clothing / Headwear / Accessories category bar.
pub const CHIP: &str = "Garment Dye";

const PAD: f32 = 16.0;
const RING_W: f32 = 20.0;
const ZONE_ROW_H: f32 = 28.0;

/// True when the DLL's garment dye backend is enabled and at least one worn piece is colourable.
pub fn enabled() -> bool {
    let g = gd::lock();
    g.enabled && !g.pieces.is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    Ring,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Piece,
    Zone(usize),
    Preset(usize),
    RandomColor,
    RestorePiece,
}

pub struct GarmentDyePanel {
    hue: f32,
    sat: f32,
    val: f32,
    synced_piece: Option<(u32, u32, Option<u8>)>,
    /// The item on the card the panel was opened from: the only piece it dyes (owner 12-17).
    target: Option<u32>,
    drag: Option<Drag>,
    hover_zone: Option<usize>,
    hover_preset: Option<usize>,
    hover_random: bool,
    hover_restore: bool,
    random_seq: u64,
    focus: Focus,
}

impl Default for GarmentDyePanel {
    fn default() -> Self {
        Self::new()
    }
}

struct Layout {
    piece_bar: Rect,
    zone_pills: Vec<Rect>,
    wheel: WheelGeo,
    swatches: Vec<Rect>,
    preview: Rect,
    random_btn: Rect,
    restore_btn: Rect,
}

impl Layout {
    fn compute(area: Rect, zones: u8) -> Self {
        let x = area.x + PAD;
        let w = (area.w - 2.0 * PAD).max(260.0);
        let piece_bar = Rect::new(x, area.y + 10.0, w, 38.0);

        let mut zone_pills = Vec::new();
        let top_y = if zones > 1 {
            let n = 1 + (zones as usize).min(8);
            let gap = 6.0;
            let pill_w = ((w - gap * (n as f32 - 1.0)) / n as f32).max(28.0);
            let zy = piece_bar.bottom() + 8.0;
            for i in 0..n {
                zone_pills.push(Rect::new(x + i as f32 * (pill_w + gap), zy, pill_w, ZONE_ROW_H));
            }
            zy + ZONE_ROW_H + 10.0
        } else {
            piece_bar.bottom() + 14.0
        };

        let two_col = w >= 440.0;
        let (wheel, right_x, right_w, swatches_y) = if two_col {
            let lw = (w * 0.46).clamp(180.0, 244.0);
            let r = (lw * 0.5 - 6.0).clamp(76.0, 116.0);
            let wg = WheelGeo::new(x + lw * 0.5, top_y + r + 4.0, r, RING_W);
            (wg, x + lw + 18.0, (w - lw - 18.0).max(180.0), top_y)
        } else {
            let r = ((w * 0.42).min(96.0)).max(68.0);
            let wg = WheelGeo::new(x + w * 0.5, top_y + r + 2.0, r, RING_W);
            (wg, x, w, top_y + r * 2.0 + 16.0)
        };

        let n = gd::PRESETS.len();
        let cols = 5usize;
        let gap = 8.0;
        let chip_w = ((right_w - gap * (cols as f32 - 1.0)) / cols as f32).max(28.0);
        let chip_h = 30.0;
        let mut swatches = Vec::with_capacity(n);
        for i in 0..n {
            let c = i % cols;
            let row = i / cols;
            swatches.push(Rect::new(
                right_x + c as f32 * (chip_w + gap),
                swatches_y + 22.0 + row as f32 * (chip_h + gap),
                chip_w,
                chip_h,
            ));
        }

        let after_swatches = swatches.last().map_or(swatches_y + 22.0, |r| r.bottom() + 14.0);
        let preview = Rect::new(right_x, after_swatches, right_w, 40.0);
        let btn_y = preview.bottom() + 12.0;
        let btn_gap = 8.0;
        let btn_w = ((right_w - btn_gap) * 0.5).max(80.0);
        let random_btn = Rect::new(right_x, btn_y, btn_w, 34.0);
        let restore_btn = Rect::new(right_x + btn_w + btn_gap, btn_y, right_w - btn_w - btn_gap, 34.0);

        Self { piece_bar, zone_pills, wheel, swatches, preview, random_btn, restore_btn }
    }
}

fn zone_pill_label(idx: usize, zones: u8) -> String {
    if idx == 0 {
        "All".into()
    } else if zones <= 3 {
        format!("Zone {idx}")
    } else {
        format!("Z{idx}")
    }
}

fn pill_to_zone(idx: usize) -> Option<u8> {
    if idx == 0 { None } else { Some((idx - 1) as u8) }
}

fn zone_to_pill(zone: Option<u8>) -> usize {
    match zone {
        None => 0,
        Some(z) => z as usize + 1,
    }
}

impl GarmentDyePanel {
    pub fn new() -> Self {
        Self {
            hue: 0.0,
            sat: 0.0,
            val: 0.5,
            synced_piece: None,
            target: None,
            drag: None,
            hover_zone: None,
            hover_preset: None,
            hover_random: false,
            hover_restore: false,
            random_seq: 0,
            focus: Focus::Piece,
        }
    }

    pub fn reset_sync(&mut self) {
        self.synced_piece = None;
    }

    pub fn clear_drag(&mut self) {
        self.drag = None;
    }

    pub fn wheel_focused(&self) -> bool {
        self.target.is_some()
    }

    pub fn stick(&mut self, left: (f32, f32), right: (f32, f32), dt_s: f32) -> bool {
        if (left == (0.0, 0.0) && right == (0.0, 0.0)) || !self.select_target() {
            return false;
        }
        self.sync_from_selected();
        let (h0, s0, v0) = (self.hue, self.sat, self.val);
        if left != (0.0, 0.0) {
            self.hue = (self.hue + left.0 * 140.0 * dt_s).rem_euclid(360.0);
        }
        if right != (0.0, 0.0) {
            self.sat = (self.sat + right.0 * 0.7 * dt_s).clamp(0.0, 1.0);
            self.val = (self.val + right.1 * 0.7 * dt_s).clamp(0.0, 1.0);
        }
        if (self.hue - h0).abs() > 1e-4 || (self.sat - s0).abs() > 1e-4 || (self.val - v0).abs() > 1e-4 {
            let rgb = sw::hsv_to_rgb(self.hue, self.sat, self.val);
            gd::ui_set_selected(rgb);
            return true;
        }
        false
    }

    /// Locks the panel to one worn item (the card it was opened from); `None` dyes nothing.
    pub fn set_target(&mut self, item: Option<u32>) {
        self.target = item;
        self.synced_piece = None;
        self.focus = Focus::Piece;
    }

    /// Points the shared selection at the target piece; false when the target is not a worn, dyeable piece.
    fn select_target(&self) -> bool {
        let Some(item) = self.target else { return false };
        let mut g = gd::lock();
        match g.pieces.iter().position(|p| p.item == item) {
            Some(i) => {
                g.selected = i;
                true
            }
            None => false,
        }
    }

    fn selected_zone_info(&self) -> (u8, Option<u8>) {
        let g = gd::lock();
        g.pieces.get(g.selected).map_or((1, None), |p| (p.zones, p.selected_zone))
    }

    fn select_zone(&mut self, zone: Option<u8>) {
        gd::ui_select_zone(zone);
        self.synced_piece = None;
        self.sync_from_selected();
    }

    fn sync_from_selected(&mut self) {
        let g = gd::lock();
        if let Some(p) = g.pieces.get(g.selected) {
            let key = (p.slot, p.item, p.selected_zone);
            if self.synced_piece != Some(key) {
                self.synced_piece = Some(key);
                let rgb = p.dyed_rgb.unwrap_or(p.base_rgb);
                let (h, s, v) = sw::rgb_to_hsv(rgb, self.hue);
                self.hue = h;
                self.sat = s;
                self.val = v;
            }
        }
    }

    fn apply_hsv(&self) {
        gd::ui_set_selected(sw::hsv_to_rgb(self.hue, self.sat, self.val));
    }

    fn apply_rgb(&mut self, rgb: [u8; 3]) {
        let (h, s, v) = sw::rgb_to_hsv(rgb, self.hue);
        self.hue = h;
        self.sat = s;
        self.val = v;
        gd::ui_set_selected(rgb);
    }

    fn apply_random_color(&mut self) {
        self.random_seq = self.random_seq.wrapping_add(1);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        let seed = t ^ self.random_seq.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ self.target.unwrap_or(0) as u64;
        let pick = |rot: u32, n: usize| cac_core::wardrobe_reset::random_index(n, seed.rotate_left(rot)).unwrap_or(0) as f32;
        let h = pick(7, 360);
        let s = 0.20 + pick(23, 66) / 100.0;
        let v = 0.42 + pick(41, 54) / 100.0;
        let rgb = sw::hsv_to_rgb(h, s, v);
        self.apply_rgb(rgb);
    }

    pub fn key(&mut self, k: Key) -> bool {
        if !self.select_target() {
            return false;
        }
        let n = gd::PRESETS.len();
        let (zones, cur_zone) = self.selected_zone_info();
        let pill_count = if zones > 1 { 1 + (zones as usize).min(8) } else { 0 };
        if pill_count == 0 && matches!(self.focus, Focus::Zone(_)) {
            self.focus = Focus::Piece;
        }
        self.sync_from_selected();
        match k {
            Key::Up => {
                self.focus = match self.focus {
                    Focus::Piece => return false,
                    Focus::Zone(_) => Focus::Piece,
                    Focus::Preset(i) if i >= 5 => Focus::Preset(i - 5),
                    Focus::Preset(_) if pill_count > 0 => Focus::Zone(zone_to_pill(cur_zone).min(pill_count - 1)),
                    Focus::Preset(_) => Focus::Piece,
                    Focus::RandomColor | Focus::RestorePiece => Focus::Preset(n.saturating_sub(5)),
                };
                true
            }
            Key::Down => {
                self.focus = match self.focus {
                    Focus::Piece if pill_count > 0 => Focus::Zone(zone_to_pill(cur_zone).min(pill_count - 1)),
                    Focus::Piece | Focus::Zone(_) => Focus::Preset(0),
                    Focus::Preset(i) if i + 5 < n => Focus::Preset(i + 5),
                    Focus::Preset(_) => Focus::RandomColor,
                    Focus::RandomColor | Focus::RestorePiece => return false,
                };
                true
            }
            Key::Left => match self.focus {
                Focus::Zone(i) if pill_count > 0 => {
                    let ni = if i == 0 { pill_count - 1 } else { i - 1 };
                    self.focus = Focus::Zone(ni);
                    self.select_zone(pill_to_zone(ni));
                    true
                }
                Focus::Preset(i) => {
                    let ni = if i == 0 { n - 1 } else { i - 1 };
                    self.focus = Focus::Preset(ni);
                    self.apply_rgb(gd::PRESETS[ni].1);
                    true
                }
                Focus::RestorePiece => {
                    self.focus = Focus::RandomColor;
                    true
                }
                Focus::RandomColor => {
                    self.focus = Focus::RestorePiece;
                    true
                }
                Focus::Piece | Focus::Zone(_) => false,
            },
            Key::Right => match self.focus {
                Focus::Zone(i) if pill_count > 0 => {
                    let ni = (i + 1) % pill_count;
                    self.focus = Focus::Zone(ni);
                    self.select_zone(pill_to_zone(ni));
                    true
                }
                Focus::Preset(i) => {
                    let ni = (i + 1) % n;
                    self.focus = Focus::Preset(ni);
                    self.apply_rgb(gd::PRESETS[ni].1);
                    true
                }
                Focus::RandomColor => {
                    self.focus = Focus::RestorePiece;
                    true
                }
                Focus::RestorePiece => {
                    self.focus = Focus::RandomColor;
                    true
                }
                Focus::Piece | Focus::Zone(_) => false,
            },
            Key::Accept => match self.focus {
                Focus::Zone(i) if pill_count > 0 => {
                    self.select_zone(pill_to_zone(i));
                    true
                }
                Focus::Preset(i) => {
                    if let Some((_, rgb)) = gd::PRESETS.get(i) {
                        self.apply_rgb(*rgb);
                    }
                    true
                }
                Focus::RandomColor => {
                    self.apply_random_color();
                    true
                }
                Focus::RestorePiece => {
                    gd::ui_restore_selected();
                    self.synced_piece = None;
                    self.sync_from_selected();
                    true
                }
                Focus::Piece | Focus::Zone(_) => false,
            },
            Key::Reset => {
                gd::ui_restore_selected();
                self.synced_piece = None;
                self.sync_from_selected();
                true
            }
            _ => false,
        }
    }

    pub fn update(&mut self, area: Rect, mouse: Option<(f32, f32)>, mouse_down: bool, click: bool) -> bool {
        if !self.select_target() {
            return false;
        }
        self.sync_from_selected();
        if !mouse_down {
            self.drag = None;
        }
        let (zones, _) = self.selected_zone_info();
        let geo = Layout::compute(area, zones);
        let Some((mx, my)) = mouse else {
            self.hover_zone = None;
            self.hover_preset = None;
            self.hover_random = false;
            self.hover_restore = false;
            return false;
        };

        self.hover_zone = geo.zone_pills.iter().position(|r| r.contains(mx, my));
        self.hover_random = geo.random_btn.contains(mx, my);
        self.hover_restore = geo.restore_btn.contains(mx, my);
        self.hover_preset = geo.swatches.iter().position(|r| r.contains(mx, my));

        if click {
            if let Some(zi) = self.hover_zone {
                self.focus = Focus::Zone(zi);
                self.select_zone(pill_to_zone(zi));
                return true;
            }
            if let Some(i) = self.hover_preset {
                self.focus = Focus::Preset(i);
                self.apply_rgb(gd::PRESETS[i].1);
                return true;
            }
            if self.hover_random {
                self.focus = Focus::RandomColor;
                self.apply_random_color();
                return true;
            }
            if self.hover_restore {
                self.focus = Focus::RestorePiece;
                gd::ui_restore_selected();
                self.synced_piece = None;
                self.sync_from_selected();
                return true;
            }
            if let Some(h) = geo.wheel.ring_hue(mx, my, 8.0) {
                self.drag = Some(Drag::Ring);
                self.hue = h;
                self.apply_hsv();
                return true;
            }
            if geo.wheel.square.contains(mx, my) {
                self.drag = Some(Drag::Square);
                let (s, v) = geo.wheel.square_sv(mx, my);
                self.sat = s;
                self.val = v;
                self.apply_hsv();
                return true;
            }
        }

        if mouse_down {
            match self.drag {
                Some(Drag::Ring) => {
                    self.hue = sw::hue_at(mx - geo.wheel.cx, my - geo.wheel.cy);
                    self.apply_hsv();
                    return true;
                }
                Some(Drag::Square) => {
                    let (s, v) = geo.wheel.square_sv(mx, my);
                    self.sat = s;
                    self.val = v;
                    self.apply_hsv();
                    return true;
                }
                None => {}
            }
        }

        false
    }

    pub fn draw(&self, g: &mut Gfx, area: Rect, pad: bool) {
        let state = gd::lock();
        let found = self.target.and_then(|t| state.pieces.iter().find(|p| p.item == t).cloned());
        drop(state);
        let Some(piece) = found else {
            let msg = if self.target.is_some() { "This piece can't be dyed." } else { "Wear this piece first, then dye it." };
            g.text_in(msg, area, 18.0, Weight::Regular, MIST_DIM, Align::Center);
            return;
        };

        let cur_rgb = piece.dyed_rgb.unwrap_or(piece.base_rgb);
        let (h, s, v) = if self.synced_piece == Some((piece.slot, piece.item, piece.selected_zone)) {
            (self.hue, self.sat, self.val)
        } else {
            sw::rgb_to_hsv(cur_rgb, self.hue)
        };

        let geo = Layout::compute(area, piece.zones);
        g.rrect(area, RADIUS, SLATE);
        g.stroke(area, RADIUS, 1.0, STEEL);

        // The one piece this panel dyes
        g.rrect(geo.piece_bar, 8.0, SLATE_HI);
        g.stroke(
            geo.piece_bar,
            8.0,
            if pad && self.focus == Focus::Piece { 2.0 } else { 1.0 },
            if pad && self.focus == Focus::Piece { CHAMPAGNE } else { STEEL },
        );
        g.text_in(&piece.label, geo.piece_bar, 15.0, Weight::Semibold, IVORY, Align::Center);

        // Compact zone selector pill row (All | Zone 1 | Zone 2 | Zone 3) — shown ONLY when zones > 1
        if piece.zones > 1 {
            for (i, &r) in geo.zone_pills.iter().enumerate() {
                let active = piece.selected_zone == pill_to_zone(i);
                let hov = self.hover_zone == Some(i);
                let foc = pad && self.focus == Focus::Zone(i);
                let fill = if active {
                    CHAMPAGNE.faded(0.28)
                } else if hov || foc {
                    STEEL_HI
                } else {
                    SLATE_HI
                };
                let border = if active || foc {
                    CHAMPAGNE
                } else if hov {
                    STEEL_HI
                } else {
                    STEEL
                };
                g.rrect(r, 7.0, fill);
                g.stroke(r, 7.0, if active || foc { 1.8 } else { 1.0 }, border);
                let label = zone_pill_label(i, piece.zones);
                g.text_in(&label, r, 12.0, Weight::Semibold, if active { CHAMPAGNE_HI } else { IVORY }, Align::Center);
            }
        }

        // Villain Wear HSV spectrum colour wheel
        sw::draw_wheel(g, geo.wheel, h, s, v, true, true, false);

        // Presets
        if let Some(first) = geo.swatches.first() {
            g.text_in(
                "COLOUR PRESETS",
                Rect::new(geo.preview.x, first.y - 20.0, geo.preview.w, 16.0),
                11.0,
                Weight::Semibold,
                MIST_DIM,
                Align::Left,
            );
        }
        for (i, (_, rgb)) in gd::PRESETS.iter().enumerate() {
            let r = geo.swatches[i];
            let sel = piece.dyed_rgb == Some(*rgb);
            let hov = self.hover_preset == Some(i);
            let foc = pad && self.focus == Focus::Preset(i);
            sw::draw_swatch_chip(g, r, *rgb, sel, hov, foc, true);
        }

        // Live preview readout
        g.rrect(geo.preview, 8.0, SLATE_HI);
        g.stroke(geo.preview, 8.0, 1.0, STEEL);
        let sw_r = Rect::new(geo.preview.x + 8.0, geo.preview.y + 6.0, 44.0, 28.0);
        g.rrect(sw_r, 6.0, sw::rgb_color(cur_rgb));
        g.stroke(sw_r, 6.0, 1.2, Color::rgba(0xFFFFFF, 70));
        let zone_prefix = match piece.selected_zone {
            Some(z) if piece.zones > 1 => format!("Z{} ", z + 1),
            _ => String::new(),
        };
        let lbl = if piece.dyed_rgb.is_some() {
            format!("{zone_prefix}Dyed  {}", sw::rgb_to_hex(cur_rgb))
        } else {
            format!("{zone_prefix}Original  {}", sw::rgb_to_hex(cur_rgb))
        };
        g.text_in(&lbl, Rect::new(sw_r.right() + 12.0, geo.preview.y, geo.preview.w - 72.0, geo.preview.h), 14.0, Weight::Semibold, IVORY, Align::Left);

        // Action buttons: Random colour | Original colour
        let rnd_hl = self.hover_random || (pad && self.focus == Focus::RandomColor);
        g.rrect(geo.random_btn, 8.0, if rnd_hl { STEEL_HI } else { STEEL });
        g.stroke(geo.random_btn, 8.0, if rnd_hl { 2.0 } else { 1.0 }, if rnd_hl { CHAMPAGNE } else { STEEL_HI });
        g.text_in("Random colour", geo.random_btn, 13.0, Weight::Semibold, IVORY, Align::Center);

        let r_hl = self.hover_restore || (pad && self.focus == Focus::RestorePiece);
        g.rrect(geo.restore_btn, 8.0, if r_hl { STEEL_HI } else { STEEL });
        g.stroke(geo.restore_btn, 8.0, if r_hl { 2.0 } else { 1.0 }, if r_hl { CHAMPAGNE } else { STEEL_HI });
        g.text_in("Original colour", geo.restore_btn, 13.0, Weight::Semibold, IVORY, Align::Center);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn random_color_button_dyes_piece_to_readable_rgb() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = gd::lock();
        g.enabled = true;
        g.pieces = vec![gd::WornPieceInfo {
            slot: 1,
            item: 0x1234,
            place: 0,
            label: "T-Shirt".into(),
            route: gd::Route::Layered,
            base_rgb: [200, 200, 200],
            dyed_rgb: None,
            zones: 1,
            selected_zone: None,
        }];
        g.zone_state.clear();
        g.selected = 0;
        g.pending = None;
        drop(g);

        let area = Rect::new(0.0, 0.0, 600.0, 420.0);
        let geo = Layout::compute(area, 1);
        assert!(geo.zone_pills.is_empty(), "single-zone piece shows no zone pills");
        let mut panel = GarmentDyePanel::new();
        panel.set_target(Some(0x1234));
        let cx = geo.random_btn.x + geo.random_btn.w * 0.5;
        let cy = geo.random_btn.y + geo.random_btn.h * 0.5;
        assert!(panel.update(area, Some((cx, cy)), false, true));

        let g = gd::lock();
        let rgb = g.pieces[0].dyed_rgb.expect("random colour sets dyed_rgb");
        assert!(rgb.iter().copied().max().unwrap() >= 100, "readable brightness: {rgb:?}");
        assert!(matches!(g.pending, Some(gd::DyeAction::Set { item: 0x1234, zone: None, .. })));
    }

    #[test]
    fn zone_pills_shown_for_multi_zone_and_target_selected_zone() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = gd::lock();
        g.enabled = true;
        g.pieces = vec![gd::WornPieceInfo {
            slot: 2,
            item: 0x5678,
            place: 0,
            label: "3-Zone Jacket".into(),
            route: gd::Route::Layered,
            base_rgb: [180, 100, 80],
            dyed_rgb: None,
            zones: 3,
            selected_zone: None,
        }];
        g.zone_state = vec![gd::PieceZoneState {
            item: 0x5678,
            base_rgbs: vec![[180, 100, 80], [60, 120, 200], [40, 40, 40]],
            whole_dyed: None,
            zone_dyed: vec![None, None, None],
        }];
        g.selected = 0;
        g.pending = None;
        drop(g);

        let area = Rect::new(0.0, 0.0, 600.0, 420.0);
        let geo = Layout::compute(area, 3);
        assert_eq!(geo.zone_pills.len(), 4, "All | Zone 1 | Zone 2 | Zone 3");
        assert_eq!(zone_pill_label(0, 3), "All");
        assert_eq!(zone_pill_label(1, 3), "Zone 1");
        assert_eq!(zone_pill_label(2, 3), "Zone 2");
        assert_eq!(zone_pill_label(3, 3), "Zone 3");

        let mut panel = GarmentDyePanel::new();
        panel.set_target(Some(0x5678));

        // Click Zone 2 pill (index 2 -> zone Some(1))
        let z2 = geo.zone_pills[2];
        assert!(panel.update(area, Some((z2.x + z2.w * 0.5, z2.y + z2.h * 0.5)), false, true));
        {
            let g = gd::lock();
            assert_eq!(g.pieces[0].selected_zone, Some(1));
            assert_eq!(g.pieces[0].base_rgb, [60, 120, 200]);
        }

        // Click first preset swatch -> dyes zone Some(1)
        let sw0 = geo.swatches[0];
        assert!(panel.update(area, Some((sw0.x + sw0.w * 0.5, sw0.y + sw0.h * 0.5)), false, true));
        {
            let g = gd::lock();
            assert_eq!(
                g.pending,
                Some(gd::DyeAction::Set { slot: 2, item: 0x5678, rgb: gd::PRESETS[0].1, zone: Some(1) })
            );
        }

        // Click All pill -> resets selected_zone to None
        let z_all = geo.zone_pills[0];
        assert!(panel.update(area, Some((z_all.x + z_all.w * 0.5, z_all.y + z_all.h * 0.5)), false, true));
        assert_eq!(gd::lock().pieces[0].selected_zone, None);
    }
}
