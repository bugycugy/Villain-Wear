//! Cross-rig clothing remesh (`cross_fit`) visibility, capture-cache opposite-lead fallback,
//! partial-card variation pruning, and canvas rendering isolation.
//! Own process: the capture cache and active body are process globals.

use std::sync::Arc;

use cac_core::models::{JASON_KEY, LUCIA_KEY};
use cac_core::{Catalog, Gender};
use cac_ui::app::{App, Input, Tab};
use cac_ui::canvas::Canvas;
use cac_ui::capture_cache::{
    has_capture, has_capture_with_fallback, install, opposite_lead, picture_any_on, picture_in, picture_in_with_fallback,
    set_body, set_outfit_body, CaptureCache, NewCapture, Qc, Store, CARD_H, CARD_W,
};
use cac_ui::mock::MockBackend;
use cac_ui::text::Text;

const CATALOG: &str = "\
00001001\tM\tShirts\tJason Tee\tBlack\n\
00001002\tM\tJackets & Coats\tJason Jacket\tNavy\n\
00002001\tF\tDresses & Jumpsuits\tLucia Dress\tCrimson\n\
00002002\tF\tSkirts\tLucia Skirt\tBlack\n\
00002003\tF\tSkirts\tLucia Skirt\tWhite\n\
00002004\tF\tDresses & Jumpsuits\tBroken Dress\tGrey\n\
00003001\tU\tShirts\tUnisex Tee\tGreen\n";

fn solid_card(rgb: [u8; 3]) -> Vec<u8> {
    (0..CARD_W * CARD_H).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255]).collect()
}

fn put_cap(st: &mut Store, item: u32, body: u64, rgb: [u8; 3], qc: Qc) {
    st.put(NewCapture {
        item,
        pack: 0,
        body,
        view: "upper".into(),
        variation: None,
        crop: [0, 0, 960, 1200],
        fmt: 28,
        qc,
        captured: 1_800_000_000,
        w: CARD_W,
        h: CARD_H,
        rgba: solid_card(rgb),
    })
    .unwrap();
}

fn frames(app: &mut App, cv: &mut Canvas, n: usize) {
    for _ in 0..n {
        app.frame(&Input { dt_ms: 16, ..Input::default() }, cv);
    }
}

fn listed(app: &App, item: u32) -> Option<usize> {
    (0..app.result_count()).find(|&i| app.card_items(i).unwrap_or(&[]).contains(&item))
}

fn center_rgb(cv: &Canvas, app: &App, idx: usize) -> [u8; 3] {
    let r = app.card_picture_rect(idx).expect("card picture rect");
    let x = ((r.x + r.w / 2.0) as u32).min(cv.w - 1);
    let y = ((r.y + r.h / 2.0) as u32).min(cv.h - 1);
    let off = ((y * cv.w + x) * 4) as usize;
    [cv.px[off], cv.px[off + 1], cv.px[off + 2]]
}

