//! Story-body repair, live part (rules and tables: `story_body_logic.rs`). Repairs:
//! 1. Live hollow story bodies (no eyes, head, torso or legs) via absent anatomy restoration (`missing_anatomy`).
//! 2. Live mixed `both_leads` damaged rows (remnants of both leads with no anatomy) via `own_from_both` + `repair_keeps`.
//! 3. Live headless story bodies (lead's own torso & legs present, head absent) via `missing_head`.
//! 4. Live single-half bodies (torso without legs or vice versa) via `other_half`.
//! 5. Unplayed partner's stored `BASE` registry record when damaged (`both_leads`, `hollow`, or `missing_head`),
//!    confirmed by two stable reads 0.8 s apart and written transactionally with readback verification & rollback.
//!
//! Port of Modmee 0.43.7 `bed_body.inc`, `story_body.inc`, `repair_keeps.inc`, and `orig.inc` (GPL-3.0-or-later).
//! Script thread, both platforms (the natives are VISE's, as appearance.rs / coll_dress.rs).

use crate::appearance::CollStart;
use crate::preview_copy::{now_ms, partner_handle, player, H};
use crate::probe_logic as pl;
use crate::story_body_logic as sl;
use crate::vise_link::invoke;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::Mutex;

const REQUEST_OUTFIT_COLLECTION: u64 = 0xF3C8_7E2F_9F2F_F6B1;
const RELEASE_OUTFIT_COLLECTION: u64 = 0x8D7F_C247_5110_7432;
const COPY_PED_OUTFIT_TO_COLLECTION: u64 = 0xB50C_7619_AE6B_8700;
/// A look at each actor this often.
const EVERY_MS: u64 = 1_500;
/// Stored-record repair for the unplayed partner: two identical reads this far apart confirm stability.
const OTHER_CONFIRM_MS: u64 = 800;
const OTHER_MAX_READS: u8 = 4;
const OTHER_MAX_TRIES: u8 = 3;
const OTHER_EVERY_MS: u64 = 2_000;

static ON: AtomicBool = AtomicBool::new(true);
/// True while a hollow-body repair collection is being applied on the player so dress_gate leaves it untouched.
static APPLYING: AtomicBool = AtomicBool::new(false);

pub(crate) fn busy() -> bool {
    APPLYING.load(Acquire)
}

#[derive(Default)]
struct OtherRec {
    /// Pending confirmation of a damaged stored `BASE`: `(row_hash, first_seen_ms, reads)`.
    pending: Option<(u64, u64, u8)>,
    /// Store attempts performed this load (capped at `OTHER_MAX_TRIES`).
    tries: u8,
    /// Hash of a record whose repair failed/rolled back, so we do not loop on it.
    failed_hash: u64,
    next_ms: u64,
}

struct St {
    next: u64,
    episode: [sl::Episode; 2],
    /// A repair went on: the next look at that actor is its read-back.
    settling: [bool; 2],
    /// The last whole body seen on that actor, for a half that goes missing later.
    whole: [Vec<u32>; 2],
    /// The broken body of the last look at that actor (`sl::row_hash` of what is on), 0 when it was whole.
    seen: [u64; 2],
    loading: Option<Loading>,
    /// Unplayed-partner stored `BASE` repair state, indexed by lead (`0` Lucia, `1` Jason).
    other: [OtherRec; 2],
}

/// A repair whose files are asked for: a piece put on without them is left off by the title, and it does not say so.
struct Loading {
    h: H,
    slot: usize,
    coll: u32,
    key: (u64, u64),
    since: u64,
    /// The pieces worn when it was asked for (`sl::row_hash`): anything else worn by then, and it is dropped.
    worn: u64,
}
static ST: Mutex<Option<St>> = Mutex::new(None);

/// Start-up, with the render config's text.
pub fn configure(cfg: &str) {
    let on = sl::repair_enabled(cfg);
    ON.store(on, Release);
    crate::log(if on { "story body: repair on (story_body_repair = off to disable)" } else { "story body: repair off (story_body_repair = off)" });
}

