use super::*;

impl App {
    pub fn new(backend: Box<dyn Backend>, tx: Text, body: Gender) -> App {
        let view = backend.view();
        let backend_controls = backend.controls();
        let face_swap_state = backend.face_swap_state();
        let mut models = models::build(backend.catalog());
        // the None / Default cards of every chip (Modmee ui2, cac_core::wardrobe_reset)
        let resets = models::reset_cards(&models, backend.catalog(), "Your character", false);
        models.extend(resets);
        Self::drop_item_index(models.as_ptr() as usize);
        let start = view.committed.clone();
        App {
            backend,
            tx: Some(tx),
            models,
            thumbs: None,
            tab: Tab::Clothing,
            category: None,
            search: String::new(),
            search_focus: false,
            rail_pick: None,
            fits_body: true,
            cross_body_hair: false,
            refused: std::collections::HashSet::new(),
            in_look: false,
            show_unnamed: false,
            camera_widget_shown: CAMERA_WIDGET_SHOWN,
            host_worn: None,
            host_pairs: None,
            equipped_cache: RefCell::new(None),
            host_outfits: HashSet::new(),
            foreign_model: false,
            random_outfit_tried: Vec::new(),
            random_pool: Vec::new(),
            random_queued: false,
            model_tried: false,
            model_revert: false,
            apply_from_random: false,
            random_dyes: (Vec::new(), 0),
            btn_flash: None,
            wore_this_session: false,
            hidden: std::collections::HashSet::new(),
            results: vec![],
            cats: vec![],
            dirty: true,
            scroll: 0.0,
            scroll_target: 0.0,
            sb_drag: None,
            chip_scroll: 0.0,
            default_chip: true,
            page_follow: (None, 0, Tab::Character),
            focus: 0,
            pad_grid_armed: false,
            device: Device::Mouse,
            wheel_cam: false,
            pad_style: PadStyle::Xbox,
            toggle_key: None,
            toggle_pad: Vec::new(),
            hit: Hit::None,
            strip_for: None,
            variant_sel: HashMap::new(),
            pruned: HashMap::new(),
            style_sel: HashMap::new(),
            style_focus: None,
            zones_focus: false,
            hover_hold: Some((-1.0, -1.0)),
            last_pointer: None,
            scroll_floor: 0.0,
            body_sliders: crate::body_panel::BodyPanel::new(),
            skin_sliders: crate::body_panel::BodyPanel::skin(),
            capture_seen: (0, 0, 0),
            face_sliders: crate::face_panel::FacePanel::new(),
            eye_sliders: crate::face_panel::FacePanel::eyes(),
            hair_colour: crate::hair_colour_panel::HairColourPanel::new(),
            hair_shape: crate::hair_shape_panel::HairShapePanel::new(),
            freeform_tattoo: crate::freeform_tattoo_panel::FreeformTattooPanel::new(),
            garment_dye: crate::garment_dye_panel::GarmentDyePanel::new(),
            garment_dye_open: false,
            last_clothing_item: None,
            grillz_color: crate::grillz_color_panel::GrillzColorPanel::new(),
            addon_panel: crate::addon_panel::AddonPanel::new(),
            fur_colour: crate::fur_colour_panel::FurColourPanel::new(),
            anims: crate::anims_panel::AnimsPanel::new(),
            garment: crate::garment_panel::GarmentPanel::new(),
            settings: crate::settings_panel::SettingsPanel::new(),
            voice: crate::voice_panel::VoicePanel::new(),
            scroll_drawn: 0.0,
            anchor: None,
            sent: None,
            pending_click: None,
            pending_clean: false,
            wear_pending: Vec::new(),
            wear_failed: Vec::new(),
            random_wait: None,
            random_card_queued: None,
            copy_drawn: HashSet::new(),
            wearing_name: None,
            wearing: false,
            wear_all: false,
            cross_fit: [HashSet::new(), HashSet::new()],
            fur_no_female: HashSet::new(),
            worn_mark: false,
            undo: vec![],
            redo: vec![],
            last_committed: start.clone(),
            rebuilt_for: start.clone(),
            preselected_for: String::new(),
            start,
            baseline: None,
            saved_host_baseline: None,
            saved: vec![],
            saved_dirty: Vec::new(),
            saved_unwritten: Vec::new(),
            applied_look: None,
            look_scope: LookScope::default(),
            save_look: None,
            save_read: 0,
            full_reset: false,
            look_name: "Look 01".into(),
            look_sel: 0,
            note: None,
            now: 0,
            anim: HashMap::new(),
            body,
            closed: false,
            geo: Geo::default(),
            geo_spare: Geo::default(),
            clock_drawn: Default::default(),
            chip_labels: Default::default(),
            worn_base: Default::default(),
            view,
            scale: 1.0,
            last_page: vec![],
            tooltip: None,
            peeking: false,
            zone: Zone::Grid,
            zone_idx: 0,
            reveal_chip: false,
            confirm_delete: None,
            ui_scale: 1.0,
            ui_scale_auto: false,
            controls: backend_controls,
            ctl_focus: None,
            confirm_clear_until: 0,
            overlay: false,
            system_cursor: false,
            look_actions: Vec::new(),
            kept: Vec::new(),
            kept_hc_checked: 0,
            kind_changes: Vec::new(),
            fur: HashSet::new(),
            unshown: HashSet::new(),
            random_skip: HashSet::new(),
            unavailable: HashSet::new(),
            pack_loading: HashSet::new(),
            pack_failed: HashSet::new(),
            show_unavailable: false,
            item_parts: HashMap::new(),
            fur_palettes: Default::default(),
            colourways: Default::default(),
            colourway_lead: None,
            colourways_dirty: false,
            colourways_seen: Default::default(),
            mat_overrides: Default::default(),
            mat_overrides_dirty: false,
            default_outfit: None,
            removed: Vec::new(),
            wear_hover: (None, false),
            hover_dwell: None,
            hover_dwell_ms: 0,
            worn_labels: std::collections::HashMap::new(),
            mouse_px: None,
            presenter: {
                let mut p = StagePresenter::new();
                let who = if body == Gender::Female { Protagonist::Lucia } else { Protagonist::Jason };
                p.set_character(who, who.key(), Some(Kind::Player));
                p
            },
            studio_active: false,
            section_cam: false,
            section_out: SectionCamInput::default(),
            section_view: None,
            studio_bar_state: StudioBarState {
                framing: FramingPreset::FullBody,
                back: false,
                lighting: StudioLighting::from_index(
                    cac_core::menu_settings::snapshot()
                        .0
                        .get(cac_core::menu_settings::STUDIO_LIGHTING)
                        .round()
                        .clamp(0.0, 4.0) as u8,
                ),
            },
            studio_camera_ask: None,
            cam_acc: 0.0,
            cam_pending: CameraInput::default(),
            cam_press: None,
            drag_from: None,
            prev_down: false,
            cam_frame_key: (false, false),
            panel: RefCell::new(StudioPanel::new(None)),
            panel_layout: RefCell::new(None),
            base: RefCell::new(None),
            world: WorldStatusView::closed(),
            panel_open: false,
            focus_target: FocusTarget::Browser,
            panel_actions: vec![],
            reported_env: StudioPanel::new(None).selected(),
            camera_applied: false,
            cam_focus: None,
            cam_key_hint: None,
            mbrowser: RefCell::new(ModelBrowser::new(&ModelCatalog::new())),
            mb_layout: RefCell::new(None),
            mb_open: false,
            mb_actions: vec![],
            mb_confirm: None,
            wear_confirm: None,
            wear_outfit: false,
            wear_asked: false,
            wear_on_close: false,
            close_ready: false,
            unworn: false,
            #[cfg(feature = "testkit")]
            photo_spot_asked: false,
            export_asked: None,
            import_asked: false,
            copy_code_asked: None,
            paste_code_asked: false,
            bug_report_asked: false,
            spawn_asked: None,
            dress_asked: None,
            rename: None,
            ward_open: false,
            ward_slots: None,
            ward_confirm: None,
            ward_read_asked: false,
            ward_save_asked: None,
            mb_state: AppearanceStateView::default(),
            read_protagonist: ModelProtagonist::Unknown,
            addon_on: false,
            addon_offered: false,
            addon_open_when_on: false,
            addon_model: None,
            addon_body: None,
            played_body: None,
            addon_name: String::new(),
            studio_entry: false,
            outfits: None,
            target_view: TargetView::default(),
            target_asked: Choice::Me,
            target_asks: Vec::new(),
            target_confirm: None,
            lead_book: Vec::new(),
            char_sub_tab: CharacterSubTab::Overview,
            face_filter: FaceFilter::All,
            face_search: String::new(),
            face_search_focus: false,
            face_swap_state,
            face_catalog_cache: None,
            face_filtered: Vec::new(),
            face_filter_key: (0, 0, Gender::Any, FaceFilter::All, String::new()),
            face_hover_pending: None,
            face_preview_sent: None,
            face_card_focus: 0,
        }
    }