#[test]
fn cross_fit_visibility_opposite_lead_fallback_and_isolation() {
    let dir = std::env::temp_dir().join(format!("vw-cross-fit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut st, _, _) = Store::open(&dir).unwrap();
    let outfit0 = cac_core::outfits::look_id(0).unwrap();

    // Native captures: Jason owns 0x1001 (green) and 0x1002 (blue);
    // Lucia owns 0x2001 (magenta), lead 0x2002 (cyan, sibling 0x2003 uncaptured),
    // suspect 0x2004, unisex 0x3001 (yellow, uncaptured on Jason), and her outfit 0.
    put_cap(&mut st, 0x1001, JASON_KEY, [30, 210, 40], Qc::Ok);
    put_cap(&mut st, 0x1002, JASON_KEY, [30, 80, 230], Qc::Ok);
    put_cap(&mut st, 0x2001, LUCIA_KEY, [230, 30, 180], Qc::Ok);
    put_cap(&mut st, 0x2002, LUCIA_KEY, [30, 220, 220], Qc::Ok);
    put_cap(&mut st, 0x2004, LUCIA_KEY, [120, 120, 120], Qc::Suspect("not_visible".into()));
    put_cap(&mut st, 0x3001, LUCIA_KEY, [230, 210, 30], Qc::Ok);
    put_cap(&mut st, outfit0, LUCIA_KEY, [200, 100, 50], Qc::Ok);
    drop(st);

    let (cache, _) = CaptureCache::load_dir(&dir).unwrap();
    install(Some(Arc::new(cache)));
    set_outfit_body(0);

    // 1. Direct capture_cache fallback & isolation checks.
    assert_eq!(opposite_lead(JASON_KEY), Some(LUCIA_KEY));
    assert_eq!(opposite_lead(LUCIA_KEY), Some(JASON_KEY));
    assert_eq!(opposite_lead(0), None);
    assert_eq!(opposite_lead(0x1234), None);

    set_body(JASON_KEY);
    assert_eq!(has_capture(&[0x2001]), Some(false), "no Jason capture for Lucia dress");
    assert_eq!(has_capture_with_fallback(&[0x2001], Some(LUCIA_KEY)), Some(true), "fallback finds Lucia capture");
    assert!(picture_in(&[0x2001], 0, false).is_none(), "regular lookup never cross-contaminates");
    let dress_pic = picture_in_with_fallback(&[0x2001], 0, false, Some(LUCIA_KEY)).expect("fallback returns Lucia cutout");
    assert!(dress_pic.img.rgba[0] > 200 && dress_pic.img.rgba[2] > 150, "magenta Lucia dress capture");
    assert_eq!(has_capture_with_fallback(&[outfit0], Some(LUCIA_KEY)), Some(false), "per-character outfit never falls back across leads");
    assert!(picture_in_with_fallback(&[outfit0], 0, false, Some(LUCIA_KEY)).is_none(), "outfit picture never falls back across leads");

    // NPC / unknown body: no cross-lead contamination.
    set_body(0x1234);
    assert_eq!(has_capture_with_fallback(&[0x2001], opposite_lead(0x1234)), Some(false));
    assert!(picture_in_with_fallback(&[0x2001], 0, false, opposite_lead(0x1234)).is_none());
    set_body(0);
    assert!(picture_in_with_fallback(&[0x2001], 0, false, Some(LUCIA_KEY)).is_none(), "unknown body returns None");
    assert!(picture_any_on(&[0x2001], LUCIA_KEY).is_none(), "unknown body blocks picture_any_on");

    // 2. App-level Clothing tab visibility, partial-card pruning, and rendered opposite-lead thumbnails.
    set_body(JASON_KEY);
    let c = Catalog::from_tsv(CATALOG).unwrap();
    let mut b = MockBackend::new(Arc::new(c), &[], Gender::Male);
    b.game_mut().slow = false;
    let mut app = App::new(Box::new(b), Text::embedded().expect("font"), Gender::Male);
    let mut cv = Canvas::new(1920, 1080);
    frames(&mut app, &mut cv, 3);
    let pos = app.tab_pos(Tab::Clothing);
    app.frame(&Input { mouse: Some(pos), dt_ms: 16, ..Input::default() }, &mut cv);
    app.frame(&Input { mouse: Some(pos), dt_ms: 16, click: true, ..Input::default() }, &mut cv);
    frames(&mut app, &mut cv, 3);
    assert_eq!(app.tab, Tab::Clothing);
    app.choose_all_chip();
    frames(&mut app, &mut cv, 3);

    // With cross_fit empty: only Jason-captured male cards appear; F cards and uncaptured U tee stay hidden.
    assert!(listed(&app, 0x1001).is_some());
    assert!(listed(&app, 0x1002).is_some());
    assert!(listed(&app, 0x2001).is_none(), "empty cross_fit hides female dress on Male");
    assert!(listed(&app, 0x2003).is_none(), "empty cross_fit hides female skirt on Male");
    assert!(listed(&app, 0x3001).is_none(), "unisex tee without Jason capture stays hidden");

    // Enable cross_fit: F dress 0x2001, F skirt sibling 0x2003 (NOT lead 0x2002), and suspect 0x2004 for Male;
    // M jacket 0x1002 for Female.
    app.set_cross_fit(&[0x2001, 0x2003, 0x2004], &[0x1002]);
    frames(&mut app, &mut cv, 3);

    let dress_idx = listed(&app, 0x2001).expect("cross-fit F dress visible on Male without Jason capture");
    let skirt_idx = listed(&app, 0x2003).expect("partial cross-fit F skirt visible via lead Lucia capture");
    assert_eq!(app.card_items(skirt_idx), Some(&[0x2003][..]), "uncovered lead 0x2002 pruned from partial cross-fit card");
    assert!(listed(&app, 0x2004).is_none(), "suspect Lucia capture stays hidden on Male too");
    assert!(listed(&app, 0x3001).is_none(), "same-gender/unisex card never inherits Lucia capture");

    // Verify rendered canvas pixels show Lucia's magenta dress and cyan skirt cutouts on Jason!
    let dress_px = center_rgb(&cv, &app, dress_idx);
    assert!(dress_px[0] > 180 && dress_px[1] < 80 && dress_px[2] > 130, "expected Lucia magenta dress cutout on Jason, got {dress_px:?}");
    let skirt_px = center_rgb(&cv, &app, skirt_idx);
    assert!(skirt_px[0] < 80 && skirt_px[1] > 170 && skirt_px[2] > 170, "expected Lucia cyan lead cutout on pruned skirt card, got {skirt_px:?}");

    // Switch to Lucia (Female): M jacket 0x1002 is visible with Jason's blue cutout; M shirt 0x1001 stays hidden.
    app.set_body(Gender::Female);
    set_body(LUCIA_KEY);
    frames(&mut app, &mut cv, 3);

    let jacket_idx = listed(&app, 0x1002).expect("cross-fit M jacket visible on Female without Lucia capture");
    assert!(listed(&app, 0x1001).is_none(), "non-cross-fit M shirt stays hidden on Female");
    let jacket_px = center_rgb(&cv, &app, jacket_idx);
    assert!(jacket_px[0] < 80 && jacket_px[1] < 130 && jacket_px[2] > 180, "expected Jason blue jacket cutout on Lucia, got {jacket_px:?}");

    // Clearing cross_fit hides the cross-fit jacket on Lucia and the cross-fit dress on Jason.
    app.set_cross_fit(&[], &[]);
    frames(&mut app, &mut cv, 3);
    assert!(listed(&app, 0x1002).is_none(), "clearing cross_fit hides M jacket on Female");

    app.set_body(Gender::Male);
    set_body(JASON_KEY);
    frames(&mut app, &mut cv, 3);
    assert!(listed(&app, 0x2001).is_none(), "clearing cross_fit hides F dress on Male");
    assert!(listed(&app, 0x2003).is_none(), "clearing cross_fit hides F skirt on Male");

    // Active-body capture wins over opposite-lead fallback when present.
    let (mut st, _, _) = Store::open(&dir).unwrap();
    put_cap(&mut st, 0x2001, JASON_KEY, [240, 240, 240], Qc::Ok);
    drop(st);
    let (cache2, _) = CaptureCache::load_dir(&dir).unwrap();
    install(Some(Arc::new(cache2)));
    let jason_pic = picture_in_with_fallback(&[0x2001], 0, false, Some(LUCIA_KEY)).expect("Jason capture wins");
    assert!(jason_pic.img.rgba[0] > 210 && jason_pic.img.rgba[1] > 210 && jason_pic.img.rgba[2] > 210, "active-body capture takes priority over fallback");

    install(None);
    set_body(0);
    set_outfit_body(0);
    let _ = std::fs::remove_dir_all(&dir);
}
