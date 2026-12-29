//! Tattoos tab's "Freeform Ink" chip: full freeform skin-projection tattoo studio over
//! `cac_body_pure::freeform_tattoo`. Three sub-views (Designs, Transform & Ink, Placed) with live
//! search filtering, 3-column thumbnail grid, body-part jumper, surface nudge + step size,
//! 5 transform sliders, mirror/limb-wrap toggles, up to 4-ink recoloring (14 curated tattoo-ink
//! swatches + HSV fine-tune sliders), overflow region-hide mask, placed tattoo manager, and
//! full mouse + gamepad/keyboard support.
//!
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.

use std::sync::Arc;

use cac_body_pure::freeform_tattoo as ft;

use crate::app::Key;
use crate::canvas::{Color, Rect};
use crate::gfx::{Align, Gfx};
use crate::icons::{icon, Icon};
use crate::spectrum_wheel as sw;
use crate::text::Weight;
use crate::theme::*;
use crate::thumbs::ImageRef;

/// Chip name in the Tattoos tab's category row.
pub const CHIP: &str = "Freeform Ink";

const PANEL_PAD: f32 = 12.0;
const HEADER_H: f32 = 24.0;
const SUBTAB_H: f32 = 36.0;
const TOP_BLOCK_H: f32 = 72.0;
const FILTER_H: f32 = 32.0;
const SLIDER_H: f32 = 34.0;
const HSV_SLIDER_H: f32 = 28.0;
const LABEL_W: f32 = 112.0;
const VALUE_W: f32 = 86.0;
const SCROLLBAR_W: f32 = 8.0;
const DESIGN_COLS: usize = 3;
const DESIGN_GAP: f32 = 10.0;
const SWATCH_COLS: usize = 7;
const SWATCH_H: f32 = 30.0;
const SWATCH_GAP: f32 = 6.0;
const SNAP_RATIO: f32 = 0.025;
const HOLD_DELAY_FRAMES: u32 = 12;
const HOLD_REPEAT_FRAMES: u32 = 3;

/// Warm neutral parchment backing so dark black ink, vibrant colours, and white highlights all read clearly.
const THUMB_PLATE_BG: Color = Color::rgb(0xC9BFB2);