    /// The Outfits chip of the Clothing tab (owner 12-10, findings/CR-outfits.md): whole outfits for the edited body,
    /// as the host read them. The cards are listed under their own chip only (and in a search), not under All.
    pub fn set_outfits(&mut self, v: cac_core::outfits::View) {
        if self.outfits.as_ref() == Some(&v) {
            return;
        }
        // outfit cards are always the last models: those of the old view go, the new ones are added
        // (keep synthetic Fur suit presets which share the "Outfits" chip name on the Fur tab)
        self.restore_pruned();
        Self::drop_item_index(self.models.as_ptr() as usize);
        self.models.retain(|m| !models::is_outfit_category(&m.category) || m.items.iter().any(|&i| cac_core::mat_override::preset_of(i).is_some()));
        let first = self.models.len();
        // the grid may still list cards of the old view until it rebuilds: a shorter new view left those numbers past
        // the end (owner 12-16: the menu thread panicked and the game took the pad)
        self.results.retain(|&m| m < first);
        self.focus = self.focus.min(self.results.len().saturating_sub(1));
        self.variant_sel.retain(|m, _| *m < first);
        self.style_sel.retain(|m, _| *m < first);
        if self.strip_for.is_some_and(|m| m >= first) {
            self.strip_for = None;
        }
        self.models.extend(models::outfit_models(&v));
        Self::drop_item_index(self.models.as_ptr() as usize);
        self.outfits = Some(v);
        self.invalidate();
    }