/// Save-load teardown: resets per-episode state, stored-record repair state, and poll timer.
pub fn on_save_load() {
    if let Ok(mut g) = ST.lock() {
        if let Some(st) = g.as_mut() {
            st.next = 0;
            st.episode = Default::default();
            st.settling = [false; 2];
            st.whole = Default::default();
            st.seen = [0; 2];
            st.loading = None; // the title drops its collections with the save
            st.other = Default::default();
        }
    }
}

fn release(c: u32) {
    if pl::coll_valid(c) {
        let _ = invoke(RELEASE_OUTFIT_COLLECTION, &[u64::from(c)]);
    }
}

/// The actor's worn (item, variant) pairs.
fn read(h: H) -> Option<Vec<(u32, u32)>> {
    let c = invoke(REQUEST_OUTFIT_COLLECTION, &[]).map(|r| r[0] as u32).filter(|c| pl::coll_valid(*c))?;
    let ok = invoke(COPY_PED_OUTFIT_TO_COLLECTION, &[h.0, h.1, u64::from(c)]).is_some_and(|r| (r[0] & 1) != 0);
    let pairs = if ok { crate::coll_dress::coll_items(c) } else { None };
    release(c);
    pairs.filter(|p| !p.is_empty())
}

/// The (item, slot) list of what the actor wears, from memory.
fn worn_slots(h: H) -> Vec<(u32, u32)> {
    let base = crate::preview_copy::base();
    let ped = crate::preview_copy::ped_ptr(base, h, 0);
    if ped == 0 {
        return Vec::new();
    }
    let m = &crate::live::ProcMem;
    pl::read_ped(m, base, ped).meta.and_then(|meta| pl::read_worn(m, meta).ok()).map(|(w, _)| w.iter().map(|w| (w.item, w.cat)).collect()).unwrap_or_default()
}

/// Story-lead identity `(CHAR_*, lead_index)` of live ped `h` from its model key, or `None` for NPC models.
fn actor_lead(h: H) -> Option<(u32, usize)> {
    let base = crate::preview_copy::base();
    let ped = crate::preview_copy::ped_ptr(base, h, 0);
    let model = if ped != 0 {
        pl::read_ped(&crate::live::ProcMem, base, ped).model_key.unwrap_or(0)
    } else {
        crate::target::model_of(h)
    };
    match model {
        cac_core::LUCIA_KEY => Some((sl::CHAR_LUCIA, 0)),
        cac_core::JASON_KEY => Some((sl::CHAR_JASON, 1)),
        _ => None,
    }
}

/// True when lead `lead_idx` is intentionally swapped to another character via Protagonist Swap.
fn lead_intentionally_swapped(lead_idx: usize) -> bool {
    crate::pswap::wears::lead_wears_other(lead_idx)
        || (crate::pswap::settings::character(lead_idx).key != 0 && !crate::pswap::settings::restore())
}

/// Reads stored `BASE` pieces for lead `who` from the outfit registry (memory reads only).
fn stored_base(who: u32) -> Option<Vec<(u32, u32)>> {
    let (_, slots) = crate::pswap::registry::slots(who)?;
    slots.into_iter().find(|s| s.name == crate::pswap::registry::BASE_NAME)?.pieces
}

/// Applies Modmee 0.43.7 `repair_keeps::with_his_own` (Jason's beard/beard dye/tattoos, Lucia's tattoos; strips
/// fresh-game stubble and foreign/donor pieces) onto a repaired stock outfit `want`.
pub(crate) fn apply_repair_keeps(who: u32, worn: &[(u32, u32)], want: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let slot_fn = |i: u32| sl::part_slot(i).or_else(|| pl::known_slot(i)).or_else(|| crate::pswap::registry::slot_of(i));
    let saved_raw = stored_base(who).unwrap_or_default();
    let valid_saved: &[(u32, u32)] = if sl::own_with(who, &saved_raw, &slot_fn) { &saved_raw } else { &[] };
    apply_repair_keeps_with(who, worn, valid_saved, want, &slot_fn)
}

