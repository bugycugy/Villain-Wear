//! Headless UI tests for `Character -> Face Swap` sub-tab:
//! sub-tab switching (mouse & gamepad), strict gender filtering, search & source filter pills,
//! selection/stock restore + `unworn`, debounced base-only hover preview, auto-skin & copy nearest NPC,
//! blocked-reason banner, and zero-clipping responsive layout across resolutions and UI scales.

use std::sync::{Arc, Mutex};

use cac_core::faces::{FaceCatalog, FaceEntry, FaceFilter, FaceResidency, FaceSource, BASE_VAR};
use cac_core::{Catalog, Gender};
use cac_ui::app::{App, CharacterSubTab, Ctl, Input, Key, Tab, TABS};
use cac_ui::canvas::{Canvas, Rect};
use cac_ui::gfx::{take_text_trace, trace_text, TextDraw};
use cac_ui::mock::{MockBackend, MockFaceSwap};
use cac_ui::text::Text;

const CLOTHES: &str = "1\tU\tHats & Caps\tAlpha Hat\n6\tU\tJackets & Coats\tDenim Jacket\n";
const TOL: f32 = 0.6;

struct Rig {
    app: App,
    cv: Canvas,
    fs: Arc<Mutex<MockFaceSwap>>,
    mouse: Option<(f32, f32)>,
}

fn rig_sized(w: u32, h: u32, ui_scale: f32, body: Gender) -> Rig {
    let catalog = Arc::new(Catalog::from_tsv(CLOTHES).unwrap());
    let fs = Arc::new(Mutex::new(MockFaceSwap::new()));
    let mut backend = MockBackend::new(catalog, &[6], body).with_face_swap(fs.clone());
    backend.game_mut().slow = false;
    let mut app = App::new(Box::new(backend), Text::embedded().expect("font"), body);
    app.ui_scale = ui_scale;
    let mut r = Rig { app, cv: Canvas::new(w, h), fs, mouse: None };
    r.idle(3);
    r
}

fn rig() -> Rig {
    rig_sized(1920, 1080, 1.0, Gender::Female)
}

impl Rig {
    fn step(&mut self, dt_ms: u32, f: impl FnOnce(&mut Input)) {
        let mut i = Input { mouse: self.mouse, dt_ms, ..Input::default() };
        f(&mut i);
        self.app.frame(&i, &mut self.cv);
    }

    fn idle(&mut self, n: usize) {
        for _ in 0..n {
            self.step(16, |_| {});
        }
    }

    fn goto(&mut self, t: Tab) {
        self.mouse = Some(self.app.tab_pos(t));
        self.idle(1);
        self.step(16, |i| i.click = true);
        self.mouse = None;
        self.idle(2);
        assert_eq!(self.app.tab, t);
    }

    fn click_at(&mut self, p: (f32, f32)) {
        self.mouse = Some(p);
        self.step(16, |_| {});
        self.step(16, |i| i.click = true);
        self.mouse = None;
        self.idle(2);
    }

    fn click_ctl(&mut self, c: Ctl) {
        let p = self.app.ctl_pos(c).unwrap_or_else(|| panic!("{c:?} not laid out"));
        self.click_at(p);
    }

    fn click_face_card(&mut self, idx: usize) {
        let p = self.app.face_card_pos(idx).unwrap_or_else(|| panic!("face card {idx} not laid out"));
        self.click_at(p);
    }

    fn key(&mut self, k: Key) {
        self.step(16, move |i| {
            i.pad = true;
            i.keys.push(k);
        });
        self.idle(1);
    }

    fn type_text(&mut self, s: &str) {
        self.step(16, |i| {
            i.typed.push_str(s);
        });
        self.idle(1);
    }

    fn open_face_swap(&mut self) {
        self.goto(Tab::Character);
        self.click_ctl(Ctl::CharSubTab(CharacterSubTab::FaceSwap));
        assert_eq!(self.app.character_sub_tab(), CharacterSubTab::FaceSwap);
    }
}

