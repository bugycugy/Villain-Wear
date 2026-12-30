//! An installed add-on whose content is switched off (Settings > NSFW content) keeps its tab on the rail, marked off,
//! and a click turns the content on and opens it. Own file: the setting is process-wide. Skipped when system fonts are missing.


use std::sync::Arc;

use cac_core::addon::{AddonItem, AddonTab};
use cac_core::minor_facts::{CHILD_ITEMS, CHILD_MODELS};
use cac_core::models::LUCIA_KEY;
use cac_core::{Catalog, Gender};
use cac_ui::app::{App, Input, Tab};
use cac_ui::canvas::Canvas;
use cac_ui::mock::MockBackend;
use cac_ui::text::Text;

const CATALOG: &str = "1\tU\tShirts\tAlpha Shirt\n2\tF\tPants\tJeans\n";
const PRESET_A: u32 = 0xfffe_0a01;

fn register_sample_addon() {
    cac_core::addon::register(AddonTab {
        label: "Extras".into(),
        categories: vec![
            ("Ext Presets".into(), "Presets".into()),
            ("Ext Props".into(), "Props".into()),
        ],
        items: vec![
            AddonItem {
                id: PRESET_A,
                gender: Gender::Any,
                category: "Ext Presets".into(),
                chip: "Presets".into(),
                name: "Preset Alpha".into(),
                variant: String::new(),
            },
            AddonItem {
                id: 0x0011_0001,
                gender: Gender::Female,
                category: "Ext Props".into(),
                chip: "Props".into(),
                name: "Female Badge".into(),
                variant: "Gold".into(),
            },
            AddonItem {
                id: 0x0011_0002,
                gender: Gender::Male,
                category: "Ext Props".into(),
                chip: "Props".into(),
                name: "Male Badge".into(),
                variant: "Silver".into(),
            },
        ],
        hidden_strip_ids: vec![],
        unlock_extra_anims: false,
        gate: Box::new(|model, _name, worn| {
            if model == 0 || CHILD_MODELS.binary_search(&model).is_ok() {
                return Err("Refused".into());
            }
            if worn.iter().any(|i| CHILD_ITEMS.binary_search(i).is_ok()) {
                return Err("Refused".into());
            }
            Ok(())
        }),
        is_preset: Box::new(|id| id == PRESET_A),
        is_protected_item: Box::new(|_| false),
        fit_anchor: Box::new(|id| id),
        preset_look: Box::new(|_, _, _, _| None),
        tab_strip_cat: Box::new(|_| false),
        preview_strip_cat: Box::new(|_, _| false),
        category_view: Box::new(|_| None),
    });
}

fn rig(body: Gender, start: &[u32]) -> Option<(App, Canvas)> {
    register_sample_addon();
    cac_core::menu_settings::ui_set(cac_core::menu_settings::NSFW, 0.0); // off by default
    let tx = Text::load_system().ok()?;
    let mut c = Catalog::from_tsv(CATALOG).unwrap();
    cac_core::addon::add_to_catalog(&mut c);
    let mut backend = MockBackend::new(Arc::new(c), start, body);
    backend.game_mut().slow = false;
    Some((App::new(Box::new(backend), tx, body), Canvas::new(1920, 1080)))
}

fn frames(app: &mut App, cv: &mut Canvas, n: usize) {
    for _ in 0..n {
        app.frame(&Input { dt_ms: 16, ..Input::default() }, cv);
    }
}

fn click_tab(app: &mut App, cv: &mut Canvas, t: Tab) {
    let p = app.tab_pos(t);
    app.frame(&Input { mouse: Some(p), dt_ms: 16, ..Input::default() }, cv);
    app.frame(&Input { mouse: Some(p), click: true, dt_ms: 16, ..Input::default() }, cv);
    frames(app, cv, 3);
}

#[test]
fn an_installed_add_on_that_is_off_offers_its_tab_and_a_click_turns_it_on() {
    let Some((mut app, mut cv)) = rig(Gender::Female, &[]) else { return };
    assert!(!cac_core::menu_settings::snapshot().0.on(cac_core::menu_settings::NSFW));
    // the host reads: installed, content off
    app.set_addon(false);
    app.set_addon_offered(true);
    app.set_addon_model(Some(LUCIA_KEY));
    frames(&mut app, &mut cv, 2);
    assert!(app.tab_shown(Tab::Addon), "offered while off");
    assert_eq!(app.rail_label(Tab::Addon, "Add-on"), "Extras (off)");

    // the click is the switch
    click_tab(&mut app, &mut cv, Tab::Addon);
    assert!(cac_core::menu_settings::snapshot().0.on(cac_core::menu_settings::NSFW), "Settings > NSFW content is now on");
    assert_ne!(app.tab, Tab::Addon, "it opens once the host says the content is on");
    // the host's next frame: the content is in play
    app.set_addon(true);
    app.set_addon_offered(false);
    frames(&mut app, &mut cv, 2);
    assert_eq!(app.tab, Tab::Addon);
    assert_eq!(app.rail_label(Tab::Addon, "Add-on"), "Extras");
}

#[test]
fn a_child_model_is_not_offered_the_tab() {
    let Some((mut app, mut cv)) = rig(Gender::Female, &[]) else { return };
    app.set_addon(false);
    app.set_addon_offered(true);
    app.set_addon_model(Some(CHILD_MODELS[0]));
    frames(&mut app, &mut cv, 2);
    assert!(!app.tab_shown(Tab::Addon), "the gate holds while the content is off too");
    app.set_addon_model(None);
    assert!(!app.tab_shown(Tab::Addon), "no model, no tab");
}
