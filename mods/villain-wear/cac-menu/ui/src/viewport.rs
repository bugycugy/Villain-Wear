//! The centre of the screen. In the game this area is left clear: the character on it is the game's own.
//! The prototype draws a stand-in mannequin that wears whatever the backend's `actual` list says, so the
//! try-on (a piece appearing, the old one staying until the new one is ready) is visible without a game.

use cac_core::camera::{FramingPreset, StudioLighting};
use cac_core::{Piece, TryOnStatus};

use crate::app::App;
use crate::camera_ui;
use crate::canvas::{Color, Rect};
use crate::gfx::{Align, Gfx};
use crate::icons::{category_icon, Icon};
use crate::models::colour_of;
use crate::text::Weight;
use crate::theme::*;

/// Height of the compact 1-row floating Studio Bar (design units; 38 px at 1440p).
pub const STUDIO_BAR_H: f32 = 38.0;
/// Minimum stage width (`geo.centre.w`) required to show the Studio Bar without clipping.
pub const STUDIO_BAR_MIN_W: f32 = 480.0;
/// Minimum stage height (`geo.centre.h`) required to keep the Studio Bar clear of the top name pill.
pub const STUDIO_BAR_MIN_H: f32 = 180.0;

const STUDIO_BAR_MARGIN_BOTTOM: f32 = 12.0;
const STUDIO_BAR_PAD_X: f32 = 6.0;
const STUDIO_BAR_PAD_Y: f32 = 4.0;
const STUDIO_BAR_PILL_GAP: f32 = 4.0;
const STUDIO_BAR_DIVIDER_W: f32 = 13.0;
const STUDIO_BAR_STEPPER_W: f32 = 24.0;
const STUDIO_BAR_LIGHT_LABEL_W: f32 = 178.0;
const STUDIO_BAR_FONT: f32 = 14.5;

const STUDIO_BAR_CAMERAS: [(StudioBarAction, &'static str, f32); 4] = [
    (StudioBarAction::Camera(FramingPreset::FullBody, false), "Full", 46.0),
    (StudioBarAction::Camera(FramingPreset::Face, false), "Face", 50.0),
    (StudioBarAction::Camera(FramingPreset::FullBody, true), "Back", 50.0),
    (StudioBarAction::Camera(FramingPreset::Lower, false), "Lower", 58.0),
];

/// Action returned by the compact floating Studio Bar at the bottom-center of `geo.centre`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StudioBarAction {
    /// Camera preset pill (`Full`, `Face`, `Back` with `back = true`, `Lower`).
    Camera(FramingPreset, bool /* back */),
    /// Cycle to the next [`StudioLighting`] preset (`>` or label click).
    LightingNext,
    /// Cycle to the previous [`StudioLighting`] preset (`<`).
    LightingPrev,
}

/// Active camera & lighting state rendered by the Studio Bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StudioBarState {
    pub framing: FramingPreset,
    pub back: bool,
    pub lighting: StudioLighting,
}

impl Default for StudioBarState {
    fn default() -> Self {
        StudioBarState { framing: FramingPreset::FullBody, back: false, lighting: StudioLighting::default() }
    }
}