#[test]
fn switching_character_sub_tabs_via_mouse_and_gamepad_preserves_overview() {
    assert_eq!(TABS.len(), 18, "rail keeps all 18 tabs untouched");
    let mut r = rig();
    r.goto(Tab::Character);
    assert_eq!(r.app.character_sub_tab(), CharacterSubTab::Overview);
    // Overview controls intact
    assert!(r.app.ctl_pos(Ctl::ModToggle).is_some());
    assert!(r.app.ctl_pos(Ctl::Models).is_some());
    assert!(r.app.ctl_pos(Ctl::FaceAutoSkin).is_none());
    assert!(r.app.controls_inside_panel());

    // Switch to Face Swap via mouse
    r.click_ctl(Ctl::CharSubTab(CharacterSubTab::FaceSwap));
    assert_eq!(r.app.character_sub_tab(), CharacterSubTab::FaceSwap);
    assert!(r.app.ctl_pos(Ctl::FaceAutoSkin).is_some());
    assert!(r.app.ctl_pos(Ctl::FaceCopyNpc).is_some());
    assert!(r.app.ctl_pos(Ctl::ModToggle).is_none());

    // Switch back to Overview via mouse
    r.click_ctl(Ctl::CharSubTab(CharacterSubTab::Overview));
    assert_eq!(r.app.character_sub_tab(), CharacterSubTab::Overview);
    assert!(r.app.ctl_pos(Ctl::ModToggle).is_some());
    assert!(r.app.ctl_pos(Ctl::Models).is_some());

    // Switch to Face Swap via gamepad: Right focuses Who You Edit, Up reaches Overview sub-tab, Right -> FaceSwap, Accept
    r.mouse = None;
    r.key(Key::Right);
    assert!(matches!(r.app.ctl_focus_now(), Some(Ctl::Target(_))));
    r.key(Key::Up);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::CharSubTab(CharacterSubTab::Overview)));
    r.key(Key::Right);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::CharSubTab(CharacterSubTab::FaceSwap)));
    r.key(Key::Accept);
    assert_eq!(r.app.character_sub_tab(), CharacterSubTab::FaceSwap);

    // Navigate inside Face Swap with gamepad: sub-tab -> Copy NPC -> Auto-skin -> Search -> Filters -> Grid
    r.key(Key::Down);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceCopyNpc));
    r.key(Key::Left);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceAutoSkin));
    r.key(Key::Down);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceSearch));
    r.key(Key::Down);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceFilter(FaceFilter::All)));
    r.key(Key::Right);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceFilter(FaceFilter::Story)));
    r.key(Key::Down);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceCard(0)));
    r.key(Key::Right);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceCard(1)));
    r.key(Key::Up);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceFilter(FaceFilter::All)));
    r.key(Key::Up);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceSearch));
    r.key(Key::Up);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceAutoSkin));
    r.key(Key::Up);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::CharSubTab(CharacterSubTab::Overview)));
    r.key(Key::Accept);
    assert_eq!(r.app.character_sub_tab(), CharacterSubTab::Overview);
}

#[test]
fn gender_filtering_strictly_matches_edited_body() {
    let mut r = rig();
    r.open_face_swap();

    // Female body (Lucia): ONLY female faces listed
    let f_count = r.app.face_result_count();
    assert!(f_count > 0);
    for i in 0..f_count {
        let e = r.app.face_result_entry(i).unwrap();
        assert_eq!(e.gender, Gender::Female, "female body must never list non-female face {}", e.name);
    }

    // Switch body to Male (Jason): ONLY male faces listed
    r.app.set_body(Gender::Male);
    r.idle(2);
    let m_count = r.app.face_result_count();
    assert!(m_count > 0);
    for i in 0..m_count {
        let e = r.app.face_result_entry(i).unwrap();
        assert_eq!(e.gender, Gender::Male, "male body must never list non-male face {}", e.name);
    }
    // Verify distinct sets
    assert!(r.app.face_result_entry(0).unwrap().name != "Mandy");
}