fn apply_repair_keeps_with(
    who: u32,
    worn: &[(u32, u32)],
    saved: &[(u32, u32)],
    want: &[(u32, u32)],
    slot_fn: &dyn Fn(u32) -> Option<u32>,
) -> Vec<(u32, u32)> {
    let lead_idx = usize::from(who == sl::CHAR_JASON);
    let kind_of = |i: u32| {
        let cat = crate::catalog_category(i);
        sl::repair_keeps::kind_for_slot_and_cat(slot_fn(i), cat.as_deref())
    };
    let is_shop = |i: u32| crate::player_wear::in_catalog(i);
    let is_donor = |i: u32| {
        !crate::face_swap::is_active_face_item(lead_idx, i)
            && !crate::body_mesh::is_active_body_item(lead_idx, i)
            && sl::anothers_body(
                who,
                &crate::body_mesh::beneath_ids(lead_idx, &crate::face_swap::beneath_ids(lead_idx, &[i])),
                &|_| false,
            )
    };
    let kept = sl::repair_keeps::with_his_own(who, worn, saved, want, slot_fn, &kind_of, &is_shop, &is_donor);
    if kept.worn > 0 || kept.saved > 0 {
        crate::log(&format!(
            "story body: repair_keeps preserved {} worn / {} saved beard/tattoo pieces ({} -> {})",
            kept.worn,
            kept.saved,
            want.len(),
            kept.row.len()
        ));
    }
    kept.row
}

