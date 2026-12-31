use super::*;

impl App {
    /// The search box's clear "x" (owner 12-19): its right end, only while the box holds text.
    pub(crate) fn search_x_rect(&self) -> Option<Rect> {
        let r = self.geo.search;
        (!self.search.is_empty()).then(|| Rect::new(r.x + r.w - 50.0, r.y, 46.0, r.h))
    }

    /// Fur items the game did not show on the edited body: their cards say so (never hidden).
    pub fn set_unshown_items(&mut self, items: Vec<u32>) {
        let set: HashSet<u32> = items.into_iter().collect();
        if set != self.unshown {
            self.unshown = set;
        }
    }

    /// Items the game does not load by default (villain-wear-unavailable.tsv): hidden unless "Show unavailable" is on,
    /// never previewed (owner 12-11).
    pub fn set_unavailable(&mut self, items: impl IntoIterator<Item = u32>) {
        let set: HashSet<u32> = items.into_iter().collect();
        if set != self.unavailable {
            self.unavailable = set;
            self.refresh();
        }
    }

    /// Pack hold (findings/DW-pack-hold-build.md): items whose owner model's pack is loading (card reads "Loading...")
    /// and items whose owner pack was refused (card reads "Not loaded in this game").
    pub fn set_pack_state(&mut self, loading: impl IntoIterator<Item = u32>, failed: impl IntoIterator<Item = u32>) {
        let (l, f): (HashSet<u32>, HashSet<u32>) = (loading.into_iter().collect(), failed.into_iter().collect());
        if l != self.pack_loading || f != self.pack_failed {
            self.pack_loading = l;
            self.pack_failed = f;
            self.refresh();
        }
    }

    /// The item is one the game does not load (villain-wear-unavailable.tsv).
    pub fn is_unavailable(&self, item: u32) -> bool {
        self.unavailable.contains(&item)
    }

    /// Every variation of the card is unavailable.
    pub(super) fn unavailable_card(&self, m: &models::Model) -> bool {
        !self.unavailable.is_empty() && !m.items.is_empty() && m.items.iter().all(|x| self.unavailable.contains(x))
    }

    pub(super) fn unavailable_hidden(&self, m: &models::Model) -> bool {
        !self.show_unavailable && self.unavailable_card(m)
    }

    /// The tab of `area` lists a card of unavailable items (the "Show unavailable" toggle is shown then).
    pub fn area_has_unavailable(&self, area: Area) -> bool {
        !self.unavailable.is_empty() && self.models.iter().any(|m| self.unavailable_card(m) && self.in_area(m, area))
    }