#[test]
fn search_and_source_filter_pills_narrow_list_accurately() {
    let mut r = rig();
    r.open_face_swap();
    let total_f = r.app.face_result_count();
    assert!(total_f >= 6);

    // Filter: Story only
    r.click_ctl(Ctl::FaceFilter(FaceFilter::Story));
    assert_eq!(r.app.face_filter(), FaceFilter::Story);
    let story_n = r.app.face_result_count();
    assert!(story_n > 0 && story_n < total_f);
    for i in 0..story_n {
        assert_eq!(r.app.face_result_entry(i).unwrap().source, FaceSource::Story);
    }

    // Filter: Ambient only
    r.click_ctl(Ctl::FaceFilter(FaceFilter::Ambient));
    assert_eq!(r.app.face_filter(), FaceFilter::Ambient);
    let ambient_n = r.app.face_result_count();
    assert!(ambient_n > 0 && ambient_n < total_f);
    assert_eq!(story_n + ambient_n, total_f);
    for i in 0..ambient_n {
        assert_eq!(r.app.face_result_entry(i).unwrap().source, FaceSource::Ambient);
    }

    // Back to All, then search by name
    r.click_ctl(Ctl::FaceFilter(FaceFilter::All));
    assert_eq!(r.app.face_result_count(), total_f);
    r.click_ctl(Ctl::FaceSearch);
    assert!(r.app.face_search_focused());
    r.type_text("mandy");
    assert_eq!(r.app.face_result_count(), 1);
    assert_eq!(r.app.face_result_entry(0).unwrap().name, "Mandy");

    // Clear with search X button, then search by hex hash
    let x_pos = r.app.face_search_x_pos().expect("clear X visible when search non-empty");
    r.click_at(x_pos);
    assert!(r.app.face_search().is_empty());
    assert_eq!(r.app.face_result_count(), total_f);
    r.type_text("0x5d788b21");
    assert_eq!(r.app.face_result_count(), 1);
    assert_eq!(r.app.face_result_entry(0).unwrap().head_hash, 0x5D78_8B21);

    // Backspace / Back clears text first, second Back leaves search focus without closing menu
    r.key(Key::Back);
    assert!(r.app.face_search().is_empty());
    assert!(r.app.face_search_focused());
    r.key(Key::Back);
    assert!(!r.app.face_search_focused());
    assert!(!r.app.take_close(), "leaving search must not close the menu");

    // Non-matching search keeps pinned Card 0 (Stock Face) and does not panic
    r.click_ctl(Ctl::FaceSearch);
    r.type_text("zzzz_no_such_face");
    assert_eq!(r.app.face_result_count(), 0);
    assert!(r.app.face_card_pos(0).is_some(), "Stock Face card 0 remains pinned");
}

#[test]
fn selecting_face_marks_unworn_and_stock_card_restores_stock_face() {
    let mut r = rig();
    r.open_face_swap();
    assert!(!r.app.unworn());
    assert_eq!(r.app.face_swap_state().active_head, None);

    // Click card 1 (first catalog face: Mandy)
    let first = r.app.face_result_entry(0).unwrap().clone();
    r.click_face_card(1);
    assert!(r.app.unworn(), "selecting a face stages unworn change");
    assert_eq!(r.fs.lock().unwrap().select_calls, vec![first.head_hash]);
    assert_eq!(r.app.face_swap_state().active_head, Some(first.head_hash));
    assert_eq!(r.app.face_swap_state().active_name.as_deref(), Some(first.name.as_str()));

    // Gamepad Accept on card 2 selects second face
    let second = r.app.face_result_entry(1).unwrap().clone();
    r.key(Key::Right);
    assert_eq!(r.app.ctl_focus_now(), Some(Ctl::FaceCard(2)));
    r.key(Key::Accept);
    assert_eq!(r.fs.lock().unwrap().select_calls, vec![first.head_hash, second.head_hash]);
    assert_eq!(r.app.face_swap_state().active_head, Some(second.head_hash));

    // Clicking pinned Card 0 ("Stock Face") calls restore_stock_face and resets active_head to None
    r.click_face_card(0);
    assert_eq!(r.fs.lock().unwrap().restore_calls, 1);
    assert_eq!(r.app.face_swap_state().active_head, None);
    assert!(r.app.unworn());
}

#[test]
fn hovering_base_face_debounces_preview_and_pack_face_never_hover_previews() {
    let mut r = rig();
    r.open_face_swap();

    // Find a Pack face (Mandy) and a Base face (Elena or Beach Woman 01)
    let pack_idx = (0..r.app.face_result_count())
        .find(|&i| r.app.face_result_entry(i).unwrap().residency == FaceResidency::Pack)
        .expect("mock catalog has a Pack face");
    let base_idx = (0..r.app.face_result_count())
        .find(|&i| r.app.face_result_entry(i).unwrap().residency == FaceResidency::Base)
        .expect("mock catalog has a Base face");
    let base_head = r.app.face_result_entry(base_idx).unwrap().head_hash;

    // Hover Pack face for 400 ms -> MUST NOT trigger preview_face
    let pack_pos = r.app.face_card_pos(pack_idx + 1).expect("pack card visible");
    r.mouse = Some(pack_pos);
    for _ in 0..25 {
        r.step(16, |_| {});
    }
    assert!(
        r.fs.lock().unwrap().preview_calls.is_empty(),
        "hovering Pack face must never call preview_face, got {:?}",
        r.fs.lock().unwrap().preview_calls
    );

    // Move to Base face: < 150 ms must NOT trigger yet
    let base_pos = r.app.face_card_pos(base_idx + 1).expect("base card visible");
    r.mouse = Some(base_pos);
    for _ in 0..6 {
        r.step(16, |_| {});
    }
    assert!(
        r.fs.lock().unwrap().preview_calls.is_empty(),
        "preview must wait for ~150 ms debounce"
    );

    // Continue hovering past 150 ms -> triggers preview_face(Some(base_head)) once
    for _ in 0..8 {
        r.step(16, |_| {});
    }
    assert_eq!(r.fs.lock().unwrap().preview_calls, vec![Some(base_head)]);
    assert_eq!(r.app.face_swap_state().active_head, Some(base_head));

    // Move pointer away (onto Stock Face / off cards) -> reverts preview with preview_face(None)
    r.mouse = None;
    r.step(16, |_| {});
    assert_eq!(r.fs.lock().unwrap().preview_calls, vec![Some(base_head), None]);
    assert_eq!(r.app.face_swap_state().active_head, None);

    // Hover Base face past debounce, then CLICK it -> commits without reverting when pointer leaves
    r.mouse = Some(base_pos);
    for _ in 0..12 {
        r.step(16, |_| {});
    }
    r.step(16, |i| i.click = true);
    let calls_after_click = r.fs.lock().unwrap().preview_calls.len();
    r.mouse = None;
    r.idle(3);
    assert_eq!(
        r.fs.lock().unwrap().preview_calls.len(),
        calls_after_click,
        "leaving after clicking a Base face must not emit a reverting preview_face(None)"
    );
    assert_eq!(r.app.face_swap_state().active_head, Some(base_head));
}