enum RepairPlan {
    /// Append missing pieces (`missing_anatomy`, `missing_head`, or `other_half`) onto `row`.
    Add(Vec<(u32, u32)>),
    /// Replace `row` wholesale (e.g. `both_leads` rebuild with `repair_keeps`).
    Replace(Vec<(u32, u32)>, &'static str),
}

/// Decides how to repair an actor's live look (`None`: healthy or intentionally swapped).
fn plan_live(lead: Option<(u32, usize)>, row: &[(u32, u32)], slots: &[(u32, u32)], whole: &[u32]) -> Option<RepairPlan> {
    if row.is_empty() {
        return None;
    }
    let slot_fn = |i: u32| {
        slots
            .iter()
            .find(|s| s.0 == i && s.1 != 0)
            .map(|s| s.1)
            .or_else(|| sl::part_slot(i))
            .or_else(|| pl::known_slot(i))
            .or_else(|| crate::pswap::registry::slot_of(i))
    };
    let swapped = lead.is_some_and(|(_, idx)| lead_intentionally_swapped(idx)) || crate::data_files::external_swap();
    if !swapped {
        if let Some((who, idx)) = lead {
            let beneath_row = crate::body_mesh::beneath(idx, &crate::face_swap::beneath(idx, row));
            if sl::both_leads_with(who, &beneath_row, &slot_fn) {
                let rebuilt = sl::own_from_both_with(who, &beneath_row, &slot_fn);
                if !rebuilt.is_empty() {
                    let saved_raw = stored_base(who).unwrap_or_default();
                    let saved = crate::body_mesh::beneath(idx, &crate::face_swap::beneath(idx, &saved_raw));
                    let valid_saved: &[(u32, u32)] = if sl::own_with(who, &saved, &slot_fn) { &saved } else { &[] };
                    let mut final_row = apply_repair_keeps_with(who, &beneath_row, valid_saved, &rebuilt, &slot_fn);
                    crate::face_swap::overlay_face(idx, &mut final_row);
                    crate::body_mesh::overlay_body_mesh(idx, &mut final_row);
                    return Some(RepairPlan::Replace(final_row, "both_leads"));
                }
            }
            if let Some(who_h) = sl::who_of_with(&beneath_row, &slot_fn) {
                let add = sl::missing_anatomy_with(who_h, &beneath_row, &slot_fn);
                if !add.is_empty() {
                    return Some(RepairPlan::Add(add));
                }
            }
            let add_head = sl::missing_head_with(who, &beneath_row, &slot_fn);
            if !add_head.is_empty() {
                return Some(RepairPlan::Add(add_head));
            }
        } else {
            if let Some(who) = sl::who_of_with(row, &slot_fn) {
                let add = sl::missing_anatomy_with(who, row, &slot_fn);
                if !add.is_empty() {
                    return Some(RepairPlan::Add(add));
                }
            }
            if let Some(who) = sl::who_headless_with(row, &slot_fn) {
                let add = sl::missing_head_with(who, row, &slot_fn);
                if !add.is_empty() {
                    return Some(RepairPlan::Add(add));
                }
            }
        }
    }
    let on: Vec<u32> = slots.iter().map(|s| s.0).collect();
    let asked: Vec<u32> = row.iter().map(|p| p.0).collect();
    let half = other_half(&on, &slot_fn, &[&asked, whole])?;
    let pair = row.iter().copied().find(|p| p.0 == half).unwrap_or((half, sl::BASE));
    Some(RepairPlan::Add(vec![pair]))
}

/// `sl::missing_half` with the looks read this session behind `looks`.
pub(crate) fn other_half(items: &[u32], slot: &dyn Fn(u32) -> Option<u32>, looks: &[&[u32]]) -> Option<u32> {
    sl::missing_half(items, slot, looks).or_else(|| {
        // whose half it is, from the outfits read before
        let have = sl::lone_half(items, slot)?;
        let known = crate::pswap::wears::looks_with(have)?;
        sl::missing_half(items, slot, &known.iter().map(Vec::as_slice).collect::<Vec<_>>())
    })
}

fn check(h: H, slot: usize, st: &mut St) {
    let slots = worn_slots(h);
    let row = read(h).unwrap_or_default();
    let lead = actor_lead(h);
    let plan = plan_live(lead, &row, &slots, &st.whole[slot]);
    let broken = plan.as_ref().map(|_| row.as_slice());
    if broken.is_none() && sl::is_whole(&slots) {
        st.whole[slot] = slots.iter().map(|s| s.0).collect();
    }
    // seen twice: the first look can fall between two outfits
    let seen = broken.map_or(0, |_| sl::row_hash(&slots));
    if std::mem::replace(&mut st.seen[slot], seen) != seen {
        return;
    }
    if std::mem::take(&mut st.settling[slot]) {
        st.episode[slot].read_back(broken);
    }
    if !st.episode[slot].should_repair(broken, now_ms()) {
        return;
    }
    let Some(plan) = plan else { return };
    let who_label = if slot == 0 { "player" } else { "partner" };
    let all = match plan {
        RepairPlan::Add(add) => {
            crate::log(&sl::log_line(who_label, row.len(), &add));
            let mut all = row.clone();
            all.extend(add.iter().filter(|p| !row.contains(p)));
            all
        }
        RepairPlan::Replace(all, tag) => {
            crate::log(&format!("story body: {who_label} damaged ({tag}, {} -> {} pieces), rebuilding", row.len(), all.len()));
            all
        }
    };
    if slot == 0 {
        APPLYING.store(true, Release);
    }
    let res = crate::appearance::coll_begin(h, &all);
    if slot == 0 {
        APPLYING.store(false, Release);
    }
    match res {
        Ok(CollStart::Wait { coll, key }) => st.loading = Some(Loading { h, slot, coll, key, since: now_ms(), worn: sl::row_hash(&slots) }),
        Ok(CollStart::Done(ok)) => {
            crate::log(&format!("story body: put on without waiting for files, applied={ok}"));
            st.settling[slot] = true;
        }
        Err(why) => crate::log(&format!("story body: not put on: {why}")),
    }
}

/// Proactive inspection and transactional repair of the unplayed partner's stored `BASE` registry record.
/// Port of Modmee 0.43.7 `orig.inc` / `story_body.inc` unplayed-lead record repair (GPL-3.0-or-later).
fn other_record_tick(st: &mut St, now: u64) {
    let base = crate::preview_copy::base();
    if base == 0 || crate::script_host::save_loading(base) || crate::vise_link::cutscene_playing() || crate::data_files::external_swap() {
        return;
    }
    let played_model = pl::read_player(&crate::live::ProcMem, base).model_key.unwrap_or(0);
    let other = match played_model {
        cac_core::LUCIA_KEY => 1usize, // Jason is unplayed partner
        cac_core::JASON_KEY => 0usize, // Lucia is unplayed partner
        _ => return,
    };
    if lead_intentionally_swapped(other) {
        st.other[other].pending = None;
        return;
    }
    let rec = &mut st.other[other];
    if rec.tries >= OTHER_MAX_TRIES || now < rec.next_ms {
        return;
    }
    let who = crate::pswap::registry::LEAD_IDS[other];
    let who_name = if other == 0 { "Lucia" } else { "Jason" };
    let Some(body) = stored_base(who).filter(|b| !b.is_empty()) else {
        rec.pending = None;
        rec.next_ms = now + OTHER_EVERY_MS;
        return;
    };
    let slot_fn = |i: u32| sl::part_slot(i).or_else(|| pl::known_slot(i)).or_else(|| crate::pswap::registry::slot_of(i));
    let beneath_body = crate::body_mesh::beneath(other, &crate::face_swap::beneath(other, &body));
    let damage = if sl::both_leads_with(who, &beneath_body, &slot_fn) {
        Some("both_leads")
    } else if sl::hollow_with(who, &beneath_body, &slot_fn) {
        Some("hollow")
    } else if !sl::missing_head_with(who, &beneath_body, &slot_fn).is_empty() {
        Some("headless")
    } else {
        None
    };
    let Some(tag) = damage else {
        rec.pending = None;
        rec.next_ms = now + OTHER_EVERY_MS;
        return;
    };
    let h = sl::row_hash(&body);
    if h == rec.failed_hash {
        rec.next_ms = now + OTHER_EVERY_MS;
        return;
    }
    // Require two identical reads at least 0.8 s apart (capped at OTHER_MAX_READS) so a mid-switch transition is never touched.
    match rec.pending {
        None => {
            rec.pending = Some((h, now, 1));
            rec.next_ms = now + OTHER_CONFIRM_MS;
            return;
        }
        Some((prev_h, _, reads)) if prev_h != h => {
            if reads >= OTHER_MAX_READS {
                rec.pending = None;
                rec.next_ms = now + OTHER_EVERY_MS;
            } else {
                rec.pending = Some((h, now, reads + 1));
                rec.next_ms = now + OTHER_CONFIRM_MS;
            }
            return;
        }
        Some((_, since, _)) if now.saturating_sub(since) < OTHER_CONFIRM_MS => {
            return;
        }
        Some(_) => {
            rec.pending = None;
        }
    }
    let rebuilt_raw = match tag {
        "both_leads" => sl::own_from_both_with(who, &body, &slot_fn),
        "hollow" => sl::own_anatomy_with(who, &body, &slot_fn),
        "headless" => {
            let mut r = body.clone();
            r.extend(sl::missing_head_with(who, &body, &slot_fn));
            r
        }
        _ => Vec::new(),
    };
    let rebuilt = if rebuilt_raw.is_empty() {
        Vec::new()
    } else {
        // `body` itself is damaged, so saved is empty; preserve shop beard/beard dye/tattoos from `body`.
        apply_repair_keeps_with(who, &body, &[], &rebuilt_raw, &slot_fn)
    };
    if rebuilt.is_empty() || !sl::own_with(who, &rebuilt, &slot_fn) {
        rec.failed_hash = h;
        rec.next_ms = now + OTHER_EVERY_MS;
        return;
    }
    rec.tries += 1;
    let mut want_sorted = rebuilt.clone();
    want_sorted.sort_unstable();
    if let Err(why) = crate::pswap::registry::store(who, crate::pswap::registry::BASE_NAME, &rebuilt) {
        crate::log(&format!("story body: unplayed {who_name} stored BASE repair ({tag}) refused: {why}"));
        rec.failed_hash = h;
        rec.next_ms = now + OTHER_EVERY_MS;
        return;
    }
    let mut readback = stored_base(who).unwrap_or_default();
    readback.sort_unstable();
    if readback == want_sorted {
        crate::pswap::registry::tell_base(who);
        crate::log(&format!(
            "story body: repaired unplayed {who_name} stored BASE ({tag}, {} -> {} pieces)",
            body.len(),
            rebuilt.len()
        ));
    } else {
        let rb_res = crate::pswap::registry::store(who, crate::pswap::registry::BASE_NAME, &body);
        crate::log(&format!(
            "story body: unplayed {who_name} stored BASE readback mismatch ({} != {}), rollback={:?}",
            readback.len(),
            want_sorted.len(),
            rb_res
        ));
        rec.failed_hash = h;
    }
    rec.next_ms = now + OTHER_EVERY_MS;
}

/// The repair under way: put on once its files are in, dropped when the actor was dressed otherwise meanwhile.
/// Transient `!free` (e.g. menu/pause opened while worn items did not change) refunds the episode try.
fn load_tick(st: &mut St, now: u64, free: bool) {
    let Some(l) = st.loading.take() else { return };
    let still_same = crate::preview_copy::exists(l.h) && sl::row_hash(&worn_slots(l.h)) == l.worn;
    if !free && still_same {
        crate::appearance::coll_release(l.coll);
        st.episode[l.slot].refund_try();
        crate::log("story body: deferred while busy (clothes unchanged), try refunded");
        return;
    }
    if !still_same {
        crate::appearance::coll_release(l.coll);
        crate::log("story body: dropped, the clothes changed while its files loaded");
        return;
    }
    if l.slot == 0 {
        APPLYING.store(true, Release);
    }
    let polled = crate::appearance::coll_poll(l.h, l.coll, l.key, l.since, now);
    if l.slot == 0 {
        APPLYING.store(false, Release);
    }
    match polled {
        None => st.loading = Some(l),
        Some(r) => {
            crate::log(&format!("story body: files in after {} ms, {}", now.saturating_sub(l.since), r.err().unwrap_or_else(|| "put on".into())));
            st.settling[l.slot] = true;
            st.next = now + EVERY_MS;
        }
    }
}

/// Script thread, every tick.
pub fn tick() {
    if !ON.load(Acquire) || !crate::vise_link::attached() {
        return;
    }
    let now = now_ms();
    let Ok(mut g) = ST.try_lock() else { return };
    let st = g.get_or_insert_with(|| St {
        next: 0,
        episode: Default::default(),
        settling: [false; 2],
        whole: Default::default(),
        seen: [0; 2],
        loading: None,
        other: Default::default(),
    });
    let me = player();
    // not while the title or the menu owns the player (pause, cutscene, a menu wear in flight)
    let free = me.is_some_and(|me| crate::player_wear::blocked(me).is_none()) && !crate::player_wear::busy() && !crate::preview_copy::WANT.load(Relaxed);
    if st.loading.is_some() {
        return load_tick(st, now, free);
    }
    if free && me.is_some() {
        other_record_tick(st, now);
    }
    if now < st.next {
        return;
    }
    st.next = now + EVERY_MS;
    let Some(me) = me.filter(|_| free) else { return };
    check(me, 0, st);
    if st.loading.is_some() {
        return;
    }
    if let Some(p) = partner_handle().filter(|&p| crate::preview_copy::exists(p)) {
        check(p, 1, st);
    } else {
        st.episode[1].should_repair(None, now_ms());
    }
}
