use super::*;

impl Takeover {
    pub fn new(items: Vec<u32>, cycle_s: u32, resident_s: u32) -> Takeover {
        Takeover { items, idx: 0, cycle_ms: u64::from(cycle_s) * 1000, resident_ms: u64::from(resident_s) * 1000, target: None, phase: TPhase::Idle, worn_by_us: None, not_ready: 0, pinned: None, pick_seq: 0, baseline: Vec::new(), restore_failed: Vec::new(), restore_tries: Vec::new(), own_worn: Vec::new(), restore_refused: Vec::new(), restore_loading: Vec::new(), dressing: 0, shed: Vec::new(), ours: Vec::new(), undo: Vec::new(), redo: Vec::new(), base_vars: Vec::new(), pending_keep: None, displaced: Vec::new(), displaced_key: 0, preview_off: None, rebase_wait: None, pending_fn: crate::pswap::wears::dress_pending, installed_fn: || crate::pswap::INSTALLED.load(std::sync::atomic::Ordering::Acquire), start: Vec::new(), rebase_start: None, coll: false, coll_job: None, coll_applied: None, coll_seq: 0, coll_base_fails: 0, coll_dressed: false, coll_off: None, coll_stalled: false, coll_check: None, coll_pairs: None, single_off: None, whole_next: None, single_swap: Vec::new(), newest_on: Vec::new(), checked_new: Vec::new(), hair_seen: Vec::new(), hair_waits: 0, miss_pending: None, catalog: None, slot_seen: Vec::new(), preview_no: 0, colour_redone: None, recolour: None, renew: Vec::new(), refresh_wanted: false, refresh_due: None, last_grillz_rev: crate::grillz_logic::tint_revision(), last_grillz_reapply_ms: 0, misses: Vec::new(), dropped_all: Vec::new(), unshown_new: Vec::new(), look_key: 0, target_key: 0, session_of: None, book: Vec::new(), pick_style: None, hat_hair: None, headwear_hair: None, prefetched: None, parlor_shown: false, addon_tab_shown: false, mask_hide_tab_shown: false, capture_updo_shown: false, capture_shirtless_shown: false, parlor: None, parlor_target: false, parlor_refused: None, place: None }
    }

    /// The character the next stand-in edits (the look book's key; 0 = no book: start from what it wears). A stand-in
    /// taken under a key that has a page gets that page's base, Reset start and Undo / Redo back instead of a new start.
    pub fn set_look_key(&mut self, key: u64) {
        // what a kept item replaced belongs to that character: never put back onto another (0 = no stand-in, e.g. the
        // menu closed: the same character after it keeps its list)
        if key != 0 {
            if self.displaced_key != 0 && self.displaced_key != key {
                self.displaced.clear();
            }
            self.displaced_key = key;
        }
        self.look_key = key;
    }

    /// The parlor copy for this tick (None = none stands). A new copy (another ped or entity) clears an old refusal.
    pub fn set_parlor(&mut self, p: Option<ParlorStand>) {
        if let Some(n) = p.as_ref() {
            if self.parlor.as_ref().is_none_or(|o| (o.ped, o.ent) != (n.ped, n.ent)) {
                self.parlor_refused = None;
            }
        }
        self.parlor = p;
    }

    /// The tattoo place lookup (the DLL's catalog).
    pub fn set_place(&mut self, f: PlaceFn) {
        self.place = Some(f);
    }

    /// Why the parlor copy is not dressed (sticky for that copy), None = it may be.
    pub fn parlor_refused(&self) -> Option<&str> {
        self.parlor_refused.as_deref()
    }

    /// The current target is the parlor copy.
    pub fn on_parlor(&self) -> bool {
        self.parlor_target && self.target.is_some()
    }

    /// The takeover holds a look book page for the edited lead (or edits them now): only then may the parlor copy
    /// stand in, so Keep, Undo and Wear write the lead's book and never take Mandy's own look as a base.
    pub fn parlor_book_ready(&self) -> bool {
        let k = self.look_key;
        k != 0 && ((self.target.is_some() && self.target_key == k && !self.baseline.is_empty()) || self.look_page(k).is_some_and(|p| !p.baseline.is_empty()))
    }

    /// An item's category as the takeover knows it (catalog, else a slot the dress link answered).
    pub fn category(&self, item: u32) -> Option<String> {
        self.known_cat(item)
    }

    /// The current target's look into its page (no page for key 0).
    pub(super) fn stash(&mut self) {
        let k = self.target_key;
        if k == 0 || self.target.is_none() {
            return;
        }
        // a refused parlor copy holds no lead's look (its base may be its own): nothing of it goes into the book
        if self.parlor_target && self.parlor_refused.is_some() {
            return;
        }
        let st = LookState { baseline: self.baseline.clone(), start: self.start.clone(), undo: self.undo.clone(), redo: self.redo.clone(), base_vars: self.base_vars.clone(), displaced: self.displaced.clone() };
        match self.book.iter_mut().find(|(key, _)| *key == k) {
            Some(e) => e.1 = st,
            None => self.book.push((k, st)),
        }
    }

    /// A key's page, if it has one (tests and the menu's status).
    pub fn look_page(&self, key: u64) -> Option<&LookState> {
        self.book.iter().find(|(k, _)| *k == key).map(|(_, s)| s)
    }

    /// The menu closed: the pages belong to that session (the next opening starts from what each lead wears).
    pub fn clear_book(&mut self) {
        if !self.book.is_empty() {
            self.book.clear();
        }
        self.drop_character_pick();
        self.session_of = None;
    }

    pub(super) fn session_identity(&self, who: (usize, u32)) -> (u64, usize, u32) {
        if self.look_key != 0 { (self.look_key, 0, 0) } else { (0, who.0, who.1) }
    }

    pub(super) fn drop_character_pick(&mut self) {
        self.pinned = None;
        self.pending_keep = None;
        self.pick_style = None;
        self.preview_off = None;
        self.phase = TPhase::Idle;
        self.not_ready = 0;
    }

    /// Drops waiting picks and keeps when switching to another character, before adopting any new pick for them.
    /// Recreating the same keyed character (or switching to its parlor copy) preserves the waiting pick.
    pub fn bind_session(&mut self, stand: Option<&StandIn>) {
        let Some(stand) = stand else { return };
        let id = self.session_identity((stand.ped, stand.ent));
        if self.session_of.is_some_and(|prev| prev != id) {
            self.drop_character_pick();
        }
        self.session_of = Some(id);
    }

    /// The catalog's category lookup for slot replacement, tattoo stripping and Keep.
    pub fn set_catalog(&mut self, f: CategoryFn) {
        self.catalog = Some(f);
    }