#[test]
fn auto_skin_toggle_and_copy_nearest_npc_invoke_backend_and_update_state() {
    let mut r = rig();
    r.open_face_swap();

    // Auto-match skin defaults to ON
    assert!(r.app.face_swap_state().auto_skin_match);
    r.click_ctl(Ctl::FaceAutoSkin);
    assert!(!r.app.face_swap_state().auto_skin_match);
    assert_eq!(r.fs.lock().unwrap().auto_skin_calls, vec![false]);
    r.click_ctl(Ctl::FaceAutoSkin);
    assert!(r.app.face_swap_state().auto_skin_match);
    assert_eq!(r.fs.lock().unwrap().auto_skin_calls, vec![false, true]);

    // Copy Nearest NPC succeeds -> invokes callback, updates active face, marks unworn, shows toast
    r.click_ctl(Ctl::FaceCopyNpc);
    assert_eq!(r.fs.lock().unwrap().copy_npc_calls, 1);
    assert!(r.app.unworn());
    assert_eq!(r.app.face_swap_state().active_head, Some(0x5D78_8B20));
    assert!(
        r.app.note_text().is_some_and(|n| n.contains("Beach Woman 01")),
        "expected toast naming copied NPC, got {:?}",
        r.app.note_text()
    );

    // Copy Nearest NPC error path -> shows warning toast without panicking
    r.fs.lock().unwrap().nearest_npc_result = Err("No compatible adult NPC nearby".into());
    r.click_ctl(Ctl::FaceCopyNpc);
    assert_eq!(r.fs.lock().unwrap().copy_npc_calls, 2);
    assert_eq!(r.app.note_text(), Some("No compatible adult NPC nearby"));
}

fn overlap(a: &Rect, b: &Rect) -> f32 {
    let i = a.intersect(b);
    i.w * i.h
}

fn inside(r: &Rect, v: &Rect, tol: f32) -> bool {
    r.x >= v.x - tol && r.y >= v.y - tol && r.right() <= v.right() + tol && r.bottom() <= v.bottom() + tol
}

fn visible(t: &TextDraw) -> bool {
    let vis = t.rect.intersect(&t.clip);
    vis.w * vis.h > 0.5
}

fn large_female_catalog(count: usize) -> FaceCatalog {
    let entries = (0..count)
        .map(|i| FaceEntry {
            head_hash: 0x5D78_0001 + i as u32,
            head_var: BASE_VAR,
            name: if i % 3 == 0 { format!("Story Donor {i:02}") } else { format!("Ambient Face {i:02}") },
            gender: Gender::Female,
            source: if i % 3 == 0 { FaceSource::Story } else { FaceSource::Ambient },
            residency: if i % 3 == 0 { FaceResidency::Pack } else { FaceResidency::Base },
            owner_model_key: if i % 3 == 0 { 0x3333_0000 + i as u64 } else { 0 },
            face_part: None,
            teeth: None,
            skintone: None,
            brightness: Some(150 + (i % 60) as u8),
            rgb: Some([180 + (i % 40) as u8, 130 + (i % 35) as u8, 100 + (i % 30) as u8]),
            preview_key: format!("face:{:08x}", 0x5D78_0001 + i as u32),
        })
        .collect();
    FaceCatalog::from_entries(entries)
}