    /// The small note a fur card carries: "Not loaded in this game" (an unavailable card, any tab), "Won't show on this
    /// body" (the game did not show it). A male-rig piece on a female body carries no note: the fur remesh fits it (owner 12-17).
    /// None for every other card.
    pub fn fur_note(&self, m: usize) -> Option<&'static str> {
        let model = &self.models[m];
        if self.unavailable_card(model) {
            return Some(cac_core::unavailable::NOTE);
        }
        if model.items.iter().any(|i| self.pack_loading.contains(i)) {
            return Some("Loading...");
        }
        if !model.items.is_empty() && model.items.iter().all(|i| self.pack_failed.contains(i)) {
            return Some(cac_core::unavailable::NOTE);
        }
        if !model.items.iter().any(|i| self.fur.contains(i)) {
            return None;
        }
        if model.items.iter().any(|i| self.unshown.contains(i)) {
            Some("Won't show on this body")
        } else {
            None
        }
    }

    /// Pieces that did not show on this body this session: Random leaves them out, their cards stay (owner 12-23).
    pub fn set_random_skip(&mut self, items: Vec<u32>) {
        self.random_skip = items.into_iter().collect();
    }

    /// The host's hidden items; cards whose every variation is hidden are left out (shown with the unnamed toggle).
    pub fn set_hidden_items(&mut self, items: Vec<u32>) {
        let set: std::collections::HashSet<u32> = items.into_iter().collect();
        if set != self.hidden {
            self.hidden = set;
            self.refresh();
        }
    }

    /// Active body gender (the played model's when swapping to another character, else the edited lead's).
    pub(crate) fn active_body(&self) -> Gender {
        self.played_body.unwrap_or(self.body)
    }

    /// Cross-fit item set for the active body (`cross_fit[0]` = Male, `cross_fit[1]` = Female).
    pub(crate) fn active_cross_fit(&self) -> &HashSet<u32> {
        &self.cross_fit[usize::from(self.active_body() == Gender::Female)]
    }

    /// True when card `m` fits the active body only via `cross_fit` (opposite-gender remesh/twin):
    /// its native gender does not fit the active body, it does not fit via fur/hair-pack/addon-preset rules,
    /// and at least one of its variations is in `cross_fit` for the active body.
    pub(crate) fn is_cross_fit_card(&self, m: &models::Model) -> bool {
        let body = self.active_body();
        let cf = self.active_cross_fit();
        if m.gender.fits(body) || cf.is_empty() || m.items.is_empty() {
            return false;
        }
        if m.items.iter().any(|i| self.fur.contains(i))
            || (self.cross_body_hair && matches!(m.category.as_str(), "Hairstyles" | "Facial Hair"))
            || m.items.iter().all(|i| cac_core::addon::is_preset(*i))
        {
            return false;
        }
        m.items.iter().any(|i| cf.contains(i))
    }

    /// True when `item` is an uncovered variation on a cross-fit-only card `m` (not in the active body's `cross_fit`).
    pub(super) fn cross_fit_uncovered(&self, m: &models::Model, item: u32) -> bool {
        self.is_cross_fit_card(m) && !self.active_cross_fit().contains(&item)
    }

    /// Opposite lead capture key for a cross-fit card on an active lead:
    /// - Female-native cross-fit card while viewing Jason (`JASON_KEY`) -> `Some(LUCIA_KEY)`
    /// - Male-native cross-fit card while viewing Lucia (`LUCIA_KEY`) -> `Some(JASON_KEY)`
    /// - Same-gender/unisex cards, non-cross-fit cards, or NPC/swapped models -> `None`
    pub(crate) fn cross_fit_capture_fallback(&self, m: &models::Model) -> Option<u64> {
        if !self.is_cross_fit_card(m) {
            return None;
        }
        let cur = crate::capture_cache::body();
        match (cur, m.gender) {
            (cac_core::models::JASON_KEY, Gender::Female) | (cac_core::models::LUCIA_KEY, Gender::Male) => {
                crate::capture_cache::opposite_lead(cur)
            }
            _ => None,
        }
    }

    /// Original unpruned item list for card `m`, when `prune_hidden_variations` removed hidden/uncovered variations.
    pub(crate) fn pruned_items(&self, m: usize) -> Option<&[u32]> {
        self.pruned.get(&m).map(|orig| orig.items.as_slice())
    }

    /// Piece shows nudity without anything under it and NSFWear is not loaded.
    pub(super) fn bare_hidden(&self, item: u32) -> bool {
        !cac_core::addon::is_loaded() && cac_core::bare::shows_nudity(item)
    }

    /// Whether a single variation of card `m` should stay hidden from card chips, strip, default selection, and keyboard stepping.
    pub(super) fn variant_hidden(&self, m: &models::Model, item: u32) -> bool {
        self.bare_hidden(item)
            || (!self.show_unnamed && self.hidden.contains(&item))
            || (!self.show_unavailable && self.unavailable.contains(&item))
            || self.cross_fit_uncovered(m, item)
    }

    /// Variations the strip lays out, solids then patterns: a variation the title does not draw on this body,
    /// does not load, is uncovered on a cross-fit card, or shows nudity without NSFWear is left out unless it is
    /// worn or its toggle shows it.
    pub(super) fn strip_variants(&self, m: usize) -> (Vec<usize>, Vec<usize>) {
        let model = &self.models[m];
        let worn = self.equipped_variant(m);
        let shown = |v: &usize| {
            let item = model.items[*v];
            Some(*v) == worn || !self.variant_hidden(model, item)
        };
        let solids = model.solid_count();
        ((0..solids).filter(shown).collect(), (solids..model.items.len()).filter(shown).collect())
    }

    pub(super) fn is_hidden(&self, m: usize) -> bool {
        let model = &self.models[m];
        let cross_fit = self.is_cross_fit_card(model);
        let cf = self.active_cross_fit();
        // NSFWear gate: pieces showing nudity stay hidden without NSFWear even without cards.pack or with Show unnamed.
        // On a cross-fit card, uncovered variations are not wearable on this body, so a card whose covered variations
        // are all bare stays hidden too.
        if !model.items.is_empty()
            && model.items.iter().all(|&x| self.bare_hidden(x) || (cross_fit && !cf.contains(&x)))
        {
            return true;
        }
        if self.show_unnamed {
            return false;
        }
        // owner 12-13: clothing without a game capture (the blank white mesh renders) mostly does not draw on the
        // character; hidden until retested. "Show unnamed" shows them again. Custom Garment Studio kits
        // (0xFFFB_5000..=0xFFFB_53FF) never appear in shipped cards.pack and stay visible.
        // Cross-fit clothing cards have captures under their native (opposite) lead in shipped cards.pack, so check
        // the opposite lead's capture key (and any unpruned sibling items whose lead capture represents the card).
        let is_garment_kit = model.items.iter().any(|&x| (0xFFFB_5000..=0xFFFB_53FF).contains(&x));
        if self.tab == Tab::Clothing
            && !is_garment_kit
            && !models::is_reset_card(model)
            && !models::is_outfit_category(&model.category)
        {
            let fallback = self.cross_fit_capture_fallback(model);
            let items = if fallback.is_some() {
                self.pruned.get(&m).map_or(model.items.as_slice(), |orig| orig.items.as_slice())
            } else {
                model.items.as_slice()
            };
            if crate::capture_cache::has_capture_with_fallback(items, fallback) == Some(false) {
                return true;
            }
        }
        !model.items.is_empty()
            && (!self.hidden.is_empty() || cross_fit)
            && model.items.iter().all(|&x| {
                self.bare_hidden(x) || self.hidden.contains(&x) || (cross_fit && !cf.contains(&x))
            })
    }

    /// Host-driven changes (refused, hidden, unavailable, pack state, cross fit, fur): rebuild the grid where it stands.
    /// The scroll and the open colour strip stay (a strip whose card left the results closes in `update`; the focus
    /// is clamped by `rebuild`, the scroll after the layout).
    pub(super) fn refresh(&mut self) {
        self.dirty = true;
    }

    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.scroll_floor = 0.0;
        self.strip_for = None;
        self.zones_focus = false;
        self.style_focus = None;
        if self.zone == Zone::Variants {
            self.zone = Zone::Grid;
        }
    }

    /// A short message in the status line for the host ("Not available: ..."). Shown for a moment, like the app's own.
    pub fn show_notice(&mut self, s: &str, tone: Tone) {
        self.note(s, tone);
    }

    pub(crate) fn note(&mut self, s: &str, tone: Tone) {
        self.note = Some((s.to_string(), tone, self.now + 2600));
    }

    // ---- layout

    pub(crate) fn btn_label(b: Btn) -> &'static str {
        match b {
            Btn::Wear => "Wear",
            Btn::Save => "Save custom outfit",
            Btn::Reset => "Reset",
            Btn::Clean => "Clean",
            Btn::Redo => "Redo",
            Btn::Undo => "Undo",
            Btn::RandomCharacter => "Random character",
            Btn::RandomLook => "Random look",
        }
    }

    pub(super) fn compute_geo(&mut self, tx: &Text, w: f32, h: f32) {
        // the previous frame's buffers are reused (cleared, capacity kept): the layout runs every frame
        let mut spare = std::mem::take(&mut self.geo_spare);
        let mut g = Geo {
            w,
            h,
            tabs: take_cleared(&mut spare.tabs),
            btns: take_cleared(&mut spare.btns),
            chips: take_cleared(&mut spare.chips),
            toggles: take_cleared(&mut spare.toggles),
            wear: take_cleared(&mut spare.wear),
            cards: take_cleared(&mut spare.cards),
            card_chips: take_cleared(&mut spare.card_chips),
            ctl: take_cleared(&mut spare.ctl),
            face_cards: take_cleared(&mut spare.face_cards),
            swatches: take_cleared(&mut spare.swatches),
            ..Geo::default()
        };
        let body_h = h - TOP_BAR_H - STATUS_H;
        let (sx, sw) = crate::theme::shell_bounds(w, h);
        // small windows and large ui scales: the rail keeps its icons only, so the stage (the character) stays large
        let rail_w = if sw - RAIL_W - PANEL_W < RAIL_COMPACT_BELOW { RAIL_W_COMPACT } else { RAIL_W };
        let panel_w = crate::theme::panel_w(sw, rail_w);
        g.rail = Rect::new(sx, TOP_BAR_H, rail_w, body_h);
        g.panel = Rect::new(sx + sw - panel_w, TOP_BAR_H, panel_w, body_h);
        g.centre = Rect::new(sx + rail_w, TOP_BAR_H, sw - rail_w - panel_w, body_h);
        // the tabs share the rail's height (room kept under them for the LB / RB note); 80 apart when it fits
        // a hidden tab (e.g. add-on not loaded or gated) keeps its index with an empty rect: never drawn, never hit
        let shown: [bool; TABS.len()] = std::array::from_fn(|i| self.tab_shown(TABS[i].0));
        // compact (owner 12-11): rows at most 64 apart (was 80), 16 from the top (was 24)
        let step = ((body_h - 16.0 - RAIL_NOTE_H) / shown.iter().filter(|x| **x).count().max(1) as f32).clamp(48.0, 64.0);
        let mut row = 0;
        for &on in &shown {
            if on {
                g.tabs.push(Rect::new(sx + 14.0, TOP_BAR_H + 16.0 + row as f32 * step, rail_w - 28.0, step - 10.0));
                row += 1;
            } else {
                g.tabs.push(Rect::new(0.0, 0.0, 0.0, 0.0));
            }
        }
        // top bar buttons, right to left
        let labels = [(Btn::Wear, "Wear"), (Btn::Save, "Save custom outfit"), (Btn::Reset, "Reset"), (Btn::Clean, "Clean"), (Btn::Redo, "Redo"), (Btn::Undo, "Undo"), (Btn::RandomCharacter, "Random character"), (Btn::RandomLook, "Random look")];
        let mut widths: Vec<f32> = labels.iter().map(|(_, label)| tx.measure(label, Weight::Semibold, T_BODY) + 28.0 + 24.0 + 24.0).collect();
        // a narrow screen: the buttons that do not fit before the title block shrink to their icon, the random ones
        // first and Wear never (the tooltip names them)
        let avail = sw - PAD - RAIL_W;
        let fits = |w: &[f32]| w.iter().sum::<f32>() + 10.0 * (w.len() as f32 - 1.0) <= avail;
        for idx in [6, 7, 3, 2, 4, 5, 1] {
            if fits(&widths) {
                break;
            }
            widths[idx] = ICON_BTN_W;
        }
        let mut x = sx + sw - PAD;
        for ((b, _), bw) in labels.iter().zip(widths) {
            x -= bw;
            g.btns.push((*b, Rect::new(x, (TOP_BAR_H - 52.0) / 2.0, bw, 52.0)));
            x -= 10.0;
        }
        if self.area().is_some() {
            self.geo_browser(tx, &mut g);
            if self.reveal_chip {
                self.reveal_chip = false;
                let want = if self.zone == Zone::Chips { self.zone_idx } else { self.chip_index() };
                if let Some((_, r)) = g.chips.iter().find(|(i, _)| *i == want).copied() {
                    let (l, rr) = (g.chips_clip.x, g.chips_clip.right());
                    let delta = if r.x < l { r.x - l - 8.0 } else if r.right() > rr { r.right() - rr + 8.0 } else { 0.0 };
                    if delta != 0.0 {
                        self.chip_scroll = (self.chip_scroll + delta).clamp(0.0, (g.chips_total_w - g.chips_clip.w).max(0.0));
                        g = Geo { w, h, rail: g.rail, panel: g.panel, centre: g.centre, tabs: g.tabs, btns: g.btns, ..Geo::default() };
                        self.geo_browser(tx, &mut g);
                    }
                }
            }
        } else if self.tab == Tab::Character && self.char_sub_tab == CharacterSubTab::FaceSwap {
            self.geo_face_swap(tx, &mut g);
        } else if self.tab == Tab::Character {
            g.grid = Self::page_view_of(g.panel);
            g.content_h = self.page_content_h(g.panel);
            let l = self.char_layout(g.panel);
            // Visual top-to-bottom order: Who You Edit -> Models/Studio -> Mod -> Look -> Wardrobe -> Options -> Walk.
            // Keep `Ctl::Target` at index 0 so initial pad focus lands on Who You Edit; sub-tabs sit right above it
            // and remain reachable via Up/Down/Left/Right spatial nav.
            for ((c, _), r) in ts::CHOICES.iter().zip(l.target.iter()) {
                g.ctl.push((Ctl::Target(*c), *r));
            }
            for (sub, r) in CharacterSubTab::ALL.into_iter().zip(l.subtabs) {
                g.ctl.push((Ctl::CharSubTab(sub), r));
            }
            for (a, r) in ts::actions(self.target_asked, &self.target_view).iter().zip(l.target_actions.iter()) {
                if let Some(a) = a {
                    g.ctl.push((Ctl::TargetAction(*a), *r));
                }
            }
            g.ctl.push((Ctl::Models, l.models));
            if let Some(r) = l.studio {
                g.ctl.push((Ctl::Studio, r));
            }
            g.ctl.push((Ctl::ModToggle, l.mod_row));
            if let Some(r) = l.look_stepper {
                g.ctl.push((Ctl::LookStepper, r));
            } else {
                for (i, r) in l.looks.iter().enumerate() {
                    g.ctl.push((Ctl::LookPick(i), *r));
                }
            }
            for (m, r) in [WardrobeMode::Off, WardrobeMode::Auto, WardrobeMode::On].into_iter().zip(l.ward.iter()) {
                g.ctl.push((Ctl::Wardrobe(m), *r));
            }
            for (i, r) in &l.options {
                g.ctl.push((Ctl::Option(*i), *r));
            }
            if let Some(r) = l.walk {
                g.ctl.push((Ctl::Walk, r));
            }
        } else if self.tab == Tab::Looks {
            g.grid = Self::page_view_of(g.panel);
            g.content_h = self.page_content_h(g.panel);
            let sp = self.page_panel();
            let (_, b) = self.outfit_layout(sp);
            g.ctl.push((Ctl::SaveOutfit, b[0]));
            g.ctl.push((Ctl::PutOn, b[1]));
            g.ctl.push((Ctl::ClearOutfit, b[2]));
            let (looks, scope, btns, _) = self.looks_layout(sp);
            g.looks = looks;
            if self.saved.is_empty() {
                g.look_btns.push((LookAct::New, btns[0]));
            } else {
                if let Some((_, pills)) = scope {
                    for (s, r) in LookScope::ALL.into_iter().zip(pills) {
                        g.look_btns.push((LookAct::Scope(s), r));
                    }
                }
                g.look_btns.push((LookAct::Apply, btns[0]));
                g.look_btns.push((LookAct::Overwrite, btns[1]));
                g.look_btns.push((LookAct::Delete, btns[2]));
                g.look_btns.push((LookAct::New, btns[3]));
            }
            #[cfg(feature = "testkit")]
            g.look_btns.push((LookAct::PhotoSpot, btns[4]));
            // Export / Import on the second row (shared character files, cac_core::impex), after the photo spot's button
            // when the testkit has one
            let iw = sp.w - 2.0 * PAD;
            let gap = 10.0;
            #[cfg(feature = "testkit")]
            let (ex_x, ex_w) = (btns[4].right() + gap, ((iw - btns[4].w - 3.0 * gap) / 3.0).max(90.0));
            #[cfg(not(feature = "testkit"))]
            let (ex_x, ex_w) = (btns[4].x, ((iw - 2.0 * gap) / 3.0).max(90.0));
            g.look_btns.push((LookAct::Export, Rect::new(ex_x, btns[4].y, ex_w, 56.0)));
            g.look_btns.push((LookAct::Import, Rect::new(ex_x + ex_w + gap, btns[4].y, ex_w, 56.0)));
            g.look_btns.push((LookAct::BugReport, Rect::new(ex_x + 2.0 * (ex_w + gap), btns[4].y, ex_w, 56.0)));
            if !self.saved.is_empty() {
                let y = btns[4].y + 68.0;
                for (i, a) in [LookAct::MoveUp, LookAct::MoveDown, LookAct::Spawn].into_iter().enumerate() {
                    g.look_btns.push((a, Rect::new(ex_x + i as f32 * (ex_w + gap), y, ex_w, 56.0)));
                }
            }
            // Full reset (+ Dress target when looks exist) above To wardrobe (+ Rename when looks exist):
            // 2 balanced columns per row keep labels readable at every resolution and UI scale.
            let reset_y = btns[4].y + if self.saved.is_empty() { 68.0 } else { 136.0 };
            let half_w = (iw - gap) / 2.0;
            let ward_w = if self.saved.is_empty() { (iw * 0.46).clamp(180.0, 300.0) } else { half_w };
            g.look_btns.push((LookAct::FullReset, Rect::new(sp.x + PAD, reset_y, ward_w, 56.0)));
            let ward_y = reset_y + 68.0;
            g.look_btns.push((LookAct::Wardrobe, Rect::new(sp.x + PAD, ward_y, ward_w, 56.0)));
            if !self.saved.is_empty() {
                let rx = sp.x + PAD + half_w + gap;
                g.look_btns.push((LookAct::DressTarget, Rect::new(rx, reset_y, half_w, 56.0)));
                g.look_btns.push((LookAct::Rename, Rect::new(rx, ward_y, half_w, 56.0)));
            }
            // Balanced 2-column Share Code row below To wardrobe / Rename.
            let code_y = ward_y + 68.0;
            g.look_btns.push((LookAct::CopyCode, Rect::new(sp.x + PAD, code_y, half_w, 56.0)));
            g.look_btns.push((LookAct::PasteCode, Rect::new(sp.x + PAD + half_w + gap, code_y, half_w, 56.0)));
            if self.ward_open {
                for (i, r) in self.ward_slot_rects(sp, ward_y).into_iter().enumerate() {
                    g.look_btns.push((LookAct::WardSlot(i), r));
                }
            }
            for &(a, r) in &g.look_btns {
                g.ctl.push((Ctl::LookBtn(a), r));
            }
        } else if self.tab == Tab::Body || self.tab == Tab::Skin || self.tab == Tab::Face || self.tab == Tab::Eyes || self.tab == Tab::Animations || self.tab == Tab::Garment || self.tab == Tab::Voice || self.tab == Tab::Settings {
            g.grid = Self::page_view_of(g.panel);
            g.content_h = self.page_content_h(g.panel);
        }
        self.geo_spare = std::mem::replace(&mut self.geo, g);
    }

    /// The Keep makeup on card (owner 12-30): on the Makeup tab, at the top of the stage with its right edge against the
    /// panel, so nobody misses it. Not shown while the studio panel or the model browser covers the stage, or when the
    /// stage is too narrow for it (the Settings page has the option too).
    pub(crate) fn keep_makeup_rect(&self, centre: Rect) -> Option<Rect> {
        if self.tab != Tab::Makeup || self.dock_open() {
            return None;
        }
        let w = (centre.w - 2.0 * KEEP_MAKEUP_MARGIN).min(KEEP_MAKEUP_W);
        (w >= KEEP_MAKEUP_MIN_W).then(|| Rect::new(centre.right() - KEEP_MAKEUP_MARGIN - w, centre.y + KEEP_MAKEUP_MARGIN, w, KEEP_MAKEUP_H))
    }

    pub(super) fn geo_browser(&self, tx: &Text, g: &mut Geo) {
        let x0 = g.panel.x + PAD;
        let iw = g.panel.w - 2.0 * PAD;
        let mut y = g.panel.y + PAD;
        g.search = Rect::new(x0, y, iw, SEARCH_H);
        g.garment_dye_btn = None;
        g.keep_makeup = self.keep_makeup_rect(g.centre);
        y += SEARCH_H + 12.0;
        // Hair Shape is a section of its own under the search box, not a chip in the row (owner 12-31: "it should be
        // obvious as an option"); it stays through a search only while its sliders are open
        g.hair_shape_btn = None;
        if self.tab == Tab::Hair && crate::hair_shape_panel::enabled() && (self.search.is_empty() || self.hair_shape_shown()) {
            g.hair_shape_btn = Some(Rect::new(x0, y, iw, crate::hair_shape_panel::SECTION_H));
            y += crate::hair_shape_panel::SECTION_H + 12.0;
        }
        // chips: All + categories, every one in view: they wrap onto as many rows as they need (owner 2026-12-10:
        // "display all categories at once, I don't like the left/right scroll")
        // chip index i < cats.len() is cats[i]; index cats.len() is All, the last chip (owner 12-11)
        // the label strings are kept while the categories do not change
        let mut chip_cache = self.chip_labels.borrow_mut();
        if chip_cache.0 != self.cats {
            chip_cache.0 = self.cats.clone();
            chip_cache.1 = self.cats.iter().map(|(c, n)| format!("{c}  {n}")).chain(std::iter::once("All".to_string())).collect();
        }
        let labels = &chip_cache.1;
        const CHIP_H: f32 = 40.0;
        const CHIP_GAP: f32 = 8.0;
        let (mut cx, mut cy) = (x0, y);
        for (i, label) in labels.iter().enumerate() {
            let cw = (tx.measure(label, Weight::Semibold, T_BODY - 2.0) + 2.0 * CHIP_PAD_X).min(iw);
            if cx > x0 && cx + cw > x0 + iw + 0.5 {
                cx = x0;
                cy += CHIP_H + CHIP_GAP;
            }
            g.chips.push((i, Rect::new(cx, cy, cw, CHIP_H)));
            cx += cw + CHIP_GAP;
        }
        // every full row is stretched to the panel's right edge (owner 12-11: "a lot of empty space on the right side");
        // the last row keeps its natural widths
        let last_y = g.chips.last().map_or(cy, |c| c.1.y);
        let mut i = 0;
        while i < g.chips.len() {
            let ry = g.chips[i].1.y;
            let j = g.chips[i..].iter().position(|c| c.1.y != ry).map_or(g.chips.len(), |k| i + k);
            if ry < last_y {
                let spare = (x0 + iw - g.chips[j - 1].1.right()).max(0.0) / (j - i) as f32;
                for (k, c) in g.chips[i..j].iter_mut().enumerate() {
                    c.1.x += spare * k as f32;
                    c.1.w += spare;
                }
            }
            i = j;
        }
        g.chips_clip = Rect::new(x0, y, iw, cy + CHIP_H - y);
        g.chips_total_w = iw;
        y = cy + CHIP_H + 10.0;
        // toggles and count (wrap toggles onto a second row when the panel is too narrow)
        let mut tx0 = x0;
        let mut ty = y;
        if Self::dye_tab(self.tab) && crate::garment_dye_panel::enabled() {
            let label = if self.garment_dye_shown() { "< Back" } else { "Garment Dye" };
            let bw = (tx.measure(label, Weight::Semibold, T_CAPTION + 2.0) + if self.garment_dye_shown() { 36.0 } else { 54.0 }).max(116.0);
            g.garment_dye_btn = Some(Rect::new(tx0, ty, bw, 38.0));
            tx0 += bw + 8.0;
        }
        // the fourth, "Show unavailable", only on a tab that holds a card the game does not load (owner 12-11)
        let n_toggles = if self.area().is_some_and(|a| self.area_has_unavailable(a)) { 4 } else { 3 };
        for label in &TOGGLE_LABELS[..n_toggles] {
            let tw = tx.measure(label, Weight::Regular, T_CAPTION + 2.0) + 64.0;
            if tx0 > x0 && tx0 + tw > x0 + iw {
                tx0 = x0;
                ty += 46.0;
            }
            g.toggles.push(Rect::new(tx0, ty, tw, 38.0));
            tx0 += tw + 8.0;
        }
        g.count = Rect::new(tx0, ty, (x0 + iw - tx0).max(0.0), 38.0);
        y = ty + 38.0 + 10.0;
        // wearing now
        let area = self.area().unwrap();
        // the edited character's own pieces: the host's record when it has one (owner 12-12: after Edit Jason the
        // chips still showed Lucia's Ribbon Tie Bikini Top, read from the menu's committed outfit)
        let committed = self.view.committed.outfit.pieces();
        let mut base = self.worn_base.borrow_mut();
        if base.0 != committed || base.1 != self.host_worn {
            base.0 = committed.to_vec();
            base.1 = self.host_worn.clone();
            base.2 = match &self.host_worn {
                Some(h) => {
                    let mut v: Vec<Piece> = committed.iter().copied().filter(|p| h.contains(&p.item)).collect();
                    let mut extra: Vec<u32> = h.iter().copied().filter(|i| !committed.iter().any(|p| p.item == *i)).collect();
                    extra.sort_unstable();
                    v.extend(extra.into_iter().map(Piece::new));
                    v
                }
                None => committed.to_vec(),
            };
        }
        // the edited character's pieces of this tab only (owner 12-12: tattoos showed on the Hair tab); fur on Fur
        // owner 12-13: every worn item is a removable chip; one no catalog lists (a story or Protagonist Swap look's
        // piece, read back from the host's copy) goes to Clothing under its id, never a head or body part (taking that
        // off leaves a hole). Without the host's record unlisted pieces are the body's base pieces: never shown.
        let hosted = self.host_worn.is_some();
        // owner 12-13: a chip shows under the open category chip too (Pants: only pants); Outfits, All, and
        // Accessories show every worn piece of the tab so worn accessories stay 1-click removable from any sub-chip.
        let tab_chip = if area == models::Area::Accessories {
            None
        } else {
            self.category.as_deref().filter(|c| {
                *c != "All"
                    && *c != models::FUR_OUTFITS_CHIP
                    && *c != crate::hair_colour_panel::CHIP
                    && *c != crate::hair_shape_panel::CHIP
                    && *c != crate::freeform_tattoo_panel::CHIP
                    && !(self.tab == Tab::Addon && cac_body_pure::addon_panel::find_by_chip(c).is_some())
            })
        };
        // a category with too few cards for its own chip is folded into "Other" (MIN_CHIP_CARDS): its worn pieces show there
        let in_tab = |category: &str, name: &str| {
            tab_chip.is_none_or(|c| {
                let own = models::chip_of(category, name);
                own == c || (c == models::OTHER_CHIP && !self.cats.iter().any(|k| k.0 == own) && self.models.iter().any(|m| self.in_area(m, area) && models::chip_of(&m.category, &m.name) == own))
            })
        };
        let keep = |p: &Piece| {
            let fur = self.fur.contains(&p.item);
            match self.backend.catalog().get(p.item) {
                // worn fur is also a chip on Clothing (owner 12-19: in a fur suit Clothing showed no chips, so nothing
                // could be taken off there)
                Some(it) => match area {
                    models::Area::Fur => fur,
                    models::Area::Clothing if fur => true,
                    _ => !fur && models::area_of(&it.category) == area && in_tab(&it.category, &it.name),
                },
                // an uncatalogued piece is a chip only when the host named it as clothing, accessory, or headwear
                // (owner 12-13: hair, teeth, head and body pieces were chips, and taking one off stripped the look)
                None => {
                    // a fur piece no catalog lists (a suit preset's copy) is a Fur chip when the host says it is worn, so
                    // the Outfits sub-tab, whose suit is all such pieces, shows its chips too
                    (hosted && area == models::Area::Fur && fur)
                        || hosted && matches!(area, models::Area::Clothing | models::Area::Accessories | models::Area::Headwear) && !fur && !is_body_part(p.item)
                        && self.worn_labels.get(&p.item).is_some_and(|(_, c)| models::area_of(c) == area && in_tab(c, ""))
                }
            }
        };
        let mut worn: Vec<Piece> = base.2.iter().copied().filter(|p| keep(p)).collect();
        drop(base);
        // hair, facial hair and headwear first, then the rest (stable: catalog order kept within each)
        let rank = |p: &Piece| match self.backend.catalog().get(p.item).map(|it| models::area_of(&it.category)) {
            Some(models::Area::Hair) => 0,
            Some(models::Area::Headwear) => 1,
            _ => 2,
        };
        worn.sort_by_key(rank);
        if !worn.is_empty() {
            g.wear_label = Some(Rect::new(x0, y, iw, 22.0));
            y += 28.0;
            let (mut wx, mut row, mut shown) = (x0, 0usize, 0usize);
            let rows = if self.wear_all { WEAR_ROWS_ALL } else { WEAR_ROWS };
            for p in &worn {
                let name = self.worn_label(p.item);
                let cw = tx.measure(&name, Weight::Regular, T_CAPTION + 2.0).min(190.0) + 24.0 + 56.0;
                if wx + cw > x0 + iw {
                    row += 1;
                    wx = x0;
                    if row == rows {
                        break;
                    }
                }
                g.wear.push((*p, Rect::new(wx, y + row as f32 * 58.0, cw, 48.0)));
                wx += cw + 10.0;
                shown += 1;
            }
            if shown < worn.len() || self.wear_all {
                // not everything fits: the rest is one tap away through the "In this look" filter
                let mut last = y + (row.min(rows - 1)) as f32 * 58.0;
                let mut r = Rect::new(x0 + iw - 150.0, last, 150.0, 48.0);
                if shown < worn.len() {
                    g.wear.retain(|(_, rr)| !(rr.y > last - 8.0 && rr.right() > r.x - 10.0));
                } else if g.wear.iter().any(|(_, rr)| rr.y > last - 8.0 && rr.right() > r.x - 10.0) {
                    // All chips shown and the last row reaches "Show less": place "Show less" on its own line below.
                    row = (row + 1).min(rows);
                    last = y + row as f32 * 58.0;
                    r = Rect::new(x0 + iw - 150.0, last, 150.0, 48.0);
                }
                g.wear_more = Some((worn.len() - g.wear.len(), r));
            }
            y += 58.0 * (row.min(rows) + 1) as f32 + 6.0;
        }
        // grid and the variation strip; with garment renders the note about them sits under the grid, in its own band
        let swatch_mode = self.category.as_deref().is_some_and(models::is_swatch_category);
        let note_band = if !swatch_mode && self.thumbs.as_deref().is_some_and(|a| a.has_renders()) { RENDER_NOTE_H } else { 0.0 };
        let bottom = g.panel.bottom() - PAD - note_band;
        let gap = 12.0;
        // the columns the player asked for (Settings, Cards per row; four by default) when the (grown) panel has room for
        // cards that wide (owner 12-11); colour tiles are smaller and go one more to a row
        let wanted = cac_core::menu_settings::snapshot().0.get(cac_core::menu_settings::CARDS_PER_ROW).round() as usize;
        let cols = cards_per_row(iw, gap, wanted) + usize::from(swatch_mode);
        // the open card's variations, inline under the card's row (opened by click or A, see `open_strip`)
        let strip_m = self.strip_for.filter(|&m| m < self.models.len() && self.opens_strip(m));
        let strip_idx = strip_m.and_then(|m| self.results.iter().position(|&x| x == m));
        g.grid = Rect::new(x0, y, iw, (bottom - y).max(0.0));
        g.cols = cols;
        let card_w = (iw - gap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = if swatch_mode { 150.0 } else { card_h(iw, gap, card_w, wanted) };
        g.card_h = card_h;
        let rows = self.results.len().div_ceil(cols);
        // the Style row of the shown variation (findings/CS-wear-styles.md), under the colours and patterns
        let style_item = strip_m.and_then(|m| self.style_row_item(m));
        let style_labels: Vec<String> = style_item.map(|i| self.styles_of(i).into_iter().map(|s| s.label).collect()).unwrap_or_default();
        let (pills, pills_h) = style_pills(tx, &style_labels, iw);
        let style_h = if pills.is_empty() { 0.0 } else { STRIP_SECTION_H + pills_h };
        let strip_has_zones = strip_idx.and_then(|i| self.card_zone_item(i)).is_some();
        let zones_h = if strip_has_zones { 44.0 } else { 0.0 };
        let strip_h = match (strip_m, strip_idx) {
            (Some(m), Some(_)) => {
                let (solids, pats) = self.strip_variants(m);
                strip_height(solids.len(), pats.len(), iw) + style_h + zones_h
            }
            _ => 0.0,
        };
        let srow = strip_idx.map(|i| i / cols);
        let sextra = if srow.is_some() { strip_h + gap } else { 0.0 };
        g.strip_row = srow;
        g.strip_extra = sextra;
        g.content_h = (rows as f32 * (card_h + gap) - gap).max(0.0) + sextra;
        let row_top = |r: usize| r as f32 * (card_h + gap) + if srow.is_some_and(|s| r > s) { sextra } else { 0.0 };
        for row in 0..rows {
            let top = g.grid.y + row_top(row) - self.scroll;
            if top + card_h < g.grid.y - card_h {
                continue;
            }
            if top > g.grid.bottom() + card_h {
                break;
            }
            for col in 0..cols {
                let idx = row * cols + col;
                if idx >= self.results.len() {
                    break;
                }
                let r = Rect::new(x0 + col as f32 * (card_w + gap), top, card_w, card_h);
                g.cards.push((idx, r));
                if !swatch_mode {
                    self.lay_card_chips(idx, r, g);
                }
            }
        }
        if self.results.is_empty() && self.area().is_some() && !self.hair_colour_shown() && !self.hair_shape_shown() && !self.freeform_tattoo_shown() && !self.garment_dye_shown() && !self.grillz_color_shown() && !self.fur_colour_shown() && self.addon_panel_shown().is_none() {
            let gy = g.grid.y + 150.0;
            g.empty_btns.push(Rect::new(x0 + iw / 2.0 - 170.0, gy, 340.0, 56.0));
        }
        if let (Some(m), Some(row)) = (strip_m, srow) {
            let r = Rect::new(x0, g.grid.y + row_top(row) + card_h + gap - self.scroll, iw, strip_h);
            g.strip = Some(r);
            g.strip_model = Some(m);
            let (cc, pc) = strip_cols(iw);
            let (solids, pats) = self.strip_variants(m);
            let mut sy = r.y + STRIP_HEAD_H;
            let both = !solids.is_empty() && !pats.is_empty();
            for (pattern, range, per_row, step, size) in [(false, solids, cc, SWATCH_STEP, 56.0), (true, pats, pc, PATTERN_STEP, PATTERN_STEP - 8.0)] {
                if range.is_empty() {
                    continue;
                }
                if both {
                    g.strip_heads.push((pattern, Rect::new(r.x + 20.0, sy, r.w - 40.0, STRIP_SECTION_H - 4.0)));
                    sy += STRIP_SECTION_H;
                }
                let n = range.len();
                for (k, v) in range.into_iter().enumerate() {
                    let (row, col) = (k / per_row, k % per_row);
                    g.swatches.push((v, Rect::new(r.x + 20.0 + col as f32 * step, sy + row as f32 * step, size, size)));
                }
                sy += n.div_ceil(per_row) as f32 * step;
            }
            if !pills.is_empty() {
                g.style_item = style_item;
                g.style_head = Some(Rect::new(r.x + 20.0, sy, r.w - 40.0, STRIP_SECTION_H - 4.0));
                sy += STRIP_SECTION_H;
                for (k, p) in pills.iter().enumerate() {
                    g.styles.push((k, Rect::new(r.x + 20.0 + p.x, sy + p.y, p.w, p.h)));
                }
                sy += pills_h;
            }
            if strip_has_zones {
                let beside = pills.is_empty().then(|| g.swatches.last().map(|(_, sr)| *sr)).flatten().filter(|sr| sr.right() + 14.0 + 148.0 <= r.right() - 20.0);
                g.strip_zones = Some(match beside {
                    Some(sr) => Rect::new(sr.right() + 14.0, sr.y + (sr.h - 34.0) / 2.0, 148.0, 34.0),
                    None => Rect::new(r.x + 20.0, sy + 6.0, 148.0, 34.0),
                });
            }
        }
    }

    /// The chip row of a card: as many chips as fit, the selected (or hovered) variation always among them, "+N" for the rest.
    pub(super) fn lay_card_chips(&self, idx: usize, r: Rect, g: &mut Geo) {
        let m = self.results[idx];
        if self.models[m].note.is_some() {
            return;
        }
        let n = self.models[m].items.len();
        let has_zones = self.card_zone_item(idx).is_some();
        let has_single_chip = n < 2 && !self.models[m].variants[0].is_empty();
        let zone_w = if !has_zones {
            0.0
        } else if has_single_chip {
            (r.w - CARD_CHIP_X - CARD_CHIP_D - 20.0).clamp(96.0, 124.0)
        } else if n < 2 {
            (r.w - 24.0).max(100.0)
        } else {
            110.0
        };
        if has_zones {
            let h = if n < 2 && !has_single_chip { 34.0 } else { 30.0 };
            let zr = Rect::new(r.right() - 12.0 - zone_w, r.y + card_drop(r) + CARD_CHIP_Y - h / 2.0, zone_w, h);
            g.card_zones.push((idx, zr));
        }
        if n < 2 {
            return;
        }
        let (mut vis, pats) = self.strip_variants(m);
        vis.extend(pats);
        let vn = vis.len();
        if vn == 0 {
            return;
        }
        let reserve = if has_zones { zone_w + 8.0 } else { 0.0 };
        let avail = (r.w - 2.0 * CARD_CHIP_X - reserve).max(CARD_CHIP_D);
        let all_fit = ((avail + CARD_CHIP_STEP - CARD_CHIP_D) / CARD_CHIP_STEP).floor() as usize;
        let fit = if vn <= all_fit { vn } else { ((avail - CARD_CHIP_MORE_W + CARD_CHIP_STEP - CARD_CHIP_D) / CARD_CHIP_STEP).floor().max(1.0) as usize };
        let want_v = match self.hit {
            Hit::CardChip(i, v) if i == idx => v,
            _ => self.variant_of(m),
        };
        let want = vis.iter().position(|&v| v == want_v).unwrap_or(0);
        let start = if want >= fit { want + 1 - fit } else { 0 };
        let cy = r.y + card_drop(r) + CARD_CHIP_Y;
        for (k, &v) in vis[start..(start + fit).min(vn)].iter().enumerate() {
            g.card_chips.push((idx, v, Rect::new(r.x + CARD_CHIP_X + k as f32 * CARD_CHIP_STEP, cy - CARD_CHIP_D / 2.0, CARD_CHIP_D, CARD_CHIP_D)));
        }
        if fit < vn {
            let x = r.x + CARD_CHIP_X + fit as f32 * CARD_CHIP_STEP + 2.0;
            let mw = (r.right() - x - 8.0 - reserve).max(24.0);
            g.card_more.push((idx, vn - fit, Rect::new(x, cy - 12.0, mw, 24.0)));
        }
    }

    /// The Character screen's controls and their places (design units).
    /// Order: Sub-tabs -> Who You Edit -> Models/Studio -> Character Swap -> Look -> Game Wardrobe -> Options -> (optional) Commit.
    pub(crate) fn char_layout(&self, panel: Rect) -> CharLayout {
        let (x0, iw) = (panel.x + PAD, panel.w - 2.0 * PAD);
        let mut y = panel.y + PAD + 90.0 - self.scroll;
        // 0. Segmented sub-tab pills: [ Character | Face Swap ]
        let sg = 10.0;
        let sw = (iw - sg) / 2.0;
        let subtabs = [Rect::new(x0, y, sw, CHAR_SUBTAB_H), Rect::new(x0 + sw + sg, y, sw, CHAR_SUBTAB_H)];
        y += CHAR_SUBTAB_H + CHAR_SUBTAB_GAP;
        // 1. Who You Edit (Me / Nearest NPC / Create NPC + lead switch / actions + status) sits first.
        let target_label = y + 2.0;
        y += 34.0;
        let tg = 12.0;
        let tw = (iw - 2.0 * tg) / 3.0;
        let target: Vec<Rect> = (0..3).map(|i| Rect::new(x0 + i as f32 * (tw + tg), y, tw, 58.0)).collect();
        y += 58.0 + tg;
        let aw = (iw - tg) / 2.0;
        let acts = ts::actions(self.target_asked, &self.target_view);
        let row = |a: &[Option<ts::Action>], y: f32| match a {
            [Some(_), None] => [Rect::new(x0, y, iw, 54.0), Rect::new(x0 + aw + tg, y, aw, 54.0)],
            [None, Some(_)] => [Rect::new(x0, y, aw, 54.0), Rect::new(x0, y, iw, 54.0)],
            _ => [Rect::new(x0, y, aw, 54.0), Rect::new(x0 + aw + tg, y, aw, 54.0)],
        };
        let mut target_actions = [Rect::new(x0, y, aw, 0.0); ts::ACTION_SLOTS];
        for (i, pair) in acts.chunks(2).enumerate() {
            if i > 0 && pair.iter().all(Option::is_none) {
                continue;
            }
            let r = row(pair, y);
            target_actions[2 * i] = r[0];
            target_actions[2 * i + 1] = r[1];
            y += 54.0 + 8.0;
        }
        let target_note = Rect::new(x0, y, iw, 48.0);
        y += 48.0 + 14.0;
        // 2. Models (+ optional Wardrobe Studio) directly under Who You Edit.
        let gap = 16.0;
        let side_by_side = self.studio_entry && (iw - gap) / 2.0 >= ENTRY_MIN_W;
        let (models, studio) = if side_by_side {
            let bw = (iw - gap) / 2.0;
            (Rect::new(x0, y, bw, 72.0), Some(Rect::new(x0 + bw + gap, y, bw, 72.0)))
        } else {
            (Rect::new(x0, y, iw, 72.0), self.studio_entry.then(|| Rect::new(x0, y + 72.0 + gap, iw, 72.0)))
        };
        y += 72.0 + gap;
        if !side_by_side && studio.is_some() {
            y += 72.0 + gap;
        }
        let banner = (!matches!(self.controls.hooks, HookState::Placed) || self.controls.frame_work == crate::backend::FrameWork::Faulted).then(|| {
            let r = Rect::new(x0, y, iw, 108.0);
            y += 124.0;
            r
        });
        // 3. Swapped character master toggle, Look picker, and Game Wardrobe policy.
        let mod_row = Rect::new(x0, y, iw, 82.0);
        y += 82.0 + 18.0;
        // Compact grid for <= 15 outfits (up to 3 rows of 5), single stepper row for > 15 (avoids 26-row 0..127 wall).
        let look_label = y;
        let gap = 12.0;
        let n_looks = self.controls.look_count;
        let (looks, look_stepper) = if n_looks > 15 {
            let r = Rect::new(x0, y, iw, crate::settings_panel::OPTION_H);
            y += crate::settings_panel::OPTION_H + 16.0;
            (Vec::new(), Some(r))
        } else {
            y += 32.0;
            let cw = (iw - 4.0 * gap) / 5.0;
            let grid: Vec<Rect> = (0..n_looks).map(|i| Rect::new(x0 + (i % 5) as f32 * (cw + gap), y + (i / 5) as f32 * 64.0, cw, 54.0)).collect();
            let look_rows = n_looks.div_ceil(5).max(1) as f32;
            y += look_rows * 64.0 + 12.0;
            (grid, None)
        };
        let ward_label = y;
        y += 32.0;
        let bw = (iw - 2.0 * gap) / 3.0;
        let ward: Vec<Rect> = (0..3).map(|i| Rect::new(x0 + i as f32 * (bw + gap), y, bw, 56.0)).collect();
        y += 56.0 + 10.0;
        let ward_desc = Rect::new(x0, y, iw, 58.0);
        y += 58.0 + 16.0;
        // 5. Options (Swap places, fighting moves, Keep Wear look, Keep It On, Match Body, Walking style).
        let options_label = y;
        let mut options = Vec::new();
        let shown = crate::settings_panel::character_options();
        let walk_on = cac_body_pure::walk::lock().enabled;
        if !shown.is_empty() || walk_on {
            y += 32.0;
        }
        for i in shown {
            options.push((i, Rect::new(x0, y, iw, crate::settings_panel::OPTION_H)));
            y += crate::settings_panel::OPTION_H + 10.0;
        }
        let walk = walk_on.then(|| {
            let r = Rect::new(x0, y, iw, crate::settings_panel::OPTION_H);
            y += crate::settings_panel::OPTION_H + 10.0;
            r
        });
        // 6. Diagnostic last-commit card only when populated by the backend.
        let commit = self.controls.commit.as_ref().map(|_| {
            let r = Rect::new(x0, y + 6.0, iw, 92.0);
            y += 98.0 + 12.0;
            r
        });
        let last_bottom = commit
            .or(walk)
            .or_else(|| options.last().map(|(_, r)| *r))
            .map_or(ward_desc.bottom(), |r| r.bottom());
        let content_h = last_bottom + self.scroll + PAD - Self::page_top(panel);
        CharLayout { subtabs, banner, mod_row, look_label, looks, look_stepper, ward_label, ward, ward_desc, commit, options_label, options, walk, models, studio, target_label, target, target_actions, target_note, content_h }
    }

    /// Fixed header controls + scrollable responsive face card grid for `Character -> Face Swap`.
    pub(super) fn geo_face_swap(&self, tx: &Text, g: &mut Geo) {
        let x0 = g.panel.x + PAD;
        let iw = g.panel.w - 2.0 * PAD;
        let mut y = g.panel.y + PAD + 90.0;
        let gap = 10.0;

        // 1. Segmented sub-tab pills: [ Character | Face Swap ]
        let sub_w = (iw - gap) / 2.0;
        g.ctl.push((Ctl::CharSubTab(CharacterSubTab::Overview), Rect::new(x0, y, sub_w, CHAR_SUBTAB_H)));
        g.ctl.push((Ctl::CharSubTab(CharacterSubTab::FaceSwap), Rect::new(x0 + sub_w + gap, y, sub_w, CHAR_SUBTAB_H)));
        y += CHAR_SUBTAB_H + 12.0;

        // 2. Active face readout line + Auto-match skin toggle / Copy Nearest NPC action row
        g.face_status = Some(Rect::new(x0, y, iw, 30.0));
        y += 30.0 + 6.0;
        let act_w = (iw - gap) / 2.0;
        g.ctl.push((Ctl::FaceAutoSkin, Rect::new(x0, y, act_w, 42.0)));
        g.ctl.push((Ctl::FaceCopyNpc, Rect::new(x0 + act_w + gap, y, act_w, 42.0)));
        y += 42.0 + 10.0;

        // 3. Optional blocked-reason info banner
        if self.face_swap_state.blocked_reason.is_some() {
            g.face_blocked = Some(Rect::new(x0, y, iw, 74.0));
            y += 74.0 + 10.0;
        } else {
            g.face_blocked = None;
        }

        // 4. Search bar
        let search_r = Rect::new(x0, y, iw, SEARCH_H);
        g.ctl.push((Ctl::FaceSearch, search_r));
        g.face_search_x = (!self.face_search.is_empty()).then(|| Rect::new(search_r.x + search_r.w - 50.0, search_r.y, 46.0, search_r.h));
        y += SEARCH_H + 10.0;

        // 5. Filter pills (All | Story | Ambient) + live match count
        let filters = [(FaceFilter::All, "All"), (FaceFilter::Story, "Story"), (FaceFilter::Ambient, "Ambient")];
        let mut fx = x0;
        for (f, label) in filters {
            let fw = (tx.measure(label, Weight::Semibold, T_BODY - 2.0) + 2.0 * CHIP_PAD_X).max(66.0);
            g.ctl.push((Ctl::FaceFilter(f), Rect::new(fx, y, fw, 38.0)));
            fx += fw + 8.0;
        }
        g.face_count = Some(Rect::new(fx, y, (x0 + iw - fx).max(0.0), 38.0));
        y += 38.0 + 10.0;

        // 6. Scrollable responsive 2- or 3-column card grid (Card 0 = Stock Face, 1.. = filtered faces)
        let bottom = g.panel.bottom() - PAD;
        g.grid = Rect::new(x0, y, iw, (bottom - y).max(0.0));
        let cols = if iw >= 760.0 { 3 } else { 2 };
        let cgap = 12.0;
        let card_w = (iw - cgap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = FACE_CARD_H;
        g.cols = cols;
        g.card_h = card_h;
        let total = 1 + self.face_filtered.len();
        let rows = total.div_ceil(cols);
        g.content_h = (rows as f32 * (card_h + cgap) - cgap).max(0.0);
        for row in 0..rows {
            let top = g.grid.y + row as f32 * (card_h + cgap) - self.scroll;
            if top + card_h < g.grid.y - card_h {
                continue;
            }
            if top > g.grid.bottom() + card_h {
                break;
            }
            for col in 0..cols {
                let idx = row * cols + col;
                if idx >= total {
                    break;
                }
                g.face_cards.push((idx, Rect::new(x0 + col as f32 * (card_w + cgap), top, card_w, card_h)));
            }
        }
    }

    /// Where the scrolling part of a page screen starts: just above the first block, under the fixed header.
    pub(crate) fn page_top(panel: Rect) -> f32 {
        panel.y + PAD + 90.0 - 8.0
    }

    /// The scrolling viewport of a page screen (Character, Body, Face, Looks): the panel under its header.
    pub(crate) fn page_view_of(panel: Rect) -> Rect {
        let top = Self::page_top(panel);
        Rect::new(panel.x, top, panel.w, panel.bottom() - top)
    }

    /// The panel moved up by the page scroll: layouts written against the panel's top (Looks, Body, Face) follow it.
    pub(crate) fn page_panel(&self) -> Rect {
        Rect::new(self.geo.panel.x, self.geo.panel.y - self.scroll, self.geo.panel.w, self.geo.panel.h)
    }

    /// The Looks screen's rows below the outfit card, against the scrolled panel `sp`: the saved looks, the optional
    /// 4-pill Apply Scope selector `(label, pills)` above the action buttons, the Apply / Overwrite / Delete / Save new
    /// row (or Save new when empty) plus PhotoSpot anchor, and the unscrolled bottom of the first 3 action rows
    /// (relative to the panel top).
    pub(crate) fn looks_layout(&self, sp: Rect) -> (Vec<Rect>, Option<(Rect, [Rect; 4])>, [Rect; 5], f32) {
        const SCOPE_LABEL_H: f32 = 24.0;
        const SCOPE_PILL_Y: f32 = 28.0;
        const SCOPE_PILL_H: f32 = 40.0;
        const SCOPE_BLOCK_H: f32 = 78.0;
        let x0 = sp.x + PAD;
        let iw = sp.w - 2.0 * PAD;
        let n = self.saved.len().min(LOOKS_SHOWN);
        let looks: Vec<Rect> = (0..n).map(|i| Rect::new(x0, sp.y + 392.0 + i as f32 * 92.0, iw, 80.0)).collect();
        let gap = 10.0;
        let photo_w = (iw * 0.46).clamp(180.0, 300.0);
        if self.saved.is_empty() {
            let new_y = sp.y + 392.0 + 160.0 + 16.0;
            let photo_y = new_y + 68.0;
            let new_r = Rect::new(x0, new_y, iw, 56.0);
            let photo_r = Rect::new(x0, photo_y, photo_w, 56.0);
            let bottom = 392.0 + 160.0 + 16.0 + 68.0 + 56.0;
            let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
            return (looks, None, [new_r, empty, empty, empty, photo_r], bottom);
        }
        // the scope selector and all 6 action rows sit at the bottom of the panel when there is room, and follow the
        // last look when there is not
        let block_h = SCOPE_BLOCK_H + 56.0 + 68.0 * 5.0;
        let scope_rel = (sp.h - PAD - block_h).max(392.0 + n as f32 * 92.0);
        let scope_top = sp.y + scope_rel;
        let scope_label = Rect::new(x0, scope_top, iw, SCOPE_LABEL_H);
        let sw = (iw - 3.0 * gap) / 4.0;
        let sp_pill = |i: usize| Rect::new(x0 + i as f32 * (sw + gap), scope_top + SCOPE_PILL_Y, sw, SCOPE_PILL_H);
        let scope_pills = [sp_pill(0), sp_pill(1), sp_pill(2), sp_pill(3)];
        let rel = scope_rel + SCOPE_BLOCK_H;
        let by = sp.y + rel;
        let bw = (iw - 3.0 * gap) / 4.0;
        let b = |i: usize| Rect::new(x0 + i as f32 * (bw + gap), by, bw, 56.0);
        let photo_y = by + 68.0;
        let btns = [b(0), b(1), b(2), b(3), Rect::new(x0, photo_y, photo_w, 56.0)];
        // the third row (Move up, Move down, Spawn) sits under the Export row
        let bottom = rel + 68.0 + 56.0 + 68.0;
        (looks, Some((scope_label, scope_pills)), btns, bottom)
    }

    /// The ten wardrobe slot buttons (two rows of five) under the To wardrobe button, below the Looks buttons' last row at `row_y`.
    pub(crate) fn ward_slot_rects(&self, sp: Rect, row_y: f32) -> Vec<Rect> {
        let (x0, iw, gap) = (sp.x + PAD, sp.w - 2.0 * PAD, 10.0);
        let w = (iw - 4.0 * gap) / 5.0;
        (0..10).map(|i| Rect::new(x0 + (i % 5) as f32 * (w + gap), row_y + 136.0 + 68.0 * (i / 5) as f32 + 24.0, w, 56.0)).collect()
    }

    /// Face: the one notice (there are no controls).
    pub(crate) fn face_notice_rect(&self, sp: Rect) -> Rect {
        Rect::new(sp.x + PAD, sp.y + PAD + 90.0, sp.w - 2.0 * PAD, 92.0)
    }

    /// Body and Face: the banner and the eight locked rows, against the scrolled panel `sp`.
    pub(crate) fn locked_layout(&self, sp: Rect) -> (Rect, Vec<Rect>, f32) {
        let banner = Rect::new(sp.x + PAD, sp.y + PAD + 90.0, sp.w - 2.0 * PAD, 92.0);
        let mut y = banner.bottom() + 20.0;
        let mut rows = vec![];
        for _ in 0..LOCKED_ROWS {
            rows.push(Rect::new(sp.x + PAD, y, sp.w - 2.0 * PAD, 64.0));
            y += 68.0;
        }
        (banner, rows, y - sp.y - 4.0)
    }

    /// How tall the current page screen's content is, from the top of its view (0 when the screen does not scroll).
    pub(super) fn page_content_h(&self, panel: Rect) -> f32 {
        let top = Self::page_top(panel);
        match self.tab {
            Tab::Character => self.char_layout(panel).content_h,
            Tab::Looks => self.looks_layout(self.page_panel()).3 + panel.y + PAD - top + 68.0 * 3.0 + if self.ward_open { 68.0 * 2.0 + 24.0 } else { 0.0 },
            // the Body sliders scroll inside their own widget
            Tab::Body if crate::body_panel::enabled() => 0.0,
            Tab::Body => self.locked_layout(self.page_panel()).2 + panel.y + PAD - top,
            Tab::Skin | Tab::Face | Tab::Eyes => 0.0,
            _ => 0.0,
        }
    }

    /// The saved-outfit card at the top of the Looks screen and its three buttons.
    pub(crate) fn outfit_layout(&self, panel: Rect) -> (Rect, [Rect; 3]) {
        let (x0, iw) = (panel.x + PAD, panel.w - 2.0 * PAD);
        let card = Rect::new(x0, panel.y + 118.0, iw, 232.0);
        let bw = (iw - 32.0 - 2.0 * 10.0) / 3.0;
        let by = card.y + card.h - 76.0;
        let b = |i: usize| Rect::new(card.x + 16.0 + i as f32 * (bw + 10.0), by, bw, 56.0);
        (card, [b(0), b(1), b(2)])
    }

    pub(super) fn hit_test(&self, p: (f32, f32), scale: f32) -> Hit {
        let (x, y) = (p.0 / scale, p.1 / scale);
        let g = &self.geo;
        // the open studio panel wins inside its rect
        if self.panel_open && self.studio_panel_area().contains(x, y) {
            return Hit::StudioPanel;
        }
        // so does the open model browser (it uses the same dock; the two are never open together)
        if self.mb_open && self.model_browser_area().contains(x, y) {
            return Hit::ModelBrowser;
        }
        for (b, r) in &g.btns {
            if r.contains(x, y) {
                return Hit::Btn(*b);
            }
        }
        for (i, r) in g.tabs.iter().enumerate() {
            if r.contains(x, y) {
                return Hit::Tab(i);
            }
        }
        // the camera widget is not drawn while the studio panel is open, so it is not hit either
        if self.camera_widget_shown && self.cam_live() && !self.dock_open() {
            if let Some(a) = camera_ui::layout(self.camera_area()).hit(&self.camera_widget(), x, y) {
                return Hit::Cam(a);
            }
        } else if !self.camera_widget_shown && !self.dock_open() {
            if let Some(a) = crate::viewport::studio_bar_hit(g.centre, self.dock_open(), x, y) {
                return Hit::StudioBar(a);
            }
        }
        if self.area().is_some() {
            let tall = |r: &Rect| Rect::new(r.x, r.y - ((48.0 - r.h).max(0.0) / 2.0).min(5.0), r.w, (r.h + 10.0).min(48.0).max(r.h));
            if g.garment_dye_btn.is_some_and(|r| r.contains(x, y)) {
                return Hit::GarmentDyeBtn;
            }
            if g.keep_makeup.is_some_and(|r| r.contains(x, y)) {
                return Hit::KeepMakeup;
            }
            if g.hair_shape_btn.is_some_and(|r| r.contains(x, y)) {
                return Hit::HairShapeBtn;
            }
            if self.search_x_rect().is_some_and(|r| r.contains(x, y)) {
                return Hit::SearchX;
            }
            if g.search.contains(x, y) {
                return Hit::Search;
            }
            if g.chip_prev.is_some_and(|r| tall(&r).contains(x, y)) {
                return Hit::ChipScroll(-1);
            }
            if g.chip_next.is_some_and(|r| tall(&r).contains(x, y)) {
                return Hit::ChipScroll(1);
            }
            if tall(&g.chips_clip).contains(x, y) {
                for (i, r) in &g.chips {
                    if x >= r.x && x < r.right() && y >= r.y - 5.0 && y < r.bottom() + 5.0 {
                        return Hit::Chip(*i);
                    }
                }
            }
            for (i, r) in g.toggles.iter().enumerate() {
                if tall(r).contains(x, y) {
                    return Hit::Toggle(i);
                }
            }
            if g.wear_more.is_some_and(|(_, r)| r.contains(x, y)) {
                return Hit::WearMore;
            }
            for (p, r) in &g.wear {
                // owner 12-13: the whole chip: hovering it previews the look without the piece, a click takes it off
                if r.contains(x, y) {
                    return Hit::Wear(*p);
                }
            }
            for r in &g.empty_btns {
                if r.contains(x, y) {
                    return Hit::ClearSearch;
                }
            }
            if g.grid.contains(x, y) {
                if self.fur_colour_shown() || self.hair_colour_shown() || self.hair_shape_shown() || self.freeform_tattoo_shown() || self.garment_dye_shown() || self.grillz_color_shown() || self.addon_panel_shown().is_some() {
                    return Hit::Panel;
                }
                // the strip lies in the grid (under its card's row), scrolled and clipped with it
                for (v, r) in &g.swatches {
                    if r.contains(x, y) {
                        return Hit::Swatch(*v);
                    }
                }
                for (k, r) in &g.styles {
                    if r.contains(x, y) {
                        return Hit::Style(*k);
                    }
                }
                if g.strip_zones.is_some_and(|r| r.contains(x, y)) {
                    return Hit::StripZones;
                }
                if g.strip.is_some_and(|r| r.contains(x, y)) {
                    return Hit::Strip;
                }
                // the Fur tab's per-card "Zones" button wins over the card body
                for (i, r) in &g.card_zones {
                    if r.contains(x, y) {
                        return Hit::CardZones(*i);
                    }
                }
                // a chip's target is its whole pitch and a little taller than the chip
                for (i, v, r) in &g.card_chips {
                    let pad = (CARD_CHIP_STEP - r.w) / 2.0;
                    if Rect::new(r.x - pad, r.y - 8.0, r.w + 2.0 * pad, r.h + 16.0).contains(x, y) {
                        return Hit::CardChip(*i, *v);
                    }
                }
                for (i, r) in &g.cards {
                    if r.contains(x, y) {
                        return Hit::Card(*i);
                    }
                }
            }
        } else if self.is_face_swap() {
            if g.face_search_x.is_some_and(|r| r.contains(x, y)) {
                return Hit::FaceSearchX;
            }
            for (c, r) in &g.ctl {
                if r.contains(x, y) {
                    return Hit::Ctl(*c);
                }
            }
            if g.grid.contains(x, y) {
                for (idx, r) in &g.face_cards {
                    if r.contains(x, y) {
                        return Hit::FaceCard(*idx);
                    }
                }
            }
            return if g.panel.contains(x, y) { Hit::Panel } else { Hit::None };
        } else if self.tab == Tab::Character || self.tab == Tab::Looks {
            // only the part of a control inside the scrolling view can be hit
            let seen = |r: &Rect| r.intersect(&g.grid).contains(x, y);
            for (c, r) in &g.ctl {
                if seen(r) {
                    return Hit::Ctl(*c);
                }
            }
            if self.tab == Tab::Character {
                return if g.panel.contains(x, y) { Hit::Panel } else { Hit::None };
            }
            for (i, r) in g.looks.iter().enumerate() {
                if seen(r) {
                    return Hit::Look(i);
                }
            }
            for (a, r) in &g.look_btns {
                if seen(r) {
                    return Hit::LookBtn(*a);
                }
            }
        }
        if g.panel.contains(x, y) {
            return Hit::Panel;
        }
        Hit::None
    }
}

fn take_cleared<T>(v: &mut Vec<T>) -> Vec<T> {
    let mut v = std::mem::take(v);
    v.clear();
    v
}
