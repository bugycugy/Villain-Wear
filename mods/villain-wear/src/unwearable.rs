//! The items the title never kept on a body (`villain-wear-capture-unwearable.tsv`, written by the testkit's card
//! capture, read here): the menu hides them and dressing leaves them out.

use std::collections::HashSet;
use std::sync::Mutex;

/// Items the title never kept on the copy for a body (the card capture's `Action::Unwearable`), from `FILE` and this run:
/// skipped by the capture and hidden by the menu.
pub(crate) static UNWEARABLE: Mutex<Option<HashSet<(u32, u64)>>> = Mutex::new(None);
pub(crate) const FILE: &str = "villain-wear-capture-unwearable.tsv";

/// `item<TAB>body` lines (hex), `#` and bad lines skipped.
pub(crate) fn parse(text: &str) -> HashSet<(u32, u64)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            let item = u32::from_str_radix(f.next()?.trim(), 16).ok()?;
            let body = u64::from_str_radix(f.next()?.trim(), 16).ok()?;
            (item != 0 && body != 0).then_some((item, body))
        })
        .collect()
}

/// Every item the title never kept on `body` (the menu hides them, dressing leaves them out). A pack item the hold
/// loads is left out of it: the capture saw it dropped because its pack was not in, which says nothing about the body
/// (run 12-20: the Fox and Apex pack shoes 07e75ff4 / 8c896b7a were stripped from every fur look before the female
/// fur swap, so Lucia went barefoot). Items covered by a bidirectional crossfit remesh for `body`'s rig are also
/// excluded so both the UI hidden list and `coll_dress::covered_for` treat them as wearable.
pub(crate) fn unwearable_on(body: u64) -> Vec<u32> {
    let _ = unwearable(0, body); // loads the file once
    let body_female = match crate::probe_logic::body_of_model(body) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    };
    let all: Vec<u32> = UNWEARABLE
        .lock()
        .map(|g| {
            g.as_ref()
                .map(|s| {
                    s.iter()
                        .filter(|(item, b)| {
                            *b == body && !body_female.is_some_and(|f| crate::add_items::has_crossfit_for(*item, f))
                        })
                        .map(|(i, _)| *i)
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let hold = crate::pack_hold::ON.load(std::sync::atomic::Ordering::Relaxed);
    crate::pack_hold_logic::still_unavailable(all, &crate::pack_hold::owners(), hold)
}

fn unwearable(item: u32, body: u64) -> bool {
    let Ok(mut g) = UNWEARABLE.lock() else { return false };
    let set = g.get_or_insert_with(|| {
        let s = match crate::read_beside(FILE, 1024 * 1024) {
            Some(Ok(t)) => parse(&t),
            _ => HashSet::new(),
        };
        if !s.is_empty() {
            crate::log(&format!("card_capture: {} items skipped as unwearable ({FILE})", s.len()));
        }
        s
    });
    set.contains(&(item, body))
}

#[cfg(feature = "testkit")]
/// Adds a pair to the set (loading the file first); false when it was already there.
pub(crate) fn remember(item: u32, body: u64) -> bool {
    let _ = unwearable(item, body);
    UNWEARABLE.lock().map(|mut g| g.get_or_insert_with(HashSet::new).insert((item, body))).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::add_items_logic::{self as al, CrossfitRig, FurKind, PlannedCrossfit};

    #[test]
    fn unwearable_on_excludes_crossfit_covered_items_for_matching_rig_only() {
        const LUCIA: u64 = crate::probe_logic::LUCIA_KEY;
        const JASON: u64 = crate::probe_logic::JASON_KEY;
        const MALE_JACKET: u32 = 0xAA01_0001;
        const FEMALE_DRESS: u32 = 0xAA02_0002;
        const STILL_BAD: u32 = 0xAA03_0003;

        {
            let mut g = UNWEARABLE.lock().unwrap();
            let set = g.get_or_insert_with(HashSet::new);
            set.insert((MALE_JACKET, LUCIA));
            set.insert((FEMALE_DRESS, JASON));
            set.insert((STILL_BAD, LUCIA));
            set.insert((STILL_BAD, JASON));
        }
        let prev = al::PLANNED_CROSSFIT.read().unwrap().clone();
        let mut next = prev.clone();
        next.push(PlannedCrossfit { item: MALE_JACKET, rig: CrossfitRig::Female, kind: FurKind::Owns });
        next.push(PlannedCrossfit { item: FEMALE_DRESS, rig: CrossfitRig::Male, kind: FurKind::Owns });
        al::set_planned_crossfit(next);

        let lucia_bad = unwearable_on(LUCIA);
        assert!(!lucia_bad.contains(&MALE_JACKET), "male jacket with Female crossfit must not be unwearable on Lucia");
        assert!(lucia_bad.contains(&STILL_BAD), "uncovered item remains unwearable on Lucia");

        let jason_bad = unwearable_on(JASON);
        assert!(!jason_bad.contains(&FEMALE_DRESS), "female dress with Male crossfit must not be unwearable on Jason");
        assert!(jason_bad.contains(&STILL_BAD), "uncovered item remains unwearable on Jason");

        // Restore global state for sibling tests
        al::set_planned_crossfit(prev);
        if let Ok(mut g) = UNWEARABLE.lock() {
            if let Some(set) = g.as_mut() {
                set.remove(&(MALE_JACKET, LUCIA));
                set.remove(&(FEMALE_DRESS, JASON));
                set.remove(&(STILL_BAD, LUCIA));
                set.remove(&(STILL_BAD, JASON));
            }
        }
    }
}