    /// Items the takeover could not wear (skipped, misfit, dropped) since the last call, for the menu's WORN badge.
    pub fn take_wear_refused() -> Vec<u32> {
        std::mem::take(&mut *WEAR_REFUSED.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Fur items (or any crossfit apply) the game did not show on a body since the last call: marked in the menu, never
    /// hidden (owner 12-11 run 37: "Why are items disappearing from the menu").
    pub fn take_unshown(&mut self) -> Vec<(u32, u8)> {
        std::mem::take(&mut self.unshown_new)
    }

    /// An item's category: the catalog's, else one the dress link answered earlier.
    pub(super) fn known_cat(&self, item: u32) -> Option<String> {
        let card = crate::add_items_logic::base_card_of(item);
        let cat = self.catalog.as_ref().and_then(|f| f(item).or_else(|| (card != item).then(|| f(card)).flatten()));
        if let Some(ref c) = cat {
            if c != "People's Pieces" {
                return cat;
            }
        }
        worn_piece_category(item)
            .or_else(|| (card != item).then(|| worn_piece_category(card)).flatten())
            .or_else(|| self.slot_seen.iter().find(|(i, _)| *i == item || *i == card).map(|(_, c)| c.clone()))
            .or(cat)
    }

    /// The look for `item` over the base: catalog first, then the dress link's slot (remembered for Keep).
    pub(super) fn compose(&mut self, item: Option<u32>, strip: bool, mtype: u8, dress: &mut dyn DressLink) -> Composed {
        // the parlor copy: Mandy's clean look plus Lucia's tattoos and the preview (Lucia's base itself is never put on
        // Mandy); a bikini piece over the preview's place off for this look only
        let parlor = self.parlor_target;
        if let Some(p) = self.parlor.as_ref().filter(|_| parlor) {
            let display = crate::parlor_logic::display_base(&p.base, &self.baseline, &mut |i| self.known_cat(i));
            let clear = PARLOR_CAPTURE.load(std::sync::atomic::Ordering::Relaxed);
            let place = item.and_then(|i| self.place.as_ref().and_then(|f| f(i)));
            return crate::parlor_logic::mandy_look(&display, item, clear, p, place, &mut |i| self.known_cat(i));
        }
        let base = self.baseline.clone();
        let mut seen: Vec<(u32, String)> = Vec::new();
        let catalog = self.catalog.as_ref();
        let c = compose_look(&base, item, strip, &mut |i| {
            let card = crate::add_items_logic::base_card_of(i);
            if let Some(c) = catalog.and_then(|f| f(i).or_else(|| (card != i).then(|| f(card)).flatten())) {
                return Some(c);
            }
            if let Some(c) = worn_piece_category(i).or_else(|| (card != i).then(|| worn_piece_category(card)).flatten()) {
                return Some(c);
            }
            let c = dress.category(mtype, i).map(|c| format!("slot:{c:x}"))?;
            seen.push((i, c.clone()));
            Some(c)
        });
        let mut c = c;
        // a woman's torso, back or arm tattoo preview: her chest stays covered, parlor style
        if strip && edited_body() == Some(cac_core::Gender::Female) {
            let cat_of = |i: u32| {
                let card = crate::add_items_logic::base_card_of(i);
                catalog
                    .and_then(|f| f(i).or_else(|| (card != i).then(|| f(card)).flatten()))
                    .or_else(|| worn_piece_category(i))
                    .or_else(|| (card != i).then(|| worn_piece_category(card)).flatten())
            };
            let top_area = item.and_then(cat_of).is_some_and(|pc| tattoo_strip(&pc).contains(&"T-Shirts & Tops") && pc.ends_with(" Tattoos"));
            let has_bra = c.look.iter().any(|&i| cat_of(i).as_deref() == Some("Bras & Bikini Tops"));
            if top_area && !has_bra && !c.look.contains(&PARLOR_BRA) {
                c.look.push(PARLOR_BRA);
                c.look.sort_unstable();
            }
        }
        // External add-on tab strip mode: strip clothing while on the add-on tab without altering base
        if strip && addon_tab_on() {
            let mut strip_cat = |i: u32| strip_category(i, catalog, &mut seen, &self.slot_seen, mtype, &mut *dress);
            addon_tab_look(&mut c, &mut strip_cat);
        } else if strip && parlor_on() {
            // parlor mode (the Tattoos tab, the capture's tattoo block): every shown look the parlor's, once per mode
            let female = edited_body() == Some(cac_core::Gender::Female);
            let clear = PARLOR_CAPTURE.load(std::sync::atomic::Ordering::Relaxed);
            // her clothes come off only once Mandy's bikini can go on (else she would show bare, owner 12-13)
            let cover_ok = !female || crate::pack_hold::parlor_cover_known();
            // a piece the catalog does not know goes by the worn slot the dress link answered (run 38, 12-11: "it also
            // isn't removing mask"): masks, hats, glasses and gloves come off too
            let mut strip_cat = |i: u32| strip_category(i, catalog, &mut seen, &self.slot_seen, mtype, &mut *dress);
            if cover_ok {
                parlor_look(&mut c, female, clear, item, &mut strip_cat);
            } else {
                crate::probe_live::emit_ext("parlor_wait", &[("why", "mandy_bikini_not_known_yet".into())]);
            }
        } else if strip && mask_hide_tab_on() && !item.is_some_and(|i| cac_core::mat_override::preset_of(i).is_some()) {
            let mut strip_cat = |i: u32| strip_category(i, catalog, &mut seen, &self.slot_seen, mtype, &mut *dress);
            mask_hide_look(&mut c, &mut strip_cat);
        } else if strip && capture_updo_on() && edited_body() == Some(cac_core::Gender::Female) {
            let mut strip_cat = |i: u32| strip_category(i, catalog, &mut seen, &self.slot_seen, mtype, &mut *dress);
            let mut dropped = Vec::new();
            c.look.retain(|&i| {
                let is_hair = i != PARLOR_UPDO && strip_cat(i).as_deref() == Some("Hairstyles");
                if is_hair {
                    dropped.push(i);
                }
                !is_hair
            });
            if !dropped.is_empty() || !c.look.contains(&PARLOR_UPDO) {
                c.stripped.extend(dropped);
                c.look.push(PARLOR_UPDO);
                c.look.sort_unstable();
                c.look.dedup();
                c.stripped.sort_unstable();
                c.stripped.dedup();
            }
        } else if strip && capture_shirtless_on() && edited_body() == Some(cac_core::Gender::Male) {
            let mut strip_cat = |i: u32| strip_category(i, catalog, &mut seen, &self.slot_seen, mtype, &mut *dress);
            let mut dropped = Vec::new();
            c.look.retain(|&i| {
                let is_top = Some(i) != item
                    && matches!(
                        strip_cat(i).as_deref(),
                        Some("T-Shirts & Tops" | "Shirts" | "Sweatshirts" | "Hoodies" | "Jackets & Coats")
                    );
                if is_top {
                    dropped.push(i);
                }
                !is_top
            });
            if !dropped.is_empty() {
                c.stripped.extend(dropped);
                c.stripped.sort_unstable();
                c.stripped.dedup();
            }
        }
        // a strip (or replacing a covering garment) never leaves the character unclothed (except with NSFWear active)
        if !addon_tab_on() && !cac_core::addon::is_loaded() {
            let body = edited_body();
            let pc = item.and_then(|i| catalog.and_then(|f| f(i)).or_else(|| worn_piece_category(i)));
            cover_bare(&mut c, pc.as_deref(), body, &mut |i| catalog.and_then(|f| f(i)).or_else(|| worn_piece_category(i)));
        }
        for (i, c) in seen {
            if !self.slot_seen.iter().any(|(x, _)| *x == i) {
                if self.slot_seen.len() >= 4096 {
                    self.slot_seen.clear();
                }
                self.slot_seen.push((i, c));
            }
        }
        // extension-managed body layers covered by clothing are left out of what is drawn; base keeps them
        let (shown, hidden) = hide_covered(&c.look, &mut |i| self.known_cat(i));
        c.look = shown;
        // Active Face Swap & Body-Mesh Swap for a lead on their own body: replace ONLY their respective slots.
        if !self.parlor_target {
            if let Some(who) = crate::face_swap::lead_of_model(self.target_key) {
                if crate::face_swap::lead_on_own_body(who) {
                    let mut scratch_vars = Vec::new();
                    crate::face_swap::overlay_face_ids(who, &mut c.look, &mut scratch_vars);
                }
            }
            if let Some(who) = crate::body_mesh::lead_of_model(self.target_key) {
                if crate::body_mesh::lead_on_own_body(who) {
                    let mut scratch_vars = Vec::new();
                    crate::body_mesh::overlay_body_mesh_ids(who, &mut c.look, &mut scratch_vars);
                }
            }
        }
        c.stripped.extend(hidden);
        c.stripped.sort_unstable();
        c
    }

    /// What Wear puts on the player: the base with the covered bare layers left out (`hide_covered`).
    pub fn wear_look(&self) -> Vec<u32> {
        hide_covered(&self.baseline, &mut |i| self.known_cat(i)).0
    }

    /// A pick from the menu (`unpack_pick`). A new pick replaces whatever is shown or on its way; the same pick again,
    /// or the item already shown, changes nothing.
    pub fn adopt(&mut self, pick: Option<(u32, u32)>) {
        self.adopt_styled(pick, 0);
    }

    /// As `adopt`, with the menu's style word (`TAKEOVER_STYLE`, `style_of_pick`): a style for the picked item is
    /// shown with it; the same item in another style is shown again (a style change is a new look).
    pub fn adopt_styled(&mut self, pick: Option<(u32, u32)>, style: u64) {
        let Some((seq, item)) = pick else { return };
        if seq == self.pick_seq || self.stopped() || item == 0 {
            return;
        }
        self.pick_seq = seq;
        forget_undrawn(&[item]); // chosen again: tried again
        let current = match self.phase {
            TPhase::Requesting { item, .. } | TPhase::Showing { item, .. } => Some(item),
            _ => None,
        };
        let var = style_of_pick(style, item);
        let old = self.pick_style.filter(|(i, _)| *i == item).map_or(0, |s| s.1);
        self.pick_style = (var != 0).then_some((item, var));
        self.pinned = Some(item);
        if current != Some(item) || old != var {
            self.phase = TPhase::Idle;
            self.not_ready = 0;
        }
    }

    /// Replaces the cycle list (the default list narrowed to the loaded body); preserves a cleared/stopped cycle.
    pub fn use_items(&mut self, items: &[u32]) {
        if self.items != items && !items.is_empty() {
            let ended = self.idx >= self.items.len();
            self.items = items.to_vec();
            self.idx = if ended { self.items.len() } else { 0 };
        }
    }

    /// The copy's base look: the player's outfit with every keep applied (what Wear puts on the player).
    pub fn baseline(&self) -> &[u32] {
        &self.baseline
    }

    /// The variants a kept outfit gave the base's pieces (Wear dresses the player with them).
    pub fn base_vars(&self) -> &[(u32, u32)] {
        &self.base_vars
    }

    /// A new base (undoable): the old `(baseline, base_vars, displaced)` goes on the undo list, redo is cleared.
    pub(super) fn push_base_with_displaced(&mut self, look: Vec<u32>, vars: Vec<(u32, u32)>, displaced: Vec<DisplacedEntry>) {
        let old = (
            std::mem::replace(&mut self.baseline, look),
            std::mem::replace(&mut self.base_vars, vars),
            std::mem::replace(&mut self.displaced, displaced),
        );
        self.undo.push(old);
        self.redo.clear();
    }

    /// A new base (undoable) preserving the current `displaced` list.
    pub(super) fn push_base(&mut self, look: Vec<u32>, vars: Vec<(u32, u32)>) {
        let displaced = self.displaced.clone();
        self.push_base_with_displaced(look, vars, displaced);
    }

    /// The variants for a posted look: the previewed outfit's own first, then the base's.
    pub(super) fn look_vars(&self, item: Option<u32>) -> Vec<(u32, u32)> {
        let mut v = item.filter(|i| cac_core::outfits::is_outfit(*i)).and_then(crate::outfits_logic::outfit_pairs).unwrap_or_default();
        // the parlor copy: her bikini pieces in their own variants
        if let Some(p) = self.parlor.as_ref().filter(|_| self.parlor_target) {
            v.extend(p.vars.iter().copied());
        }
        v.extend(self.base_vars.iter().copied());
        v
    }

    /// Everything a posted look's pairs take from the takeover (`look_style_vars_for`): headwear hair adaptation
    /// (`hathairalt`, `helmethairalt`, `maskhairalt`, `hairhidden`), the previewed piece's style, the previewed
    /// outfit's and the base's own variants.
    pub(super) fn post_vars_for(&self, look: &[u32], item: Option<u32>) -> Vec<(u32, u32)> {
        let preview = self.pick_style.filter(|(i, _)| Some(*i) == item);
        let mut base = self.look_vars(item);
        if !self.parlor_target {
            if let Some(who) = crate::face_swap::lead_of_model(self.target_key) {
                if crate::face_swap::lead_on_own_body(who) {
                    if let Some(spec) = crate::face_swap::active_for_nonblocking(who) {
                        if spec.head.1 != 0 && look.contains(&spec.head.0) {
                            base.insert(0, spec.head);
                        }
                        if let Some(f) = spec.face_part.filter(|(h, v)| *v != 0 && look.contains(h)) {
                            base.insert(0, f);
                        }
                        if let Some(t) = spec.teeth.filter(|(h, v)| *v != 0 && look.contains(h)) {
                            base.insert(0, t);
                        }
                    }
                }
            }
            if let Some(who) = crate::body_mesh::lead_of_model(self.target_key) {
                if crate::body_mesh::lead_on_own_body(who) {
                    let sel = crate::body_mesh::active_for_nonblocking(who);
                    if let Some((u, _)) = sel.upper.filter(|(h, _)| look.contains(h)) {
                        base.insert(0, (u, cac_body_pure::body_mesh::BASE_VAR));
                    }
                    if let Some((l, _)) = sel.lower.filter(|(h, _)| look.contains(h)) {
                        base.insert(0, (l, cac_body_pure::body_mesh::BASE_VAR));
                    }
                }
            }
        }
        if let Some(resolve) = &self.headwear_hair {
            return look_style_vars_for(look, preview, &base, &mut |i| self.known_cat(i), resolve.as_ref());
        }
        let none = |_: u32| false;
        let hat: &dyn Fn(u32) -> bool = match &self.hat_hair {
            Some(f) => f.as_ref(),
            None => &none,
        };
        look_style_vars(look, preview, &base, &mut |i| self.known_cat(i), hat)
    }

    /// The variants Wear dresses the player with: the base's own (styles, kept outfits) and the hat's hair, for
    /// `wear_look` (published to `player_wear` as its `over`).
    pub fn wear_vars(&self) -> Vec<(u32, u32)> {
        self.post_vars_for(&self.wear_look(), None)
    }

    /// Hair items with the hidden hat variant (from the style table): a look with headwear hides them (`look_style_vars`).
    pub fn set_hat_hair(&mut self, f: HatHairFn) {
        self.hat_hair = Some(f);
    }

    /// Game-accurate headwear hair resolver (`hathairalt`, `helmethairalt`, `maskhairalt`, `hairhidden`).
    pub fn set_headwear_hair(&mut self, f: HeadwearHairFn) {
        self.headwear_hair = Some(f);
    }

    /// The style of the current pick, if the menu chose one: (item, variant).
    pub fn pick_style(&self) -> Option<(u32, u32)> {
        self.pick_style
    }

    pub fn stopped(&self) -> bool {
        matches!(self.phase, TPhase::Stopped(_))
    }

    /// The shown pick's one colour re-apply is due (fur or DK black-prone item, worn, ~1 s on, not yet done).
    pub(super) fn colour_due(&self, item: u32, gone: bool, shown_ms: u64) -> bool {
        let is_fur = FUR_ITEMS.get().is_some_and(|f| f.binary_search(&item).is_ok());
        cac_core::fur::colour_reapply_due(item, is_fur, gone, shown_ms, self.colour_redone == Some((item, self.preview_no)))
    }

    pub(super) fn stop(&mut self, why: &'static str, log: &mut dyn FnMut(&str, &[(&str, String)])) {
        self.phase = TPhase::Stopped(why);
        log("takeover_stopped", &[("reason", why.into())]);
    }

    /// A failed call: a fault stops the takeover, a short run of NotReady is retried in place, anything else skips
    /// the item.
    pub(super) fn failed(&mut self, item: u32, at: &str, e: GameError, log: &mut dyn FnMut(&str, &[(&str, String)])) {
        match e {
            GameError::Fault(_) => self.stop("fault", log),
            GameError::NotReady if self.not_ready < TAKEOVER_NOT_READY_RETRIES => self.not_ready += 1,
            e => {
                log("takeover_skip", &[("item", format!("{item:08x}")), ("at", at.into()), ("why", format!("{e:?}"))]);
                note_wear_refused(item);
                if self.pinned == Some(item) {
                    self.pinned = None; // the pick failed: wait for the next one, never retry it in a loop
                }
                self.not_ready = 0;
                self.idx += 1;
                self.phase = TPhase::Idle;
            }
        }
    }

    /// A menu command (see `TakeoverCmd`), with the copy's worn list as read this tick.
    pub fn command(&mut self, c: TakeoverCmd, worn: Option<&[u32]>, log: &mut dyn FnMut(&str, &[(&str, String)])) {
        if let TakeoverCmd::ClearPick(seq) = c {
            // also while the copy is out of sight: a pinned capture pick must not come back on the next copy
            if !self.stopped() && seq == self.pick_seq {
                self.pinned = None;
                self.pending_keep = None;
                self.not_ready = 0;
                self.idx = self.items.len();
                self.phase = TPhase::Idle;
                log("takeover_clear", &[("seq", seq.to_string())]);
            }
            return;
        }
        if let TakeoverCmd::Rebase = c {
            // Must run even while `self.target` is None (e.g. right after ModelBrowser's `end_model_preview()`):
            // drop ALL cached look-book pages immediately so the incoming `me` copy never restores the previous
            // swapped character's outfit, and wait (`rebase_wait`) for pswap to dress the player before the copy re-reads.
            if !self.stopped() {
                self.book.clear();
                self.rebase_start = None;
                self.target = None;
                self.target_key = 0;
                self.session_of = None;
                self.worn_by_us = None;
                self.coll_applied = None;
                self.coll_dressed = false;
                self.coll_pairs = None;
                if let Some(item) = self.pinned.filter(|i| cac_core::outfits::is_outfit(*i)) {
                    log("takeover_outfit_pick_dropped", &[("item", format!("{item:08x}"))]);
                    self.idx = self.items.len();
                }
                self.drop_character_pick();
                self.rebase_wait = Some(None);
                log("takeover_rebase_asked", &[("key", format!("0x{:x}", self.look_key))]);
            }
            return;
        }
        if self.stopped() || self.target.is_none() {
            if c == TakeoverCmd::KindChange {
                // no copy to change: the change is dropped with its command (a later one must not take it)
                if let Ok(mut q) = KIND_CHANGES.lock() {
                    if !q.is_empty() {
                        q.remove(0);
                    }
                }
            } else if c == TakeoverCmd::ApplyLook {
                if let Ok(mut q) = APPLIED_LOOKS.lock() {
                    if !q.is_empty() {
                        q.remove(0);
                    }
                }
            }
            return;
        }
        match c {
            TakeoverCmd::ClearPick(_) => {}
            TakeoverCmd::Refresh if self.coll && self.coll_dressed => {
                // the base is on: once the colours settle, only the pieces of the shown look whose dressed pair changed
                // go on again (`Post::Refresh`), never the base and then the preview again (owner 12-17: every colour
                // child added re-dressed the suit twice), never the whole outfit for one piece (owner 12-20)
                self.refresh_wanted = true;
            }
            TakeoverCmd::Refresh => {
                self.coll_applied = None;
                self.coll_dressed = false;
                self.coll_pairs = None;
                self.phase = TPhase::Idle;
            }
            TakeoverCmd::KindChange => {
                let change = KIND_CHANGES.lock().ok().and_then(|mut q| (!q.is_empty()).then(|| q.remove(0)));
                if let Some((off, on)) = change {
                    let (b, v) = base_after_kind_change(&self.baseline, &self.base_vars, &off, &on);
                    if b != self.baseline || v != self.base_vars {
                        self.push_base(b, v);
                    }
                    self.newest_on = on.iter().map(|(i, _)| *i).collect();
                    forget_undrawn(&self.newest_on);
                    self.pinned = None;
                    self.pending_keep = None;
                    self.phase = TPhase::Idle;
                    let on_ids: Vec<u32> = on.iter().map(|(i, _)| *i).collect();
                    log("takeover_kind_change", &[("off", off.len().to_string()), ("on", on.len().to_string()), ("base", self.baseline.len().to_string()), ("on_ids", item_list(&on_ids))]);
                }
            }
            TakeoverCmd::Keep(item) | TakeoverCmd::Combine(item) => {
                let combine = matches!(c, TakeoverCmd::Combine(_));
                // on the copy now is enough: whether our preview put it there or it came back by itself (run 05: no
                // keep ever landed while the preview had moved on to the next pick)
                let landed = worn.is_some_and(|w| pick_on_copy(&self.phase, item, w));
                // a repeated Keep of the outfit that is already the base changes nothing (its card shows worn)
                // (only when the base is that outfit alone: with other pieces over it, the card puts the outfit back whole;
                // owner 12-16: a one-outfit character could never get its outfit back)
                if cac_core::outfits::is_outfit(item)
                    && crate::outfits_logic::worn_outfits(&crate::outfits_logic::snapshot().1, &self.baseline).contains(&item)
                    && crate::outfits_logic::outfit_pairs(item).is_some_and(|p| self.baseline.iter().all(|b| p.iter().any(|(i, _)| i == b) || is_model_anatomy_piece(*b)))
                {
                    self.pinned = None;
                    self.pending_keep = None;
                    self.phase = TPhase::Idle;
                    log("outfit_keep_noop", &[("outfit", format!("{item:08x}")), ("base", self.baseline.len().to_string())]);
                    return;
                }
                log("takeover_cmd", &[("keep", format!("{item:08x}")), ("combine", combine.to_string()), ("on_copy", landed.to_string()), ("ours", self.worn_by_us.map_or("-".into(), |(i, _)| format!("{i:08x}")))]);
                if landed {
                    self.keep(item, combine, worn.unwrap_or_default(), log);
                } else {
                    self.pending_keep = Some((item, combine)); // applied when it lands
                    // nothing is putting it on (taken off again before Wear): asked for once more, so the keep lands
                    let on_its_way = matches!(self.phase, TPhase::Requesting { item: i, .. } | TPhase::Showing { item: i, .. } if i == item);
                    if !on_its_way {
                        log("takeover_keep_asks_again", &[("item", format!("{item:08x}"))]);
                        set_takeover_pick(item);
                    }
                }
            }
            TakeoverCmd::Rebase => {}
            TakeoverCmd::ApplyLook => {
                let entry = APPLIED_LOOKS.lock().ok().and_then(|mut q| (!q.is_empty()).then(|| q.remove(0)));
                let Some((raw_items, mut vars, own)) = entry else { return };
                let copy_slots = COPY_SLOTS.try_lock().map(|g| g.clone()).unwrap_or_default();
                let slot_of = |item: u32| {
                    copy_slots
                        .iter()
                        .find(|p| p.0 == item)
                        .map(|p| p.1)
                        .or_else(|| crate::people_slots::learned_slot(item))
                };
                let is_eye_piece = |item: u32| {
                    slot_of(item).is_some_and(|s| EYE_SLOTS.contains(&s) || s == 0x8c70_6db5)
                        || crate::add_items_logic::is_eye_child(item)
                        || matches!(item, 0x9035_5d25 | 0x9b09_8d4e)
                };
                // Wearable catalog clothing/accessories/nails/tattoos that occupy shared engine slots
                // (`fullbody`, `basetops`, `basebottoms`, `fingernails`) are NEVER character-model anatomy:
                // they must be replaced cleanly when applying another Saved Look and never stripped from a look.
                let is_catalog_wearable = |item: u32| -> bool {
                    if crate::add_items_logic::is_garment_item(item) {
                        return true;
                    }
                    let card = crate::add_items_logic::base_card_of(item);
                    self.catalog
                        .as_ref()
                        .and_then(|f| f(item).or_else(|| (card != item).then(|| f(card)).flatten()))
                        .is_some_and(|c| c != PEOPLES_PIECES)
                };
                let is_active_face_piece = |item: u32| {
                    crate::face_swap::lead_of_model(self.target_key)
                        .is_some_and(|w| crate::face_swap::is_active_face_item_nonblocking(w, item))
                };
                let is_active_body_piece = |item: u32| {
                    crate::body_mesh::lead_of_model(self.target_key)
                        .is_some_and(|w| crate::body_mesh::is_active_body_item_nonblocking(w, item))
                };
                let mut items: Vec<u32> = Vec::with_capacity(raw_items.len());
                for i in raw_items {
                    if i == 0 || (0xB0D1_0001..=0xB0D1_0003).contains(&i) {
                        continue;
                    }
                    let is_eye = is_eye_piece(i);
                    let wearable = is_catalog_wearable(i);
                    let allowed_own = own.contains(&i) || is_active_face_piece(i) || is_active_body_piece(i);
                    let is_model_slot = !wearable && slot_of(i).is_some_and(|s| MODEL_ANATOMY_SLOTS.contains(&s));
                    let is_uncatalogued_anatomy = self.catalog.is_some()
                        && self.known_cat(i).is_none()
                        && !is_eye;
                    let is_story_body = !wearable && crate::story_body_logic::is_anatomy(i) && !is_eye;
                    let is_known_character_eye = matches!(i, 0x9035_5d25 | 0x9b09_8d4e)
                        || !own.is_empty()
                        || crate::catalog().is_some()
                        || crate::PEOPLE_PIECES.get().is_some_and(|p| {
                            p.owner(i).is_some() || p.unsorted.binary_search_by_key(&i, |u| u.0).is_ok()
                        });
                    let is_foreign_eye = is_eye
                        && self.catalog.is_some()
                        && self.known_cat(i).is_none()
                        && !crate::add_items_logic::is_eye_child(i)
                        && !allowed_own
                        && !self.baseline.contains(&i)
                        && is_known_character_eye;
                    if is_foreign_eye {
                        continue;
                    }
                    // the dressed model's own head and body (or active Face Swap pieces) go on; another model's never
                    if (is_model_slot || is_uncatalogued_anatomy || is_story_body) && !allowed_own {
                        continue;
                    }
                    if !items.contains(&i) {
                        items.push(i);
                    }
                }
                // the look brings this model's own head and body (or active Face/Body-Mesh Swap): old head/body come off
                let whole = items.iter().any(|&i| {
                    let is_eye = is_eye_piece(i);
                    (own.contains(&i) || is_active_face_piece(i) || is_active_body_piece(i))
                        && !is_catalog_wearable(i)
                        && (slot_of(i).is_some_and(|s| MODEL_ANATOMY_SLOTS.contains(&s))
                            || (self.catalog.is_some() && self.known_cat(i).is_none() && !is_eye)
                            || (crate::story_body_logic::is_anatomy(i) && !is_eye))
                });
                // A look an older version saved holds the lead's body parts beside the head (hands, feet, nails) but never
                // the head, torso or legs: it brings no body of its own, so the one worn stays and is not taken off for it
                // (a Lucia or Jason without skin otherwise). Only on the lead as themself: when they play as another
                // character (Protagonist Swap, a model change) `own` is that character's and nothing here changes.
                let lead_head = match self.target_key {
                    cac_core::LUCIA_KEY => Some(cac_core::faces::LUCIA_HEAD),
                    cac_core::JASON_KEY => Some(cac_core::faces::JASON_HEAD),
                    _ => None,
                };
                let as_themself = lead_head.is_some_and(|h| own.contains(&h));
                let whole = whole
                    && (!as_themself
                        || items.iter().any(|&i| crate::story_body_logic::brings_head_or_body(i) || is_active_face_piece(i) || is_active_body_piece(i)));
                if items.is_empty() {
                    log("takeover_apply_look_empty", &[]);
                    return;
                }
                let is_hair_piece = |item: u32| self.known_cat(item).is_some_and(|c| c == "Hairstyles");
                let is_beard_piece = |item: u32| {
                    self.known_cat(item).is_some_and(|c| matches!(c.as_str(), "Facial Hair" | "Facial Hair & Brow Color"))
                };
                // worn hats, glasses and vests stay when the look has none of their kind (they are not part of the saved
                // outfit's body or groom, and the title's own wardrobe puts them on after it)
                let accessory_of = |item: u32| self.known_cat(item).and_then(|c| accessory_group(&c));
                let look_accessories: Vec<u8> = items.iter().filter_map(|&i| accessory_of(i)).collect();
                let look_has_eye = items.iter().any(|&i| is_eye_piece(i));
                let look_has_hair = items.iter().any(|&i| is_hair_piece(i));
                let look_has_beard = items.iter().any(|&i| is_beard_piece(i));
                for &b in &self.baseline {
                    if items.contains(&b) {
                        continue;
                    }
                    let is_eye = is_eye_piece(b);
                    let is_model_anatomy = !is_catalog_wearable(b)
                        && (slot_of(b).is_some_and(|slot| MODEL_ANATOMY_SLOTS.contains(&slot))
                            || (self.catalog.is_some() && self.known_cat(b).is_none() && !is_eye)
                            || (crate::story_body_logic::is_anatomy(b) && !is_eye));
                    let preserve_groom = (is_eye && !look_has_eye)
                        || (is_hair_piece(b) && !look_has_hair)
                        || (is_beard_piece(b) && !look_has_beard);
                    let keep_accessory = accessory_of(b).is_some_and(|g| !look_accessories.contains(&g));
                    if !is_model_anatomy && !preserve_groom && !keep_accessory {
                        continue;
                    }
                    // (also a lead's own body, or one of the same place, under another character's whole one)
                    let replaced = || {
                        own.contains(&b)
                            || crate::story_body_logic::is_anatomy(b)
                            || crate::face_swap::is_last_cleared_item_nonblocking(b)
                            || crate::body_mesh::is_last_cleared_item_nonblocking(b)
                            || slot_of(b).is_some_and(|s| items.iter().any(|&i| slot_of(i) == Some(s)))
                    };
                    if whole && is_model_anatomy && replaced() {
                        continue;
                    }
                    items.push(b);
                    if !vars.iter().any(|(i, _)| *i == b) {
                        if let Some(&v) = self.base_vars.iter().find(|(i, _)| *i == b) {
                            vars.push(v);
                        }
                    }
                }
                if !copy_slots.is_empty() {
                    let _ = crate::fitness::preserve_fitness_slot(&copy_slots, &mut items);
                }
                if !crate::addon_host::is_loaded() {
                    cover_bare_pieces(&mut items, edited_body(), &mut |i| self.known_cat(i));
                }
                vars.retain(|(i, v)| *v != 0 && !(0xB0D1_0001..=0xB0D1_0003).contains(i) && items.contains(i));
                self.push_base_with_displaced(items, vars, Vec::new());
                self.restore_failed.clear();
                self.restore_tries.clear();
                self.restore_refused.clear();
                self.restore_loading.clear();
                self.pinned = None;
                self.pending_keep = None;
                self.preview_off = None;
                self.phase = TPhase::Idle;
                self.whole_next = Some("saved_look");
                log("takeover_apply_look", &[("base", self.baseline.len().to_string()), ("vars", self.base_vars.len().to_string()), ("own_model_pieces", whole.to_string())]);
            }
            TakeoverCmd::PreviewOff(item) => {
                self.preview_off = item;
                log("takeover_preview_off", &[("item", item.map_or("-".into(), |i| format!("{i:08x}")))]);
            }
            TakeoverCmd::Remove(item) => {
                self.preview_off = None;
                // the readback of a look that showed this piece is no longer about what is wanted: a piece taken off is
                // not one the title failed to draw (owner 12-19: the next Wear on it was taken back as not drawn)
                if self.coll_check.as_ref().is_some_and(|(_, shown, _)| shown.is_some_and(|(i, _)| i == item)) {
                    self.coll_check = None;
                    self.miss_pending = None;
                }
                // a worn piece taken off: strip it (including any synthetic twin/colourway child) and leave it removed
                // (undoable); never put back previously displaced items, and fall back to parlor underwear only if bare.
                let matches_item = |x: u32| x == item || crate::add_items_logic::base_card_of(x) == item;
                if self.baseline.iter().any(|&x| matches_item(x)) {
                    let mut b = self.baseline.clone();
                    b.retain(|&x| !matches_item(x));
                    let vars: Vec<(u32, u32)> = self.base_vars.iter().copied().filter(|&(i, _)| !matches_item(i)).collect();
                    let mut displaced = self.displaced.clone();
                    displaced.retain(|d| !matches_item(d.0));
                    let removed_cat = self.known_cat(item);
                    let removed_cover = removed_cat.as_deref().is_some_and(|k| {
                        LOWER_COVER.contains(&k) || UPPER_COVER.contains(&k) || ONE_PIECE.contains(&k)
                    }) || matches!(item, PARLOR_BRIEF_F | PARLOR_BRIEF_M | PARLOR_BRA);
                    if removed_cover && !addon_tab_on() && !cac_core::addon::is_loaded() {
                        cover_bare_pieces(&mut b, edited_body(), &mut |i| self.known_cat(i));
                    }
                    let removed_mask = cac_core::styles::HAIR_HIDING_ITEMS.contains(&crate::add_items_logic::fur_card_of(item));
                    let removed_brow = !is_non_brow_gel(item) && matches!(removed_cat.as_deref(), Some("Brows" | "Eyebrows"));
                    let removed_lash = matches!(removed_cat.as_deref(), Some("Lashes"));
                    if removed_brow || removed_mask {
                        if let Some(brow) = missing_lead_brows(&b, &|x| matches!(self.known_cat(x).as_deref(), Some("Brows" | "Eyebrows"))) {
                            b.push(brow);
                        }
                    }
                    if removed_lash || removed_mask {
                        if let Some(lash) = missing_lead_lashes(&b, &|x| matches!(self.known_cat(x).as_deref(), Some("Lashes"))) {
                            b.push(lash);
                        }
                    }
                    self.push_base_with_displaced(b, vars, displaced);
                    self.pinned = None;
                    self.pending_keep = None;
                    self.phase = TPhase::Idle;
                }
                log("takeover_remove", &[("item", format!("{item:08x}")), ("base", self.baseline.len().to_string())]);
            }
            TakeoverCmd::Reset => {
                if self.baseline != self.start || !self.base_vars.is_empty() {
                    self.push_base_with_displaced(self.start.clone(), Vec::new(), Vec::new());
                } else {
                    self.displaced.clear();
                }
                self.restore_failed.clear();
                self.restore_tries.clear();
                self.restore_refused.clear();
                self.restore_loading.clear();
                self.pinned = None;
                self.pending_keep = None;
                self.phase = TPhase::Idle;
                // Reset is the one base change dressed whole (owner 12-12): the copy goes back to its start cleanly
                self.whole_next = Some("reset");
                log("takeover_reset", &[("base", self.baseline.len().to_string())]);
            }
            TakeoverCmd::Worn => {
                self.start = self.baseline.clone();
                log("takeover_worn_start", &[("base", self.baseline.len().to_string())]);
            }
            TakeoverCmd::Undo | TakeoverCmd::Redo => {
                let (from, to) = if c == TakeoverCmd::Undo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
                let Some((b, v, d)) = from.pop() else { return };
                to.push((
                    std::mem::replace(&mut self.baseline, b),
                    std::mem::replace(&mut self.base_vars, v),
                    std::mem::replace(&mut self.displaced, d),
                ));
                self.restore_failed.clear();
                self.restore_tries.clear();
                self.restore_refused.clear();
                self.restore_loading.clear();
                self.pinned = None; // the preview comes off; the copy goes to that outfit
                self.pending_keep = None;
                self.phase = TPhase::Idle;
                log(if c == TakeoverCmd::Undo { "takeover_undo" } else { "takeover_redo" }, &[("base", self.baseline.len().to_string())]);
            }
        }
    }

    /// The kept look becomes the base: the composed look (the item in place of the base items of its slot group,
    /// nothing stripped for a tattoo), never the worn readback (run 11: the readback still held the replaced piece and
    /// the game kept drawing it). Combine: the base with the item added, nothing replaced.
    pub(super) fn keep(&mut self, item: u32, combine: bool, _worn: &[u32], log: &mut dyn FnMut(&str, &[(&str, String)])) {
        // a whole outfit is kept whole: held A combines nothing into it
        let outfit = cac_core::outfits::is_outfit(item);
        let combine = combine && !outfit;
        if outfit && crate::outfits_logic::outfit_pairs(item).is_none() {
            self.pinned = None;
            self.pending_keep = None;
            self.phase = TPhase::Idle;
            log("outfit_skip", &[("outfit", format!("{item:08x}")), ("why", "keep_not_in_table".into())]);
            return;
        }
        // the wear style chosen for this item in the menu (0: none chosen, the item keeps its own)
        let style = self.pick_style.filter(|(i, _)| *i == item).map_or(0, |s| s.1);
        // a kept piece in another style: the base keeps its pieces, the piece's variant changes (undoable)
        if item != 0 && style != 0 && !outfit && self.baseline.contains(&item) && !self.base_vars.contains(&(item, style)) {
            let mut vars: Vec<(u32, u32)> = vec![(item, style)];
            vars.extend(self.base_vars.iter().copied().filter(|(i, _)| *i != item));
            let base = self.baseline.clone();
            self.push_base(base, vars);
            self.worn_by_us = None;
            self.pinned = None;
            self.pending_keep = None;
            self.phase = TPhase::Idle;
            log("takeover_keep_style", &[("item", format!("{item:08x}")), ("var", format!("{style:08x}"))]);
            return;
        }
        // a keep of what the base already holds changes nothing and leaves no undo step (run 12: five keeps of one
        // mask needed five Undos)
        if item != 0 && self.baseline.contains(&item) {
            self.worn_by_us = None;
            self.pinned = None;
            self.pending_keep = None;
            self.phase = TPhase::Idle;
            log("takeover_keep_already", &[("item", format!("{item:08x}"))]);
            return;
        }
        let (mut base, replaced) = if combine {
            let mut b = self.baseline.clone();
            let mut removed = Vec::new();
            if item != 0 {
                let copy_slots = COPY_SLOTS.try_lock().map(|g| g.clone()).unwrap_or_default();
                let slot_of = |id: u32| {
                    copy_slots
                        .iter()
                        .find(|p| p.0 == id)
                        .map(|p| p.1)
                        .or_else(|| crate::people_slots::learned_slot(id))
                };
                if self.known_cat(item).is_some_and(|c| is_tattoo_category(&c)) {
                    // a combined tattoo goes beside or over the others, in the same place too (`tattoo_stack`)
                } else if let Some(item_slot) = slot_of(item) {
                    b.retain(|&x| {
                        if x != item && slot_of(x) == Some(item_slot) {
                            removed.push(x);
                            false
                        } else {
                            true
                        }
                    });
                } else if let Some(item_cat) = self.known_cat(item) {
                    if !cac_core::addon::is_addon_category(&item_cat) {
                        b.retain(|&x| {
                            if x != item && self.known_cat(x).as_deref() == Some(item_cat.as_str()) {
                                removed.push(x);
                                false
                            } else {
                                true
                            }
                        });
                    }
                }
                if !b.contains(&item) {
                    b.push(item);
                }
            }
            (b, removed)
        } else {
            let base = self.baseline.clone();
            let mut c = compose_look(&base, Some(item), false, &mut |i| self.known_cat(i));
            if item != 0 && !outfit {
                let copy_slots = COPY_SLOTS.try_lock().map(|g| g.clone()).unwrap_or_default();
                let slot_of = |id: u32| {
                    copy_slots
                        .iter()
                        .find(|p| p.0 == id)
                        .map(|p| p.1)
                        .or_else(|| crate::people_slots::learned_slot(id))
                };
                let item_cat = self.known_cat(item);
                // which tattoos a tattoo takes off is `compose_look`'s: two in one place can lie beside each other
                let item_slot = slot_of(item).filter(|_| !item_cat.as_deref().is_some_and(is_tattoo_category));
                let cover: &[&str] = match item_cat.as_deref() {
                    Some("Bras & Bikini Tops") => &UNDERWEAR_STRIP_UPPER,
                    Some("Underwear" | "Bikini Bottoms & Leggings") => &UNDERWEAR_STRIP_LOWER,
                    _ => &[],
                };
                c.look.retain(|&x| {
                    if x == item {
                        return true;
                    }
                    if crate::body_mesh::lead_of_model(self.target_key)
                        .is_some_and(|w| crate::body_mesh::is_active_body_item_nonblocking(w, x))
                    {
                        return true;
                    }
                    if item_slot.is_some() && slot_of(x) == item_slot {
                        c.replaced.push(x);
                        return false;
                    }
                    if !cover.is_empty() {
                        let xc = self.known_cat(x);
                        let covered = xc.as_deref().is_some_and(|k| cover.contains(&k) || slot_covers(cover, k))
                            || (cover == &UNDERWEAR_STRIP_UPPER && slot_of(x).is_some_and(|s| TOP_COVER_SLOTS.contains(&s)));
                        if covered {
                            c.replaced.push(x);
                            return false;
                        }
                    }
                    true
                });
            }
            (c.look, c.replaced)
        };
        let mut restored_vars: Vec<(u32, u32)> = Vec::new();
        let mut displaced = self.displaced.clone();
        if !combine && !addon_tab_on() {
            let is_addon_item = self.known_cat(item).is_some_and(|c| cac_core::addon::is_addon_category(&c));
            if !is_addon_item {
                let replaced_one_pieces: Vec<u32> = replaced
                    .iter()
                    .copied()
                    .filter(|&i| self.known_cat(i).as_deref().is_some_and(|k| ONE_PIECE.contains(&k)))
                    .collect();
                if !replaced_one_pieces.is_empty() {
                    for op in &replaced_one_pieces {
                        if let Some(k) = displaced.iter().position(|d| d.0 == *op) {
                            let (_, pieces, old_vars) = displaced.remove(k);
                            let put = put_back(&mut base, &pieces, &mut |i| self.known_cat(i));
                            restored_vars.extend(old_vars.iter().copied().filter(|(i, _)| put.contains(i)));
                        }
                    }
                }
                let replaced_cover = !replaced_one_pieces.is_empty()
                    || replaced.iter().any(|&i| {
                        self.known_cat(i).as_deref().is_some_and(|k| UPPER_COVER.contains(&k) || LOWER_COVER.contains(&k))
                    });
                if replaced_cover && !cac_core::addon::is_loaded() {
                    cover_bare_pieces(&mut base, edited_body(), &mut |i| self.known_cat(i));
                }
            }
        }
        if !replaced.is_empty() {
            log("takeover_keep_replaced", &[("item", format!("{item:08x}")), ("replaced", item_list(&replaced))]);
            let vars: Vec<(u32, u32)> = self.base_vars.iter().copied().filter(|(i, _)| replaced.contains(i)).collect();
            displaced.retain(|d| d.0 != item);
            if displaced.len() >= 64 {
                displaced.remove(0);
            }
            displaced.push((item, replaced.clone(), vars));
        }
        // the variants the kept outfit gives its pieces go with the base; those of pieces no longer in it are dropped
        let mut vars: Vec<(u32, u32)> = if outfit { crate::outfits_logic::outfit_pairs(item).unwrap_or_default() } else { Vec::new() };
        // the kept piece's chosen style goes with it (a later Wear, Undo and Redo keep it)
        if style != 0 && !outfit {
            vars.insert(0, (item, style));
        }
        for v in restored_vars.iter().chain(self.base_vars.iter()) {
            if !vars.iter().any(|(i, _)| *i == v.0) {
                vars.push(*v);
            }
        }
        vars.retain(|(i, _)| base.contains(i));
        if outfit {
            log("outfit_keep", &[("outfit", format!("{item:08x}")), ("base", base.len().to_string()), ("vars", vars.len().to_string()), ("replaced", replaced.len().to_string())]);
        }
        self.push_base_with_displaced(base, vars, displaced);
        if combine {
            // Re-post the combined baseline immediately so both combined items draw together
            // instead of leaving the preview copy with only the last hovered item (M08).
            MAT_OVERRIDE_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.restore_failed.clear();
        self.restore_tries.clear();
                self.restore_refused.clear();
                self.restore_loading.clear();
        self.worn_by_us = None; // it stays on: no longer a preview
        self.pinned = None;
        self.pending_keep = None;
        self.phase = TPhase::Idle;
        log(if combine { "takeover_combine" } else { "takeover_keep" }, &[("item", format!("{item:08x}")), ("base", self.baseline.len().to_string())]);
    }
}

#[cfg(test)]
mod apply_look_tests {
    use super::*;

    #[test]
    fn apply_look_blocks_foreign_anatomy_and_foreign_eyes_preserving_baseline() {
        let _g = TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const HEAD_SLOT: u32 = 0x378A_D10C;
        const UPPER_SLOT: u32 = 0x3817_131D;
        const LOWER_SLOT: u32 = 0x4492_5BFD;
        const EYE_SLOT: u32 = 0xEA24_B45E;

        const JASON_HEAD: u32 = 0x1ffa_54dc;
        const JASON_TORSO: u32 = 0xb9ba_b173;
        const JASON_LEGS: u32 = 0x2578_9079;
        const JASON_EYES: u32 = 0x9035_5d25;

        const CAL_HEAD: u32 = 0x83bc_fe34;
        const CAL_TORSO: u32 = 0x7333_67a8;
        const CAL_LEGS: u32 = 0x53a7_5c53;
        const CAL_EYES: u32 = 0xead1_ed64;

        const CUR_SHIRT: u32 = 0xC010;
        const LOOK_SHIRT: u32 = 0xD010;
        const EYE_CHILD: u32 = crate::add_items_logic::EYE_FIRST;

        // 1. Unswapped Jason receiving a look containing Cal's anatomy + Cal's eyes:
        //    Cal's head/torso/legs/eyes must be stripped; Jason's baseline head/torso/legs/eyes stay intact.
        set_copy_slots(vec![
            (JASON_HEAD, HEAD_SLOT),
            (JASON_TORSO, UPPER_SLOT),
            (JASON_LEGS, LOWER_SLOT),
            (JASON_EYES, EYE_SLOT),
            (CAL_EYES, EYE_SLOT),
        ]);
        let mut t = Takeover::new(Vec::new(), 5, 5);
        t.target = Some((0x1000, 1));
        t.baseline = vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES, CUR_SHIRT];
        t.start = t.baseline.clone();
        t.set_catalog(Box::new(|i| match i {
            CUR_SHIRT | LOOK_SHIRT => Some("Shirts".into()),
            _ => None,
        }));
        let mut noop = |_: &str, _: &[(&str, String)]| {};

        if let Ok(mut q) = APPLIED_LOOKS.lock() {
            q.clear();
        }
        let jason_own = vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES];
        push_apply_look(
            vec![CAL_HEAD, CAL_TORSO, CAL_LEGS, CAL_EYES, LOOK_SHIRT],
            Vec::new(),
            jason_own.clone(),
        );
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);

        assert!(t.baseline().contains(&JASON_HEAD));
        assert!(t.baseline().contains(&JASON_TORSO));
        assert!(t.baseline().contains(&JASON_LEGS));
        assert!(t.baseline().contains(&JASON_EYES));
        assert!(!t.baseline().contains(&CAL_HEAD));
        assert!(!t.baseline().contains(&CAL_TORSO));
        assert!(!t.baseline().contains(&CAL_LEGS));
        assert!(!t.baseline().contains(&CAL_EYES));
        assert!(t.baseline().contains(&LOOK_SHIRT));
        assert!(!t.baseline().contains(&CUR_SHIRT));

        // 2. Swapped Cal (even with empty `own` before Cal's outfits load) receiving a Jason look:
        //    Jason's head/torso/legs/eyes must NEVER replace Cal's baseline head/torso/legs/eyes.
        set_copy_slots(vec![
            (CAL_HEAD, HEAD_SLOT),
            (CAL_TORSO, UPPER_SLOT),
            (CAL_LEGS, LOWER_SLOT),
            (CAL_EYES, EYE_SLOT),
            (JASON_EYES, EYE_SLOT),
        ]);
        t.baseline = vec![CAL_HEAD, CAL_TORSO, CAL_LEGS, CAL_EYES, CUR_SHIRT];
        t.start = t.baseline.clone();
        push_apply_look(
            vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES, LOOK_SHIRT],
            Vec::new(),
            Vec::new(),
        );
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);

        assert!(t.baseline().contains(&CAL_HEAD));
        assert!(t.baseline().contains(&CAL_TORSO));
        assert!(t.baseline().contains(&CAL_LEGS));
        assert!(t.baseline().contains(&CAL_EYES));
        assert!(!t.baseline().contains(&JASON_HEAD));
        assert!(!t.baseline().contains(&JASON_TORSO));
        assert!(!t.baseline().contains(&JASON_LEGS));
        assert!(!t.baseline().contains(&JASON_EYES));
        assert!(t.baseline().contains(&LOOK_SHIRT));
        assert!(!t.baseline().contains(&CUR_SHIRT));

        // 3. Mod eye-colour child (`is_eye_child`) is still allowed through.
        set_copy_slots(vec![
            (JASON_HEAD, HEAD_SLOT),
            (JASON_TORSO, UPPER_SLOT),
            (JASON_LEGS, LOWER_SLOT),
            (JASON_EYES, EYE_SLOT),
        ]);
        t.baseline = vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES, CUR_SHIRT];
        push_apply_look(vec![EYE_CHILD, LOOK_SHIRT], Vec::new(), jason_own);
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);

        assert!(t.baseline().contains(&EYE_CHILD));
        assert!(t.baseline().contains(&JASON_HEAD));
        assert!(t.baseline().contains(&LOOK_SHIRT));

        // 4. Wearable catalog clothing in shared `fullbody`/`basetops`/`basebottoms`/`fingernails` slots
        //    (e.g. Hazmat Suit `0xfe635241` in `0xAC82_AD6B` fullbody) must be replaced cleanly on ApplyLook
        //    rather than combined with the incoming look, and must NOT be stripped when present in an incoming look.
        const FULLBODY_SLOT: u32 = 0xAC82_AD6B;
        const BASETOPS_SLOT: u32 = 0x3459_6CE1;
        const HAZMAT: u32 = 0xFE63_5241;
        const RACERBACK: u32 = 0xF8EA_E5FA;
        const BOXERS: u32 = 0x6A65_DF4B;
        set_copy_slots(vec![
            (JASON_HEAD, HEAD_SLOT),
            (JASON_TORSO, UPPER_SLOT),
            (JASON_LEGS, LOWER_SLOT),
            (JASON_EYES, EYE_SLOT),
            (HAZMAT, FULLBODY_SLOT),
            (RACERBACK, BASETOPS_SLOT),
        ]);
        t.set_catalog(Box::new(|i| match i {
            CUR_SHIRT | LOOK_SHIRT => Some("Shirts".into()),
            HAZMAT => Some("Coveralls & Unitards".into()),
            RACERBACK => Some("Bras & Bikini Tops".into()),
            BOXERS => Some("Underwear".into()),
            _ => None,
        }));
        t.baseline = vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES, HAZMAT, RACERBACK];
        push_apply_look(vec![BOXERS], Vec::new(), vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES]);
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&BOXERS));
        assert!(!t.baseline().contains(&HAZMAT), "fullbody catalog suit must NOT stay combined on ApplyLook");
        assert!(!t.baseline().contains(&RACERBACK), "basetops catalog top must NOT stay combined on ApplyLook");
        assert!(t.baseline().contains(&JASON_HEAD) && t.baseline().contains(&JASON_TORSO));

        // Incoming look containing HAZMAT (whose fullbody slot is already known) must NOT have HAZMAT stripped.
        push_apply_look(vec![HAZMAT], Vec::new(), vec![JASON_HEAD, JASON_TORSO, JASON_LEGS, JASON_EYES]);
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&HAZMAT), "fullbody catalog suit in saved look must NOT be stripped");
        assert!(!t.baseline().contains(&BOXERS));

        set_copy_slots(Vec::new());
    }

    #[test]
    fn apply_look_whitelists_active_face_swap_and_restores_stock_when_cleared() {
        let _fg = crate::face_swap::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const HEAD_SLOT: u32 = 0x378A_D10C;
        const UPPER_SLOT: u32 = 0x3817_131D;
        const LOWER_SLOT: u32 = 0x4492_5BFD;
        const EYE_SLOT: u32 = 0xEA24_B45E;

        const LUCIA_HEAD: u32 = cac_core::faces::LUCIA_HEAD;
        const LUCIA_EYES: u32 = cac_core::faces::LUCIA_FACE;
        const LUCIA_TORSO: u32 = 0x492e_ee75;
        const LUCIA_LEGS: u32 = 0x07d2_7af3;
        const MANDY_HEAD: u32 = 0x5d78_8b10;
        const MANDY_FACE: u32 = 0x9342_c964;
        const SHIRT: u32 = 0xD020;

        let spec = cac_core::faces::FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (MANDY_HEAD, cac_core::faces::BASE_VAR),
            face_part: Some((MANDY_FACE, cac_core::faces::BASE_VAR)),
            teeth: None,
            name: "Mandy".into(),
            brightness: Some(150),
        };
        crate::face_swap::set_committed(0, Some(spec));

        set_copy_slots(vec![
            (LUCIA_HEAD, HEAD_SLOT),
            (MANDY_HEAD, HEAD_SLOT),
            (LUCIA_TORSO, UPPER_SLOT),
            (LUCIA_LEGS, LOWER_SLOT),
            (LUCIA_EYES, EYE_SLOT),
            (MANDY_FACE, EYE_SLOT),
        ]);
        let mut t = Takeover::new(Vec::new(), 5, 5);
        t.target = Some((0x1000, 1));
        t.target_key = cac_core::LUCIA_KEY;
        t.baseline = vec![LUCIA_HEAD, LUCIA_TORSO, LUCIA_LEGS, LUCIA_EYES];
        t.start = t.baseline.clone();
        t.set_catalog(Box::new(|i| (i == SHIRT).then(|| "Shirts".into())));
        let mut noop = |_: &str, _: &[(&str, String)]| {};

        if let Ok(mut q) = APPLIED_LOOKS.lock() {
            q.clear();
        }
        let lucia_own = vec![LUCIA_HEAD, LUCIA_TORSO, LUCIA_LEGS, LUCIA_EYES];
        // Saved look with active Face Swap: Mandy's head + face pass filter and replace Lucia's stock head/eyes.
        push_apply_look(
            vec![MANDY_HEAD, MANDY_FACE, LUCIA_TORSO, LUCIA_LEGS, SHIRT],
            Vec::new(),
            lucia_own.clone(),
        );
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&MANDY_HEAD));
        assert!(t.baseline().contains(&MANDY_FACE));
        assert!(!t.baseline().contains(&LUCIA_HEAD));
        assert!(!t.baseline().contains(&LUCIA_EYES));
        assert!(t.baseline().contains(&SHIRT));

        // Now clear Face Swap and apply a stock saved look -> Lucia's stock head/eyes replace Mandy's cleanly.
        crate::face_swap::set_committed(0, None);
        push_apply_look(
            vec![LUCIA_HEAD, LUCIA_EYES, LUCIA_TORSO, LUCIA_LEGS, SHIRT],
            Vec::new(),
            lucia_own,
        );
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&LUCIA_HEAD));
        assert!(t.baseline().contains(&LUCIA_EYES));
        assert!(!t.baseline().contains(&MANDY_HEAD));
        assert!(!t.baseline().contains(&MANDY_FACE));

        set_copy_slots(Vec::new());
    }

    #[test]
    fn apply_look_whitelists_active_body_mesh_swap_and_restores_stock_when_cleared() {
        let _bg = crate::body_mesh::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const HEAD_SLOT: u32 = 0x378A_D10C;
        const UPPER_SLOT: u32 = 0x3817_131D;
        const LOWER_SLOT: u32 = 0x4492_5BFD;
        const EYE_SLOT: u32 = 0xEA24_B45E;

        const JASON_HEAD: u32 = 0x1ffa_54dc;
        const JASON_EYES: u32 = 0x9035_5d25;
        const JASON_UPPER: u32 = 0xb9ba_b173;
        const JASON_LOWER: u32 = 0x2578_9079;
        const CAL_UPPER: u32 = 0x7333_67a8;
        const CAL_LOWER: u32 = 0x53a7_5c53;
        const SHIRT: u32 = 0xD030;

        crate::body_mesh::set_slot(1, cac_body_pure::body_mesh::BodyMeshSlot::Upper, Some((CAL_UPPER, 0x78b2_6fde_4636_0cd8)));
        crate::body_mesh::set_slot(1, cac_body_pure::body_mesh::BodyMeshSlot::Lower, Some((CAL_LOWER, 0x78b2_6fde_4636_0cd8)));

        set_copy_slots(vec![
            (JASON_HEAD, HEAD_SLOT),
            (JASON_EYES, EYE_SLOT),
            (JASON_UPPER, UPPER_SLOT),
            (JASON_LOWER, LOWER_SLOT),
            (CAL_UPPER, UPPER_SLOT),
            (CAL_LOWER, LOWER_SLOT),
        ]);
        let mut t = Takeover::new(Vec::new(), 5, 5);
        t.target = Some((0x1000, 1));
        t.target_key = cac_core::JASON_KEY;
        t.baseline = vec![JASON_HEAD, JASON_UPPER, JASON_LOWER, JASON_EYES];
        t.start = t.baseline.clone();
        t.set_catalog(Box::new(|i| (i == SHIRT).then(|| "Shirts".into())));
        let mut noop = |_: &str, _: &[(&str, String)]| {};

        if let Ok(mut q) = APPLIED_LOOKS.lock() {
            q.clear();
        }
        let jason_own = vec![JASON_HEAD, JASON_UPPER, JASON_LOWER, JASON_EYES];
        push_apply_look(vec![JASON_HEAD, JASON_EYES, CAL_UPPER, CAL_LOWER, SHIRT], Vec::new(), jason_own.clone());
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&CAL_UPPER));
        assert!(t.baseline().contains(&CAL_LOWER));
        assert!(!t.baseline().contains(&JASON_UPPER));
        assert!(!t.baseline().contains(&JASON_LOWER));
        assert!(t.baseline().contains(&SHIRT));

        // Reset Body-Mesh Swap -> stock ApplyLook replaces Cal torso/legs cleanly back to Jason's stock.
        crate::body_mesh::reset_stock(1);
        push_apply_look(vec![JASON_HEAD, JASON_EYES, JASON_UPPER, JASON_LOWER, SHIRT], Vec::new(), jason_own);
        let _ = TAKEOVER_CMDS.try_lock().map(|mut q| q.clear());
        t.command(TakeoverCmd::ApplyLook, None, &mut noop);
        assert!(t.baseline().contains(&JASON_UPPER));
        assert!(t.baseline().contains(&JASON_LOWER));
        assert!(!t.baseline().contains(&CAL_UPPER));
        assert!(!t.baseline().contains(&CAL_LOWER));

        set_copy_slots(Vec::new());
    }
}