/// True while Freeform Ink is enabled by config and runtime.
pub fn enabled() -> bool {
    ft::lock().enabled
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubView {
    Designs,
    Edit,
    Placed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesignFilter {
    All,
    InGame,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStep {
    Fine,
    Normal,
    Fast,
}

impl MoveStep {
    pub fn meters(self) -> f32 {
        match self {
            MoveStep::Fine => 0.005,
            MoveStep::Normal => 0.015,
            MoveStep::Fast => 0.035,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MoveStep::Fine => "Step: Fine (5 mm)",
            MoveStep::Normal => "Step: Normal (15 mm)",
            MoveStep::Fast => "Step: Fast (35 mm)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            MoveStep::Fine => MoveStep::Normal,
            MoveStep::Normal => MoveStep::Fast,
            MoveStep::Fast => MoveStep::Fine,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveDir {
    Left,
    Up,
    Down,
    Right,
}

impl MoveDir {
    fn vec(self, step: f32) -> (f32, f32) {
        match self {
            MoveDir::Left => (-step, 0.0),
            MoveDir::Right => (step, 0.0),
            MoveDir::Up => (0.0, step),
            MoveDir::Down => (0.0, -step),
        }
    }

    fn label(self) -> &'static str {
        match self {
            MoveDir::Left => "Left",
            MoveDir::Up => "Up",
            MoveDir::Down => "Down",
            MoveDir::Right => "Right",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SliderKind {
    Size,
    Width,
    Height,
    Rotate,
    Opacity,
    InkHue,
    InkSat,
    InkVal,
}

impl SliderKind {
    const TRANSFORM: [SliderKind; 5] = [
        SliderKind::Size,
        SliderKind::Width,
        SliderKind::Height,
        SliderKind::Rotate,
        SliderKind::Opacity,
    ];

    const INK_HSV: [SliderKind; 3] = [
        SliderKind::InkHue,
        SliderKind::InkSat,
        SliderKind::InkVal,
    ];

    fn label(self) -> &'static str {
        match self {
            SliderKind::Size => "Size",
            SliderKind::Width => "Width",
            SliderKind::Height => "Height",
            SliderKind::Rotate => "Rotate",
            SliderKind::Opacity => "Opacity",
            SliderKind::InkHue => "Hue",
            SliderKind::InkSat => "Sat",
            SliderKind::InkVal => "Val",
        }
    }

    fn range(self) -> (f32, f32, f32, f32) {
        // (lo, hi, default, step)
        match self {
            SliderKind::Size => (0.02, 0.70, 0.16, 0.01),
            SliderKind::Width => (0.50, 2.00, 1.00, 0.05),
            SliderKind::Height => (0.50, 2.00, 1.00, 0.05),
            SliderKind::Rotate => (-180.0, 180.0, 0.0, 5.0),
            SliderKind::Opacity => (0.10, 1.00, 0.95, 0.05),
            SliderKind::InkHue => (0.0, 360.0, 0.0, 6.0),
            SliderKind::InkSat => (0.0, 1.0, 0.85, 0.05),
            SliderKind::InkVal => (0.0, 1.0, 0.85, 0.05),
        }
    }
}

struct InkSwatch {
    name: &'static str,
    tint: u32,
    dot: [u8; 3],
}

const INK_SWATCHES: [InkSwatch; 14] = [
    InkSwatch { name: "Original", tint: 0, dot: [180, 180, 180] },
    InkSwatch { name: "Black", tint: ft::K_SET, dot: [18, 18, 20] },
    InkSwatch { name: "White", tint: ft::K_SET | 0x00F2_F2F2, dot: [242, 242, 242] },
    InkSwatch { name: "Crimson", tint: ft::K_SET | 0x00C8_1D25, dot: [200, 29, 37] },
    InkSwatch { name: "Rose", tint: ft::K_SET | 0x00E0_5A8D, dot: [224, 90, 141] },
    InkSwatch { name: "Orange", tint: ft::K_SET | 0x00E6_6A1F, dot: [230, 106, 31] },
    InkSwatch { name: "Gold", tint: ft::K_SET | 0x00DF_B134, dot: [223, 177, 52] },
    InkSwatch { name: "Emerald", tint: ft::K_SET | 0x0026_9956, dot: [38, 153, 86] },
    InkSwatch { name: "Teal", tint: ft::K_SET | 0x001E_989E, dot: [30, 152, 158] },
    InkSwatch { name: "Cobalt", tint: ft::K_SET | 0x002A_66D4, dot: [42, 102, 212] },
    InkSwatch { name: "Navy", tint: ft::K_SET | 0x001D_3273, dot: [29, 50, 115] },
    InkSwatch { name: "Violet", tint: ft::K_SET | 0x007A_3EC8, dot: [122, 62, 200] },
    InkSwatch { name: "Magenta", tint: ft::K_SET | 0x00C7_2C94, dot: [199, 44, 148] },
    InkSwatch { name: "Brown", tint: ft::K_SET | 0x006E_4226, dot: [110, 66, 38] },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusItem {
    SubTab(SubView),
    // Designs view
    Filter(DesignFilter),
    DesignCard(usize),
    // Edit view (empty prompt)
    EmptyBrowseDesigns,
    EmptyViewPlaced,
    // Edit view (active)
    PartPrev,
    PartName,
    PartNext,
    Move(MoveDir),
    MoveStepBtn,
    Slider(SliderKind),
    Mirror,
    Wrap,
    InkChip(usize),
    InkSwatch(usize),
    HideRegion(usize),
    ActionPlace,
    ActionCancel,
    ActionUndo,
    // Placed view
    PlacedUndo,
    PlacedClearAll,
    PlacedEdit(usize),
    PlacedRemove(usize),
}

struct Snapshot {
    ready: bool,
    mesh_ready: bool,
    reason: String,
    user_dir: String,
    edit_lead: usize,
    total_designs: usize,
    ingame_designs: usize,
    user_designs: usize,
    filtered_designs: Vec<DesignSnap>,
    editing: Option<EditSnap>,
    kept: Vec<PlacedSnap>,
    has_unworn_kept: bool,
    can_undo: bool,
}

#[derive(Clone)]
struct DesignSnap {
    id: String,
    title: String,
    group: String,
    is_user: bool,
    thumb_rgba: Option<Arc<Vec<u8>>>,
    thumb_side: u16,
}

#[derive(Clone)]
struct EditSnap {
    tattoo: ft::PlacedTattoo,
    existing_idx: Option<usize>,
    inks: Vec<ft::InkInfo>,
    touched_regions: Vec<usize>,
}

#[derive(Clone)]
struct PlacedSnap {
    design_title: String,
    part_idx: usize,
    size: f32,
    opacity: f32,
    flip: bool,
    wrap: bool,
    thumb_rgba: Option<Arc<Vec<u8>>>,
    thumb_side: u16,
}

fn design_matches(d: &ft::DesignEntry, filter: DesignFilter, query: &str) -> bool {
    let filter_ok = match filter {
        DesignFilter::All => true,
        DesignFilter::InGame => !d.is_user,
        DesignFilter::User => d.is_user,
    };
    if !filter_ok {
        return false;
    }
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let title_l = d.title.to_ascii_lowercase();
    let group_l = d.group.to_ascii_lowercase();
    let id_l = d.id.to_ascii_lowercase();
    q.split_whitespace().all(|w| {
        let wl = w.to_ascii_lowercase();
        title_l.contains(&wl) || group_l.contains(&wl) || id_l.contains(&wl)
    })
}

fn take_snapshot(filter: DesignFilter, query: &str) -> Snapshot {
    let g = ft::lock();
    let lead = g.edit_lead.min(1);
    let mut ingame_designs = 0usize;
    let mut user_designs = 0usize;
    let mut filtered_designs = Vec::new();
    for d in &g.designs {
        if d.is_user {
            user_designs += 1;
        } else {
            ingame_designs += 1;
        }
        if design_matches(d, filter, query) {
            filtered_designs.push(DesignSnap {
                id: d.id.clone(),
                title: d.title.clone(),
                group: d.group.clone(),
                is_user: d.is_user,
                thumb_rgba: d.thumb_rgba.clone(),
                thumb_side: d.thumb_side,
            });
        }
    }
    let editing = g.editing.as_ref().map(|ed| {
        let mut touched_regions = Vec::new();
        for p in 0..ft::PART_COUNT {
            if (ed.touched_regions & (1u32 << p)) != 0 {
                touched_regions.push(p);
            }
        }
        EditSnap {
            tattoo: ed.tattoo.clone(),
            existing_idx: ed.existing_idx,
            inks: ed.inks.clone(),
            touched_regions,
        }
    });
    let kept = g.leads[lead]
        .kept
        .iter()
        .map(|t| {
            let (thumb_rgba, thumb_side) = g
                .designs
                .iter()
                .find(|d| d.id == t.design_id)
                .map_or((None, 0), |d| (d.thumb_rgba.clone(), d.thumb_side));
            PlacedSnap {
                design_title: t.design_title.clone(),
                part_idx: t.part_idx.min(ft::PART_COUNT - 1),
                size: t.size,
                opacity: t.opacity,
                flip: t.flip,
                wrap: t.wrap,
                thumb_rgba,
                thumb_side,
            }
        })
        .collect();
    Snapshot {
        ready: g.enabled && g.ready,
        mesh_ready: g.mesh_ready,
        reason: g.reason.clone(),
        user_dir: g.user_dir.clone(),
        edit_lead: lead,
        total_designs: g.designs.len(),
        ingame_designs,
        user_designs,
        filtered_designs,
        editing,
        kept,
        has_unworn_kept: g.leads[lead].kept != g.leads[lead].worn,
        can_undo: !g.leads[lead].undo.is_empty(),
    }
}

fn ink_count(ed: &EditSnap) -> usize {
    ed.inks.len().clamp(1, ft::MOST_INKS)
}

fn ink_orig_rgb(ed: &EditSnap, idx: usize) -> [u8; 3] {
    ed.inks.get(idx).map_or([20, 20, 20], |i| i.rgb)
}

fn ink_display_rgb(ed: &EditSnap, idx: usize) -> [u8; 3] {
    let t = ed.tattoo.tint[idx.min(ft::MOST_INKS - 1)];
    if (t & ft::K_SET) != 0 {
        [((t >> 16) & 0xFF) as u8, ((t >> 8) & 0xFF) as u8, (t & 0xFF) as u8]
    } else {
        ink_orig_rgb(ed, idx)
    }
}

fn pack_tint(rgb: [u8; 3]) -> u32 {
    ft::K_SET | ((u32::from(rgb[0])) << 16) | ((u32::from(rgb[1])) << 8) | u32::from(rgb[2])
}

struct TopGeo {
    header: Rect,
    tabs: [(SubView, Rect); 3],
    body: Rect,
}

fn top_geo(view: Rect) -> TopGeo {
    let x = view.x + PANEL_PAD;
    let w = (view.w - 2.0 * PANEL_PAD).max(160.0);
    let header = Rect::new(x, view.y + 4.0, w, HEADER_H);
    let tab_y = header.bottom() + 4.0;
    let gap = 8.0;
    let tw = (w - 2.0 * gap) / 3.0;
    let tabs = [
        (SubView::Designs, Rect::new(x, tab_y, tw, SUBTAB_H)),
        (SubView::Edit, Rect::new(x + tw + gap, tab_y, tw, SUBTAB_H)),
        (SubView::Placed, Rect::new(x + 2.0 * (tw + gap), tab_y, tw, SUBTAB_H)),
    ];
    let body_y = view.y + TOP_BLOCK_H;
    let body_h = (view.bottom() - body_y - 6.0).max(80.0);
    let body = Rect::new(x, body_y, w, body_h);
    TopGeo { header, tabs, body }
}

struct DesignsGeo {
    filters: [(DesignFilter, Rect); 3],
    count_rect: Rect,
    grid: Rect,
    cards: Vec<(usize, Rect)>,
    content_h: f32,
    tip_rect: Option<Rect>,
}

fn designs_geo(body: Rect, snap: &Snapshot, filter: DesignFilter, scroll: f32) -> DesignsGeo {
    let gap = 8.0;
    let fw = ((body.w * 0.64 - 2.0 * gap) / 3.0).clamp(72.0, 148.0);
    let fy = body.y;
    let filters = [
        (DesignFilter::All, Rect::new(body.x, fy, fw, FILTER_H)),
        (DesignFilter::InGame, Rect::new(body.x + fw + gap, fy, fw, FILTER_H)),
        (DesignFilter::User, Rect::new(body.x + 2.0 * (fw + gap), fy, fw, FILTER_H)),
    ];
    let cx = filters[2].1.right() + 8.0;
    let count_rect = Rect::new(cx, fy, (body.right() - cx).max(0.0), FILTER_H);

    let show_tip = filter == DesignFilter::User && snap.filtered_designs.is_empty();
    let tip_h = if show_tip { 52.0 } else { 0.0 };
    let grid_y = fy + FILTER_H + 10.0;
    let grid_h = (body.bottom() - grid_y - tip_h).max(60.0);
    let grid = Rect::new(body.x, grid_y, (body.w - SCROLLBAR_W - 6.0).max(120.0), grid_h);
    let tip_rect = show_tip.then(|| Rect::new(body.x, grid.bottom() + 6.0, body.w, tip_h - 6.0));

    let card_w = ((grid.w - (DESIGN_COLS as f32 - 1.0) * DESIGN_GAP) / DESIGN_COLS as f32).max(80.0);
    let card_h = (card_w * 0.84 + 50.0).clamp(146.0, 218.0);
    let n = snap.filtered_designs.len();
    let rows = n.div_ceil(DESIGN_COLS);
    let content_h = if rows == 0 {
        0.0
    } else {
        rows as f32 * (card_h + DESIGN_GAP) - DESIGN_GAP
    };
    let mut cards = Vec::new();
    for i in 0..n {
        let row = i / DESIGN_COLS;
        let col = i % DESIGN_COLS;
        let r = Rect::new(
            grid.x + col as f32 * (card_w + DESIGN_GAP),
            grid.y + row as f32 * (card_h + DESIGN_GAP) - scroll,
            card_w,
            card_h,
        );
        if r.bottom() >= grid.y - card_h && r.y <= grid.bottom() + card_h {
            cards.push((i, r));
        }
    }
    DesignsGeo { filters, count_rect, grid, cards, content_h, tip_rect }
}

struct EditGeo {
    viewport: Rect,
    content_h: f32,
    // Empty state
    empty_card: Option<Rect>,
    empty_designs: Option<Rect>,
    empty_placed: Option<Rect>,
    // Active state
    title_row: Rect,
    part_label: Rect,
    part_prev: Rect,
    part_name: Rect,
    part_next: Rect,
    move_label: Rect,
    move_btns: [(MoveDir, Rect); 4],
    move_step: Rect,
    sliders: [(SliderKind, Rect, Rect); 5], // (kind, row, track)
    mirror: Rect,
    wrap: Rect,
    ink_head: Rect,
    ink_chips: Vec<(usize, Rect)>,
    ink_swatches: Vec<(usize, Rect)>,
    hsv_sliders: [(SliderKind, Rect, Rect); 3],
    overflow_head: Option<Rect>,
    overflow_pills: Vec<(usize, Rect)>, // (part_idx, rect)
    btn_place: Rect,
    btn_cancel: Rect,
    btn_undo: Rect,
}

fn slider_track(row: Rect) -> Rect {
    let tx = row.x + LABEL_W;
    let tw = (row.w - LABEL_W - VALUE_W).max(48.0);
    Rect::new(tx, row.y + (row.h - 6.0) / 2.0, tw, 6.0)
}

fn edit_geo(body: Rect, ed: Option<&EditSnap>, scroll: f32) -> EditGeo {
    let viewport = Rect::new(body.x, body.y, (body.w - SCROLLBAR_W - 6.0).max(160.0), body.h);
    let x = viewport.x;
    let w = viewport.w;
    let zero = Rect::default();
    let Some(ed) = ed else {
        let card = Rect::new(x, viewport.y + 18.0, w, 152.0);
        let bw = ((w - 44.0) / 2.0).clamp(110.0, 220.0);
        let by = card.bottom() - 52.0;
        let bx = card.x + (card.w - (2.0 * bw + 12.0)) / 2.0;
        return EditGeo {
            viewport,
            content_h: card.h + 24.0,
            empty_card: Some(card),
            empty_designs: Some(Rect::new(bx, by, bw, 38.0)),
            empty_placed: Some(Rect::new(bx + bw + 12.0, by, bw, 38.0)),
            title_row: zero,
            part_label: zero,
            part_prev: zero,
            part_name: zero,
            part_next: zero,
            move_label: zero,
            move_btns: [(MoveDir::Left, zero), (MoveDir::Up, zero), (MoveDir::Down, zero), (MoveDir::Right, zero)],
            move_step: zero,
            sliders: [
                (SliderKind::Size, zero, zero),
                (SliderKind::Width, zero, zero),
                (SliderKind::Height, zero, zero),
                (SliderKind::Rotate, zero, zero),
                (SliderKind::Opacity, zero, zero),
            ],
            mirror: zero,
            wrap: zero,
            ink_head: zero,
            ink_chips: Vec::new(),
            ink_swatches: Vec::new(),
            hsv_sliders: [
                (SliderKind::InkHue, zero, zero),
                (SliderKind::InkSat, zero, zero),
                (SliderKind::InkVal, zero, zero),
            ],
            overflow_head: None,
            overflow_pills: Vec::new(),
            btn_place: zero,
            btn_cancel: zero,
            btn_undo: zero,
        };
    };

    let y0 = viewport.y - scroll;
    let mut y = y0;

    let title_row = Rect::new(x, y, w, 26.0);
    y += 32.0;

    // Body part jumper row
    let part_h = 36.0;
    let part_label = Rect::new(x, y, LABEL_W, part_h);
    let arrow_w = 42.0;
    let part_prev = Rect::new(x + LABEL_W, y, arrow_w, part_h);
    let part_next = Rect::new(x + w - arrow_w, y, arrow_w, part_h);
    let part_name = Rect::new(part_prev.right() + 6.0, y, (part_next.x - part_prev.right() - 12.0).max(60.0), part_h);
    y += part_h + 8.0;

    // Move controls row
    let move_h = 36.0;
    let move_label = Rect::new(x, y, 64.0, move_h);
    let step_w = (w * 0.34).clamp(138.0, 196.0);
    let move_step = Rect::new(x + w - step_w, y, step_w, move_h);
    let dir_area_x = move_label.right() + 6.0;
    let dir_area_w = (move_step.x - dir_area_x - 8.0).max(160.0);
    let dir_gap = 5.0;
    let dw = (dir_area_w - 3.0 * dir_gap) / 4.0;
    let move_btns = [
        (MoveDir::Left, Rect::new(dir_area_x, y, dw, move_h)),
        (MoveDir::Up, Rect::new(dir_area_x + (dw + dir_gap), y, dw, move_h)),
        (MoveDir::Down, Rect::new(dir_area_x + 2.0 * (dw + dir_gap), y, dw, move_h)),
        (MoveDir::Right, Rect::new(dir_area_x + 3.0 * (dw + dir_gap), y, dw, move_h)),
    ];
    y += move_h + 8.0;

    // 5 transform sliders
    let sliders = std::array::from_fn(|i| {
        let kind = SliderKind::TRANSFORM[i];
        let row = Rect::new(x, y + i as f32 * SLIDER_H, w, SLIDER_H);
        (kind, row, slider_track(row))
    });
    y += 5.0 * SLIDER_H + 8.0;

    // Toggles row (Mirror + Wrap Limb)
    let tog_h = 36.0;
    let half = (w - 10.0) / 2.0;
    let mirror = Rect::new(x, y, half, tog_h);
    let wrap = Rect::new(x + half + 10.0, y, half, tog_h);
    y += tog_h + 12.0;

    // Ink Recolor section
    let ink_head = Rect::new(x, y, w, 22.0);
    y += 26.0;

    let n_inks = ink_count(ed);
    let chip_gap = 8.0;
    let chip_w = ((w - (n_inks as f32 - 1.0) * chip_gap) / n_inks as f32).min(160.0);
    let ink_chips: Vec<(usize, Rect)> = (0..n_inks)
        .map(|i| (i, Rect::new(x + i as f32 * (chip_w + chip_gap), y, chip_w, 34.0)))
        .collect();
    y += 40.0;

    // 14 curated ink swatches in 2 rows of 7
    let sw_w = (w - (SWATCH_COLS as f32 - 1.0) * SWATCH_GAP) / SWATCH_COLS as f32;
    let mut ink_swatches = Vec::with_capacity(INK_SWATCHES.len());
    for i in 0..INK_SWATCHES.len() {
        let row = i / SWATCH_COLS;
        let col = i % SWATCH_COLS;
        ink_swatches.push((
            i,
            Rect::new(
                x + col as f32 * (sw_w + SWATCH_GAP),
                y + row as f32 * (SWATCH_H + SWATCH_GAP),
                sw_w,
                SWATCH_H,
            ),
        ));
    }
    let sw_rows = INK_SWATCHES.len().div_ceil(SWATCH_COLS);
    y += sw_rows as f32 * (SWATCH_H + SWATCH_GAP) + 2.0;

    // Compact Hue / Sat / Val fine-tune sliders
    let hsv_sliders = std::array::from_fn(|i| {
        let kind = SliderKind::INK_HSV[i];
        let row = Rect::new(x, y + i as f32 * HSV_SLIDER_H, w, HSV_SLIDER_H);
        (kind, row, slider_track(row))
    });
    y += 3.0 * HSV_SLIDER_H + 10.0;

    // Overflow mask (region hide) when tattoo touches >1 body region
    let mut overflow_head = None;
    let mut overflow_pills = Vec::new();
    if ed.touched_regions.len() > 1 {
        overflow_head = Some(Rect::new(x, y, w, 22.0));
        y += 26.0;
        let cols = 3usize;
        let pgap = 8.0;
        let pw = (w - (cols as f32 - 1.0) * pgap) / cols as f32;
        let ph = 32.0;
        for (i, &part_idx) in ed.touched_regions.iter().enumerate() {
            let row = i / cols;
            let col = i % cols;
            overflow_pills.push((
                part_idx,
                Rect::new(x + col as f32 * (pw + pgap), y + row as f32 * (ph + 6.0), pw, ph),
            ));
        }
        let prows = ed.touched_regions.len().div_ceil(cols);
        y += prows as f32 * (ph + 6.0) + 6.0;
    }

    // Action buttons: Place Tattoo | Cancel | Undo
    let act_h = 40.0;
    let agap = 10.0;
    let place_w = (w * 0.46).max(130.0);
    let rem_w = (w - place_w - 2.0 * agap).max(100.0);
    let sec_w = rem_w / 2.0;
    let btn_place = Rect::new(x, y, place_w, act_h);
    let btn_cancel = Rect::new(btn_place.right() + agap, y, sec_w, act_h);
    let btn_undo = Rect::new(btn_cancel.right() + agap, y, sec_w, act_h);
    y += act_h + 12.0;

    EditGeo {
        viewport,
        content_h: (y - y0).max(0.0),
        empty_card: None,
        empty_designs: None,
        empty_placed: None,
        title_row,
        part_label,
        part_prev,
        part_name,
        part_next,
        move_label,
        move_btns,
        move_step,
        sliders,
        mirror,
        wrap,
        ink_head,
        ink_chips,
        ink_swatches,
        hsv_sliders,
        overflow_head,
        overflow_pills,
        btn_place,
        btn_cancel,
        btn_undo,
    }
}

struct PlacedGeo {
    summary: Rect,
    btn_undo: Rect,
    btn_clear: Rect,
    list_view: Rect,
    rows: Vec<(usize, Rect, Rect, Rect)>, // (idx, row, edit_btn, remove_btn)
    empty_browse: Option<Rect>,
    content_h: f32,
}

fn placed_geo(body: Rect, count: usize, scroll: f32) -> PlacedGeo {
    let tool_h = 36.0;
    let btn_w = 104.0;
    let gap = 8.0;
    let btn_clear = Rect::new(body.right() - btn_w, body.y, btn_w, tool_h);
    let btn_undo = Rect::new(btn_clear.x - gap - 88.0, body.y, 88.0, tool_h);
    let summary = Rect::new(body.x, body.y, (btn_undo.x - body.x - 8.0).max(80.0), tool_h);

    let list_y = body.y + tool_h + 10.0;
    let list_view = Rect::new(body.x, list_y, (body.w - SCROLLBAR_W - 6.0).max(160.0), (body.bottom() - list_y).max(60.0));

    if count == 0 {
        let bw = 196.0f32.min(list_view.w - 24.0);
        let empty_browse = Some(Rect::new(list_view.x + (list_view.w - bw) / 2.0, list_view.y + 104.0, bw, 38.0));
        return PlacedGeo { summary, btn_undo, btn_clear, list_view, rows: Vec::new(), empty_browse, content_h: 0.0 };
    }

    let row_h = 64.0;
    let rgap = 8.0;
    let content_h = count as f32 * (row_h + rgap) - rgap;
    let mut rows = Vec::new();
    for i in 0..count {
        let r = Rect::new(list_view.x, list_view.y + i as f32 * (row_h + rgap) - scroll, list_view.w, row_h);
        if r.bottom() >= list_view.y - row_h && r.y <= list_view.bottom() + row_h {
            let rem_w = 86.0;
            let ed_w = 76.0;
            let bh = 34.0;
            let by = r.y + (r.h - bh) / 2.0;
            let rem_r = Rect::new(r.right() - 10.0 - rem_w, by, rem_w, bh);
            let ed_r = Rect::new(rem_r.x - 8.0 - ed_w, by, ed_w, bh);
            rows.push((i, r, ed_r, rem_r));
        }
    }
    PlacedGeo { summary, btn_undo, btn_clear, list_view, rows, empty_browse: None, content_h }
}

pub struct FreeformTattooPanel {
    sub_view: SubView,
    filter: DesignFilter,
    query: String,
    move_step: MoveStep,
    selected_ink: usize,
    design_scroll: f32,
    edit_scroll: f32,
    placed_scroll: f32,
    focus: FocusItem,
    hover: Option<FocusItem>,
    drag_slider: Option<SliderKind>,
    hold_move: Option<(MoveDir, u32)>,
    ink_hsv_mem: [(f32, f32, f32); ft::MOST_INKS],
    ink_last_rgb: [Option<[u8; 3]>; ft::MOST_INKS],
    last_view: Rect,
}

impl Default for FreeformTattooPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeformTattooPanel {
    pub fn new() -> Self {
        Self {
            sub_view: SubView::Designs,
            filter: DesignFilter::All,
            query: String::new(),
            move_step: MoveStep::Normal,
            selected_ink: 0,
            design_scroll: 0.0,
            edit_scroll: 0.0,
            placed_scroll: 0.0,
            focus: FocusItem::SubTab(SubView::Designs),
            hover: None,
            drag_slider: None,
            hold_move: None,
            ink_hsv_mem: [(0.0, 0.85, 0.85); ft::MOST_INKS],
            ink_last_rgb: [None; ft::MOST_INKS],
            last_view: Rect::default(),
        }
    }

    pub fn clear_drag(&mut self) {
        self.drag_slider = None;
        self.hold_move = None;
    }

    pub fn set_query(&mut self, query: &str) {
        if self.query != query {
            self.query.clear();
            self.query.push_str(query);
            self.design_scroll = 0.0;
        }
    }

    pub fn sub_view(&self) -> SubView {
        self.sub_view
    }

    pub fn set_sub_view(&mut self, sv: SubView) {
        self.sub_view = sv;
        self.clear_drag();
        self.focus = FocusItem::SubTab(sv);
    }

    pub fn design_filter(&self) -> DesignFilter {
        self.filter
    }

    pub fn move_step(&self) -> MoveStep {
        self.move_step
    }

    pub fn selected_ink(&self) -> usize {
        self.selected_ink
    }

    fn ink_hsv_of(&self, ink_idx: usize, disp_rgb: [u8; 3]) -> (f32, f32, f32) {
        let idx = ink_idx.min(ft::MOST_INKS - 1);
        if self.ink_last_rgb[idx] == Some(disp_rgb) {
            self.ink_hsv_mem[idx]
        } else {
            sw::rgb_to_hsv(disp_rgb, self.ink_hsv_mem[idx].0)
        }
    }

    fn slider_value(&self, ed: &EditSnap, kind: SliderKind) -> f32 {
        let ink_idx = self.selected_ink.min(ink_count(ed) - 1);
        let disp = ink_display_rgb(ed, ink_idx);
        let (h, s, v) = self.ink_hsv_of(ink_idx, disp);
        match kind {
            SliderKind::Size => ed.tattoo.size,
            SliderKind::Width => ed.tattoo.width_scale,
            SliderKind::Height => ed.tattoo.height_scale,
            SliderKind::Rotate => ed.tattoo.angle_deg,
            SliderKind::Opacity => ed.tattoo.opacity,
            SliderKind::InkHue => h,
            SliderKind::InkSat => s,
            SliderKind::InkVal => v,
        }
    }

    fn format_slider_value(kind: SliderKind, val: f32) -> String {
        match kind {
            SliderKind::Size => format!("{:.0} cm", val * 100.0),
            SliderKind::Width | SliderKind::Height | SliderKind::Opacity => format!("{:.0}%", val * 100.0),
            SliderKind::Rotate => {
                let r = val.round() as i32;
                if r == 0 {
                    "0\u{b0}".to_string()
                } else {
                    format!("{r:+}\u{b0}")
                }
            }
            SliderKind::InkHue => format!("{:.0}\u{b0}", val.rem_euclid(360.0)),
            SliderKind::InkSat | SliderKind::InkVal => format!("{:.0}%", val * 100.0),
        }
    }

    fn apply_slider(&mut self, ed: &EditSnap, kind: SliderKind, target: f32) -> bool {
        let (lo, hi, _, _) = kind.range();
        let val = target.clamp(lo, hi);
        match kind {
            SliderKind::Size => ft::ui_set_size(val),
            SliderKind::Width => ft::ui_set_width_scale(val),
            SliderKind::Height => ft::ui_set_height_scale(val),
            SliderKind::Rotate => {
                let delta = val - ed.tattoo.angle_deg;
                if delta.abs() > 1e-3 {
                    ft::ui_rotate_by(delta)
                } else {
                    false
                }
            }
            SliderKind::Opacity => ft::ui_set_opacity(val),
            SliderKind::InkHue | SliderKind::InkSat | SliderKind::InkVal => {
                let idx = self.selected_ink.min(ink_count(ed) - 1);
                let disp = ink_display_rgb(ed, idx);
                let (mut h, mut s, mut v) = self.ink_hsv_of(idx, disp);
                match kind {
                    SliderKind::InkHue => {
                        h = val.clamp(0.0, 359.9);
                        if s < 0.05 && v < 0.08 {
                            s = 0.85;
                            v = 0.85;
                        } else if s < 0.05 {
                            s = 0.85;
                        }
                    }
                    SliderKind::InkSat => {
                        s = val.clamp(0.0, 1.0);
                        if v < 0.05 && s > 0.05 {
                            v = 0.80;
                        }
                    }
                    SliderKind::InkVal => {
                        v = val.clamp(0.0, 1.0);
                    }
                    _ => {}
                }
                let rgb = sw::hsv_to_rgb(h, s, v);
                self.ink_hsv_mem[idx] = (h, s, v);
                self.ink_last_rgb[idx] = Some(rgb);
                ft::ui_set_ink_tint(idx, pack_tint(rgb))
            }
        }
    }

    fn reset_slider(&mut self, ed: &EditSnap, kind: SliderKind) -> bool {
        match kind {
            SliderKind::InkHue | SliderKind::InkSat | SliderKind::InkVal => {
                let idx = self.selected_ink.min(ink_count(ed) - 1);
                self.ink_last_rgb[idx] = None;
                ft::ui_set_ink_tint(idx, 0)
            }
            _ => {
                let (_, _, def, _) = kind.range();
                self.apply_slider(ed, kind, def)
            }
        }
    }

    fn begin_design(&mut self, id: &str) -> bool {
        if ft::ui_begin_design(id) {
            self.sub_view = SubView::Edit;
            self.selected_ink = 0;
            self.edit_scroll = 0.0;
            self.ink_last_rgb = [None; ft::MOST_INKS];
            self.focus = FocusItem::PartName;
            self.clear_drag();
            true
        } else {
            false
        }
    }

    fn edit_placed(&mut self, idx: usize) -> bool {
        if ft::ui_edit_placed(idx) {
            self.sub_view = SubView::Edit;
            self.selected_ink = 0;
            self.edit_scroll = 0.0;
            self.ink_last_rgb = [None; ft::MOST_INKS];
            self.focus = FocusItem::PartName;
            self.clear_drag();
            true
        } else {
            false
        }
    }

    fn jump_part_delta(&self, ed: &EditSnap, delta: i32) -> bool {
        let cur = ed.tattoo.part_idx.min(ft::PART_COUNT - 1) as i32;
        let next = (cur + delta).rem_euclid(ft::PART_COUNT as i32) as usize;
        ft::ui_jump_part(next)
    }

    fn apply_ink_swatch(&mut self, ed: &EditSnap, swatch_idx: usize) -> bool {
        let Some(s) = INK_SWATCHES.get(swatch_idx) else { return false };
        let idx = self.selected_ink.min(ink_count(ed) - 1);
        self.ink_last_rgb[idx] = None;
        ft::ui_set_ink_tint(idx, s.tint)
    }

    fn edit_focus_order(ed: &EditSnap) -> Vec<FocusItem> {
        let mut order = vec![
            FocusItem::SubTab(SubView::Edit),
            FocusItem::PartName,
            FocusItem::Move(MoveDir::Left),
            FocusItem::Move(MoveDir::Up),
            FocusItem::Move(MoveDir::Down),
            FocusItem::Move(MoveDir::Right),
            FocusItem::MoveStepBtn,
            FocusItem::Slider(SliderKind::Size),
            FocusItem::Slider(SliderKind::Width),
            FocusItem::Slider(SliderKind::Height),
            FocusItem::Slider(SliderKind::Rotate),
            FocusItem::Slider(SliderKind::Opacity),
            FocusItem::Mirror,
            FocusItem::Wrap,
        ];
        for i in 0..ink_count(ed) {
            order.push(FocusItem::InkChip(i));
        }
        for i in 0..INK_SWATCHES.len() {
            order.push(FocusItem::InkSwatch(i));
        }
        order.push(FocusItem::Slider(SliderKind::InkHue));
        order.push(FocusItem::Slider(SliderKind::InkSat));
        order.push(FocusItem::Slider(SliderKind::InkVal));
        if ed.touched_regions.len() > 1 {
            for &p in &ed.touched_regions {
                order.push(FocusItem::HideRegion(p));
            }
        }
        order.push(FocusItem::ActionPlace);
        order.push(FocusItem::ActionCancel);
        order.push(FocusItem::ActionUndo);
        order
    }

    fn step_sub_tab(&mut self, dir: i32) {
        let all = [SubView::Designs, SubView::Edit, SubView::Placed];
        let cur = all.iter().position(|&v| v == self.sub_view).unwrap_or(0) as i32;
        let next = all[(cur + dir).clamp(0, 2) as usize];
        self.sub_view = next;
        self.focus = FocusItem::SubTab(next);
        self.clear_drag();
    }

    pub fn key(&mut self, k: Key) -> bool {
        if !enabled() {
            return false;
        }
        let snap = take_snapshot(self.filter, &self.query);

        // Top sub-view tab row handles Left/Right/Up/Down/Accept uniformly across all 3 views.
        if let FocusItem::SubTab(_) = self.focus {
            match k {
                Key::Left => {
                    self.step_sub_tab(-1);
                    return true;
                }
                Key::Right => {
                    self.step_sub_tab(1);
                    return true;
                }
                Key::Up => return false, // lets browser move up to Toggles / Chips / TopBar
                Key::Down | Key::Accept => {
                    self.focus = match self.sub_view {
                        SubView::Designs => FocusItem::Filter(self.filter),
                        SubView::Edit => {
                            if snap.editing.is_some() {
                                FocusItem::PartName
                            } else {
                                FocusItem::EmptyBrowseDesigns
                            }
                        }
                        SubView::Placed => {
                            if !snap.kept.is_empty() {
                                FocusItem::PlacedEdit(0)
                            } else if snap.can_undo {
                                FocusItem::PlacedUndo
                            } else {
                                FocusItem::EmptyBrowseDesigns
                            }
                        }
                    };
                    return true;
                }
                _ => return false,
            }
        }

        let used = match self.sub_view {
            SubView::Designs => self.key_designs(k, &snap),
            SubView::Edit => self.key_edit(k, &snap),
            SubView::Placed => self.key_placed(k, &snap),
        };
        if used {
            self.scroll_focus_into_view(&snap);
        }
        used
    }

    fn scroll_focus_into_view(&mut self, snap: &Snapshot) {
        if self.last_view.h <= 0.0 {
            return;
        }
        let tg = top_geo(self.last_view);
        match self.sub_view {
            SubView::Designs => {
                if let FocusItem::DesignCard(idx) = self.focus {
                    let dg = designs_geo(tg.body, snap, self.filter, 0.0);
                    let card_w = ((dg.grid.w - (DESIGN_COLS as f32 - 1.0) * DESIGN_GAP) / DESIGN_COLS as f32).max(80.0);
                    let card_h = (card_w * 0.84 + 50.0).clamp(146.0, 218.0);
                    let row = idx / DESIGN_COLS;
                    let top = row as f32 * (card_h + DESIGN_GAP);
                    let bot = top + card_h;
                    let max_s = (dg.content_h - dg.grid.h).max(0.0);
                    if top < self.design_scroll {
                        self.design_scroll = top;
                    } else if bot > self.design_scroll + dg.grid.h {
                        self.design_scroll = bot - dg.grid.h;
                    }
                    self.design_scroll = self.design_scroll.clamp(0.0, max_s);
                }
            }
            SubView::Edit => {
                let eg = edit_geo(tg.body, snap.editing.as_ref(), 0.0);
                let target = match self.focus {
                    FocusItem::PartPrev | FocusItem::PartName | FocusItem::PartNext => Some(eg.part_name),
                    FocusItem::Move(d) => eg.move_btns.iter().find(|(x, _)| *x == d).map(|(_, r)| *r),
                    FocusItem::MoveStepBtn => Some(eg.move_step),
                    FocusItem::Slider(k) => eg
                        .sliders
                        .iter()
                        .chain(eg.hsv_sliders.iter())
                        .find(|(x, _, _)| *x == k)
                        .map(|(_, r, _)| *r),
                    FocusItem::Mirror => Some(eg.mirror),
                    FocusItem::Wrap => Some(eg.wrap),
                    FocusItem::InkChip(i) => eg.ink_chips.get(i).map(|(_, r)| *r),
                    FocusItem::InkSwatch(i) => eg.ink_swatches.get(i).map(|(_, r)| *r),
                    FocusItem::HideRegion(p) => eg.overflow_pills.iter().find(|(x, _)| *x == p).map(|(_, r)| *r),
                    FocusItem::ActionPlace => Some(eg.btn_place),
                    FocusItem::ActionCancel => Some(eg.btn_cancel),
                    FocusItem::ActionUndo => Some(eg.btn_undo),
                    _ => None,
                };
                if let Some(r) = target {
                    let top = r.y - eg.viewport.y;
                    let bot = r.bottom() - eg.viewport.y;
                    let max_s = (eg.content_h - eg.viewport.h).max(0.0);
                    if top < self.edit_scroll {
                        self.edit_scroll = top;
                    } else if bot > self.edit_scroll + eg.viewport.h {
                        self.edit_scroll = bot - eg.viewport.h;
                    }
                    self.edit_scroll = self.edit_scroll.clamp(0.0, max_s);
                }
            }
            SubView::Placed => {
                if let FocusItem::PlacedEdit(idx) | FocusItem::PlacedRemove(idx) = self.focus {
                    let pg = placed_geo(tg.body, snap.kept.len(), 0.0);
                    let row_h = 64.0;
                    let top = idx as f32 * (row_h + 8.0);
                    let bot = top + row_h;
                    let max_s = (pg.content_h - pg.list_view.h).max(0.0);
                    if top < self.placed_scroll {
                        self.placed_scroll = top;
                    } else if bot > self.placed_scroll + pg.list_view.h {
                        self.placed_scroll = bot - pg.list_view.h;
                    }
                    self.placed_scroll = self.placed_scroll.clamp(0.0, max_s);
                }
            }
        }
    }

    fn key_designs(&mut self, k: Key, snap: &Snapshot) -> bool {
        let n = snap.filtered_designs.len();
        match self.focus {
            FocusItem::Filter(f) => {
                let filters = [DesignFilter::All, DesignFilter::InGame, DesignFilter::User];
                let idx = filters.iter().position(|&x| x == f).unwrap_or(0);
                match k {
                    Key::Left => {
                        let nf = filters[idx.saturating_sub(1)];
                        self.filter = nf;
                        self.design_scroll = 0.0;
                        self.focus = FocusItem::Filter(nf);
                        true
                    }
                    Key::Right => {
                        let nf = filters[(idx + 1).min(2)];
                        self.filter = nf;
                        self.design_scroll = 0.0;
                        self.focus = FocusItem::Filter(nf);
                        true
                    }
                    Key::Up => {
                        self.focus = FocusItem::SubTab(SubView::Designs);
                        true
                    }
                    Key::Down => {
                        if n > 0 {
                            self.focus = FocusItem::DesignCard(0);
                        }
                        true
                    }
                    Key::Accept => {
                        self.filter = f;
                        self.design_scroll = 0.0;
                        if n > 0 {
                            self.focus = FocusItem::DesignCard(0);
                        }
                        true
                    }
                    _ => false,
                }
            }
            FocusItem::DesignCard(i) => {
                if n == 0 {
                    self.focus = FocusItem::Filter(self.filter);
                    return true;
                }
                let i = i.min(n - 1);
                match k {
                    Key::Left => {
                        self.focus = FocusItem::DesignCard(i.saturating_sub(1));
                        true
                    }
                    Key::Right => {
                        self.focus = FocusItem::DesignCard((i + 1).min(n - 1));
                        true
                    }
                    Key::Up => {
                        if i < DESIGN_COLS {
                            self.focus = FocusItem::Filter(self.filter);
                        } else {
                            self.focus = FocusItem::DesignCard(i - DESIGN_COLS);
                        }
                        true
                    }
                    Key::Down => {
                        self.focus = FocusItem::DesignCard((i + DESIGN_COLS).min(n - 1));
                        true
                    }
                    Key::Accept => {
                        let id = snap.filtered_designs[i].id.clone();
                        self.begin_design(&id)
                    }
                    _ => false,
                }
            }
            _ => {
                self.focus = FocusItem::Filter(self.filter);
                true
            }
        }
    }

    fn key_edit(&mut self, k: Key, snap: &Snapshot) -> bool {
        let Some(ed) = snap.editing.as_ref() else {
            return match self.focus {
                FocusItem::EmptyBrowseDesigns => match k {
                    Key::Up => {
                        self.focus = FocusItem::SubTab(SubView::Edit);
                        true
                    }
                    Key::Right => {
                        self.focus = FocusItem::EmptyViewPlaced;
                        true
                    }
                    Key::Accept => {
                        self.set_sub_view(SubView::Designs);
                        true
                    }
                    _ => false,
                },
                FocusItem::EmptyViewPlaced => match k {
                    Key::Up => {
                        self.focus = FocusItem::SubTab(SubView::Edit);
                        true
                    }
                    Key::Left => {
                        self.focus = FocusItem::EmptyBrowseDesigns;
                        true
                    }
                    Key::Accept => {
                        self.set_sub_view(SubView::Placed);
                        true
                    }
                    _ => false,
                },
                _ => {
                    self.focus = FocusItem::EmptyBrowseDesigns;
                    true
                }
            };
        };

        let n_inks = ink_count(ed);
        self.selected_ink = self.selected_ink.min(n_inks - 1);
        let order = Self::edit_focus_order(ed);
        if !order.contains(&self.focus) {
            self.focus = FocusItem::PartName;
        }

        match (self.focus, k) {
            (FocusItem::PartName, Key::Left) => self.jump_part_delta(ed, -1),
            (FocusItem::PartName, Key::Right | Key::Accept) => self.jump_part_delta(ed, 1),
            (FocusItem::PartName, Key::Up) => {
                self.focus = FocusItem::SubTab(SubView::Edit);
                true
            }
            (FocusItem::PartName, Key::Down) => {
                self.focus = FocusItem::Move(MoveDir::Left);
                true
            }

            (FocusItem::Move(dir), Key::Accept) => {
                let (dx, dy) = dir.vec(self.move_step.meters());
                ft::ui_nudge_move(dx, dy)
            }
            (FocusItem::MoveStepBtn, Key::Accept) => {
                self.move_step = self.move_step.next();
                true
            }
            (FocusItem::Move(_) | FocusItem::MoveStepBtn, Key::Left | Key::Right) => {
                let row = [
                    FocusItem::Move(MoveDir::Left),
                    FocusItem::Move(MoveDir::Up),
                    FocusItem::Move(MoveDir::Down),
                    FocusItem::Move(MoveDir::Right),
                    FocusItem::MoveStepBtn,
                ];
                let pos = row.iter().position(|&x| x == self.focus).unwrap_or(0);
                let next = if k == Key::Right { (pos + 1).min(row.len() - 1) } else { pos.saturating_sub(1) };
                self.focus = row[next];
                true
            }
            (FocusItem::Move(_) | FocusItem::MoveStepBtn, Key::Up) => {
                self.focus = FocusItem::PartName;
                true
            }
            (FocusItem::Move(_) | FocusItem::MoveStepBtn, Key::Down) => {
                self.focus = FocusItem::Slider(SliderKind::Size);
                true
            }

            (FocusItem::Slider(kind), Key::Left | Key::Right) => {
                let dir = if k == Key::Right { 1.0 } else { -1.0 };
                let (lo, hi, def, step) = kind.range();
                let cur = self.slider_value(ed, kind);
                let mut next = (cur + dir * step).clamp(lo, hi);
                if !matches!(kind, SliderKind::InkHue | SliderKind::InkSat | SliderKind::InkVal)
                    && (next - def).abs() < step * 0.45
                {
                    next = def;
                }
                self.apply_slider(ed, kind, next);
                true
            }
            (FocusItem::Slider(kind), Key::Reset | Key::Accept) => {
                self.reset_slider(ed, kind);
                true
            }
            (FocusItem::Slider(kind), Key::Up) => {
                self.focus = match kind {
                    SliderKind::Size => FocusItem::Move(MoveDir::Left),
                    SliderKind::Width => FocusItem::Slider(SliderKind::Size),
                    SliderKind::Height => FocusItem::Slider(SliderKind::Width),
                    SliderKind::Rotate => FocusItem::Slider(SliderKind::Height),
                    SliderKind::Opacity => FocusItem::Slider(SliderKind::Rotate),
                    SliderKind::InkHue => FocusItem::InkSwatch(SWATCH_COLS),
                    SliderKind::InkSat => FocusItem::Slider(SliderKind::InkHue),
                    SliderKind::InkVal => FocusItem::Slider(SliderKind::InkSat),
                };
                true
            }
            (FocusItem::Slider(kind), Key::Down) => {
                self.focus = match kind {
                    SliderKind::Size => FocusItem::Slider(SliderKind::Width),
                    SliderKind::Width => FocusItem::Slider(SliderKind::Height),
                    SliderKind::Height => FocusItem::Slider(SliderKind::Rotate),
                    SliderKind::Rotate => FocusItem::Slider(SliderKind::Opacity),
                    SliderKind::Opacity => FocusItem::Mirror,
                    SliderKind::InkHue => FocusItem::Slider(SliderKind::InkSat),
                    SliderKind::InkSat => FocusItem::Slider(SliderKind::InkVal),
                    SliderKind::InkVal => {
                        if ed.touched_regions.len() > 1 {
                            FocusItem::HideRegion(ed.touched_regions[0])
                        } else {
                            FocusItem::ActionPlace
                        }
                    }
                };
                true
            }

            (FocusItem::Mirror, Key::Right) => {
                self.focus = FocusItem::Wrap;
                true
            }
            (FocusItem::Wrap, Key::Left) => {
                self.focus = FocusItem::Mirror;
                true
            }
            (FocusItem::Mirror, Key::Accept) => ft::ui_toggle_flip(),
            (FocusItem::Wrap, Key::Accept) => ft::ui_toggle_wrap(),
            (FocusItem::Mirror | FocusItem::Wrap, Key::Up) => {
                self.focus = FocusItem::Slider(SliderKind::Opacity);
                true
            }
            (FocusItem::Mirror | FocusItem::Wrap, Key::Down) => {
                self.focus = FocusItem::InkChip(self.selected_ink);
                true
            }

            (FocusItem::InkChip(i), Key::Left) => {
                let ni = i.saturating_sub(1);
                self.selected_ink = ni;
                self.focus = FocusItem::InkChip(ni);
                true
            }
            (FocusItem::InkChip(i), Key::Right) => {
                let ni = (i + 1).min(n_inks - 1);
                self.selected_ink = ni;
                self.focus = FocusItem::InkChip(ni);
                true
            }
            (FocusItem::InkChip(i), Key::Accept) => {
                self.selected_ink = i.min(n_inks - 1);
                self.focus = FocusItem::InkSwatch(0);
                true
            }
            (FocusItem::InkChip(i), Key::Reset) => {
                let idx = i.min(n_inks - 1);
                self.ink_last_rgb[idx] = None;
                ft::ui_set_ink_tint(idx, 0);
                true
            }
            (FocusItem::InkChip(_), Key::Up) => {
                self.focus = FocusItem::Mirror;
                true
            }
            (FocusItem::InkChip(_), Key::Down) => {
                self.focus = FocusItem::InkSwatch(0);
                true
            }

            (FocusItem::InkSwatch(i), Key::Left) => {
                self.focus = FocusItem::InkSwatch(i.saturating_sub(1));
                true
            }
            (FocusItem::InkSwatch(i), Key::Right) => {
                self.focus = FocusItem::InkSwatch((i + 1).min(INK_SWATCHES.len() - 1));
                true
            }
            (FocusItem::InkSwatch(i), Key::Up) => {
                if i >= SWATCH_COLS {
                    self.focus = FocusItem::InkSwatch(i - SWATCH_COLS);
                } else {
                    self.focus = FocusItem::InkChip(self.selected_ink);
                }
                true
            }
            (FocusItem::InkSwatch(i), Key::Down) => {
                if i + SWATCH_COLS < INK_SWATCHES.len() {
                    self.focus = FocusItem::InkSwatch(i + SWATCH_COLS);
                } else {
                    self.focus = FocusItem::Slider(SliderKind::InkHue);
                }
                true
            }
            (FocusItem::InkSwatch(i), Key::Accept) => {
                self.apply_ink_swatch(ed, i);
                true
            }
            (FocusItem::InkSwatch(_), Key::Reset) => {
                self.apply_ink_swatch(ed, 0);
                true
            }

            (FocusItem::HideRegion(p), Key::Left | Key::Right) => {
                let pos = ed.touched_regions.iter().position(|&x| x == p).unwrap_or(0);
                let next = if k == Key::Right {
                    (pos + 1).min(ed.touched_regions.len() - 1)
                } else {
                    pos.saturating_sub(1)
                };
                self.focus = FocusItem::HideRegion(ed.touched_regions[next]);
                true
            }
            (FocusItem::HideRegion(_), Key::Up) => {
                self.focus = FocusItem::Slider(SliderKind::InkVal);
                true
            }
            (FocusItem::HideRegion(_), Key::Down) => {
                self.focus = FocusItem::ActionPlace;
                true
            }
            (FocusItem::HideRegion(p), Key::Accept) => ft::ui_toggle_hide_region(p),

            (FocusItem::ActionPlace, Key::Right) => {
                self.focus = FocusItem::ActionCancel;
                true
            }
            (FocusItem::ActionCancel, Key::Left) => {
                self.focus = FocusItem::ActionPlace;
                true
            }
            (FocusItem::ActionCancel, Key::Right) => {
                self.focus = FocusItem::ActionUndo;
                true
            }
            (FocusItem::ActionUndo, Key::Left) => {
                self.focus = FocusItem::ActionCancel;
                true
            }
            (FocusItem::ActionPlace | FocusItem::ActionCancel | FocusItem::ActionUndo, Key::Up) => {
                self.focus = if ed.touched_regions.len() > 1 {
                    FocusItem::HideRegion(ed.touched_regions[0])
                } else {
                    FocusItem::Slider(SliderKind::InkVal)
                };
                true
            }
            (FocusItem::ActionPlace, Key::Accept) => {
                if ft::ui_commit_editing() {
                    self.sub_view = SubView::Placed;
                    self.focus = FocusItem::PlacedEdit(0);
                    self.clear_drag();
                    true
                } else {
                    false
                }
            }
            (FocusItem::ActionCancel, Key::Accept) => {
                let ok = ft::ui_cancel_editing();
                self.focus = FocusItem::EmptyBrowseDesigns;
                self.clear_drag();
                ok
            }
            (FocusItem::ActionUndo, Key::Accept) => {
                let ok = ft::ui_undo();
                self.clear_drag();
                ok
            }
            _ => false,
        }
    }

    fn key_placed(&mut self, k: Key, snap: &Snapshot) -> bool {
        let n = snap.kept.len();
        match self.focus {
            FocusItem::PlacedUndo => match k {
                Key::Up => {
                    self.focus = FocusItem::SubTab(SubView::Placed);
                    true
                }
                Key::Right => {
                    self.focus = FocusItem::PlacedClearAll;
                    true
                }
                Key::Down => {
                    self.focus = if n > 0 { FocusItem::PlacedEdit(0) } else { FocusItem::EmptyBrowseDesigns };
                    true
                }
                Key::Accept => ft::ui_undo(),
                _ => false,
            },
            FocusItem::PlacedClearAll => match k {
                Key::Up => {
                    self.focus = FocusItem::SubTab(SubView::Placed);
                    true
                }
                Key::Left => {
                    self.focus = FocusItem::PlacedUndo;
                    true
                }
                Key::Down => {
                    self.focus = if n > 0 { FocusItem::PlacedEdit(0) } else { FocusItem::EmptyBrowseDesigns };
                    true
                }
                Key::Accept => ft::ui_clear_all(),
                _ => false,
            },
            FocusItem::EmptyBrowseDesigns => match k {
                Key::Up => {
                    self.focus = FocusItem::PlacedUndo;
                    true
                }
                Key::Accept => {
                    self.set_sub_view(SubView::Designs);
                    true
                }
                _ => false,
            },
            FocusItem::PlacedEdit(i) | FocusItem::PlacedRemove(i) => {
                if n == 0 {
                    self.focus = FocusItem::EmptyBrowseDesigns;
                    return true;
                }
                let is_remove = matches!(self.focus, FocusItem::PlacedRemove(_));
                let i = i.min(n - 1);
                match k {
                    Key::Left if is_remove => {
                        self.focus = FocusItem::PlacedEdit(i);
                        true
                    }
                    Key::Right if !is_remove => {
                        self.focus = FocusItem::PlacedRemove(i);
                        true
                    }
                    Key::Up => {
                        if i == 0 {
                            self.focus = FocusItem::PlacedUndo;
                        } else {
                            self.focus = if is_remove {
                                FocusItem::PlacedRemove(i - 1)
                            } else {
                                FocusItem::PlacedEdit(i - 1)
                            };
                        }
                        true
                    }
                    Key::Down => {
                        let next = (i + 1).min(n - 1);
                        self.focus = if is_remove {
                            FocusItem::PlacedRemove(next)
                        } else {
                            FocusItem::PlacedEdit(next)
                        };
                        true
                    }
                    Key::Accept => {
                        if is_remove {
                            let ok = ft::ui_delete_placed(i);
                            let rem = n.saturating_sub(1);
                            self.focus = if rem == 0 {
                                FocusItem::EmptyBrowseDesigns
                            } else {
                                FocusItem::PlacedRemove(i.min(rem - 1))
                            };
                            ok
                        } else {
                            self.edit_placed(i)
                        }
                    }
                    _ => false,
                }
            }
            _ => {
                self.focus = if n > 0 { FocusItem::PlacedEdit(0) } else { FocusItem::EmptyBrowseDesigns };
                true
            }
        }
    }

    pub fn update(
        &mut self,
        view: Rect,
        query: &str,
        mouse: Option<(f32, f32)>,
        down: bool,
        click: bool,
        wheel: f32,
    ) -> bool {
        self.set_query(query);
        self.last_view = view;
        if !enabled() {
            self.clear_drag();
            return false;
        }
        if !down {
            self.drag_slider = None;
            self.hold_move = None;
        }
        self.hover = None;

        let Some((mx, my)) = mouse else {
            return false;
        };
        if !view.contains(mx, my) && self.drag_slider.is_none() && self.hold_move.is_none() {
            return false;
        }

        let snap = take_snapshot(self.filter, &self.query);
        let tg = top_geo(view);

        // Top sub-view tabs
        for &(sv, r) in &tg.tabs {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::SubTab(sv));
                if click {
                    self.set_sub_view(sv);
                    return true;
                }
            }
        }

        match self.sub_view {
            SubView::Designs => self.update_designs(&tg, &snap, mx, my, click, wheel),
            SubView::Edit => self.update_edit(&tg, &snap, mx, my, down, click, wheel),
            SubView::Placed => self.update_placed(&tg, &snap, mx, my, click, wheel),
        }
    }

    fn update_designs(&mut self, tg: &TopGeo, snap: &Snapshot, mx: f32, my: f32, click: bool, wheel: f32) -> bool {
        let dg = designs_geo(tg.body, snap, self.filter, self.design_scroll);
        let max_scroll = (dg.content_h - dg.grid.h).max(0.0);
        self.design_scroll = self.design_scroll.clamp(0.0, max_scroll);
        if wheel != 0.0 && tg.body.contains(mx, my) {
            self.design_scroll = (self.design_scroll + wheel * 72.0).clamp(0.0, max_scroll);
            return true;
        }
        for &(f, r) in &dg.filters {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::Filter(f));
                if click {
                    self.filter = f;
                    self.design_scroll = 0.0;
                    self.focus = FocusItem::Filter(f);
                    return true;
                }
            }
        }
        if dg.grid.contains(mx, my) {
            for &(idx, r) in &dg.cards {
                if r.contains(mx, my) {
                    self.hover = Some(FocusItem::DesignCard(idx));
                    if click {
                        let id = snap.filtered_designs[idx].id.clone();
                        self.begin_design(&id);
                        return true;
                    }
                    break;
                }
            }
        }
        click && tg.body.contains(mx, my)
    }

    fn update_edit(
        &mut self,
        tg: &TopGeo,
        snap: &Snapshot,
        mx: f32,
        my: f32,
        down: bool,
        click: bool,
        wheel: f32,
    ) -> bool {
        let eg = edit_geo(tg.body, snap.editing.as_ref(), self.edit_scroll);
        let max_scroll = (eg.content_h - eg.viewport.h).max(0.0);
        self.edit_scroll = self.edit_scroll.clamp(0.0, max_scroll);
        if wheel != 0.0 && tg.body.contains(mx, my) && self.drag_slider.is_none() {
            self.edit_scroll = (self.edit_scroll + wheel * 64.0).clamp(0.0, max_scroll);
            return true;
        }

        let Some(ed) = snap.editing.as_ref() else {
            if let Some(r) = eg.empty_designs
                && r.contains(mx, my)
            {
                self.hover = Some(FocusItem::EmptyBrowseDesigns);
                if click {
                    self.set_sub_view(SubView::Designs);
                    return true;
                }
            }
            if let Some(r) = eg.empty_placed
                && r.contains(mx, my)
            {
                self.hover = Some(FocusItem::EmptyViewPlaced);
                if click {
                    self.set_sub_view(SubView::Placed);
                    return true;
                }
            }
            return click && tg.body.contains(mx, my);
        };

        self.selected_ink = self.selected_ink.min(ink_count(ed) - 1);

        // Active slider drag continues even if pointer leaves the track vertically
        if let Some(kind) = self.drag_slider {
            if down || click {
                let track = eg
                    .sliders
                    .iter()
                    .chain(eg.hsv_sliders.iter())
                    .find(|(k, _, _)| *k == kind)
                    .map(|(_, _, tr)| *tr);
                if let Some(tr) = track {
                    self.apply_slider_at_x(ed, kind, tr, mx);
                }
                return true;
            }
        }

        // Held move button repeats smoothly
        if let Some((dir, frames)) = self.hold_move {
            let over = eg
                .move_btns
                .iter()
                .find(|(d, _)| *d == dir)
                .is_some_and(|(_, r)| r.contains(mx, my));
            if down && over {
                let nf = frames.saturating_add(1);
                self.hold_move = Some((dir, nf));
                if nf >= HOLD_DELAY_FRAMES && (nf - HOLD_DELAY_FRAMES) % HOLD_REPEAT_FRAMES == 0 {
                    let (dx, dy) = dir.vec(self.move_step.meters());
                    ft::ui_nudge_move(dx, dy);
                }
                return true;
            } else {
                self.hold_move = None;
            }
        }

        if !eg.viewport.contains(mx, my) {
            return false;
        }

        // Hover detection + clicks
        if eg.part_prev.contains(mx, my) {
            self.hover = Some(FocusItem::PartPrev);
            if click {
                self.focus = FocusItem::PartName;
                self.jump_part_delta(ed, -1);
                return true;
            }
        } else if eg.part_next.contains(mx, my) || eg.part_name.contains(mx, my) {
            self.hover = Some(if eg.part_next.contains(mx, my) { FocusItem::PartNext } else { FocusItem::PartName });
            if click {
                self.focus = FocusItem::PartName;
                self.jump_part_delta(ed, 1);
                return true;
            }
        }

        for &(dir, r) in &eg.move_btns {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::Move(dir));
                if click {
                    self.focus = FocusItem::Move(dir);
                    let (dx, dy) = dir.vec(self.move_step.meters());
                    ft::ui_nudge_move(dx, dy);
                    self.hold_move = Some((dir, 0));
                    return true;
                }
            }
        }
        if eg.move_step.contains(mx, my) {
            self.hover = Some(FocusItem::MoveStepBtn);
            if click {
                self.focus = FocusItem::MoveStepBtn;
                self.move_step = self.move_step.next();
                return true;
            }
        }

        for &(kind, row, tr) in eg.sliders.iter().chain(eg.hsv_sliders.iter()) {
            if row.contains(mx, my) {
                self.hover = Some(FocusItem::Slider(kind));
                if click {
                    self.focus = FocusItem::Slider(kind);
                    if mx >= tr.x - 14.0 && mx <= tr.right() + 14.0 {
                        self.drag_slider = Some(kind);
                        self.apply_slider_at_x(ed, kind, tr, mx);
                    } else if mx > tr.right() + 14.0 {
                        self.reset_slider(ed, kind);
                    }
                    return true;
                }
            }
        }

        if eg.mirror.contains(mx, my) {
            self.hover = Some(FocusItem::Mirror);
            if click {
                self.focus = FocusItem::Mirror;
                ft::ui_toggle_flip();
                return true;
            }
        }
        if eg.wrap.contains(mx, my) {
            self.hover = Some(FocusItem::Wrap);
            if click {
                self.focus = FocusItem::Wrap;
                ft::ui_toggle_wrap();
                return true;
            }
        }

        for &(i, r) in &eg.ink_chips {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::InkChip(i));
                if click {
                    self.selected_ink = i;
                    self.focus = FocusItem::InkChip(i);
                    return true;
                }
            }
        }

        for &(i, r) in &eg.ink_swatches {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::InkSwatch(i));
                if click {
                    self.focus = FocusItem::InkSwatch(i);
                    self.apply_ink_swatch(ed, i);
                    return true;
                }
            }
        }

        for &(part_idx, r) in &eg.overflow_pills {
            if r.contains(mx, my) {
                self.hover = Some(FocusItem::HideRegion(part_idx));
                if click {
                    self.focus = FocusItem::HideRegion(part_idx);
                    ft::ui_toggle_hide_region(part_idx);
                    return true;
                }
            }
        }

        if eg.btn_place.contains(mx, my) {
            self.hover = Some(FocusItem::ActionPlace);
            if click {
                if ft::ui_commit_editing() {
                    self.sub_view = SubView::Placed;
                    self.focus = FocusItem::PlacedEdit(0);
                    self.clear_drag();
                }
                return true;
            }
        }
        if eg.btn_cancel.contains(mx, my) {
            self.hover = Some(FocusItem::ActionCancel);
            if click {
                ft::ui_cancel_editing();
                self.focus = FocusItem::EmptyBrowseDesigns;
                self.clear_drag();
                return true;
            }
        }
        if eg.btn_undo.contains(mx, my) {
            self.hover = Some(FocusItem::ActionUndo);
            if click {
                ft::ui_undo();
                self.clear_drag();
                return true;
            }
        }

        click
    }

    fn apply_slider_at_x(&mut self, ed: &EditSnap, kind: SliderKind, tr: Rect, mx: f32) {
        let t = ((mx - tr.x) / tr.w.max(1.0)).clamp(0.0, 1.0);
        let (lo, hi, def, step) = kind.range();
        let mut val = lo + t * (hi - lo);
        if !matches!(kind, SliderKind::InkHue | SliderKind::InkSat | SliderKind::InkVal) {
            if (val - def).abs() <= SNAP_RATIO * (hi - lo) {
                val = def;
            } else {
                val = ((val / step).round() * step).clamp(lo, hi);
            }
        }
        self.apply_slider(ed, kind, val);
    }

    fn update_placed(&mut self, tg: &TopGeo, snap: &Snapshot, mx: f32, my: f32, click: bool, wheel: f32) -> bool {
        let pg = placed_geo(tg.body, snap.kept.len(), self.placed_scroll);
        let max_scroll = (pg.content_h - pg.list_view.h).max(0.0);
        self.placed_scroll = self.placed_scroll.clamp(0.0, max_scroll);
        if wheel != 0.0 && tg.body.contains(mx, my) {
            self.placed_scroll = (self.placed_scroll + wheel * 64.0).clamp(0.0, max_scroll);
            return true;
        }
        if pg.btn_undo.contains(mx, my) {
            self.hover = Some(FocusItem::PlacedUndo);
            if click {
                ft::ui_undo();
                return true;
            }
        }
        if pg.btn_clear.contains(mx, my) {
            self.hover = Some(FocusItem::PlacedClearAll);
            if click {
                ft::ui_clear_all();
                return true;
            }
        }
        if let Some(r) = pg.empty_browse
            && r.contains(mx, my)
        {
            self.hover = Some(FocusItem::EmptyBrowseDesigns);
            if click {
                self.set_sub_view(SubView::Designs);
                return true;
            }
        }
        if pg.list_view.contains(mx, my) {
            for &(i, _, ed_r, rem_r) in &pg.rows {
                if ed_r.contains(mx, my) {
                    self.hover = Some(FocusItem::PlacedEdit(i));
                    if click {
                        self.edit_placed(i);
                        return true;
                    }
                } else if rem_r.contains(mx, my) {
                    self.hover = Some(FocusItem::PlacedRemove(i));
                    if click {
                        ft::ui_delete_placed(i);
                        return true;
                    }
                }
            }
        }
        click && tg.body.contains(mx, my)
    }

    pub fn draw(&self, g: &mut Gfx, view: Rect, query: &str, pad: bool) {
        let snap = take_snapshot(self.filter, query);
        let tg = top_geo(view);
        let outer_clip = Rect::new(view.x - 6.0, view.y - 6.0, view.w + 12.0, view.h + 12.0);

        // Header line
        let live = snap.ready && snap.mesh_ready;
        let lead_name = if snap.edit_lead == ft::JASON { "Jason" } else { "Lucia" };
        let head = if !live {
            if snap.reason.is_empty() {
                "Waiting for Freeform Ink skin surface mesh...".to_string()
            } else {
                snap.reason.clone()
            }
        } else {
            format!("Freeform Ink ({lead_name}) \u{b7} Place anywhere on skin, then press Wear to save.")
        };
        g.text_in(&head, tg.header, T_CAPTION, Weight::Regular, if live { MIST_DIM } else { WARNING }, Align::Left);

        // Top 3 sub-view pills
        let labels = [
            format!("Designs ({})", snap.total_designs),
            if snap.editing.is_some() {
                "Transform & Ink *".to_string()
            } else {
                "Transform & Ink".to_string()
            },
            format!("Placed ({})", snap.kept.len()),
        ];
        for (i, &(sv, r)) in tg.tabs.iter().enumerate() {
            let active = self.sub_view == sv;
            let hov = self.hover == Some(FocusItem::SubTab(sv));
            let fill = if active {
                CHAMPAGNE
            } else if hov {
                STEEL_HI
            } else {
                STEEL
            };
            g.rrect(r, RADIUS, fill);
            if !active && sv == SubView::Edit && snap.editing.is_some() {
                g.stroke(r, RADIUS, 1.5, CHAMPAGNE.faded(0.8));
            }
            g.text_in(
                &labels[i],
                r,
                T_CAPTION + 1.0,
                Weight::Semibold,
                if active { GRAPHITE } else { IVORY },
                Align::Center,
            );
            if pad && self.focus == FocusItem::SubTab(sv) {
                g.stroke(r.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
            }
        }

        match self.sub_view {
            SubView::Designs => self.draw_designs(g, &tg, &snap, query, pad, outer_clip),
            SubView::Edit => self.draw_edit(g, &tg, &snap, pad, outer_clip),
            SubView::Placed => self.draw_placed(g, &tg, &snap, pad, outer_clip),
        }
    }

    fn draw_scrollbar(g: &mut Gfx, area: Rect, scroll: f32, content_h: f32) {
        if content_h <= area.h + 1.0 {
            return;
        }
        let max = (content_h - area.h).max(1.0);
        let track = Rect::new(area.right() + 4.0, area.y, SCROLLBAR_W, area.h);
        g.rrect(track, 4.0, STEEL.faded(0.45));
        let th = (area.h / content_h * track.h).max(32.0);
        let ty = track.y + (scroll / max).clamp(0.0, 1.0) * (track.h - th);
        g.rrect(Rect::new(track.x, ty, SCROLLBAR_W, th), 4.0, MIST.faded(0.8));
    }

    fn draw_designs(&self, g: &mut Gfx, tg: &TopGeo, snap: &Snapshot, query: &str, pad: bool, outer_clip: Rect) {
        let dg = designs_geo(tg.body, snap, self.filter, self.design_scroll);
        let flabels = [
            format!("All ({})", snap.total_designs),
            format!("In-Game ({})", snap.ingame_designs),
            format!("User ({})", snap.user_designs),
        ];
        for (i, &(f, r)) in dg.filters.iter().enumerate() {
            let active = self.filter == f;
            let hov = self.hover == Some(FocusItem::Filter(f));
            g.rrect(
                r,
                r.h / 2.0,
                if active {
                    CHAMPAGNE.faded(0.24)
                } else if hov {
                    STEEL_HI
                } else {
                    STEEL.faded(0.65)
                },
            );
            if active {
                g.stroke(r, r.h / 2.0, 1.5, CHAMPAGNE);
            }
            g.text_in(
                &flabels[i],
                r,
                T_CAPTION,
                Weight::Semibold,
                if active { IVORY } else { MIST },
                Align::Center,
            );
            if pad && self.focus == FocusItem::Filter(f) {
                g.stroke(r.inset(-2.5), r.h / 2.0 + 2.5, 2.5, CHAMPAGNE_HI);
            }
        }
        let shown_lbl = if query.trim().is_empty() {
            format!("{} shown", snap.filtered_designs.len())
        } else {
            format!("{} match", snap.filtered_designs.len())
        };
        g.text_in(&shown_lbl, dg.count_rect, T_CAPTION - 1.0, Weight::Regular, MIST_DIM, Align::Right);

        g.clip(dg.grid.inset(-3.0));
        if snap.filtered_designs.is_empty() {
            let msg = if !query.trim().is_empty() {
                format!("No designs match \"{}\"", query.trim())
            } else if self.filter == DesignFilter::User {
                "No custom user images yet.".to_string()
            } else {
                "No tattoo designs loaded yet.".to_string()
            };
            g.text_in(
                &msg,
                Rect::new(dg.grid.x, dg.grid.y + 28.0, dg.grid.w, 30.0),
                T_BODY,
                Weight::Semibold,
                MIST,
                Align::Center,
            );
        } else {
            let editing_id = snap.editing.as_ref().map(|e| e.tattoo.design_id.as_str());
            for &(idx, r) in &dg.cards {
                let d = &snap.filtered_designs[idx];
                let hov = self.hover == Some(FocusItem::DesignCard(idx));
                let is_cur = editing_id == Some(d.id.as_str());
                g.rrect(r, RADIUS, if hov { STEEL_HI } else { STEEL });
                if is_cur {
                    g.stroke(r, RADIUS, 2.0, CHAMPAGNE);
                } else if hov {
                    g.stroke(r, RADIUS, 1.5, CHAMPAGNE.faded(0.6));
                } else {
                    g.stroke(r, RADIUS, 1.0, STEEL_HI);
                }

                let plate = Rect::new(r.x + 8.0, r.y + 8.0, r.w - 16.0, (r.h - 56.0).max(40.0));
                g.rrect(plate, 7.0, THUMB_PLATE_BG);
                if let Some(rgba) = d.thumb_rgba.as_ref()
                    && d.thumb_side > 0
                    && rgba.len() >= (d.thumb_side as usize * d.thumb_side as usize * 4)
                {
                    let side = plate.w.min(plate.h) - 8.0;
                    let img_r = Rect::new(
                        plate.x + (plate.w - side) / 2.0,
                        plate.y + (plate.h - side) / 2.0,
                        side,
                        side,
                    );
                    g.image(
                        ImageRef { w: u32::from(d.thumb_side), h: u32::from(d.thumb_side), rgba: rgba.as_slice() },
                        img_r,
                        Color::rgb(0xFFFFFF),
                    );
                } else {
                    icon(
                        g,
                        Icon::Tattoo,
                        plate.x + plate.w / 2.0,
                        plate.y + plate.h / 2.0,
                        34.0,
                        GRAPHITE.faded(0.6),
                    );
                }
                let tr = Rect::new(r.x + 8.0, plate.bottom() + 4.0, r.w - 16.0, 22.0);
                g.text_in(&d.title, tr, T_CAPTION, Weight::Semibold, IVORY, Align::Left);
                let grp = if d.group.is_empty() {
                    if d.is_user { "User" } else { "In-Game" }
                } else {
                    d.group.as_str()
                };
                let gr = Rect::new(r.x + 8.0, tr.bottom(), r.w - 16.0, 18.0);
                g.text_in(grp, gr, T_CAPTION - 2.0, Weight::Regular, MIST_DIM, Align::Left);

                if pad && self.focus == FocusItem::DesignCard(idx) {
                    g.stroke(r.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
                }
            }
        }
        g.clip(outer_clip);
        Self::draw_scrollbar(g, dg.grid, self.design_scroll, dg.content_h);

        if let Some(tip_r) = dg.tip_rect {
            g.rrect(tip_r, RADIUS, SLATE_HI);
            g.stroke(tip_r, RADIUS, 1.0, STEEL_HI);
            let dir = if snap.user_dir.is_empty() {
                "your freeform tattoos folder"
            } else {
                snap.user_dir.as_str()
            };
            let tip = format!("Drop PNG/BMP/TGA images into {dir}");
            g.text_in(&tip, tip_r.inset(6.0), T_CAPTION - 1.0, Weight::Regular, CHAMPAGNE_HI, Align::Center);
        }
    }

    fn draw_edit(&self, g: &mut Gfx, tg: &TopGeo, snap: &Snapshot, pad: bool, outer_clip: Rect) {
        let eg = edit_geo(tg.body, snap.editing.as_ref(), self.edit_scroll);
        g.clip(eg.viewport.inset(-3.0));

        let Some(ed) = snap.editing.as_ref() else {
            if let Some(card) = eg.empty_card {
                g.rrect(card, RADIUS, SLATE_HI);
                g.stroke(card, RADIUS, 1.0, STEEL_HI);
                g.text_in(
                    "No tattoo being edited",
                    Rect::new(card.x + 14.0, card.y + 18.0, card.w - 28.0, 28.0),
                    T_BODY,
                    Weight::Semibold,
                    IVORY,
                    Align::Center,
                );
                g.text_in(
                    "Pick a tattoo from Designs or select one in Placed.",
                    Rect::new(card.x + 14.0, card.y + 52.0, card.w - 28.0, 26.0),
                    T_CAPTION + 1.0,
                    Weight::Regular,
                    MIST_DIM,
                    Align::Center,
                );
            }
            if let Some(r) = eg.empty_designs {
                let hov = self.hover == Some(FocusItem::EmptyBrowseDesigns);
                g.rrect(r, RADIUS, if hov { CHAMPAGNE_HI } else { CHAMPAGNE });
                g.text_in("Browse Designs", r, T_CAPTION + 1.0, Weight::Semibold, GRAPHITE, Align::Center);
                if pad && self.focus == FocusItem::EmptyBrowseDesigns {
                    g.stroke(r.inset(-3.0), RADIUS + 3.0, 2.5, IVORY);
                }
            }
            if let Some(r) = eg.empty_placed {
                let hov = self.hover == Some(FocusItem::EmptyViewPlaced);
                g.rrect(r, RADIUS, if hov { STEEL_HI } else { STEEL });
                g.text_in(
                    &format!("Placed ({})", snap.kept.len()),
                    r,
                    T_CAPTION + 1.0,
                    Weight::Semibold,
                    IVORY,
                    Align::Center,
                );
                if pad && self.focus == FocusItem::EmptyViewPlaced {
                    g.stroke(r.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
                }
            }
            g.clip(outer_clip);
            return;
        };

        // 1. Active design header
        let part_idx = ed.tattoo.part_idx.min(ft::PART_COUNT - 1);
        let part_name = ft::PARTS[part_idx].name;
        let mode_tag = if ed.existing_idx.is_some() { "Editing placed" } else { "New placement" };
        g.text_in(
            &ed.tattoo.design_title,
            Rect::new(eg.title_row.x, eg.title_row.y, eg.title_row.w * 0.62, eg.title_row.h),
            T_BODY - 1.0,
            Weight::Semibold,
            IVORY,
            Align::Left,
        );
        g.text_in(
            &format!("{mode_tag} \u{b7} {part_name}"),
            Rect::new(eg.title_row.x + eg.title_row.w * 0.62, eg.title_row.y, eg.title_row.w * 0.38, eg.title_row.h),
            T_CAPTION,
            Weight::Regular,
            CHAMPAGNE,
            Align::Right,
        );

        // 2. Body part jumper row
        g.text_in("Body Part", eg.part_label, T_CAPTION + 1.0, Weight::Regular, MIST, Align::Left);
        for (btn, r, lbl) in [
            (FocusItem::PartPrev, eg.part_prev, "<"),
            (FocusItem::PartNext, eg.part_next, ">"),
        ] {
            let hov = self.hover == Some(btn);
            g.rrect(r, RADIUS, if hov { STEEL_HI } else { STEEL });
            g.text_in(lbl, r, T_BODY, Weight::Semibold, IVORY, Align::Center);
        }
        let p_hov = self.hover == Some(FocusItem::PartName);
        g.rrect(eg.part_name, RADIUS, if p_hov { STEEL_HI } else { SLATE_HI });
        g.stroke(eg.part_name, RADIUS, 1.0, STEEL_HI);
        g.text_in(
            &format!("{part_name}  ({}/{})", part_idx + 1, ft::PART_COUNT),
            eg.part_name,
            T_CAPTION + 1.0,
            Weight::Semibold,
            IVORY,
            Align::Center,
        );
        if pad && self.focus == FocusItem::PartName {
            g.stroke(eg.part_name.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }

        // 3. Move nudge row + Step toggle
        g.text_in("Move", eg.move_label, T_CAPTION + 1.0, Weight::Regular, MIST, Align::Left);
        for &(dir, r) in &eg.move_btns {
            let hov = self.hover == Some(FocusItem::Move(dir));
            let held = self.hold_move.is_some_and(|(d, _)| d == dir);
            g.rrect(r, 8.0, if held { CHAMPAGNE } else if hov { STEEL_HI } else { STEEL });
            g.text_in(
                dir.label(),
                r,
                T_CAPTION,
                Weight::Semibold,
                if held { GRAPHITE } else { IVORY },
                Align::Center,
            );
            if pad && self.focus == FocusItem::Move(dir) {
                g.stroke(r.inset(-2.5), 10.5, 2.5, CHAMPAGNE_HI);
            }
        }
        let sh = self.hover == Some(FocusItem::MoveStepBtn);
        g.rrect(eg.move_step, 8.0, if sh { STEEL_HI } else { SLATE_HI });
        g.stroke(eg.move_step, 8.0, 1.0, CHAMPAGNE.faded(0.55));
        g.text_in(self.move_step.label(), eg.move_step, T_CAPTION - 1.0, Weight::Semibold, CHAMPAGNE_HI, Align::Center);
        if pad && self.focus == FocusItem::MoveStepBtn {
            g.stroke(eg.move_step.inset(-2.5), 10.5, 2.5, CHAMPAGNE_HI);
        }

        // 4. 5 transform sliders
        for &(kind, row, tr) in &eg.sliders {
            self.draw_slider(g, ed, kind, row, tr, pad, None);
        }

        // 5. Mirror & Wrap Limb toggles
        for (item, r, label, on) in [
            (FocusItem::Mirror, eg.mirror, if ed.tattoo.flip { "Mirror: On" } else { "Mirror: Off" }, ed.tattoo.flip),
            (FocusItem::Wrap, eg.wrap, if ed.tattoo.wrap { "Wrap Limb: On" } else { "Wrap Limb: Off" }, ed.tattoo.wrap),
        ] {
            let hov = self.hover == Some(item);
            g.rrect(
                r,
                RADIUS,
                if on {
                    CHAMPAGNE.faded(0.24)
                } else if hov {
                    STEEL_HI
                } else {
                    STEEL
                },
            );
            if on {
                g.stroke(r, RADIUS, 1.5, CHAMPAGNE);
            }
            g.text_in(label, r, T_CAPTION + 1.0, Weight::Semibold, if on { IVORY } else { MIST }, Align::Center);
            if pad && self.focus == item {
                g.stroke(r.inset(-2.5), RADIUS + 2.5, 2.5, CHAMPAGNE_HI);
            }
        }

        // 6. Ink Recolor section
        let sel_ink = self.selected_ink.min(ink_count(ed) - 1);
        let cur_tint = ed.tattoo.tint[sel_ink];
        let cur_rgb = ink_display_rgb(ed, sel_ink);
        let ink_status = if (cur_tint & ft::K_SET) == 0 {
            "Original".to_string()
        } else if cur_tint == ft::K_SET {
            "Black Ink".to_string()
        } else {
            sw::rgb_to_hex(cur_rgb)
        };
        g.text_in("INK RECOLOR", eg.ink_head, T_CAPTION - 1.0, Weight::Semibold, MIST_DIM, Align::Left);
        g.text_in(
            &format!("Ink {} \u{b7} {ink_status}", sel_ink + 1),
            eg.ink_head,
            T_CAPTION - 1.0,
            Weight::Semibold,
            CHAMPAGNE,
            Align::Right,
        );

        for &(i, r) in &eg.ink_chips {
            let active = i == sel_ink;
            let hov = self.hover == Some(FocusItem::InkChip(i));
            let tinted = (ed.tattoo.tint[i] & ft::K_SET) != 0;
            g.rrect(
                r,
                r.h / 2.0,
                if active {
                    CHAMPAGNE.faded(0.24)
                } else if hov {
                    STEEL_HI
                } else {
                    STEEL
                },
            );
            if active {
                g.stroke(r, r.h / 2.0, 1.5, CHAMPAGNE);
            }
            let dot_rgb = ink_display_rgb(ed, i);
            let dot_c = sw::rgb_color(dot_rgb);
            let cy = r.y + r.h / 2.0;
            g.circle(r.x + 17.0, cy, 8.0, dot_c);
            g.ring(r.x + 17.0, cy, 8.0, 1.2, IVORY.faded(0.65));
            let lbl = if tinted { format!("Ink {}*", i + 1) } else { format!("Ink {}", i + 1) };
            g.text_in(
                &lbl,
                Rect::new(r.x + 30.0, r.y, r.w - 36.0, r.h),
                T_CAPTION,
                Weight::Semibold,
                if active { IVORY } else { MIST },
                Align::Left,
            );
            if pad && self.focus == FocusItem::InkChip(i) {
                g.stroke(r.inset(-2.5), r.h / 2.0 + 2.5, 2.5, CHAMPAGNE_HI);
            }
        }

        // Curated swatches
        for &(i, r) in &eg.ink_swatches {
            let sw_entry = &INK_SWATCHES[i];
            let active = cur_tint == sw_entry.tint;
            let hov = self.hover == Some(FocusItem::InkSwatch(i));
            g.rrect(
                r,
                7.0,
                if active {
                    CHAMPAGNE.faded(0.24)
                } else if hov {
                    STEEL_HI
                } else {
                    SLATE_HI
                },
            );
            if active {
                g.stroke(r, 7.0, 1.5, CHAMPAGNE);
            } else {
                g.stroke(r, 7.0, 1.0, STEEL);
            }
            let dot_rgb = if i == 0 { ink_orig_rgb(ed, sel_ink) } else { sw_entry.dot };
            let cy = r.y + r.h / 2.0;
            g.circle(r.x + 13.0, cy, 6.5, sw::rgb_color(dot_rgb));
            g.ring(r.x + 13.0, cy, 6.5, 1.0, IVORY.faded(0.55));
            g.text_in(
                sw_entry.name,
                Rect::new(r.x + 23.0, r.y, (r.w - 26.0).max(16.0), r.h),
                T_CAPTION - 2.0,
                Weight::Regular,
                if active { IVORY } else { MIST },
                Align::Left,
            );
            if pad && self.focus == FocusItem::InkSwatch(i) {
                g.stroke(r.inset(-2.5), 9.5, 2.5, CHAMPAGNE_HI);
            }
        }

        // Compact HSV fine-tune sliders
        let accent_c = sw::rgb_color(cur_rgb);
        for &(kind, row, tr) in &eg.hsv_sliders {
            self.draw_slider(g, ed, kind, row, tr, pad, Some(accent_c));
        }

        // 7. Overflow Mask (Region Hide)
        if let Some(head) = eg.overflow_head {
            g.text_in(
                "CLIP OVERFLOW (CLICK TO HIDE SPILLOVER)",
                head,
                T_CAPTION - 2.0,
                Weight::Semibold,
                MIST_DIM,
                Align::Left,
            );
            for &(part_idx, r) in &eg.overflow_pills {
                let hidden = (ed.tattoo.hide_mask & (1u32 << part_idx)) != 0;
                let hov = self.hover == Some(FocusItem::HideRegion(part_idx));
                g.rrect(
                    r,
                    8.0,
                    if hidden {
                        DANGER.faded(0.28)
                    } else if hov {
                        STEEL_HI
                    } else {
                        STEEL
                    },
                );
                if hidden {
                    g.stroke(r, 8.0, 1.5, DANGER);
                }
                let lbl = if hidden {
                    format!("Hide: {}", ft::PARTS[part_idx].name)
                } else {
                    ft::PARTS[part_idx].name.to_string()
                };
                g.text_in(
                    &lbl,
                    r.inset(4.0),
                    T_CAPTION - 1.0,
                    Weight::Semibold,
                    if hidden { IVORY } else { MIST },
                    Align::Center,
                );
                if pad && self.focus == FocusItem::HideRegion(part_idx) {
                    g.stroke(r.inset(-2.5), 10.5, 2.5, CHAMPAGNE_HI);
                }
            }
        }

        // 8. Action buttons (Place Tattoo, Cancel, Undo)
        let p_hov = self.hover == Some(FocusItem::ActionPlace);
        g.rrect(eg.btn_place, RADIUS, if p_hov { CHAMPAGNE_HI } else { CHAMPAGNE });
        g.text_in("Place Tattoo", eg.btn_place, T_BODY - 1.0, Weight::Semibold, GRAPHITE, Align::Center);
        if pad && self.focus == FocusItem::ActionPlace {
            g.stroke(eg.btn_place.inset(-3.0), RADIUS + 3.0, 2.5, IVORY);
        }

        let c_hov = self.hover == Some(FocusItem::ActionCancel);
        g.rrect(eg.btn_cancel, RADIUS, if c_hov { STEEL_HI } else { STEEL });
        g.text_in("Cancel", eg.btn_cancel, T_CAPTION + 1.0, Weight::Semibold, IVORY, Align::Center);
        if pad && self.focus == FocusItem::ActionCancel {
            g.stroke(eg.btn_cancel.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }

        let u_hov = self.hover == Some(FocusItem::ActionUndo);
        g.rrect(
            eg.btn_undo,
            RADIUS,
            if snap.can_undo && u_hov {
                STEEL_HI
            } else if snap.can_undo {
                STEEL
            } else {
                STEEL.faded(0.45)
            },
        );
        g.text_in(
            "Undo",
            eg.btn_undo,
            T_CAPTION + 1.0,
            Weight::Semibold,
            if snap.can_undo { IVORY } else { MIST_DIM },
            Align::Center,
        );
        if pad && self.focus == FocusItem::ActionUndo {
            g.stroke(eg.btn_undo.inset(-3.0), RADIUS + 3.0, 2.5, CHAMPAGNE_HI);
        }

        g.clip(outer_clip);
        Self::draw_scrollbar(g, eg.viewport, self.edit_scroll, eg.content_h);
    }

    fn draw_slider(
        &self,
        g: &mut Gfx,
        ed: &EditSnap,
        kind: SliderKind,
        row: Rect,
        tr: Rect,
        pad: bool,
        accent: Option<Color>,
    ) {
        let (lo, hi, def, step) = kind.range();
        let val = self.slider_value(ed, kind);
        let t = ((val - lo) / (hi - lo)).clamp(0.0, 1.0);
        let is_hsv = matches!(kind, SliderKind::InkHue | SliderKind::InkSat | SliderKind::InkVal);
        let changed = !is_hsv && (val - def).abs() > step * 0.25;
        let fill_col = accent.unwrap_or(CHAMPAGNE);

        g.text_in(
            kind.label(),
            Rect::new(row.x, row.y, LABEL_W - 6.0, row.h),
            if is_hsv { T_CAPTION } else { T_CAPTION + 1.0 },
            Weight::Regular,
            MIST,
            Align::Left,
        );
        g.rrect(tr, 3.0, STEEL.faded(0.75));
        if kind == SliderKind::InkHue {
            // Subtle rainbow hue strip on the Hue slider track
            let segs = 24;
            let sw = tr.w / segs as f32;
            for i in 0..segs {
                let h = i as f32 / segs as f32 * 360.0;
                g.rrect(
                    Rect::new(tr.x + i as f32 * sw, tr.y, sw + 0.5, tr.h),
                    0.0,
                    sw::rgb_color(sw::hsv_to_rgb(h, 0.9, 0.9)),
                );
            }
        } else if is_hsv {
            g.rrect(Rect::new(tr.x, tr.y, (tr.w * t).max(2.0), tr.h), 3.0, fill_col);
        } else {
            let mark = ((def - lo) / (hi - lo)).clamp(0.0, 1.0);
            g.rrect(Rect::new(tr.x + tr.w * mark - 1.0, tr.y - 4.0, 2.0, 14.0), 1.0, MIST_DIM);
            if changed {
                let a = tr.x + tr.w * mark.min(t);
                let b = tr.x + tr.w * mark.max(t);
                g.rrect(Rect::new(a, tr.y, (b - a).max(2.0), tr.h), 3.0, CHAMPAGNE.faded(0.85));
            }
        }

        let knob = if self.drag_slider == Some(kind) {
            CHAMPAGNE_HI
        } else if is_hsv {
            IVORY
        } else if changed {
            CHAMPAGNE
        } else {
            MIST
        };
        g.circle(tr.x + tr.w * t, tr.y + tr.h / 2.0, if is_hsv { 7.5 } else { 8.5 }, knob);
        let vr = Rect::new(row.right() - VALUE_W + 6.0, row.y, VALUE_W - 6.0, row.h);
        g.text_in(
            &Self::format_slider_value(kind, val),
            vr,
            if is_hsv { T_CAPTION - 1.0 } else { T_CAPTION + 1.0 },
            Weight::Regular,
            if changed || is_hsv { IVORY } else { MIST_DIM },
            Align::Right,
        );
        if pad && self.focus == FocusItem::Slider(kind) {
            g.stroke(row.inset(-1.5), RADIUS, 2.0, CHAMPAGNE_HI);
        }
    }

    fn draw_placed(&self, g: &mut Gfx, tg: &TopGeo, snap: &Snapshot, pad: bool, outer_clip: Rect) {
        let pg = placed_geo(tg.body, snap.kept.len(), self.placed_scroll);
        let n = snap.kept.len();
        let sum = match n {
            0 => "No tattoos placed".to_string(),
            1 => "1 placed tattoo".to_string(),
            _ => format!("{n} placed tattoos"),
        };
        let sum = if snap.has_unworn_kept {
            format!("{sum} \u{b7} Press Wear to apply")
        } else {
            sum
        };
        g.text_in(&sum, pg.summary, T_CAPTION + 1.0, Weight::Semibold, if snap.has_unworn_kept { CHAMPAGNE } else { MIST }, Align::Left);

        // Undo & Clear all buttons
        let u_hov = self.hover == Some(FocusItem::PlacedUndo);
        g.rrect(
            pg.btn_undo,
            RADIUS,
            if snap.can_undo && u_hov {
                STEEL_HI
            } else if snap.can_undo {
                STEEL
            } else {
                STEEL.faded(0.45)
            },
        );
        g.text_in("Undo", pg.btn_undo, T_CAPTION, Weight::Semibold, if snap.can_undo { IVORY } else { MIST_DIM }, Align::Center);
        if pad && self.focus == FocusItem::PlacedUndo {
            g.stroke(pg.btn_undo.inset(-2.5), RADIUS + 2.5, 2.5, CHAMPAGNE_HI);
        }

        let c_hov = self.hover == Some(FocusItem::PlacedClearAll);
        g.rrect(
            pg.btn_clear,
            RADIUS,
            if n > 0 && c_hov {
                DANGER.faded(0.42)
            } else if n > 0 {
                DANGER.faded(0.22)
            } else {
                STEEL.faded(0.45)
            },
        );
        if n > 0 {
            g.stroke(pg.btn_clear, RADIUS, 1.0, DANGER.faded(0.65));
        }
        g.text_in("Clear all", pg.btn_clear, T_CAPTION, Weight::Semibold, if n > 0 { IVORY } else { MIST_DIM }, Align::Center);
        if pad && self.focus == FocusItem::PlacedClearAll {
            g.stroke(pg.btn_clear.inset(-2.5), RADIUS + 2.5, 2.5, CHAMPAGNE_HI);
        }

        g.clip(pg.list_view.inset(-3.0));
        if n == 0 {
            g.text_in(
                "No tattoos placed yet.",
                Rect::new(pg.list_view.x, pg.list_view.y + 30.0, pg.list_view.w, 28.0),
                T_BODY,
                Weight::Semibold,
                MIST,
                Align::Center,
            );
            g.text_in(
                "Pick a design from Designs to place ink anywhere on skin.",
                Rect::new(pg.list_view.x, pg.list_view.y + 62.0, pg.list_view.w, 24.0),
                T_CAPTION,
                Weight::Regular,
                MIST_DIM,
                Align::Center,
            );
            if let Some(r) = pg.empty_browse {
                let hov = self.hover == Some(FocusItem::EmptyBrowseDesigns);
                g.rrect(r, RADIUS, if hov { CHAMPAGNE_HI } else { CHAMPAGNE });
                g.text_in("Browse Designs", r, T_CAPTION + 1.0, Weight::Semibold, GRAPHITE, Align::Center);
                if pad && self.focus == FocusItem::EmptyBrowseDesigns {
                    g.stroke(r.inset(-3.0), RADIUS + 3.0, 2.5, IVORY);
                }
            }
        } else {
            for &(i, row, ed_r, rem_r) in &pg.rows {
                let t = &snap.kept[i];
                g.rrect(row, RADIUS, SLATE_HI);
                g.stroke(row, RADIUS, 1.0, STEEL_HI);

                let thumb_r = Rect::new(row.x + 8.0, row.y + 9.0, 46.0, 46.0);
                g.rrect(thumb_r, 6.0, THUMB_PLATE_BG);
                if let Some(rgba) = t.thumb_rgba.as_ref()
                    && t.thumb_side > 0
                    && rgba.len() >= (t.thumb_side as usize * t.thumb_side as usize * 4)
                {
                    g.image(
                        ImageRef { w: u32::from(t.thumb_side), h: u32::from(t.thumb_side), rgba: rgba.as_slice() },
                        thumb_r.inset(3.0),
                        Color::rgb(0xFFFFFF),
                    );
                } else {
                    icon(g, Icon::Tattoo, thumb_r.x + 23.0, thumb_r.y + 23.0, 24.0, GRAPHITE.faded(0.6));
                }

                let tx = thumb_r.right() + 12.0;
                let tw = (ed_r.x - tx - 10.0).max(60.0);
                g.text_in(&t.design_title, Rect::new(tx, row.y + 8.0, tw, 24.0), T_BODY - 2.0, Weight::Semibold, IVORY, Align::Left);
                let mut meta = format!(
                    "{} \u{b7} {:.0} cm \u{b7} {:.0}%",
                    ft::PARTS[t.part_idx].name,
                    t.size * 100.0,
                    t.opacity * 100.0
                );
                if t.flip {
                    meta.push_str(" \u{b7} Mirrored");
                }
                if t.wrap {
                    meta.push_str(" \u{b7} Wrapped");
                }
                g.text_in(&meta, Rect::new(tx, row.y + 34.0, tw, 20.0), T_CAPTION - 1.0, Weight::Regular, MIST_DIM, Align::Left);

                let eh = self.hover == Some(FocusItem::PlacedEdit(i));
                g.rrect(ed_r, 8.0, if eh { CHAMPAGNE.faded(0.36) } else { CHAMPAGNE.faded(0.20) });
                g.stroke(ed_r, 8.0, 1.0, CHAMPAGNE.faded(0.75));
                g.text_in("Edit", ed_r, T_CAPTION, Weight::Semibold, IVORY, Align::Center);
                if pad && self.focus == FocusItem::PlacedEdit(i) {
                    g.stroke(ed_r.inset(-2.5), 10.5, 2.5, CHAMPAGNE_HI);
                }

                let rh = self.hover == Some(FocusItem::PlacedRemove(i));
                g.rrect(rem_r, 8.0, if rh { DANGER.faded(0.42) } else { DANGER.faded(0.20) });
                g.stroke(rem_r, 8.0, 1.0, DANGER.faded(0.65));
                g.text_in("Remove", rem_r, T_CAPTION, Weight::Semibold, IVORY, Align::Center);
                if pad && self.focus == FocusItem::PlacedRemove(i) {
                    g.stroke(rem_r.inset(-2.5), 10.5, 2.5, CHAMPAGNE_HI);
                }
            }
        }
        g.clip(outer_clip);
        Self::draw_scrollbar(g, pg.list_view, self.placed_scroll, pg.content_h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cac_body_pure::freeform_assets::TattooRecipe;

    fn seed_freeform_state() {
        let mut g = ft::lock();
        *g = ft::FreeformShared {
            enabled: true,
            ready: true,
            mesh_ready: true,
            shops_enabled: true,
            user_dir: "/tmp/freeform-ink".into(),
            edit_lead: ft::JASON,
            designs: vec![
                ft::DesignEntry {
                    id: "g_dragon".into(),
                    title: "Vice Dragon".into(),
                    group: "In-Game".into(),
                    ratio: 1.0,
                    is_user: false,
                    tex_hash: 0x1111,
                    recipe: TattooRecipe::default(),
                    thumb_rgba: Some(Arc::new(vec![20u8; 16 * 16 * 4])),
                    thumb_side: 16,
                },
                ft::DesignEntry {
                    id: "u_rose".into(),
                    title: "Custom Rose".into(),
                    group: "User".into(),
                    ratio: 1.0,
                    is_user: true,
                    tex_hash: 0x2222,
                    recipe: TattooRecipe::default(),
                    thumb_rgba: None,
                    thumb_side: 0,
                },
            ],
            ..ft::FreeformShared::default()
        };
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    #[test]
    fn full_workflow_pick_edit_recolor_place_wear_undo_and_revert() {
        let _guard = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        seed_freeform_state();

        let view = Rect::new(0.0, 0.0, 680.0, 900.0);
        let mut panel = FreeformTattooPanel::new();
        assert_eq!(panel.sub_view(), SubView::Designs);

        // 1. Search filter narrows Designs and clicking card opens Edit sub-view
        let snap_q = take_snapshot(panel.design_filter(), "rose");
        assert_eq!(snap_q.filtered_designs.len(), 1);
        assert_eq!(snap_q.filtered_designs[0].id, "u_rose");

        let tg = top_geo(view);
        let dg = designs_geo(tg.body, &snap_q, panel.design_filter(), 0.0);
        let card_pos = center(dg.cards[0].1);
        assert!(panel.update(view, "rose", Some(card_pos), true, true, 0.0));
        assert_eq!(panel.sub_view(), SubView::Edit);
        assert!(ft::lock().editing.is_some());
        assert!(ft::has_unworn());

        // Populate 2 detected inks + 2 touched regions to exercise Ink Recolor and Overflow Mask
        {
            let mut g = ft::lock();
            let ed = g.editing.as_mut().unwrap();
            ed.inks = vec![
                ft::InkInfo { kind: ft::InkKind::Dark, rgb: [18, 18, 18], share: 0.7, hue: 0.0, light: 0.07 },
                ft::InkInfo { kind: ft::InkKind::Hue, rgb: [210, 30, 30], share: 0.3, hue: 0.0, light: 0.35 },
            ];
            ed.touched_regions = (1 << 0) | (1 << 1);
        }

        // 2. Body part jump, move nudge + step toggle, size/width/height/rotate/opacity, mirror/wrap, ink recolor, overflow mask
        let snap_e = take_snapshot(panel.design_filter(), "");
        let eg = edit_geo(tg.body, snap_e.editing.as_ref(), 0.0);

        // Jump body part forward (Chest -> Stomach, idx 1)
        assert!(panel.update(view, "", Some(center(eg.part_next)), true, true, 0.0));
        assert_eq!(ft::lock().editing.as_ref().unwrap().tattoo.part_idx, 1);

        // Cycle move step (Normal 15mm -> Fast 35mm) and click Move Up
        assert!(panel.update(view, "", Some(center(eg.move_step)), true, true, 0.0));
        assert_eq!(panel.move_step(), MoveStep::Fast);
        let up_btn = eg.move_btns.iter().find(|(d, _)| *d == MoveDir::Up).unwrap().1;
        assert!(panel.update(view, "", Some(center(up_btn)), true, true, 0.0));
        panel.clear_drag();
        assert!((ft::lock().editing.as_ref().unwrap().pending_move[1] - 0.035).abs() < 1e-5);

        // Drag Size slider to right quarter (~0.53m)
        let size_tr = eg.sliders[0].2;
        let sx = size_tr.x + size_tr.w * 0.75;
        let sy = size_tr.y + size_tr.h / 2.0;
        assert!(panel.update(view, "", Some((sx, sy)), true, true, 0.0));
        panel.clear_drag();
        assert!(ft::lock().editing.as_ref().unwrap().tattoo.size > 0.45);

        // Toggle Mirror & Wrap
        assert!(panel.update(view, "", Some(center(eg.mirror)), true, true, 0.0));
        assert!(panel.update(view, "", Some(center(eg.wrap)), true, true, 0.0));
        {
            let g = ft::lock();
            let t = &g.editing.as_ref().unwrap().tattoo;
            assert!(t.flip && t.wrap);
        }

        // Select Ink 2 and apply Crimson swatch (index 3)
        assert!(panel.update(view, "", Some(center(eg.ink_chips[1].1)), true, true, 0.0));
        assert_eq!(panel.selected_ink(), 1);
        assert!(panel.update(view, "", Some(center(eg.ink_swatches[3].1)), true, true, 0.0));
        assert_eq!(ft::lock().editing.as_ref().unwrap().tattoo.tint[1], INK_SWATCHES[3].tint);

        // Hide spillover region 1 (Stomach)
        assert!(panel.update(view, "", Some(center(eg.overflow_pills[1].1)), true, true, 0.0));
        assert_ne!(ft::lock().editing.as_ref().unwrap().tattoo.hide_mask & (1 << 1), 0);

        // Place Tattoo -> switches to Placed list with 1 item
        assert!(panel.update(view, "", Some(center(eg.btn_place)), true, true, 0.0));
        assert_eq!(panel.sub_view(), SubView::Placed);
        assert!(ft::lock().editing.is_none());
        assert_eq!(ft::lock().leads[ft::JASON].kept.len(), 1);

        // Commit Wear -> worn matches kept, no longer unworn
        assert!(ft::commit_wear(ft::JASON));
        assert!(!ft::has_unworn());
        assert_eq!(ft::lock().leads[ft::JASON].worn.len(), 1);

        // Remove from Placed list via mouse click, then Undo restores it
        let pg = placed_geo(tg.body, 1, 0.0);
        assert!(panel.update(view, "", Some(center(pg.rows[0].3)), true, true, 0.0));
        assert!(ft::lock().leads[ft::JASON].kept.is_empty());
        assert!(ft::has_unworn());

        assert!(panel.update(view, "", Some(center(pg.btn_undo)), true, true, 0.0));
        assert_eq!(ft::lock().leads[ft::JASON].kept.len(), 1);

        // Clear all, then revert_unworn_all brings back worn tattoo
        assert!(panel.update(view, "", Some(center(pg.btn_clear)), true, true, 0.0));
        assert!(ft::lock().leads[ft::JASON].kept.is_empty());
        assert!(ft::revert_unworn_all());
        assert_eq!(ft::lock().leads[ft::JASON].kept.len(), 1);
        assert!(!ft::has_unworn());

        *ft::lock() = ft::FreeformShared::default();
    }

    #[test]
    fn gamepad_keys_and_open_freeform_tattoos_work() {
        let _guard = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        seed_freeform_state();

        // Keyboard / pad navigation from Designs -> Edit -> Rotate / Opacity / Place
        let mut panel = FreeformTattooPanel::new();
        assert!(panel.key(Key::Down)); // SubTab -> Filter(All)
        assert!(panel.key(Key::Down)); // Filter -> DesignCard(0)
        assert!(panel.key(Key::Accept)); // Begins g_dragon and switches to Edit
        assert_eq!(panel.sub_view(), SubView::Edit);
        assert_eq!(ft::lock().editing.as_ref().unwrap().tattoo.design_id, "g_dragon");

        assert!(panel.key(Key::Right)); // PartName -> part 1
        assert_eq!(ft::lock().editing.as_ref().unwrap().tattoo.part_idx, 1);

        // Move down to Rotate slider: Move -> Size -> Width -> Height -> Rotate
        for _ in 0..5 {
            assert!(panel.key(Key::Down));
        }
        assert!(panel.key(Key::Right)); // +5 deg
        assert!((ft::lock().editing.as_ref().unwrap().tattoo.angle_deg - 5.0).abs() < 1e-3);
        assert!(panel.key(Key::Reset)); // back to 0 deg
        assert!(ft::lock().editing.as_ref().unwrap().tattoo.angle_deg.abs() < 1e-3);

        // App::open_freeform_tattoos switches to Tab::Tattoos + CHIP and renders all 3 sub-views without panic
        let cat = Arc::new(
            cac_core::Catalog::from_tsv("00000001\tU\tLeft Arm Tattoos\tArm Ink\n").expect("catalog"),
        );
        let backend = Box::new(crate::mock::MockBackend::new(cat, &[], cac_core::Gender::Male));
        let tx = crate::text::Text::embedded().expect("embedded font");
        let mut app = crate::app::App::new(backend, tx, cac_core::Gender::Male);
        app.open_freeform_tattoos();
        assert_eq!(app.tab, crate::app::Tab::Tattoos);
        assert!(app.freeform_tattoo_shown());

        let mut cv = crate::canvas::Canvas::new(1280, 720);
        app.frame(&crate::app::Input::default(), &mut cv);
        assert!(app.freeform_tattoo_shown());
        assert!(app.chip_names().iter().any(|c| c == CHIP));

        // Typing in the search bar while Freeform Ink is shown keeps the chip active
        let mut search_in = crate::app::Input::default();
        search_in.keys.push(Key::Search);
        app.frame(&search_in, &mut cv);
        let mut type_in = crate::app::Input::default();
        type_in.typed = "dragon".to_string();
        app.frame(&type_in, &mut cv);
        assert!(app.freeform_tattoo_shown());

        // HSV fine-tune slider updates tint with K_SET bit
        let view = Rect::new(0.0, 0.0, 680.0, 900.0);
        let snap_e = take_snapshot(panel.design_filter(), "");
        let eg = edit_geo(top_geo(view).body, snap_e.editing.as_ref(), 0.0);
        let hue_tr = eg.hsv_sliders[0].2;
        assert!(panel.update(view, "", Some((hue_tr.x + hue_tr.w * 0.5, hue_tr.y + hue_tr.h / 2.0)), true, true, 0.0));
        panel.clear_drag();
        assert_ne!(ft::lock().editing.as_ref().unwrap().tattoo.tint[0] & ft::K_SET, 0);

        // Unworn freeform editing blocks immediate close (triggers Wear confirm card)
        assert!(!app.request_close());
        assert!(app.wear_confirm_open());
        // Accepting Wear commits the freeform tattoo to worn!
        let mut wear_in = crate::app::Input::default();
        wear_in.keys.push(Key::Accept);
        app.frame(&wear_in, &mut cv);
        assert!(!ft::has_unworn());
        assert_eq!(ft::lock().leads[ft::JASON].worn.len(), 1);

        // Render Edit and Placed sub-views cleanly into canvas
        app.freeform_tattoo.set_sub_view(SubView::Edit);
        app.frame(&crate::app::Input::default(), &mut cv);
        app.freeform_tattoo.set_sub_view(SubView::Placed);
        app.frame(&crate::app::Input::default(), &mut cv);

        // Closing after clean state leaves worn intact and clears editing
        app.on_close();
        assert!(ft::lock().editing.is_none());
        assert_eq!(ft::lock().leads[ft::JASON].worn.len(), 1);

        *ft::lock() = ft::FreeformShared::default();
    }
}