#[test]
fn blocked_reason_and_responsive_layout_never_clip_across_sizes_and_scales() {
    let sizes = [(800, 600), (1024, 768), (1280, 720), (1920, 1080), (2560, 1440)];
    let scales = [0.8f32, 1.0, 1.25, 1.6];
    let big_cat = Arc::new(large_female_catalog(30));

    for &(w, h) in &sizes {
        for &ui_scale in &scales {
            for blocked in [false, true] {
                let mut r = rig_sized(w, h, ui_scale, Gender::Female);
                {
                    let mut fs = r.fs.lock().unwrap();
                    fs.catalog = Some(big_cat.clone());
                    fs.blocked_reason = blocked.then(|| {
                        "Face Swap applies to Lucia/Jason's own body — switch target to Me or restore stock model".to_string()
                    });
                }
                r.open_face_swap();

                let tag = format!("FaceSwap {w}x{h} scale={ui_scale} blocked={blocked}");
                let g = r.app.geo().clone();
                let p = g.panel;

                // All fixed controls stay inside panel and never overlap
                assert!(r.app.controls_inside_panel(), "{tag}: fixed controls left panel");
                let rects = r.app.page_rects();
                for (name, rect) in &rects {
                    assert!(inside(rect, &p, TOL), "{tag}: {name} {rect:?} outside panel {p:?}");
                }
                for (i, (na, a)) in rects.iter().enumerate() {
                    for (nb, b) in &rects[i + 1..] {
                        assert!(overlap(a, b) < 1.0, "{tag}: {na} {a:?} overlaps {nb} {b:?}");
                    }
                }
                assert_eq!(g.face_blocked.is_some(), blocked, "{tag}: blocked banner presence mismatch");

                // Grid is usable (2 or 3 columns, tall enough for at least a full card row)
                assert!(matches!(g.cols, 2 | 3), "{tag}: unexpected cols {}", g.cols);
                assert!(g.grid.h >= g.card_h - TOL, "{tag}: grid {} shorter than card {}", g.grid.h, g.card_h);
                assert!(!g.face_cards.is_empty(), "{tag}: visible face cards must not be empty");
                for (i, (_, a)) in g.face_cards.iter().enumerate() {
                    assert!(a.x >= p.x - TOL && a.right() <= p.right() + TOL, "{tag}: card {i} {a:?} leaves panel {p:?}");
                    for (_, b) in &g.face_cards[i + 1..] {
                        assert!(overlap(a, b) < 1.0, "{tag}: face cards overlap {a:?} vs {b:?}");
                    }
                }

                // Draw with text tracing: no panel text overflows panel right edge or leaves its box
                trace_text(true);
                r.step(16, |_| {});
                let texts = take_text_trace();
                trace_text(false);
                for t in &texts {
                    if !visible(t) {
                        continue;
                    }
                    if t.rect.x >= p.x - 1.0 && t.rect.y >= p.y {
                        assert!(
                            t.rect.right() <= p.right() + TOL,
                            "{tag}: text {:?} {:?} overflows panel right {}",
                            t.text,
                            t.rect,
                            p.right()
                        );
                        if let Some(b) = &t.bounds {
                            assert!(inside(&t.rect, b, TOL), "{tag}: text {:?} {:?} outside bounds {b:?}", t.text, t.rect);
                        }
                    }
                }

                // Scroll wheel reaches bottom card cleanly
                let mid = ((g.grid.x + g.grid.w / 2.0) * r.app.scale(), (g.grid.y + g.grid.h / 2.0) * r.app.scale());
                r.mouse = Some(mid);
                for _ in 0..8 {
                    r.step(250, |i| i.wheel = 20.0);
                }
                r.mouse = None;
                r.step(250, |_| {});
                assert!(
                    r.app.geo().face_cards.iter().any(|(idx, _)| *idx == 30),
                    "{tag}: scrolling must reach last card 30"
                );

                // While blocked: clicking a card or Copy Nearest NPC must not mutate backend or panic
                if blocked {
                    r.click_ctl(Ctl::FaceCopyNpc);
                    assert_eq!(r.fs.lock().unwrap().copy_npc_calls, 0, "{tag}: blocked Copy NPC must not call backend");
                    if let Some((idx, _)) = r.app.geo().face_cards.last().copied() {
                        r.click_face_card(idx);
                    }
                    assert!(r.fs.lock().unwrap().select_calls.is_empty(), "{tag}: blocked card click must not select face");
                    assert!(r.fs.lock().unwrap().preview_calls.is_empty(), "{tag}: blocked hover must not preview face");
                }
            }
        }
    }
}
