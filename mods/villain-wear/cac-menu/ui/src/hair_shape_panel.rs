//! Hair tab's "Hair Shape" chip: 7 live strand-grooming sliders (Length, Ends curl, Curl start,
//! Volume, Wave height, Wave length, Stiffness), "Include short/base layers" toggle, Reset, and Keep.
//!
//! Grooming math credit: Hair Studio (MIT, Copyright (c) 2026 Askelad7d, <https://github.com/Heliumrich/hair-studio>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.

use cac_body_pure::hair_shape as hs;

use crate::app::Key;
use crate::canvas::Rect;
use crate::gfx::{Align, Gfx};
use crate::text::Weight;
use crate::theme::*;

/// Chip name in the Hair tab's category row (beside `"Any colour"`).
pub const CHIP: &str = "Hair Shape";

/// Height of the Hair Shape section under the search box.
pub const SECTION_H: f32 = 72.0;

const PAD: f32 = 16.0;
const TOP_H: f32 = 52.0;
const ROW_H: f32 = 46.0;
const LABEL_W: f32 = 190.0;
const VALUE_W: f32 = 110.0;
const SNAP: f32 = 0.03;

/// True while Hair Shape is enabled by config and runtime.
pub fn enabled() -> bool {
    hs::lock().enabled
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusItem {
    Slider(usize),
    IncludeBase,
    Reset,
    Keep,
}

const FOCUS_ORDER: [FocusItem; 10] = [
    FocusItem::Slider(0),
    FocusItem::Slider(1),
    FocusItem::Slider(2),
    FocusItem::Slider(3),
    FocusItem::Slider(4),
    FocusItem::Slider(5),
    FocusItem::Slider(6),
    FocusItem::IncludeBase,
    FocusItem::Reset,
    FocusItem::Keep,
];

#[derive(Default)]
pub struct HairShapePanel {
    focus: usize,
    drag: Option<usize>,
    hover_btn: Option<FocusItem>,
}

impl HairShapePanel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_drag(&mut self) {
        self.drag = None;
    }

    fn slider_rect(view: Rect, i: usize) -> Rect {
        Rect::new(view.x + PAD, view.y + TOP_H + i as f32 * ROW_H, (view.w - 2.0 * PAD).max(120.0), ROW_H)
    }

    fn track_rect(row: Rect) -> Rect {
        Rect::new(row.x + LABEL_W, row.y + 20.0, (row.w - LABEL_W - VALUE_W).max(40.0), 6.0)
    }

    fn toggle_rect(view: Rect) -> Rect {
        let y = view.y + TOP_H + hs::CTLS.len() as f32 * ROW_H + 12.0;
        Rect::new(view.x + PAD, y, (view.w - 2.0 * PAD).min(360.0), 38.0)
    }

    fn action_rects(view: Rect) -> (Rect, Rect) {
        let y = Self::toggle_rect(view).bottom() + 14.0;
        let w = ((view.w - 2.0 * PAD - 12.0) / 2.0).clamp(110.0, 220.0);
        let reset = Rect::new(view.x + PAD, y, w, 40.0);
        let keep = Rect::new(reset.right() + 12.0, y, w, 40.0);
        (reset, keep)
    }

    pub fn key(&mut self, k: Key) -> bool {
        if !enabled() {
            return false;
        }
        self.focus = self.focus.min(FOCUS_ORDER.len() - 1);
        let item = FOCUS_ORDER[self.focus];
        match k {
            Key::Up => {
                self.focus = self.focus.saturating_sub(1);
                true
            }
            Key::Down => {
                self.focus = (self.focus + 1).min(FOCUS_ORDER.len() - 1);
                true
            }
            Key::Left | Key::Right => {
                let dir = if k == Key::Right { 1.0 } else { -1.0 };
                match item {
                    FocusItem::Slider(i) => {
                        let c = hs::CTLS[i];
                        let cur = hs::shown_params(&hs::lock()).get(i);
                        let next = (cur + dir * c.step).clamp(c.lo, c.hi);
                        let snapped = if (next - c.def).abs() < c.step * 0.45 { c.def } else { next };
                        hs::ui_set(i, snapped);
                        true
                    }
                    FocusItem::Reset if k == Key::Right => {
                        self.focus = FOCUS_ORDER.len() - 1;
                        true
                    }
                    FocusItem::Keep if k == Key::Left => {
                        self.focus = FOCUS_ORDER.len() - 2;
                        true
                    }
                    _ => false,
                }
            }
            Key::Reset => {
                match item {
                    FocusItem::Slider(i) => {
                        hs::ui_reset_ctl(i);
                    }
                    _ => {
                        hs::ui_reset_all();
                    }
                }
                true
            }
            Key::Accept => match item {
                FocusItem::Slider(i) => {
                    hs::ui_reset_ctl(i);
                    true
                }
                FocusItem::IncludeBase => {
                    hs::ui_toggle_base();
                    true
                }
                FocusItem::Reset => {
                    hs::ui_reset_all();
                    true
                }
                FocusItem::Keep => {
                    hs::ui_keep();
                    true
                }
            },
            _ => false,
        }
    }

    pub fn update(&mut self, view: Rect, mouse: Option<(f32, f32)>, down: bool, click: bool) -> bool {
        if !down {
            self.drag = None;
        }
        self.hover_btn = None;
        let Some((mx, my)) = mouse else { return false };
        if !view.contains(mx, my) && self.drag.is_none() {
            return false;
        }
        let toggle = Self::toggle_rect(view);
        let (reset_r, keep_r) = Self::action_rects(view);
        if toggle.contains(mx, my) {
            self.hover_btn = Some(FocusItem::IncludeBase);
        } else if reset_r.contains(mx, my) {
            self.hover_btn = Some(FocusItem::Reset);
        } else if keep_r.contains(mx, my) {
            self.hover_btn = Some(FocusItem::Keep);
        }

        let mut used = false;
        if click && view.contains(mx, my) {
            used = true;
            if toggle.contains(mx, my) {
                hs::ui_toggle_base();
                return true;
            }
            if reset_r.contains(mx, my) {
                hs::ui_reset_all();
                return true;
            }
            if keep_r.contains(mx, my) {
                hs::ui_keep();
                return true;
            }
            for i in 0..hs::CTLS.len() {
                let row = Self::slider_rect(view, i);
                if row.contains(mx, my) {
                    let tr = Self::track_rect(row);
                    if mx >= tr.x - 14.0 && mx <= tr.right() + 14.0 {
                        self.drag = Some(i);
                        self.focus = i;
                    } else if mx > tr.right() + 14.0 {
                        hs::ui_reset_ctl(i);
                    }
                    break;
                }
            }
        }
        if let (Some(i), true) = (self.drag, down || click) {
            used = true;
            let row = Self::slider_rect(view, i);
            let tr = Self::track_rect(row);
            let t = ((mx - tr.x) / tr.w).clamp(0.0, 1.0);
            let c = hs::CTLS[i];
            let mut val = c.lo + t * (c.hi - c.lo);
            if (val - c.def).abs() <= SNAP * (c.hi - c.lo) {
                val = c.def;
            } else {
                val = ((val / c.step).round() * c.step).clamp(c.lo, c.hi);
            }
            hs::ui_set(i, val);
        }
        used
    }

    pub fn draw(&self, g: &mut Gfx, view: Rect, pad: bool) {
        let (ready, reason, params, include_base, roles, has_trial) = {
            let st = hs::lock();
            let lead = st.edit_lead.min(1);
            (
                st.enabled && st.ready && st.active_item != 0,
                st.reason.clone(),
                hs::shown_params(&st),
                st.leads[lead].include_base,
                st.active_roles,
                st.trial.is_some(),
            )
        };
        let total_pieces = roles[0] + roles[1] + roles[2];
        let header = if !ready {
            if reason.is_empty() {
                "Wear a strand hairstyle to shape Length, Ends, Volume, Waves, and Stiffness.".to_string()
            } else {
                reason
            }
        } else {
            format!(
                "Live strand shaping ({total_pieces} groom part{}; {} free, {} tied, {} short). Click value to reset; press Wear to save.",
                if total_pieces == 1 { "" } else { "s" },
                roles[0],
                roles[1],
                roles[2]
            )
        };
        g.text(
            &header,
            view.x + PAD,
            view.y + 14.0,
            T_CAPTION + 1.0,
            Weight::Regular,
            if ready { MIST_DIM } else { WARNING },
        );

        let focus = pad.then(|| FOCUS_ORDER[self.focus.min(FOCUS_ORDER.len() - 1)]);
        for (i, c) in hs::CTLS.iter().enumerate() {
            let row = Self::slider_rect(view, i);
            let tr = Self::track_rect(row);
            let val = params.get(i);
            let t = ((val - c.lo) / (c.hi - c.lo)).clamp(0.0, 1.0);
            let mark = ((c.def - c.lo) / (c.hi - c.lo)).clamp(0.0, 1.0);
            let changed = (val - c.def).abs() > c.step * 0.25;

            g.text(c.label, row.x, row.y + 12.0, T_BODY, Weight::Regular, if ready { MIST } else { MIST_DIM });
            g.rrect(tr, 3.0, STEEL.faded(0.7));
            g.rrect(Rect::new(tr.x + tr.w * mark - 1.0, tr.y - 6.0, 2.0, 18.0), 1.0, MIST_DIM);
            if changed && ready {
                let (a, b) = (tr.x + tr.w * mark.min(t), tr.x + tr.w * mark.max(t));
                g.rrect(Rect::new(a, tr.y, (b - a).max(2.0), tr.h), 3.0, CHAMPAGNE.faded(0.8));
            }
            let knob = if !ready {
                STEEL_HI
            } else if self.drag == Some(i) {
                CHAMPAGNE_HI
            } else if changed {
                CHAMPAGNE
            } else {
                MIST
            };
            g.circle(tr.x + tr.w * t, tr.y + 3.0, 9.0, knob);
            let vr = Rect::new(row.right() - VALUE_W + 8.0, row.y, VALUE_W - 8.0, ROW_H);
            g.text_in(
                &hs::format_value(i, val),
                vr,
                T_BODY,
                Weight::Regular,
                if changed { IVORY } else { MIST_DIM },
                Align::Right,
            );
            if focus == Some(FocusItem::Slider(i)) {
                g.stroke(row.inset(-2.0), RADIUS, 2.5, CHAMPAGNE_HI);
            }
        }

        let toggle = Self::toggle_rect(view);
        let toggle_fill = if include_base {
            CHAMPAGNE.faded(0.25)
        } else if self.hover_btn == Some(FocusItem::IncludeBase) {
            STEEL_HI
        } else {
            STEEL
        };
        g.rrect(toggle, RADIUS, toggle_fill);
        if include_base {
            g.stroke(toggle, RADIUS, 1.5, CHAMPAGNE);
        }
        let toggle_lbl = if include_base {
            "Short & base layers: Included"
        } else {
            "Short & base layers: Auto (free strands)"
        };
        g.text_in(toggle_lbl, toggle, T_BODY - 2.0, Weight::Regular, if include_base { IVORY } else { MIST }, Align::Center);
        if focus == Some(FocusItem::IncludeBase) {
            g.stroke(toggle.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }

        let (reset_r, keep_r) = Self::action_rects(view);
        g.rrect(reset_r, RADIUS, if self.hover_btn == Some(FocusItem::Reset) { STEEL_HI } else { STEEL });
        g.text_in("Reset hair", reset_r, T_BODY, Weight::Semibold, if ready { IVORY } else { MIST_DIM }, Align::Center);
        if focus == Some(FocusItem::Reset) {
            g.stroke(reset_r.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }

        let keep_fill = if has_trial && ready {
            CHAMPAGNE
        } else if self.hover_btn == Some(FocusItem::Keep) {
            STEEL_HI
        } else {
            STEEL
        };
        g.rrect(keep_r, RADIUS, keep_fill);
        g.text_in(
            "Keep",
            keep_r,
            T_BODY,
            Weight::Semibold,
            if has_trial && ready { GRAPHITE } else if ready { IVORY } else { MIST_DIM },
            Align::Center,
        );
        if focus == Some(FocusItem::Keep) {
            g.stroke(keep_r.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_keys_keep_and_reset_update_shared_state() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut st = hs::lock();
            *st = hs::HairShapeShared::default();
            st.enabled = true;
            st.ready = true;
            st.active_item = 0xCAFE_BABE;
            st.active_roles = [2, 0, 1];
        }
        let mut panel = HairShapePanel::new();
        assert!(panel.key(Key::Right));
        assert!((hs::shown_params(&hs::lock()).length - 1.05).abs() < 1e-4);
        assert!(hs::ui_keep());
        assert_eq!(hs::lock().leads[0].kept.get(&0xCAFE_BABE).map(|p| (p.length * 100.0).round() as i32), Some(105));
        assert!(hs::commit_wear(0));
        assert_eq!(hs::lock().leads[0].worn.get(&0xCAFE_BABE).map(|p| (p.length * 100.0).round() as i32), Some(105));
        assert!(hs::ui_reset_all());
        assert!(!hs::shown_params(&hs::lock()).any());
        // Revert unworn restores worn (105%)
        assert!(hs::revert_unworn_all());
        assert!((hs::shown_params(&hs::lock()).length - 1.05).abs() < 1e-4);
        *hs::lock() = hs::HairShapeShared::default();
    }
}
