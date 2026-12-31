//! The Keep makeup on card floats beside the panel on the Makeup tab only, and a click on it flips the option.
//! Skipped when the system fonts are missing.

use std::sync::Arc;

use cac_core::menu_settings::{self as ms, Values};
use cac_core::{Catalog, Gender};
use cac_ui::app::{App, Input, Tab};
use cac_ui::canvas::Canvas;
use cac_ui::mock::MockBackend;
use cac_ui::text::Text;

/// These tests share the settings: one at a time.
static SHARED: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn frames(app: &mut App, cv: &mut Canvas, n: usize) {
    for _ in 0..n {
        app.frame(&Input { dt_ms: 16, ..Input::default() }, cv);
    }
}

fn click(app: &mut App, cv: &mut Canvas, p: (f32, f32)) {
    app.frame(&Input { mouse: Some(p), dt_ms: 16, ..Input::default() }, cv);
    app.frame(&Input { mouse: Some(p), click: true, dt_ms: 16, ..Input::default() }, cv);
    frames(app, cv, 2);
}

#[test]
fn the_card_is_on_the_makeup_tab_only_and_a_click_flips_the_option() {
    let _s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(tx) = Text::load_system() else { return };
    ms::install(Values::default());
    let c = Catalog::from_tsv("1\tU\tLipstick\tMakeup\n2\tU\tShoes\tShoes\n").unwrap();
    let mut app = App::new(Box::new(MockBackend::new(Arc::new(c), &[], Gender::Female)), tx, Gender::Female);
    let mut cv = Canvas::new(1920, 1080);
    frames(&mut app, &mut cv, 3);
    assert!(app.keep_makeup_pos().is_none(), "not on the {:?} tab", app.tab);
    let p = app.tab_pos(Tab::Makeup);
    click(&mut app, &mut cv, p);
    assert_eq!(app.tab, Tab::Makeup);
    let card = app.keep_makeup_pos().expect("the card on the Makeup tab");
    assert!(ms::snapshot().0.on(ms::KEEP_MAKEUP), "on by default");
    click(&mut app, &mut cv, card);
    assert!(!ms::snapshot().0.on(ms::KEEP_MAKEUP), "a click turns it off");
    click(&mut app, &mut cv, card);
    assert!(ms::snapshot().0.on(ms::KEEP_MAKEUP), "and on again");
    let p = app.tab_pos(Tab::Clothing);
    click(&mut app, &mut cv, p);
    assert!(app.keep_makeup_pos().is_none(), "gone with the tab");
    ms::install(Values::default());
}

#[test]
fn hair_shape_is_a_section_under_the_search_box_that_opens_and_closes_the_sliders() {
    use cac_body_pure::hair_shape as hs;
    let _s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(tx) = Text::load_system() else { return };
    ms::install(Values::default());
    hs::lock().enabled = true;
    let c = Catalog::from_tsv("1\tU\tBob\tHair\n2\tU\tShoes\tShoes\n").unwrap();
    let mut app = App::new(Box::new(MockBackend::new(Arc::new(c), &[], Gender::Female)), tx, Gender::Female);
    let mut cv = Canvas::new(1920, 1080);
    frames(&mut app, &mut cv, 3);
    assert!(app.hair_shape_section_pos().is_none(), "not on the {:?} tab", app.tab);
    let p = app.tab_pos(Tab::Hair);
    click(&mut app, &mut cv, p);
    assert_eq!(app.tab, Tab::Hair);
    let sec = app.hair_shape_section_pos().expect("the section on the Hair tab");
    assert!(!app.hair_shape_open(), "closed until clicked");
    click(&mut app, &mut cv, sec);
    assert!(app.hair_shape_open(), "a click opens the sliders");
    let sec = app.hair_shape_section_pos().expect("the section stays while the sliders are open");
    click(&mut app, &mut cv, sec);
    assert!(!app.hair_shape_open(), "and a click on it again goes back to the hairstyles");
    let p = app.tab_pos(Tab::Clothing);
    click(&mut app, &mut cv, p);
    assert!(app.hair_shape_section_pos().is_none(), "gone with the tab");
    hs::lock().enabled = false;
    ms::install(Values::default());
}
