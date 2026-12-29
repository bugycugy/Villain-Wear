//! The Settings page's rows for the built-in Protagonist Swap (swap places, each lead's fighting moves): its values
//! are shown on the page, and the page's changes go back through the setters, which write its lines of the settings
//! file. (Its wardrobe and on/off are the studio's own controls, controls.rs.) Runs on the reload thread.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use cac_core::menu_settings as ms;

use super::settings;

/// The page's version last applied (or shown).
static SEEN: AtomicU64 = AtomicU64::new(0);

/// The settings onto the page (at start, and after the file changed on disk).
pub(crate) fn show() {
    ms::show_story(settings::swap_places(), [settings::moves(0), settings::moves(1)]);
    ms::set_story_clean_npc(settings::clean_story_npc());
    SEEN.store(ms::snapshot().1, Relaxed);
}

/// Applies a `story_clean_npc` toggle live: persists to settings, and triggers redress/rebase if a story NPC is active.
pub(crate) fn sync_clean_story_npc(clean: bool) {
    if clean == settings::clean_story_npc() {
        return;
    }
    settings::set_clean_story_npc(clean);
    super::log(&format!("menu: clean story npc {}", if clean { "on" } else { "off" }));
    let mut any_story = false;
    if !settings::restore() {
        for lead in 0..settings::LEADS {
            let key = settings::character(lead).key;
            if super::wears::is_story_npc_key(key) {
                super::wears::redress(lead);
                any_story = true;
            }
        }
    }
    if any_story {
        if clean {
            crate::appearance::request_clean_story_npc_decals();
        }
        crate::preview_copy::invalidate_parked();
        if crate::preview_copy::WANT.load(Relaxed) {
            crate::probe_logic::push_takeover_cmd(crate::probe_logic::TakeoverCmd::Rebase);
        }
    }
}

/// The page's changes since the last call into the settings (and so the file).
pub(crate) fn apply() {
    let (v, ver) = ms::snapshot();
    if SEEN.swap(ver, Relaxed) == ver {
        return;
    }
    let places = v.on(ms::STORY_SWAP_PLACES);
    if places != settings::swap_places() {
        settings::set_swap_places(places);
        super::log(&format!("menu: swap places {}", if places { "on" } else { "off" }));
    }
    sync_clean_story_npc(v.on(ms::STORY_CLEAN_NPC));
    for (lead, i) in [ms::STORY_LUCIA_MOVES, ms::STORY_JASON_MOVES].into_iter().enumerate() {
        let m = v.get(i).round().clamp(0.0, 2.0) as u8;
        if m != settings::moves(lead) {
            settings::set_moves(lead, m);
            super::log(&format!("menu: {} moves {}", if lead == 0 { "Lucia" } else { "Jason" }, ["own", "other", "theirs"][m as usize]));
        }
    }
}
