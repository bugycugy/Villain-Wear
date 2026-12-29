//! Runtime side of the body/clothing split (`body_split_logic`): reads the title's appearance copy of a ped
//! (`_COPY_APPEARANCE_OF_PED_TO_OUTFIT_COLLECTION` 0xC4A66B60B1AB2291) next to its whole outfit and learns which
//! pieces are the body's own. Port of "port of Modmee 0.41.1 creator.inc pg_learn / pg_cls" (KLVS and Z-ROX,
//! GPL-3.0-or-later). Script thread only for the natives; `is_body` answers from any thread without blocking.
//! The played lead is read once per look change (a few seconds apart at most), other people when a feature that
//! dresses them asks (`observe`). The map is kept beside the config.

use crate::body_split_logic as bl;
use crate::preview_copy::H;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

static SPLIT: Mutex<Option<bl::Split>> = Mutex::new(None);
/// (ped key, look signature) read last, newest last.
static SEEN: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
/// Key and signature of the played lead's look as read live, last time.
static LIVE: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);
/// Least time between two reads of the played lead, and the wait after a refusal.
const EVERY_MS: u64 = 3_000;
const BACKOFF_MS: u64 = 15_000;
const SEEN_MAX: usize = 16;

/// Strips any persisted perschar dirt MetaPed `P\t<hex>\t...` rows before parsing `villain-wear-body-split.txt`
/// so existing files on disk self-heal and never classify mud/dirt items as `Role::Person`.
fn filter_split_text(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut dropped = 0usize;
    for line in text.lines() {
        let mut parts = line.split('\t');
        let is_dirt_piece = matches!(
            (parts.next(), parts.next(), parts.next(), parts.next()),
            (Some("P"), Some(hex), Some(_), None)
                if u32::from_str_radix(hex, 16)
                    .ok()
                    .is_some_and(crate::preview_copy::is_perschar_dirt_item)
        );
        if is_dirt_piece {
            dropped += 1;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, dropped)
}

fn load_split_from_text(text: &str) -> (bl::Split, usize) {
    let (cleaned, dropped) = filter_split_text(text);
    (bl::Split::from_text(&cleaned), dropped)
}

fn load_split() -> bl::Split {
    let Some(text) = crate::read_beside(bl::FILE, 512 * 1024).and_then(Result::ok) else {
        return bl::Split::default();
    };
    let (split, dropped) = load_split_from_text(&text);
    if dropped > 0 {
        let _ = crate::write_beside_atomic(bl::FILE, &split.to_text());
        crate::log(&format!("body_split: stripped {dropped} perschar dirt entries from {}", bl::FILE));
    }
    split
}

/// Self-heals any runtime perschar dirt entries (e.g. Lucia's) already loaded from disk before `base + 0x0AB569F8`
/// was populated at startup.
pub(crate) fn purge_dirt_entries() {
    let Some((dropped, text)) = with(|s| {
        let raw = s.to_text();
        let (cleaned, dropped) = filter_split_text(&raw);
        if dropped > 0 {
            *s = bl::Split::from_text(&cleaned);
            Some((dropped, s.to_text()))
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };
    let _ = crate::write_beside_atomic(bl::FILE, &text);
    crate::log(&format!("body_split: purged {dropped} runtime perschar dirt entries from {}", bl::FILE));
}

/// Startup (`startup::configure_features`): loads `SPLIT` once so `is_body()` on the frame thread avoids synchronous disk I/O.
pub fn init() {
    if SPLIT.lock().is_ok_and(|g| g.is_some()) {
        return;
    }
    let split = load_split();
    if let Ok(mut g) = SPLIT.lock() {
        g.get_or_insert(split);
    }
}

fn with<R>(f: impl FnOnce(&mut bl::Split) -> R) -> Option<R> {
    let mut g = SPLIT.try_lock().ok()?;
    let s = g.get_or_insert_with(load_split);
    Some(f(s))
}

/// Any thread: the learnt answer for "this piece is the body's own" (false while unknown, locked, or a perschar dirt item).
pub fn is_body(item: u32) -> bool {
    if crate::preview_copy::is_perschar_dirt_item(item) {
        return false;
    }
    bl::forced_body(item) || with(|s| s.is_body(item, crate::people_slots::learned_slot(item))).unwrap_or(false)
}

fn filter_non_dirt(items: impl IntoIterator<Item = u32>) -> Vec<u32> {
    items.into_iter().filter(|&i| !crate::preview_copy::is_perschar_dirt_item(i)).collect()
}

/// Script thread: learns from a ped whose whole-outfit pairs the caller has just read. Once per ped per look change.
pub fn observe(ped: H, worn: &[(u32, u32)]) {
    let items = filter_non_dirt(worn.iter().map(|p| p.0));
    let key = ped.0 ^ ped.1.rotate_left(32);
    let sig = bl::signature(&items);
    if let Ok(mut seen) = SEEN.lock() {
        if seen.iter().any(|&(k, s)| k == key && s == sig) {
            return;
        }
        seen.retain(|&(k, _)| k != key);
        if seen.len() >= SEEN_MAX {
            seen.remove(0);
        }
        seen.push((key, sig));
    }
    let appearance = match crate::player_wear::capture_appearance(ped) {
        Ok(a) => filter_non_dirt(a.iter().map(|p| p.0)),
        Err(e) => {
            crate::log(&format!("body_split: {e}"));
            NEXT.store(crate::preview_copy::now_ms() + BACKOFF_MS, Relaxed);
            return;
        }
    };
    let changed = with(|s| {
        let n = s.learn(&appearance, &items, &|i| crate::people_slots::learned_slot(i));
        (n, s.len(), s.take_dirty().then(|| s.to_text()))
    });
    if let Some((n, total, text)) = changed {
        if let Some(t) = text {
            let _ = crate::write_beside_atomic(bl::FILE, &t);
        }
        if n > 0 {
            crate::log(&format!("body_split: learnt {n} pieces (appearance {}, worn {}, known {total})", appearance.len(), items.len()));
        }
    }
}

/// Another look was picked: the player is read again, also when they wear what they wore at the last reading.
pub fn read_again() {
    LIVE.store(0, Relaxed);
}

/// Script thread, every tick: the played lead's look, once per change.
pub fn tick() {
    let now = crate::preview_copy::now_ms();
    if now < NEXT.load(Relaxed) || crate::preview_copy::WANT.load(Relaxed) || crate::player_wear::busy() {
        return;
    }
    NEXT.store(now + EVERY_MS, Relaxed);
    let Some(me) = crate::preview_copy::player() else { return };
    if crate::player_wear::blocked(me).is_some() {
        return;
    }
    let Some(live) = crate::player_wear::live_worn_items() else { return };
    let sig = bl::signature(&live) ^ me.0.rotate_left(7) ^ me.1;
    if LIVE.swap(sig, Relaxed) == sig {
        return;
    }
    if let Ok(pairs) = crate::player_wear::capture(me) {
        if !pairs.is_empty() {
            observe(me, &pairs);
            crate::pswap::wears::note_swapped_look(&pairs);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perschar_dirt_hash_is_never_loaded_learned_or_returned_as_body() {
        const STAGE4_DIRT: u32 = 0x1854_a29a;
        const BODY_A: u32 = 0x0000_1001;
        const BODY_B: u32 = 0x0000_1002;
        const BODY_C: u32 = 0x0000_1003;

        // 1. Existing file on disk containing a Stage 4 dirt item marked `b` is self-healed on load.
        let disk_text = format!(
            "# header\nP\t{BODY_A:08x}\tb\nP\t{STAGE4_DIRT:08x}\tb\nP\t{BODY_B:08x}\tc\n"
        );
        let (mut split, dropped) = load_split_from_text(&disk_text);
        assert_eq!(dropped, 1);
        assert!(split.is_body(BODY_A, None));
        assert!(!split.is_body(STAGE4_DIRT, None));
        assert!(!split.to_text().contains(&format!("{STAGE4_DIRT:08x}")));

        // 2. Observing/learning filters dirt items out of both appearance and worn lists.
        let app = filter_non_dirt([BODY_A, BODY_B, BODY_C, STAGE4_DIRT]);
        let worn = filter_non_dirt([BODY_A, BODY_B, BODY_C, STAGE4_DIRT, 0x0000_2001]);
        split.learn(&app, &worn, &|_| None);
        assert!(!split.is_body(STAGE4_DIRT, None));
        assert!(!split.to_text().contains(&format!("{STAGE4_DIRT:08x}")));

        // 3. `is_body` always returns false for perschar dirt items regardless of stored SPLIT state.
        {
            let mut g = SPLIT.lock().unwrap_or_else(|e| e.into_inner());
            let mut poisoned = bl::Split::from_text(&format!("P\t{STAGE4_DIRT:08x}\tb\n"));
            poisoned.learn(&[BODY_A, BODY_B, BODY_C], &[BODY_A, BODY_B, BODY_C], &|_| None);
            *g = Some(poisoned);
        }
        assert!(!is_body(STAGE4_DIRT));
        assert!(is_body(BODY_A));
    }
}