    /// The Outfits chip's state (tests).
    pub fn outfits_view(&self) -> Option<&cac_core::outfits::View> {
        self.outfits.as_ref()
    }

    pub fn area(&self) -> Option<Area> {
        match self.tab {
            Tab::Clothing => Some(Area::Clothing),
            Tab::Hair => Some(Area::Hair),
            Tab::Makeup => Some(Area::Makeup),
            Tab::Headwear => Some(Area::Headwear),
            Tab::Accessories => Some(Area::Accessories),
            Tab::Tattoos => Some(Area::Tattoos),
            Tab::Addon => Some(Area::Addon),
            Tab::Fur => Some(Area::Fur),
            _ => None,
        }
    }

    /// Canvas-pixel centre of a result card (for scripted drivers and tests).
    pub fn card_pos(&self, idx: usize) -> Option<(f32, f32)> {
        self.geo.cards.iter().find(|(i, _)| *i == idx).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn tab_pos(&self, t: Tab) -> (f32, f32) {
        let i = TABS.iter().position(|x| x.0 == t).unwrap();
        let r = self.geo.tabs[i];
        ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale)
    }

    pub fn btn_pos(&self, b: Btn) -> Option<(f32, f32)> {
        self.geo.btns.iter().find(|(x, _)| *x == b).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn chip_pos(&self, name: &str) -> Option<(f32, f32)> {
        let i = if name == "All" { self.cats.len() } else { self.cats.iter().position(|c| c.0 == name)? };
        self.geo.chips.iter().find(|(x, _)| *x == i).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn swatch_pos(&self, v: usize) -> Option<(f32, f32)> {
        self.geo.swatches.iter().find(|(x, _)| *x == v).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    /// The result index of the card whose variations are open.
    pub fn strip_card(&self) -> Option<usize> {
        self.strip_for.and_then(|m| self.results.iter().position(|&x| x == m))
    }

    pub fn geo_has_strip(&self) -> bool {
        self.geo.strip.is_some()
    }

    pub fn toggle_pos(&self, i: usize) -> Option<(f32, f32)> {
        self.geo.toggles.get(i).map(|r| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn wear_pos(&self, i: usize) -> Option<(f32, f32)> {
        self.geo.wear.get(i).map(|(_, r)| ((r.right() - 24.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn visible_card_count(&self) -> usize {
        self.geo.cards.len()
    }

    /// The first item of every card on screen (and a row either side), for pack prefetching.
    pub fn visible_items(&self) -> Vec<u32> {
        self.geo.cards.iter().filter_map(|(idx, _)| self.results.get(*idx).and_then(|m| self.models.get(*m)).and_then(|m| m.items.first().copied())).collect()
    }

    /// Test hook: the Undo key as the interface would receive it.
    pub fn undo_via_key_for_test(&mut self) {
        self.do_undo();
    }

    pub fn look_btn_pos(&self, a: LookAct) -> Option<(f32, f32)> {
        self.geo.look_btns.iter().find(|(x, _)| *x == a).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }
    pub fn empty_btn_pos(&self) -> Option<(f32, f32)> {
        self.geo.empty_btns.first().map(|r| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }
    pub fn ctl_pos(&self, c: Ctl) -> Option<(f32, f32)> {
        self.geo.ctl.iter().find(|(x, _)| *x == c).map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }
    pub fn ctl_focus_now(&self) -> Option<Ctl> {
        self.ctl_focus
    }
    /// Test hook: the layout last computed (design units).
    /// What the pointer is over now, and where (design units), for the host's click log (owner 12-10 run 12: mouse
    /// clicks on a chip and drags on the scrollbar did nothing in game while the harness works).
    pub fn hit_debug(&self) -> String {
        let m = self.mouse_px.map(|(x, y)| (x / self.scale, y / self.scale));
        format!("{:?} at {:?} scale {:.3} sb_drag {:?}", self.hit, m, self.scale, self.sb_drag)
    }

    pub fn geo(&self) -> &Geo {
        &self.geo
    }
    /// Test hook: the scrolling viewport of the current screen (Character, Body, Face, Looks), if it scrolls.
    pub fn page_view(&self) -> Option<Rect> {
        if self.is_face_swap() {
            return None;
        }
        matches!(self.tab, Tab::Character | Tab::Looks | Tab::Body | Tab::Skin | Tab::Face | Tab::Eyes).then(|| Self::page_view_of(self.geo.panel))
    }
    /// How far the current page screen is scrolled (design units).
    pub fn page_scroll(&self) -> f32 {
        self.scroll
    }
    /// Test hook: the studio panel's layout as last drawn.
    pub fn studio_panel_layout(&self) -> Option<PanelLayout> {
        self.panel_layout.borrow().clone()
    }
    /// Test hook: every labelled content block of the current screen, in the layout last computed.
    pub fn page_rects(&self) -> Vec<(String, Rect)> {
        let g = &self.geo;
        let mut v: Vec<(String, Rect)> = Vec::new();
        match self.tab {
            Tab::Character if self.char_sub_tab == CharacterSubTab::FaceSwap => {
                for &(c, r) in &g.ctl {
                    v.push((format!("{c:?}"), r));
                }
                if let Some(r) = g.face_status {
                    v.push(("face_status".into(), r));
                }
                if let Some(r) = g.face_blocked {
                    v.push(("face_blocked".into(), r));
                }
                if let Some(r) = g.face_count {
                    v.push(("face_count".into(), r));
                }
                v.push(("face_grid".into(), g.grid));
            }
            Tab::Character => {
                let l = self.char_layout(g.panel);
                for (i, r) in l.subtabs.iter().enumerate() {
                    v.push((format!("subtab{i}"), *r));
                }
                if let Some(b) = l.banner {
                    v.push(("banner".into(), b));
                }
                v.push(("models".into(), l.models));
                if let Some(s) = l.studio {
                    v.push(("studio".into(), s));
                }
                v.push(("target_label".into(), Rect::new(g.panel.x + PAD, l.target_label - 4.0, g.panel.w - 2.0 * PAD, 28.0)));
                for (i, r) in l.target.iter().enumerate() {
                    v.push((format!("target{i}"), *r));
                }
                for (i, (a, r)) in ts::actions(self.target_asked, &self.target_view).iter().zip(l.target_actions.iter()).enumerate() {
                    if a.is_some() {
                        v.push((format!("target_action{i}"), *r));
                    }
                }
                v.push(("target_note".into(), l.target_note));
                v.push(("mod_row".into(), l.mod_row));
                let iw = g.panel.w - 2.0 * PAD;
                if let Some(r) = l.look_stepper {
                    v.push(("look_stepper".into(), r));
                } else {
                    v.push(("look_label".into(), Rect::new(g.panel.x + PAD, l.look_label - 4.0, iw, 28.0)));
                    for (i, r) in l.looks.iter().enumerate() {
                        v.push((format!("look{i}"), *r));
                    }
                }
                v.push(("ward_label".into(), Rect::new(g.panel.x + PAD, l.ward_label - 4.0, iw, 28.0)));
                for (i, r) in l.ward.iter().enumerate() {
                    v.push((format!("ward{i}"), *r));
                }
                v.push(("ward_desc".into(), l.ward_desc));
                if let Some(r) = l.commit {
                    v.push(("commit".into(), r));
                }
                for (i, r) in &l.options {
                    v.push((format!("option{i}"), *r));
                }
                if let Some(r) = l.walk {
                    v.push(("walk".into(), r));
                }
            }
            Tab::Looks => {
                let sp = self.page_panel();
                let (card, b) = self.outfit_layout(sp);
                // the saved-outfit card holds its own buttons: its text block and the buttons are the blocks
                v.push(("outfit_text".into(), Rect::new(card.x, card.y, card.w, b[0].y - card.y - 4.0)));
                for (n, r) in ["save", "put_on", "clear"].iter().zip(b.iter()) {
                    v.push((n.to_string(), *r));
                }
                v.push(("saved_label".into(), Rect::new(sp.x + PAD, sp.y + 358.0, sp.w - 2.0 * PAD, 22.0)));
                let (looks, scope, btns, _) = self.looks_layout(sp);
                for (i, r) in looks.iter().enumerate() {
                    v.push((format!("saved{i}"), *r));
                }
                if self.saved.is_empty() {
                    v.push(("empty_card".into(), Rect::new(sp.x + PAD, sp.y + 392.0, sp.w - 2.0 * PAD, 160.0)));
                    v.push(("save_new".into(), btns[0]));
                } else {
                    if let Some((lbl, pills)) = scope {
                        v.push(("scope_label".into(), lbl));
                        for (i, r) in pills.iter().enumerate() {
                            v.push((format!("scope{i}"), *r));
                        }
                    }
                    for (n, r) in ["apply", "overwrite", "delete", "new"].iter().zip(btns.iter()) {
                        v.push((n.to_string(), *r));
                    }
                    // the Move up / Move down / Spawn row under the Export row
                    v.push(("order_row".into(), Rect::new(sp.x + PAD, btns[4].y + 68.0, sp.w - 2.0 * PAD, 56.0)));
                }
                #[cfg(feature = "testkit")]
                v.push(("photo_spot".to_string(), btns[4]));
                // the Export row, Full reset, To wardrobe (with Rename and Dress target), Copy/Paste code and the wardrobe slots
                for (a, r) in &self.geo.look_btns {
                    if matches!(a, LookAct::Export | LookAct::Import | LookAct::BugReport | LookAct::FullReset | LookAct::Wardrobe
                        | LookAct::Rename | LookAct::DressTarget | LookAct::CopyCode | LookAct::PasteCode | LookAct::WardSlot(_))
                    {
                        v.push((format!("{a:?}"), *r));
                    }
                }
            }
            Tab::Face => {
                v.push(("banner".into(), self.face_notice_rect(self.page_panel())));
            }
            Tab::Body => {
                let (banner, rows, _) = self.locked_layout(self.page_panel());
                v.push(("banner".into(), banner));
                for (i, r) in rows.iter().enumerate() {
                    v.push((format!("row{i}"), *r));
                }
            }
            _ => {}
        }
        v
    }
    /// Every control sits inside the panel across, and down inside the panel or, on a scrolling page, inside the page's
    /// content (seen now or reached by scrolling).
    pub fn controls_inside_panel(&self) -> bool {
        let p = self.geo.panel;
        let (top, bottom) = match self.page_view() {
            Some(v) => (v.y - self.scroll, v.y - self.scroll + self.geo.content_h.max(v.h)),
            None => (p.y, p.bottom()),
        };
        self.geo.ctl.iter().all(|(_, r)| r.x >= p.x && r.right() <= p.right() && r.y >= top && r.bottom() <= bottom)
    }
    pub fn can_undo_now(&self) -> bool {
        self.can_undo()
    }
    pub fn zone(&self) -> Zone {
        self.zone
    }
    /// The tab highlighted on the rail and not opened yet.
    pub fn rail_pick(&self) -> Option<Tab> {
        self.rail_pick
    }
    /// The body the "Fits my body" filter uses: the DLL sets it from the protagonist that loaded (Jason or Lucia).
    /// The controller in use names its buttons this way (the host reads the pad's maker).
    /// The loaded protagonist's name and pronouns (subject, object) for the Character screen's wording.
    pub(crate) fn who(&self) -> (&'static str, &'static str, &'static str) {
        if self.body == Gender::Male { ("Jason", "he", "him") } else { ("Lucia", "she", "her") }
    }

    pub fn set_pad_style(&mut self, style: PadStyle) {
        self.pad_style = style;
    }

    pub fn set_toggle_binding(&mut self, key: Option<String>, pad: Vec<PadButton>) {
        self.toggle_key = key;
        self.toggle_pad = pad;
    }

    pub fn set_body(&mut self, body: Gender) {
        if self.body != body {
            self.body = body;
            let who = if body == Gender::Female { Protagonist::Lucia } else { Protagonist::Jason };
            self.presenter.set_character(who, who.key(), Some(Kind::Player));
            self.clear_face_preview();
            if self.is_face_swap() {
                self.scroll = 0.0;
                self.scroll_target = 0.0;
                self.face_card_focus = 0;
                if matches!(self.ctl_focus, Some(Ctl::FaceCard(_))) {
                    self.ctl_focus = Some(Ctl::FaceCard(0));
                }
            }
            self.rebuild();
        }
    }

    pub fn fits_body_on(&self) -> bool {
        self.fits_body
    }
    pub fn look_selected(&self) -> usize {
        self.look_sel
    }
    /// Swatches laid out in the open strip, and the strip's variations (all of them are laid out: it never pages).
    pub fn strip_counts(&self) -> (usize, usize) {
        (self.geo.swatches.len(), self.geo.strip_model.map_or(0, |m| self.models[m].items.len()))
    }
    pub fn wear_item(&self, i: usize) -> Option<u32> {
        self.geo.wear.get(i).map(|(p, _)| p.item)
    }
    pub fn wear_counts(&self) -> (usize, usize) {
        (self.geo.wear.len(), self.geo.wear_more.map_or(0, |m| m.0))
    }
    pub fn strip_inside_panel(&self) -> bool {
        self.geo.swatches.iter().all(|(_, r)| r.right() <= self.geo.panel.right())
    }

    pub fn note_text(&self) -> Option<&str> {
        self.note.as_ref().map(|n| n.0.as_str())
    }

    pub fn focus_index(&self) -> usize {
        self.focus
    }

    pub fn result_count(&self) -> usize {
        self.results.len()
    }

    pub fn result_name(&self, idx: usize) -> Option<&str> {
        self.results.get(idx).map(|&m| self.models[m].name.as_str())
    }

    /// Whether `lead`'s saved looks have unsaved in-memory edits not yet written to disk.
    pub fn is_saved_dirty(&self, lead: Gender) -> bool {
        self.saved_dirty.contains(&lead) || self.saved_unwritten.contains(&lead)
    }

    /// The studio closed (or lost input): any trial is dropped, the session restores the committed look.
    pub fn on_close(&mut self) {
        self.backend.send(TryOnInput::Interrupt(cac_core::Interrupt::MenuClosed));
        self.model_revert |= std::mem::take(&mut self.model_tried);
        self.apply_from_random = false;
        self.unworn = false;
        self.wear_on_close = false;
        self.close_ready = false;
        if self.wear_confirm.is_some() {
            self.wear_confirm = None;
        }
        self.sent = None;
        self.pending_click = None;
        self.peeking = false;
        self.search_focus = false;
        self.body_sliders.stop_typing();
        self.rail_pick = None;
        self.pad_grid_armed = false;
        self.hover_hold = Some((-1.0, -1.0));
        // Never reopen Wear stuck on the Add-on tab (which may alter preview outfit state on entry).
        if self.tab == Tab::Addon {
            self.set_tab(Tab::Clothing);
        }
        self.hit = Hit::None;
        self.mouse_px = None;
        // a studio that closes does not come back with a half-answered model question
        self.set_model_browser_open(false);
        if self.target_confirm.take().is_some() {
            self.note("Nothing created or switched: the menu closed.", Tone::Neutral);
        }
        self.target_asked = Choice::Me;
        self.body_sliders.clear_drag();
        self.skin_sliders.clear_drag();
        self.skin_sliders.stop_typing();
        self.face_sliders.clear_drag();
        self.eye_sliders.release_preview();
        self.hair_colour.clear_drag();
        self.hair_shape.clear_drag();
        self.freeform_tattoo.clear_drag();
        self.addon_panel.clear_drag();
        self.fur_colour.close();
        self.grillz_color.close();
        self.garment_dye_open = false;
        self.garment_dye.clear_drag();
        self.sb_drag = None;
        self.drag_from = None;
        self.prev_down = false;
        self.cam_press = None;
        self.section_out = Default::default();
        self.rename = None;
        self.ward_open = false;
        self.ward_confirm = None;
        self.confirm_delete = None;
        self.full_reset = false;
        self.hover_dwell = None;
        self.face_search_focus = false;
        self.clear_face_preview();
        let _ = cac_body_pure::haircol::revert_unworn_all();
        let _ = cac_body_pure::hair_shape::revert_unworn_all();
        let _ = cac_body_pure::freeform_tattoo::revert_unworn_all();
        cac_body_pure::garment_rgb::lock().trials = Some(false);
        // the preview copy stops animating (the DLL also stops it when the copy goes)
        crate::anims_panel::apply(crate::anims_panel::Act::Stop);
    }

    pub fn status_view(&self) -> &View {
        &self.view
    }

    /// The host changed something the open page shows.
    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    /// Jumps straight to the Tattoos tab's "Freeform Ink" panel (e.g. from a tattoo parlor interaction).
    pub fn open_freeform_tattoos(&mut self) {
        self.set_tab(Tab::Tattoos);
        self.search.clear();
        self.search_focus = false;
        self.zone = Zone::Grid;
        self.set_category(Some(crate::freeform_tattoo_panel::CHIP.to_string()));
        self.refresh();
        self.dirty = true;
    }

    pub fn backend_mut(&mut self) -> &mut dyn Backend {
        &mut *self.backend
    }

    // ---- Character -> Face Swap public accessors & helpers

    pub fn is_face_swap(&self) -> bool {
        self.tab == Tab::Character && self.char_sub_tab == CharacterSubTab::FaceSwap
    }

    pub fn character_sub_tab(&self) -> CharacterSubTab {
        self.char_sub_tab
    }

    pub fn set_character_sub_tab(&mut self, sub: CharacterSubTab) {
        if self.char_sub_tab == sub {
            return;
        }
        self.clear_face_preview();
        self.face_search_focus = false;
        self.char_sub_tab = sub;
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.scroll_floor = 0.0;
        self.face_card_focus = 0;
        if matches!(self.ctl_focus, Some(Ctl::CharSubTab(_))) || self.device == Device::Pad {
            self.ctl_focus = Some(Ctl::CharSubTab(sub));
        } else {
            self.ctl_focus = None;
        }
        self.dirty = true;
    }

    pub fn face_filter(&self) -> FaceFilter {
        self.face_filter
    }

    pub fn face_search(&self) -> &str {
        &self.face_search
    }

    pub fn face_search_focused(&self) -> bool {
        self.face_search_focus
    }

    pub fn face_swap_state(&self) -> &FaceSwapState {
        &self.face_swap_state
    }

    /// Number of filtered catalog faces currently matching gender, source filter, and search (excludes pinned Stock Face).
    pub fn face_result_count(&self) -> usize {
        self.face_filtered.len()
    }

    /// Filtered catalog face at 0-based `idx` (card index `idx + 1` in the grid).
    pub fn face_result_entry(&self, idx: usize) -> Option<&FaceEntry> {
        let cat = self.face_catalog_cache.as_deref()?;
        let &entry_idx = self.face_filtered.get(idx)?;
        cat.entries().get(entry_idx)
    }

    /// Canvas-pixel centre of a Face Swap card (`0` = pinned Stock Face, `1..` = filtered catalog entries).
    pub fn face_card_pos(&self, card_idx: usize) -> Option<(f32, f32)> {
        self.geo
            .face_cards
            .iter()
            .find(|(i, _)| *i == card_idx)
            .map(|(_, r)| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    /// Canvas-pixel centre of the Face Swap search clear `"x"` button when visible.
    pub fn face_search_x_pos(&self) -> Option<(f32, f32)> {
        self.geo
            .face_search_x
            .map(|r| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    /// Whether there are unworn changes staged on the preview copy (prompting Wear on close).
    pub fn unworn(&self) -> bool {
        self.unworn
    }

    /// Marks the current preview as having unworn changes (e.g. after a Body-Mesh Swap change).
    pub fn mark_unworn(&mut self) {
        self.unworn = true;
        self.worn_mark = false;
    }

    /// Current Studio Bar camera & lighting state.
    pub fn studio_bar_state(&self) -> StudioBarState {
        self.studio_bar_state
    }

    /// Drains a queued Studio Bar camera preset click `(framing, back)` once for the host.
    pub fn take_studio_camera_ask(&mut self) -> Option<(FramingPreset, bool)> {
        self.studio_camera_ask.take()
    }

    /// Canvas-pixel centre of a Studio Bar control when visible (for tests).
    pub fn studio_bar_btn_pos(&self, action: StudioBarAction) -> Option<(f32, f32)> {
        let l = self.studio_bar_layout()?;
        let r = match action {
            StudioBarAction::Camera(_, _) => l.camera_pills.iter().find(|(a, _, _)| *a == action).map(|(_, _, r)| *r)?,
            StudioBarAction::LightingPrev => l.light_prev,
            StudioBarAction::LightingNext => l.light_next,
        };
        Some(((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    /// Canvas-pixel centre of the Keep makeup on card while it is shown (for tests).
    /// The Hair Shape sliders are open.
    pub fn hair_shape_open(&self) -> bool {
        self.hair_shape_shown()
    }

    /// Screen position of the Hair Shape section (Hair tab), for tests.
    pub fn hair_shape_section_pos(&self) -> Option<(f32, f32)> {
        self.geo.hair_shape_btn.map(|r| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }

    pub fn keep_makeup_pos(&self) -> Option<(f32, f32)> {
        self.geo.keep_makeup.map(|r| ((r.x + r.w / 2.0) * self.scale, (r.y + r.h / 2.0) * self.scale))
    }
}

impl App {
    /// The menu changes on its own clock (a hover fade, a timer, a spinner or dashed outline, an open confirm): the
    /// presenter then keeps its short idle gate. When this is false and no input arrives, the picture cannot change
    /// except through the host (state it sets, polled at the presenter's slow idle gate).
    pub fn animating(&self) -> bool {
        self.clock_drawn.get()
            || !self.anim.is_empty()
            || self.scroll != self.scroll_target
            || self.dirty
            || self.note.is_some()
            || self.btn_flash.is_some()
            || self.pending_click.is_some()
            || self.wearing_name.is_some()
            || self.random_wait.is_some()
            || !self.wear_pending.is_empty()
            || !self.wear_failed.is_empty()
            || self.hover_dwell.is_some()
            || self.face_hover_pending.is_some()
            || (self.is_face_swap() && self.face_swap_state.loading)
            || self.cam_press.is_some()
            || self.colourways_dirty
            || self.now < self.confirm_clear_until
            || self.wear_confirm.is_some()
            || self.target_confirm.is_some()
            || self.tooltip.is_some()
            || self.panel.borrow().confirming()
            || matches!(self.view.status, TryOnStatus::Previewing(_) | TryOnStatus::Loading(_))
    }
}

impl App {
    /// Fills the glyph cache for the common text sizes at the scale a canvas of this size gets (see `Text::prewarm`).
    pub fn prewarm_text(&mut self, px_w: u32, px_h: u32) {
        let (scale, _, _) = self.fit(px_w, px_h);
        let sizes = [T_TITLE, T_SECTION, T_BODY, T_BODY - 2.0, T_CAPTION, T_CAPTION + 2.0].map(|s| s * scale);
        if let Some(tx) = self.tx.as_mut() {
            tx.prewarm(&sizes);
        }
    }
}