/// Computed design-unit geometry of the 1-row floating Studio Bar.
#[derive(Clone, Debug, PartialEq)]
pub struct StudioBarLayout {
    pub bar: Rect,
    pub camera_pills: [(StudioBarAction, &'static str, Rect); 4],
    pub divider_x: f32,
    pub light_pill: Rect,
    pub light_prev: Rect,
    pub light_label: Rect,
    pub light_next: Rect,
}

impl StudioBarLayout {
    /// Hit-tests a design-unit point against the Studio Bar pills and lighting steppers.
    pub fn hit(&self, x: f32, y: f32) -> Option<StudioBarAction> {
        if !self.bar.contains(x, y) {
            return None;
        }
        for (action, _, rect) in &self.camera_pills {
            if rect.contains(x, y) {
                return Some(*action);
            }
        }
        if self.light_prev.contains(x, y) {
            return Some(StudioBarAction::LightingPrev);
        }
        if self.light_next.contains(x, y) || self.light_label.contains(x, y) {
            return Some(StudioBarAction::LightingNext);
        }
        None
    }
}

/// Computes the bottom-center floating Studio Bar layout inside `centre`.
/// Returns `None` (auto-hidden) when `dock_open` is true or `centre` is too narrow/short to fit cleanly.
pub fn studio_bar_layout(centre: Rect, dock_open: bool) -> Option<StudioBarLayout> {
    if dock_open
        || !centre.x.is_finite()
        || !centre.y.is_finite()
        || !centre.w.is_finite()
        || !centre.h.is_finite()
        || centre.w < STUDIO_BAR_MIN_W
        || centre.h < STUDIO_BAR_MIN_H
    {
        return None;
    }
    let cam_w: f32 = STUDIO_BAR_CAMERAS.iter().map(|(_, _, w)| *w).sum::<f32>()
        + STUDIO_BAR_PILL_GAP * (STUDIO_BAR_CAMERAS.len() as f32 - 1.0);
    let light_w = STUDIO_BAR_STEPPER_W + STUDIO_BAR_LIGHT_LABEL_W + STUDIO_BAR_STEPPER_W;
    let bar_w = STUDIO_BAR_PAD_X * 2.0 + cam_w + STUDIO_BAR_DIVIDER_W + light_w;
    if bar_w > centre.w {
        return None;
    }
    let bar_x = centre.x + (centre.w - bar_w) * 0.5;
    let bar_y = (centre.bottom() - STUDIO_BAR_H - STUDIO_BAR_MARGIN_BOTTOM).max(centre.y);
    let bar = Rect::new(bar_x, bar_y, bar_w, STUDIO_BAR_H);

    let pill_y = bar.y + STUDIO_BAR_PAD_Y;
    let pill_h = STUDIO_BAR_H - STUDIO_BAR_PAD_Y * 2.0;
    let mut x = bar.x + STUDIO_BAR_PAD_X;
    let mut pills = [
        (StudioBarAction::Camera(FramingPreset::FullBody, false), "", Rect::default()),
        (StudioBarAction::Camera(FramingPreset::Face, false), "", Rect::default()),
        (StudioBarAction::Camera(FramingPreset::FullBody, true), "", Rect::default()),
        (StudioBarAction::Camera(FramingPreset::Lower, false), "", Rect::default()),
    ];
    for (i, (action, label, w)) in STUDIO_BAR_CAMERAS.iter().enumerate() {
        pills[i] = (*action, *label, Rect::new(x, pill_y, *w, pill_h));
        x += *w;
        if i + 1 < STUDIO_BAR_CAMERAS.len() {
            x += STUDIO_BAR_PILL_GAP;
        }
    }
    let divider_x = x + STUDIO_BAR_DIVIDER_W * 0.5;
    x += STUDIO_BAR_DIVIDER_W;

    let light_pill = Rect::new(x, pill_y, light_w, pill_h);
    let light_prev = Rect::new(x, pill_y, STUDIO_BAR_STEPPER_W, pill_h);
    let light_label = Rect::new(light_prev.right(), pill_y, STUDIO_BAR_LIGHT_LABEL_W, pill_h);
    let light_next = Rect::new(light_label.right(), pill_y, STUDIO_BAR_STEPPER_W, pill_h);

    Some(StudioBarLayout { bar, camera_pills: pills, divider_x, light_pill, light_prev, light_label, light_next })
}

/// Convenience one-shot hit test for the Studio Bar in design units.
pub fn studio_bar_hit(centre: Rect, dock_open: bool, x: f32, y: f32) -> Option<StudioBarAction> {
    studio_bar_layout(centre, dock_open)?.hit(x, y)
}

/// Renders the compact 1-row `38 px` floating Studio Bar (`SLATE.with_alpha(205)`).
pub fn draw_studio_bar(g: &mut Gfx, layout: &StudioBarLayout, state: StudioBarState, hover: Option<StudioBarAction>) {
    let outer_rad = layout.bar.h * 0.5;
    let pill_rad = layout.light_pill.h * 0.5;
    g.rrect(layout.bar, outer_rad, SLATE.with_alpha(205));
    g.stroke(layout.bar, outer_rad, 1.0, STEEL_HI.with_alpha(150));

    let active_cam = StudioBarAction::Camera(state.framing, state.back);
    for (action, label, rect) in &layout.camera_pills {
        let active = *action == active_cam;
        let hov = hover == Some(*action);
        let (fill, fg) = if active {
            (Some(CHAMPAGNE.faded(0.24)), CHAMPAGNE_HI)
        } else if hov {
            (Some(STEEL_HI.with_alpha(220)), IVORY)
        } else {
            (None, MIST)
        };
        if let Some(bg) = fill {
            g.rrect(*rect, pill_rad, bg);
        }
        if active {
            g.stroke(*rect, pill_rad, 1.2, CHAMPAGNE);
        } else if hov {
            g.stroke(*rect, pill_rad, 1.0, CHAMPAGNE.faded(0.45));
        }
        g.text_in(label, *rect, STUDIO_BAR_FONT, Weight::Semibold, fg, Align::Center);
    }

    g.line(layout.divider_x, layout.bar.y + 8.0, layout.divider_x, layout.bar.bottom() - 8.0, 1.2, STEEL_HI.with_alpha(165));

    let light_hov = matches!(hover, Some(StudioBarAction::LightingPrev | StudioBarAction::LightingNext));
    g.rrect(layout.light_pill, pill_rad, GRAPHITE.with_alpha(135));
    g.stroke(
        layout.light_pill,
        pill_rad,
        1.0,
        if light_hov { CHAMPAGNE.faded(0.55) } else { STEEL.with_alpha(190) },
    );

    let prev_hov = hover == Some(StudioBarAction::LightingPrev);
    if prev_hov {
        g.rrect(layout.light_prev, pill_rad, STEEL_HI.with_alpha(210));
    }
    g.text_in("<", layout.light_prev, STUDIO_BAR_FONT, Weight::Semibold, if prev_hov { CHAMPAGNE_HI } else { MIST }, Align::Center);

    let light_text = format!("Light: {}", state.lighting.label());
    let label_fg = if state.lighting == StudioLighting::World { MIST } else { IVORY };
    g.text_in(&light_text, layout.light_label, STUDIO_BAR_FONT, Weight::Semibold, label_fg, Align::Center);

    let next_hov = hover == Some(StudioBarAction::LightingNext);
    if next_hov {
        g.rrect(layout.light_next, pill_rad, STEEL_HI.with_alpha(210));
    }
    g.text_in(">", layout.light_next, STUDIO_BAR_FONT, Weight::Semibold, if next_hov { CHAMPAGNE_HI } else { MIST }, Align::Center);
}

/// Computes and draws the Studio Bar in one step if visible for `(centre, dock_open)`.
pub fn draw_studio_bar_in(
    g: &mut Gfx,
    centre: Rect,
    dock_open: bool,
    state: StudioBarState,
    hover: Option<StudioBarAction>,
) -> Option<StudioBarLayout> {
    let layout = studio_bar_layout(centre, dock_open)?;
    draw_studio_bar(g, &layout, state, hover);
    Some(layout)
}

/// A shape of the mannequin, in units of its height; x is measured from the centre line.
#[derive(Clone, Copy)]
enum Part {
    /// x, y, w, h, radius
    Rr(f32, f32, f32, f32, f32),
    /// a thick line with round ends: x0, y0, x1, y1, width
    Cap(f32, f32, f32, f32, f32),
}

use Part::{Cap, Rr};

fn mirrored(parts: &[Part]) -> Vec<Part> {
    let mut out = parts.to_vec();
    for p in parts {
        out.push(match *p {
            Rr(x, y, w, h, r) => Rr(-x - w, y, w, h, r),
            Cap(x0, y0, x1, y1, w) => Cap(-x0, y0, -x1, y1, w),
        });
    }
    out
}

fn body_parts() -> Vec<Part> {
    let mut v = vec![
        Cap(0.0, 0.072, 0.0, 0.072, 0.108),
        Cap(0.0, 0.128, 0.0, 0.152, 0.042),
        Rr(-0.106, 0.152, 0.212, 0.240, 0.062),
        Rr(-0.098, 0.372, 0.196, 0.080, 0.036),
    ];
    v.extend(mirrored(&[
        Cap(-0.136, 0.192, -0.152, 0.340, 0.048),
        Cap(-0.152, 0.340, -0.160, 0.452, 0.042),
        Cap(-0.160, 0.470, -0.162, 0.482, 0.040),
        Cap(-0.052, 0.440, -0.058, 0.640, 0.090),
        Cap(-0.058, 0.640, -0.060, 0.842, 0.068),
        Cap(-0.062, 0.872, -0.036, 0.872, 0.040),
    ]));
    v
}

fn region(i: Icon) -> Vec<Part> {
    match i {
        Icon::Hat => vec![Rr(-0.064, 0.012, 0.128, 0.044, 0.024), Rr(-0.084, 0.050, 0.168, 0.012, 0.006)],
        Icon::Hair => {
            let mut v = vec![Rr(-0.066, 0.010, 0.132, 0.080, 0.040)];
            v.extend(mirrored(&[Cap(-0.060, 0.066, -0.064, 0.150, 0.030)]));
            v
        }
        Icon::Glasses => vec![Rr(-0.054, 0.066, 0.108, 0.018, 0.008)],
        Icon::Mask => vec![Rr(-0.050, 0.088, 0.100, 0.038, 0.016)],
        Icon::Shirt | Icon::Jacket => {
            let mut v = vec![Rr(-0.113, 0.150, 0.226, 0.258, 0.064)];
            v.extend(mirrored(&[Cap(-0.136, 0.192, -0.150, 0.330, 0.056)]));
            if i == Icon::Jacket {
                v.extend(mirrored(&[Cap(-0.150, 0.330, -0.158, 0.440, 0.050)]));
            }
            v
        }
        Icon::Dress => {
            let mut v = vec![Rr(-0.113, 0.150, 0.226, 0.240, 0.064), Rr(-0.128, 0.372, 0.256, 0.280, 0.050)];
            v.extend(mirrored(&[Cap(-0.136, 0.192, -0.150, 0.300, 0.050)]));
            v
        }
        Icon::Pants => {
            let mut v = vec![Rr(-0.104, 0.366, 0.208, 0.098, 0.040)];
            v.extend(mirrored(&[Cap(-0.052, 0.440, -0.058, 0.640, 0.098), Cap(-0.058, 0.640, -0.060, 0.830, 0.076)]));
            v
        }
        Icon::Skirt => vec![Rr(-0.128, 0.372, 0.256, 0.190, 0.050)],
        Icon::Shoe => mirrored(&[Cap(-0.064, 0.870, -0.034, 0.870, 0.046)]),
        Icon::Watch => mirrored(&[Cap(-0.160, 0.440, -0.161, 0.452, 0.046)]),
        Icon::Necklace => vec![Rr(-0.044, 0.150, 0.088, 0.018, 0.009)],
        Icon::Tattoo => vec![Cap(-0.141, 0.250, -0.146, 0.290, 0.026)],
        _ => vec![],
    }
}

fn draw_part(g: &mut Gfx, cx: f32, top: f32, ph: f32, p: Part, grow: f32, c: Color) {
    match p {
        Rr(x, y, w, h, r) => g.rrect(Rect::new(cx + x * ph - grow, top + y * ph - grow, w * ph + 2.0 * grow, h * ph + 2.0 * grow), r * ph + grow, c),
        Cap(x0, y0, x1, y1, w) => {
            let wd = w * ph + 2.0 * grow;
            if (x0 - x1).abs() < 1e-5 && (y0 - y1).abs() < 1e-5 {
                g.circle(cx + x0 * ph, top + y0 * ph, wd / 2.0, c);
            } else {
                g.line(cx + x0 * ph, top + y0 * ph, cx + x1 * ph, top + y1 * ph, wd, c);
            }
        }
    }
}

fn outline_part(g: &mut Gfx, cx: f32, top: f32, ph: f32, p: Part, phase: f32, c: Color) {
    let (x, y, w, h, r) = match p {
        Rr(x, y, w, h, r) => (cx + x * ph, top + y * ph, w * ph, h * ph, r * ph),
        Cap(x0, y0, x1, y1, wd) => {
            let (ax, ay, bx, by) = (cx + x0 * ph, top + y0 * ph, cx + x1 * ph, top + y1 * ph);
            let t = wd * ph / 2.0;
            (ax.min(bx) - t, ay.min(by) - t, (ax - bx).abs() + 2.0 * t, (ay - by).abs() + 2.0 * t, t)
        }
    };
    g.dashed(Rect::new(x - 5.0, y - 5.0, w + 10.0, h + 10.0), r + 5.0, 2.5, 9.0, 6.0, phase, c);
}

impl App {
    /// (icon, colour, piece) of every catalog piece in the game's worn list.
    fn worn_look(&self) -> (Vec<(Icon, Color, Piece)>, Option<Color>) {
        let cat = self.backend.catalog();
        let mut v = Vec::new();
        let mut hair_tint = None;
        for p in &self.view.actual {
            let Some(it) = cat.get(p.item) else { continue };
            let label = it.variant.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| it.name.clone());
            if it.category == "Hair Color" {
                hair_tint = Some(colour_of(&it.name));
                continue;
            }
            v.push((category_icon(&it.category), colour_of(&label), *p));
        }
        (v, hair_tint)
    }

    /// Layout of the compact 1-row floating Studio Bar at the bottom-center of `geo.centre`,
    /// auto-hidden when the stage is narrow, the studio panel dock is open, or the legacy camera widget is active.
    pub fn studio_bar_layout(&self) -> Option<StudioBarLayout> {
        if self.camera_widget_shown {
            return None;
        }
        studio_bar_layout(self.geo.centre, self.dock_open())
    }

    pub(crate) fn draw_viewport(&self, g: &mut Gfx) {
        if !self.overlay {
            self.draw_stage(g);
        }
        self.draw_face_sculpt_dots(g);
        self.draw_stage_labels(g);
    }

    /// Projected Sims 4 direct-sculpt reticle/badge (Zones mode) or vertex handle dots (Freeform mode) over the 3D face.
    fn draw_face_sculpt_dots(&self, g: &mut Gfx) {
        if self.face_sculpt_rect_px().is_none() {
            return;
        }
        let (guide, dots) = {
            let s = cac_body_pure::face::lock();
            if !s.sculpt_on {
                return;
            }
            (s.sculpt_guide, s.sculpt_dots.clone())
        };
        let inv_s = 1.0 / g.s.max(0.01);
        let (w, h) = (g.cv.w as f32 * inv_s, g.cv.h as f32 * inv_s);

        if let Some(guide) = guide {
            let (x, y) = (guide.sx * w, guide.sy * h);
            let ring_col = if guide.dragging { CHAMPAGNE_HI } else { IVORY.faded(0.92) };
            let r = if guide.dragging { 12.0 } else { 10.0 };
            if guide.dragging {
                g.circle(x, y, r, CHAMPAGNE.faded(0.32));
            } else {
                g.circle(x, y, r, Color::rgba(0x000000, 60));
            }
            g.ring(x, y, r, 2.2, ring_col);
            // Directional Sims 4 drag arrows around the reticle.
            let arm = r + 5.0;
            let tip = arm + 8.0;
            let head = 4.0;
            if guide.dirs & 1 != 0 {
                // Left arrow
                g.line(x - arm, y, x - tip, y, 2.0, ring_col);
                g.line(x - tip, y, x - tip + head, y - head, 2.0, ring_col);
                g.line(x - tip, y, x - tip + head, y + head, 2.0, ring_col);
                // Right arrow
                g.line(x + arm, y, x + tip, y, 2.0, ring_col);
                g.line(x + tip, y, x + tip - head, y - head, 2.0, ring_col);
                g.line(x + tip, y, x + tip - head, y + head, 2.0, ring_col);
            }
            if guide.dirs & 2 != 0 {
                // Up arrow
                g.line(x, y - arm, x, y - tip, 2.0, ring_col);
                g.line(x, y - tip, x - head, y - tip + head, 2.0, ring_col);
                g.line(x, y - tip, x + head, y - tip + head, 2.0, ring_col);
                // Down arrow
                g.line(x, y + arm, x, y + tip, 2.0, ring_col);
                g.line(x, y + tip, x - head, y + tip - head, 2.0, ring_col);
                g.line(x, y + tip, x + head, y + tip - head, 2.0, ring_col);
            }
            // Floating zone badge above the reticle.
            let sub = guide.readout_str();
            let view_tag = if guide.profile { " (Profile)" } else { "" };
            let label = if guide.dragging && !sub.is_empty() {
                format!("{}{view_tag}  •  {sub}", guide.zone)
            } else {
                format!("{}{view_tag}  •  {}", guide.zone, guide.axes)
            };
            let badge_w = (label.len() as f32 * 8.2 + 28.0).clamp(160.0, 420.0);
            let badge_h = 30.0;
            let bx = (x - badge_w * 0.5).clamp(16.0, (w - badge_w - 16.0).max(16.0));
            let by = (y - tip - badge_h - 10.0).max(16.0);
            let badge = Rect::new(bx, by, badge_w, badge_h);
            g.rrect(badge, 15.0, Color::rgba(0x11151B, 215));
            g.stroke(badge, 15.0, 1.2, if guide.dragging { CHAMPAGNE } else { STEEL_HI });
            g.text_in(&label, badge, T_BODY - 2.0, Weight::Semibold, if guide.dragging { CHAMPAGNE_HI } else { IVORY }, Align::Center);
            return;
        }

        for d in dots {
            let (x, y) = (d.sx * w, d.sy * h);
            match d.kind {
                1 => {
                    g.circle(x, y, 8.0, CHAMPAGNE_HI.faded(0.50));
                    g.ring(x, y, 8.0, 2.5, IVORY);
                }
                2 => {
                    g.ring(x, y, 7.0, 2.0, IVORY.faded(0.90));
                }
                _ => {
                    g.circle(x, y, 6.0, CHAMPAGNE.faded(0.45));
                    g.ring(x, y, 6.0, 2.0, CHAMPAGNE);
                }
            }
        }
    }

    /// The stand-in figure on its backdrop (prototype only: in the game the centre stays clear).
    fn draw_stage(&self, g: &mut Gfx) {
        let c = self.geo.centre;
        // the backdrop behind the character is part of the cached base layer (`draw_base`)
        let cx = c.x + c.w / 2.0;
        let ph = (c.h - 330.0).min(c.w * 1.25);
        let top = c.y + 112.0;
        g.shadow(Rect::new(cx - 0.20 * ph, top + 0.915 * ph, 0.40 * ph, 0.012 * ph), 0.006 * ph, 60.0, 0.0, Color::rgba(0x000000, 190));
        let skin = Color::rgb(0x5A6574);
        for p in body_parts() {
            draw_part(g, cx, top, ph, p, 0.0, skin);
        }
        // what the game says is worn, over the body
        let (worn, hair_tint) = self.worn_look();
        for (icon, col, _) in &worn {
            let col = if *icon == Icon::Hair { hair_tint.unwrap_or(*col) } else { *col };
            for p in region(*icon) {
                draw_part(g, cx, top, ph, p, 0.0, col);
            }
        }
        // the trial: a dashed outline around the region while it is loading or shown
        let pulse = 0.55 + 0.45 * ((self.now as f32 / 380.0).sin() * 0.5 + 0.5);
        if let TryOnStatus::Previewing(p) | TryOnStatus::Loading(p) = &self.view.status {
            if let Some(it) = self.backend.catalog().get(p.item) {
                let icon = if it.category == "Hair Color" { Icon::Hair } else { category_icon(&it.category) };
                for part in region(icon) {
                    outline_part(g, cx, top, ph, part, (self.now as f32 / 40.0) % 15.0, CHAMPAGNE.faded(pulse));
                }
            }
        }
        // above the camera rows (three of them in a narrow stage), whether or not they are shown
        let cam_top = camera_ui::layout(self.camera_area()).buttons.iter().map(|(_, r)| r.y).fold(c.bottom(), f32::min);
        let cap_y = (c.bottom() - 190.0).min(cam_top - 34.0);
        g.text_in("Stand-in figure. In the game, your own character appears here.", Rect::new(c.x + 12.0, cap_y, c.w - 24.0, 24.0), T_CAPTION, Weight::Regular, MIST_DIM, Align::Center);
    }

    /// Name, state pill and the camera row: drawn over the game's own character in the overlay.
    fn draw_stage_labels(&self, g: &mut Gfx) {
        let c = self.geo.centre;
        let cx = c.x + c.w / 2.0;
        let ro = self.presenter.readout();
        let name = if ro.model_key == ro.protagonist.key() { ro.protagonist.name().to_string() } else { format!("{} (model {:#x})", ro.protagonist.name(), ro.model_key) };
        let name = name.as_str();
        if self.overlay {
            let w = g.text_w(name, T_SECTION, Weight::Semibold) + 40.0;
            g.rrect(Rect::new(cx - w / 2.0, c.y + 16.0, w, 40.0), 20.0, SLATE.with_alpha(190));
        }
        g.text_in(name, Rect::new(c.x, c.y + 20.0, c.w, 32.0), T_SECTION, Weight::Semibold, IVORY, Align::Center);
        // BEFORE / TRYING ON: which look the figure shows right now
        let pill = match &self.view.status {
            TryOnStatus::Peeking => Some(("BEFORE", STEEL_HI, IVORY)),
            TryOnStatus::Previewing(p) if self.wearing_item(p.item) => None,
            TryOnStatus::Previewing(_) => Some(("TRYING ON", CHAMPAGNE.faded(0.22), CHAMPAGNE_HI)),
            TryOnStatus::Loading(_) | TryOnStatus::Waiting(_) => Some(("LOADING", CHAMPAGNE.faded(0.12), CHAMPAGNE)),
            TryOnStatus::Restoring | TryOnStatus::Verifying => Some(("CHECKING YOUR LOOK", STEEL, MIST)),
            _ => None,
        };
        let wearing = self.character_wear_label();
        let pill = match (pill, &wearing) {
            (None, Some(t)) => Some((t.as_str(), CHAMPAGNE, GRAPHITE)),
            (p, _) => p,
        };
        if let Some((text, fill, fg)) = pill {
            let w = g.text_w(text, T_CAPTION, Weight::Semibold) + 36.0;
            let r = Rect::new(cx - w / 2.0, c.y + 58.0, w, 34.0);
            g.rrect(r, 17.0, fill);
            g.text_in(text, r, T_CAPTION, Weight::Semibold, fg, Align::Center);
        }
        // camera widget: live only while the studio is Active, otherwise locked with its reason. The widget is not
        // drawn (nor hit) while the studio panel is open (the panel is docked to the right and owns the input).
        if self.camera_widget_shown && !self.dock_open() {
            let l = camera_ui::layout(self.camera_area());
            let w = self.camera_widget();
            let hover = if let crate::app::Hit::Cam(a) = self.hit { Some(a) } else { None };
            camera_ui::draw_with(g, &l, &w, hover, self.camera_focus(), &self.camera_hint_text(), self.overlay);
            if w.is_ready() && self.studio_active() {
                // what the camera was asked to do (read from the presenter), and whether the game confirmed it
                let text = camera_ui::readout_text_applied(&ro, self.camera_applied());
                if let Some((_, first)) = l.buttons.first() {
                    let tw = g.text_w(&text, T_CAPTION, Weight::Regular) + 28.0;
                    let r = Rect::new(cx - tw / 2.0, first.y - 36.0, tw, 28.0);
                    if self.overlay {
                        g.rrect(r, 14.0, SLATE.with_alpha(190));
                    }
                    g.text_in(&text, r, T_CAPTION, Weight::Regular, MIST, Align::Center);
                }
            }
        } else if !self.camera_widget_shown && !self.dock_open() {
            let hover = if let crate::app::Hit::StudioBar(a) = self.hit { Some(a) } else { None };
            draw_studio_bar_in(g, self.geo.centre, self.dock_open(), self.studio_bar_state, hover);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::gfx::{take_text_trace, trace_text};
    use crate::text::Text;

    /// Computes `geo.centre` exactly like `App::compute_geo` for a backbuffer `(px_w, px_h)` at auto UI scale.
    fn stage_centre_for(px_w: u32, px_h: u32) -> (f32, Rect) {
        let ui_scale = auto_ui_scale(px_h);
        let (s, w, h) = fit(px_w, px_h, ui_scale);
        let body_h = h - TOP_BAR_H - STATUS_H;
        let (sx, sw) = shell_bounds(w, h);
        let rail_w = if sw - RAIL_W - PANEL_W < RAIL_COMPACT_BELOW { RAIL_W_COMPACT } else { RAIL_W };
        let pw = panel_w(sw, rail_w);
        (s, Rect::new(sx + rail_w, TOP_BAR_H, sw - rail_w - pw, body_h))
    }

    fn center_of(r: Rect) -> (f32, f32) {
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    #[test]
    fn studio_bar_non_clipping_and_centered_across_narrow_800x600_and_wide_2560x1440() {
        let tx = Text::embedded().expect("embedded font");
        for (label, centre) in [
            ("800x600 auto", stage_centre_for(800, 600).1),
            ("800x600 raw", Rect::new(0.0, 0.0, 800.0, 600.0)),
            ("min stage 480", Rect::new(96.0, 80.0, STUDIO_BAR_MIN_W, 800.0)),
            ("1920x1080 auto", stage_centre_for(1920, 1080).1),
            ("2560x1440 auto", stage_centre_for(2560, 1440).1),
            ("2560x1440 raw", Rect::new(0.0, 0.0, 2560.0, 1440.0)),
        ] {
            let l = studio_bar_layout(centre, false).unwrap_or_else(|| panic!("{label}: expected bar visible for {centre:?}"));
            assert_eq!(l.bar.h, STUDIO_BAR_H, "{label}: bar height must be 38");
            // Strictly inside `centre` and horizontally centered.
            assert!(l.bar.x >= centre.x - 0.01 && l.bar.right() <= centre.right() + 0.01, "{label}: horizontal clip");
            assert!(l.bar.y >= centre.y - 0.01 && l.bar.bottom() <= centre.bottom() + 0.01, "{label}: vertical clip");
            let centre_mid = centre.x + centre.w * 0.5;
            let bar_mid = l.bar.x + l.bar.w * 0.5;
            assert!((bar_mid - centre_mid).abs() < 0.01, "{label}: not horizontally centered");

            // All interactive rects fit inside `bar` without overlapping one another.
            let mut rects: Vec<Rect> = l.camera_pills.iter().map(|(_, _, r)| *r).collect();
            rects.push(l.light_prev);
            rects.push(l.light_label);
            rects.push(l.light_next);
            for (i, r) in rects.iter().enumerate() {
                assert!(r.x >= l.bar.x && r.right() <= l.bar.right(), "{label}: child {i} x clip");
                assert!(r.y >= l.bar.y && r.bottom() <= l.bar.bottom(), "{label}: child {i} y clip");
                for o in &rects[i + 1..] {
                    let ov = r.intersect(o);
                    assert_eq!(ov.w * ov.h, 0.0, "{label}: child rects overlap");
                }
            }

            // Every camera pill label and every lighting preset label fits with zero truncation.
            for (_, text, r) in &l.camera_pills {
                let tw = tx.measure(text, Weight::Semibold, STUDIO_BAR_FONT);
                assert!(tw + 6.0 <= r.w, "{label}: {text:?} width {tw} exceeds pill width {}", r.w);
            }
            for preset in StudioLighting::ALL {
                let text = format!("Light: {}", preset.label());
                let tw = tx.measure(&text, Weight::Semibold, STUDIO_BAR_FONT);
                assert!(tw + 6.0 <= l.light_label.w, "{label}: {text:?} width {tw} exceeds label width {}", l.light_label.w);
            }
        }
    }

    #[test]
    fn studio_bar_hit_testing_covers_all_pills_and_steppers() {
        for (_, centre) in [stage_centre_for(800, 600), stage_centre_for(2560, 1440)] {
            let l = studio_bar_layout(centre, false).expect("visible");
            let expected = [
                StudioBarAction::Camera(FramingPreset::FullBody, false),
                StudioBarAction::Camera(FramingPreset::Face, false),
                StudioBarAction::Camera(FramingPreset::FullBody, true),
                StudioBarAction::Camera(FramingPreset::Lower, false),
            ];
            for ((action, _, r), want) in l.camera_pills.iter().zip(expected) {
                assert_eq!(*action, want);
                let (cx, cy) = center_of(*r);
                assert_eq!(l.hit(cx, cy), Some(want));
                assert_eq!(studio_bar_hit(centre, false, cx, cy), Some(want));
            }
            let (px, py) = center_of(l.light_prev);
            assert_eq!(l.hit(px, py), Some(StudioBarAction::LightingPrev));
            let (nx, ny) = center_of(l.light_next);
            assert_eq!(l.hit(nx, ny), Some(StudioBarAction::LightingNext));
            let (lx, ly) = center_of(l.light_label);
            assert_eq!(l.hit(lx, ly), Some(StudioBarAction::LightingNext));

            // Divider and points outside the bar return None.
            assert_eq!(l.hit(l.divider_x, l.bar.y + l.bar.h * 0.5), None);
            assert_eq!(l.hit(l.bar.x - 2.0, l.bar.y + l.bar.h * 0.5), None);
            assert_eq!(l.hit(l.bar.right() + 2.0, l.bar.y + l.bar.h * 0.5), None);
            assert_eq!(l.hit(l.bar.x + 10.0, l.bar.y - 2.0), None);
            assert_eq!(l.hit(l.bar.x + 10.0, l.bar.bottom() + 2.0), None);
        }
    }

    #[test]
    fn studio_bar_auto_hides_when_narrow_short_or_dock_open() {
        let (_, narrow_stage) = stage_centre_for(800, 600);
        let (_, wide_stage) = stage_centre_for(2560, 1440);
        assert!(studio_bar_layout(narrow_stage, true).is_none(), "dock open hides on 800x600");
        assert!(studio_bar_layout(wide_stage, true).is_none(), "dock open hides on 2560x1440");
        assert_eq!(studio_bar_hit(wide_stage, true, wide_stage.x + wide_stage.w * 0.5, wide_stage.bottom() - 25.0), None);

        // Stages narrower than STUDIO_BAR_MIN_W or shorter than STUDIO_BAR_MIN_H auto-hide.
        for bad in [
            Rect::new(0.0, 0.0, 320.0, 600.0),
            Rect::new(0.0, 0.0, STUDIO_BAR_MIN_W - 1.0, 800.0),
            Rect::new(0.0, 0.0, 900.0, STUDIO_BAR_MIN_H - 1.0),
        ] {
            assert!(studio_bar_layout(bad, false).is_none(), "expected auto-hide for {bad:?}");
        }
    }

    #[test]
    fn studio_bar_renders_cleanly_without_text_ellipsization_at_800x600_and_2560x1440() {
        let mut tx = Text::embedded().expect("embedded font");
        for (pw, ph) in [(800u32, 600u32), (2560u32, 1440u32)] {
            let (s, centre) = stage_centre_for(pw, ph);
            let mut cv = Canvas::new(pw, ph);
            let mut g = Gfx { cv: &mut cv, tx: &mut tx, s };
            trace_text(true);
            let state = StudioBarState { framing: FramingPreset::Lower, back: false, lighting: StudioLighting::NeutralStudio };
            let layout = draw_studio_bar_in(&mut g, centre, false, state, Some(StudioBarAction::LightingNext)).expect("bar drawn");
            let draws = take_text_trace();
            trace_text(false);
            assert_eq!(draws.len(), 7, "4 camera pills + '<' + 'Light: Neutral Studio' + '>'");
            for d in &draws {
                assert_eq!(d.text, d.shown, "{pw}x{ph}: text {:?} ellipsized to {:?}", d.text, d.shown);
                let b = d.bounds.expect("bounded draw");
                assert!(d.rect.x >= b.x - 0.5 && d.rect.right() <= b.right() + 0.5, "{pw}x{ph}: {:?} overflows bounds", d.text);
                assert!(b.x >= layout.bar.x && b.right() <= layout.bar.right(), "{pw}x{ph}: bounds escape bar");
            }
            // Bar center pixel is non-transparent (rendered into canvas).
            let cx = ((layout.bar.x + layout.bar.w * 0.5) * s) as usize;
            let cy = ((layout.bar.y + layout.bar.h * 0.5) * s) as usize;
            let alpha = cv.px[(cy * pw as usize + cx) * 4 + 3];
            assert!(alpha > 0, "{pw}x{ph}: bar center pixel alpha was 0");
        }
    }
}
