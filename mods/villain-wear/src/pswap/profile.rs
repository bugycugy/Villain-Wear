//! Per-(lead, character) wardrobe profiles (ported from Protagonist Swap 3.1.1 `profile.rs`, Sweet-Victory,
//! GPL-3.0-or-later): what one lead wore and had saved while playing as one character, kept so that switching
//! away and back gives it back cleanly within the same save / playthrough.
//!
//! A profile holds, from the game's outfit registry (`registry`), the lead's `BASE` slot (body, hair), the two
//! current outfit names and their slots, and every player-owned saved-outfit slot (`flag == 0`, `A == SAVED_TAG`).
//! One text file per `(lead, character)` in `villain-wear-swap-profiles/` under Villain Wear's data directory.
//!
//! Pure data and filesystem I/O only: no game routines are called here. The live game side is in `registry.rs`
//! and `wears.rs`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub(crate) use super::registry::{ARMOUR_SLOT, BASE_NAME, Pieces, SAVED_TAG, TRANSIENT_SLOT, carry_slot, split_pieces as split, without_slot};

const VERSION: u32 = 1;
const PROFILE_DIR: &str = "villain-wear-swap-profiles";

/// One named slot of a lead's registry record, as kept in a profile.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct SavedSlot {
    pub name: u32,
    pub a: u32,
    pub b: u32,
    pub pieces: Pieces,
}

/// What one lead wore and had saved while playing as one character.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Profile {
    /// `"lucia"` or `"jason"`.
    pub lead: String,
    /// Character id (`"vicki"`, `"lucia"` for Lucia herself, or 16-hex model key for a custom person).
    pub character: String,
    /// The two current outfit names (record `+0x20`, `+0x24`).
    pub current: [u32; 2],
    /// `BASE`, the current slots, and the saved outfits, each once.
    pub slots: Vec<SavedSlot>,
    /// Registry fingerprint when the session it was kept in started (`0` = unknown).
    pub save: u64,
    /// Session counter in which it was kept (memory only; `0` when loaded from disk).
    pub session: u64,
    /// Playthrough family id (`0` = unknown), recognised across save+load via `chain.txt`.
    pub family: u64,
}

impl Profile {
    pub(crate) fn slot(&self, name: u32) -> Option<&SavedSlot> {
        self.slots.iter().find(|s| s.name == name)
    }

    pub(crate) fn base(&self) -> Option<&SavedSlot> {
        self.slot(BASE_NAME)
    }

    /// The saved outfits of the wardrobe (`A == SAVED_TAG`), excluding `BASE`.
    pub(crate) fn saved(&self) -> impl Iterator<Item = &SavedSlot> {
        self.slots.iter().filter(|s| s.a == SAVED_TAG && s.name != BASE_NAME)
    }

    /// Adds a slot, or replaces the existing slot with the same name.
    pub(crate) fn put(&mut self, slot: SavedSlot) {
        match self.slots.iter_mut().find(|s| s.name == slot.name) {
            Some(there) => *there = slot,
            None => self.slots.push(slot),
        }
    }

    /// Serializes the profile into text format (compatible with Protagonist Swap 3.1.1).
    pub(crate) fn to_text(&self) -> String {
        let mut t = String::new();
        t.push_str("; Villain Wear / Protagonist Swap wardrobe profile: what this lead wore and had saved as this character.\r\n");
        t.push_str("; Written by the mod at a character switch. slot = name A B | component:variant ...\r\n");
        t.push_str(&format!("version = {VERSION}\r\nlead = {}\r\ncharacter = {}\r\n", self.lead, self.character));
        t.push_str(&format!("current = {:08x} {:08x}\r\n", self.current[0], self.current[1]));
        t.push_str(&format!("save = {:016x}\r\n", self.save));
        t.push_str(&format!("family = {:016x}\r\n", self.family));
        for s in &self.slots {
            let pieces: Vec<String> = s.pieces.iter().map(|(c, v)| format!("{c:08x}:{v:08x}")).collect();
            t.push_str(&format!("slot = {:08x} {:08x} {:08x} | {}\r\n", s.name, s.a, s.b, pieces.join(" ")));
        }
        t
    }

    /// Parses a profile from text; `None` if version mismatches or required fields are missing.
    /// Malformed `slot` lines are skipped.
    pub(crate) fn from_text(text: &str) -> Option<Profile> {
        let mut p = Profile::default();
        let (mut version, mut current) = (None, None);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "version" => version = v.parse::<u32>().ok(),
                "lead" => p.lead = v.to_ascii_lowercase(),
                "character" => p.character = v.to_ascii_lowercase(),
                "current" => {
                    let w: Vec<u32> = v.split_whitespace().filter_map(hex).collect();
                    if w.len() == 2 {
                        current = Some([w[0], w[1]]);
                    }
                }
                "save" => p.save = u64::from_str_radix(v.strip_prefix("0x").unwrap_or(v), 16).unwrap_or(0),
                "family" => p.family = u64::from_str_radix(v.strip_prefix("0x").unwrap_or(v), 16).unwrap_or(0),
                "slot" => {
                    if let Some(slot) = slot_line(v) {
                        p.put(slot);
                    }
                }
                _ => {}
            }
        }
        if version != Some(VERSION) || p.lead.is_empty() || p.character.is_empty() {
            return None;
        }
        p.current = current?;
        Some(p)
    }
}

fn hex(w: &str) -> Option<u32> {
    let w = w.trim();
    let w = w.strip_prefix("0x").or_else(|| w.strip_prefix("0X")).unwrap_or(w);
    if w.is_empty() || w.len() > 8 {
        return None;
    }
    u32::from_str_radix(w, 16).ok()
}

/// `name A B | c:v c:v ...`; `None` if malformed.
fn slot_line(v: &str) -> Option<SavedSlot> {
    let (head, list) = v.split_once('|').unwrap_or((v, ""));
    let w: Vec<&str> = head.split_whitespace().collect();
    if w.len() != 3 {
        return None;
    }
    let (name, a, b) = (hex(w[0])?, hex(w[1])?, hex(w[2])?);
    if name == 0 {
        return None;
    }
    let mut pieces = Pieces::new();
    for pair in list.split_whitespace() {
        let (c, v) = pair.split_once(':')?;
        pieces.push((hex(c)?, hex(v)?));
    }
    if pieces.len() > 255 {
        return None;
    }
    Some(SavedSlot { name, a, b, pieces })
}

/// Sanitized profile filename for `(lead, character)`: ASCII alphanumerics, `_`, `-` only.
pub(crate) fn file_name(lead: &str, character: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c.to_ascii_lowercase() } else { '_' })
            .collect()
    };
    format!("{}-{}.txt", clean(lead), clean(character))
}

/// Live state of a registry slot for `may_write`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SlotNow {
    /// Name flag (`0x2772710`): `0` = player-owned, non-zero = scripted/mission outfit.
    pub flag: u8,
    pub a: u32,
    pub b: u32,
    pub pieces: usize,
}

/// Snapshot of a slot as it stood when the session started (protects the game's built-in presets).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PresetNote {
    pub name: u32,
    pub flag: u8,
    pub a: u32,
    pub b: u32,
    pub pieces: usize,
}

/// Decides whether the mod may write or clear slot `name`:
/// - `BASE` is always allowed.
/// - Scripted slots (`now.flag != 0`) are never allowed.
/// - Non-scripted `current` slots are allowed.
/// - Player-owned saved outfit slots (`now.a == SAVED_TAG`) are allowed.
/// - Empty player-owned slots becoming a saved outfit (`a_after == SAVED_TAG`) are allowed unless they held a
///   non-saved game preset when the session started.
pub(crate) fn may_write(
    name: u32,
    current: &[u32],
    now: &SlotNow,
    a_after: u32,
    preset: Option<&PresetNote>,
) -> Result<&'static str, &'static str> {
    if name == BASE_NAME {
        return Ok("BASE");
    }
    if now.flag != 0 {
        return Err("a scripted outfit");
    }
    if current.contains(&name) {
        return Ok("the current outfit");
    }
    if now.a == SAVED_TAG {
        return Ok("a saved outfit");
    }
    let held_preset = preset.is_some_and(|p| p.a != SAVED_TAG && p.pieces > 0);
    if a_after == SAVED_TAG && now.pieces == 0 && !held_preset {
        return Ok("a free slot, now a saved outfit");
    }
    if held_preset {
        return Err("held one of the game's own outfits when the session started");
    }
    Err("not a saved outfit")
}

/// Total slot count and scripted slot count for logging.
pub(crate) fn presets_counts(notes: &[PresetNote]) -> (usize, usize) {
    (notes.len(), notes.iter().filter(|n| n.flag != 0).count())
}

// ---- In-memory store + background persistence ----

static KNOWN: Mutex<Vec<Profile>> = Mutex::new(Vec::new());
static WRITES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static LOADED: Mutex<bool> = Mutex::new(false);
static SESSION: Mutex<(u64, u64)> = Mutex::new((1, 0));

/// Playthrough chain: `(family, fingerprint)` pairs seen while playing.
static CHAIN: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static CHAIN_DIRTY: AtomicBool = AtomicBool::new(false);
static FAMILY: Mutex<u64> = Mutex::new(0);
const CHAIN_KEEP: usize = 400;

/// Starts a new session (on save load / `create_entered`): increments session counter and clears session fingerprint
/// and playthrough family until `note_presets` reads the loaded registry.
pub(crate) fn new_session() {
    if let Ok(mut s) = SESSION.lock() {
        *s = (s.0 + 1, 0);
    }
    if let Ok(mut f) = FAMILY.lock() {
        *f = 0;
    }
}

/// Records the starting registry fingerprint of the current session.
pub(crate) fn set_fingerprint(fp: u64) {
    if let Ok(mut s) = SESSION.lock() {
        s.1 = fp;
    }
}

/// Current `(session_id, start_fingerprint)`.
pub(crate) fn session() -> (u64, u64) {
    SESSION.lock().map(|s| *s).unwrap_or((0, 0))
}

/// Current playthrough family id (`0` until `start_family` runs after load).
pub(crate) fn family() -> u64 {
    FAMILY.lock().map(|f| *f).unwrap_or(0)
}

/// FNV-1a 64-bit fingerprint of registry slots (`name`, `a`, `b`, `pieces`); never returns `0`.
pub(crate) fn fingerprint<'a>(slots: impl Iterator<Item = (u32, u32, u32, &'a [(u32, u32)])>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |w: u32| {
        for b in w.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (name, a, b, pieces) in slots {
        eat(name);
        eat(a);
        eat(b);
        eat(pieces.len() as u32);
        for (c, v) in pieces {
            eat(*c);
            eat(*v);
        }
    }
    h.max(1)
}

/// Playthrough recognition fingerprint: all slots except `BASE` and the active `current` slots.
pub(crate) fn chain_fingerprint<'a>(
    slots: impl Iterator<Item = (u32, u32, u32, &'a [(u32, u32)])>,
    current: &[u32],
) -> u64 {
    fingerprint(slots.filter(|s| s.0 != BASE_NAME && !current.contains(&s.0)))
}

fn usable_with_family(p: &Profile, now: (u64, u64), cur_family: u64) -> bool {
    (p.session != 0 && p.session == now.0)
        || (p.save != 0 && p.save == now.1)
        || (p.family != 0 && cur_family != 0 && p.family == cur_family)
}

/// Whether `p` may be restored in session `now` (same in-memory session, same starting save fingerprint, or same
/// recognised playthrough family).
pub(crate) fn usable(p: &Profile, now: (u64, u64)) -> bool {
    usable_with_family(p, now, family())
}

/// At session start: looks up `fp` in the saved chain to continue its playthrough family, or starts a new family
/// named `fp`. Returns `(family, matched_existing)`.
pub(crate) fn start_family(fp: u64) -> (u64, bool) {
    let found = CHAIN.lock().ok().and_then(|c| c.iter().rev().find(|x| x.1 == fp).map(|x| x.0));
    let fam = found.unwrap_or(fp);
    if let Ok(mut f) = FAMILY.lock() {
        *f = fam;
    }
    let _ = seen(fp);
    (fam, found.is_some())
}

/// Notes registry fingerprint `fp` in the current playthrough's chain (`true` if newly added).
pub(crate) fn seen(fp: u64) -> bool {
    let fam = family();
    if fam == 0 || fp == 0 {
        return false;
    }
    let Ok(mut c) = CHAIN.lock() else { return false };
    if c.iter().any(|x| *x == (fam, fp)) {
        return false;
    }
    c.push((fam, fp));
    let n = c.iter().filter(|x| x.0 == fam).count();
    if n > CHAIN_KEEP {
        if let Some(i) = c.iter().position(|x| x.0 == fam) {
            c.remove(i);
        }
    }
    CHAIN_DIRTY.store(true, Relaxed);
    true
}

fn chain_text() -> String {
    let mut t = String::from("; Villain Wear / Protagonist Swap: save fingerprints seen while playing (family fingerprint).\r\n");
    if let Ok(c) = CHAIN.lock() {
        for (fam, fp) in c.iter() {
            t.push_str(&format!("{fam:016x} {fp:016x}\r\n"));
        }
    }
    t
}

fn chain_from_text(text: &str) -> Vec<(u64, u64)> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with(';'))
        .filter_map(|l| {
            let mut w = l.split_whitespace().map(|x| u64::from_str_radix(x, 16));
            match (w.next(), w.next()) {
                (Some(Ok(a)), Some(Ok(b))) if a != 0 && b != 0 => Some((a, b)),
                _ => None,
            }
        })
        .collect()
}

/// Profile folder: `villain-wear-swap-profiles/` inside Villain Wear's data directory (Windows & Linux).
pub(crate) fn folder() -> Option<PathBuf> {
    super::DATA_DIR
        .get()
        .map(|d| d.join(PROFILE_DIR))
        .or_else(|| crate::beside(PROFILE_DIR))
}

/// Remembers `p` in memory (tagged with current session, save fingerprint, and family) and queues it for background
/// disk persistence. Touches memory only (safe on the game thread).
pub(crate) fn remember(mut p: Profile) {
    (p.session, p.save) = session();
    p.family = family();
    let name = file_name(&p.lead, &p.character);
    let text = p.to_text();
    if let Ok(mut known) = KNOWN.lock() {
        known.retain(|k| !(k.lead == p.lead && k.character == p.character));
        known.push(p);
    }
    if let Ok(mut w) = WRITES.lock() {
        w.retain(|x| x.0 != name);
        w.push((name, text));
    }
}

/// Recalls the profile for `(lead, character)` if known and `usable` in the current session/save/playthrough.
pub(crate) fn recall(lead: &str, character: &str) -> Option<Profile> {
    let now = session();
    let cur_fam = family();
    KNOWN
        .lock()
        .ok()?
        .iter()
        .find(|k| k.lead == lead && k.character == character && usable_with_family(k, now, cur_fam))
        .cloned()
}

/// Whether a profile for `(lead, character)` exists on disk/memory from another save (not usable here).
pub(crate) fn other_save(lead: &str, character: &str) -> bool {
    let now = session();
    let cur_fam = family();
    KNOWN
        .lock()
        .is_ok_and(|k| k.iter().any(|k| k.lead == lead && k.character == character && !usable_with_family(k, now, cur_fam)))
}

/// Whether existing profile files have been loaded from disk into memory.
pub(crate) fn loaded() -> bool {
    LOADED.lock().map(|l| *l).unwrap_or(false)
}

/// Loads all valid `.txt` profile files from `dir` (skipping `chain.txt`). Returns `(loaded, unreadable_names)`.
pub(crate) fn load_dir(dir: &Path) -> (Vec<Profile>, Vec<String>) {
    let (mut out, mut bad) = (Vec::new(), Vec::new());
    let Ok(list) = std::fs::read_dir(dir) else { return (out, bad) };
    for e in list.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("txt") {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("chain.txt")) {
            continue;
        }
        match std::fs::read_to_string(&path).ok().and_then(|t| Profile::from_text(&t)) {
            Some(p) => out.push(p),
            None => bad.push(path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        }
    }
    (out, bad)
}

/// Atomically writes `text` to `dir/name`: writes `<name>.new`, copies existing to `<name>.bak`, then renames.
pub(crate) fn write_file(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.new"));
    std::fs::write(&tmp, text)?;
    if path.exists() {
        let _ = std::fs::copy(&path, dir.join(format!("{name}.bak")));
    }
    std::fs::rename(&tmp, &path)
}

/// Called once per second on `pswap-reload`: loads profiles + `chain.txt` once, then flushes dirty chain and queued
/// profile writes without holding locks across disk I/O.
pub(crate) fn worker_tick() {
    let Some(dir) = folder() else { return };
    let first = LOADED.lock().map(|mut l| !std::mem::replace(&mut *l, true)).unwrap_or(false);
    if first {
        let (found, bad) = load_dir(&dir);
        let n = found.len();
        if let Ok(mut known) = KNOWN.lock() {
            for p in found {
                if !known.iter().any(|k| k.lead == p.lead && k.character == p.character) {
                    known.push(p);
                }
            }
        }
        if n > 0 || !bad.is_empty() {
            super::log(&format!(
                "profile: {n} profile files read from {}{}",
                dir.display(),
                if bad.is_empty() { String::new() } else { format!("; not read: {}", bad.join(", ")) }
            ));
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("chain.txt")) {
            let old = chain_from_text(&text);
            let n = old.len();
            if let Ok(mut c) = CHAIN.lock() {
                let mut all = old;
                all.extend(c.drain(..));
                *c = all;
            }
            super::log(&format!("profile: {n} save fingerprints read from chain.txt"));
        }
    }
    if CHAIN_DIRTY.swap(false, Relaxed) {
        let text = chain_text();
        if let Err(e) = write_file(&dir, "chain.txt", &text) {
            super::log(&format!("profile: chain.txt could NOT be written ({e})"));
            CHAIN_DIRTY.store(true, Relaxed);
        }
    }
    let queued = WRITES.lock().map(|mut w| std::mem::take(&mut *w)).unwrap_or_default();
    for (name, text) in queued {
        match write_file(&dir, &name, &text) {
            Ok(()) => super::log(&format!("profile: {name} written")),
            Err(e) => super::log(&format!("profile: {name} could NOT be written ({e})")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests that touch the module's global SESSION / FAMILY / CHAIN / KNOWN / WRITES statics.
    static STATE_TEST: Mutex<()> = Mutex::new(());

    fn sample() -> Profile {
        Profile {
            lead: "lucia".into(),
            character: "vicki".into(),
            current: [0x9d26_590d, 0x9d26_590d],
            slots: vec![
                SavedSlot { name: BASE_NAME, a: 0, b: 0, pieces: vec![(0xc370_5dc9, 0x44e2_1c90), (0x614a_8cef, 0x44e2_1c90)] },
                SavedSlot { name: 0x9d26_590d, a: 0, b: 0, pieces: vec![(0x6539_db49, 0)] },
                SavedSlot { name: 0xe251_a9c6, a: SAVED_TAG, b: 0, pieces: vec![(0xdc09_f658, 0x1e2f_0834), (0x0739_3e68, 0x44e2_1c90)] },
                SavedSlot { name: 0xfd37_5f91, a: SAVED_TAG, b: 1, pieces: vec![] },
            ],
            save: 0,
            session: 0,
            family: 0,
        }
    }

    #[test]
    fn profile_round_trips_and_rejects_malformed() {
        let mut p = sample();
        p.save = 0x1122_3344_5566_7788;
        p.family = 0x1234_5678_9abc_def0;
        let text = p.to_text();
        assert!(text.contains("slot = 3db5f65a 00000000 00000000 | c3705dc9:44e21c90 614a8cef:44e21c90\r\n"));
        assert!(text.contains("slot = fd375f91 cbe62f7c 00000001 | \r\n"));
        assert_eq!(Profile::from_text(&text), Some(p.clone()));
        let typed = text.replace("\r\n", "\n").replace("e251a9c6", "0xE251A9C6");
        assert_eq!(Profile::from_text(&typed), Some(p));

        assert_eq!(Profile::from_text(""), None);
        let good = sample().to_text();
        assert_eq!(Profile::from_text(&good.replace("version = 1", "version = 2")), None);
        assert_eq!(Profile::from_text(&good.replace("lead = lucia\r\n", "")), None);
        assert_eq!(Profile::from_text(&good.replace("current = 9d26590d 9d26590d", "current = 9d26590d")), None);
        let one_bad = good.replace("dc09f658:1e2f0834", "dc09f658-1e2f0834");
        let parsed = Profile::from_text(&one_bad).unwrap();
        assert_eq!(parsed.slots.len(), 3);
        assert!(parsed.slot(0xe251_a9c6).is_none());
        assert!(Profile::from_text(&good.replace("614a8cef:44e21c90", "614a8cef0:44e21c90")).unwrap().base().is_none());
    }

    #[test]
    fn may_write_enforces_preset_and_scripted_guards() {
        let cur = [0x9d26_590d, 0x9d26_590d];
        let own = |a: u32, pieces: usize| SlotNow { flag: 0, a, b: 0, pieces };
        let scripted = SlotNow { flag: 1, a: 0, b: 0, pieces: 3 };
        assert!(may_write(BASE_NAME, &cur, &scripted, 0, None).is_ok());
        assert!(may_write(0x89db_5aec, &cur, &scripted, SAVED_TAG, None).is_err());
        assert!(may_write(0x89db_5aec, &[0x89db_5aec], &scripted, 0, None).is_err());
        assert!(may_write(0x9d26_590d, &cur, &own(0, 6), 0, None).is_ok());
        assert!(may_write(0xe251_a9c6, &cur, &own(SAVED_TAG, 6), 0, None).is_ok());
        assert!(may_write(0xe251_a9c6, &cur, &own(SAVED_TAG, 6), SAVED_TAG, None).is_ok());
        assert!(may_write(0xfefd_631d, &cur, &own(0, 0), SAVED_TAG, None).is_ok());

        let preset = PresetNote { name: 0xfefd_631d, flag: 0, a: 0, b: 0, pieces: 5 };
        assert!(may_write(0xfefd_631d, &cur, &own(0, 0), SAVED_TAG, Some(&preset)).is_err());
        let was_saved = PresetNote { a: SAVED_TAG, ..preset };
        assert!(may_write(0xfefd_631d, &cur, &own(0, 0), SAVED_TAG, Some(&was_saved)).is_ok());
        assert!(may_write(0xebb9_51c3, &cur, &own(0, 4), SAVED_TAG, None).is_err());
        assert!(may_write(0xebb9_51c3, &cur, &own(0, 0), 0, None).is_err());
        assert_eq!(presets_counts(&[preset, PresetNote { flag: 1, ..preset }]), (2, 1));
    }

    #[test]
    fn chain_fingerprint_excludes_base_and_current_and_parses_chain_text() {
        let a = vec![(1u32, 2u32)];
        let b = vec![(3u32, 4u32)];
        let with = chain_fingerprint(
            [(BASE_NAME, 0, 0, a.as_slice()), (7, 0, 0, a.as_slice()), (9, SAVED_TAG, 0, a.as_slice())].into_iter(),
            &[7],
        );
        let other = chain_fingerprint(
            [(BASE_NAME, 0, 0, b.as_slice()), (7, 0, 0, b.as_slice()), (9, SAVED_TAG, 0, a.as_slice())].into_iter(),
            &[7],
        );
        assert_eq!(with, other);
        let changed = chain_fingerprint([(9, SAVED_TAG, 0, b.as_slice())].into_iter(), &[7]);
        assert_ne!(with, changed);
        assert_ne!(fingerprint(std::iter::empty()), 0);

        let t = "; head\r\n00000000000000aa 00000000000000bb\r\nzz 12\r\n0 5\r\n00000000000000aa 00000000000000cc\r\n";
        assert_eq!(chain_from_text(t), vec![(0xaa, 0xbb), (0xaa, 0xcc)]);
    }

    #[test]
    fn usable_checks_session_save_and_family_isolation() {
        let _guard = STATE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        new_session();
        let mut p = sample();
        (p.session, p.save, p.family) = (3, 0xabc, 0x777);
        assert!(usable_with_family(&p, (3, 0), 0));
        assert!(usable_with_family(&p, (4, 0xabc), 0));
        assert!(usable_with_family(&p, (4, 0x999), 0x777));
        assert!(!usable_with_family(&p, (4, 0x999), 0x888));
        assert!(!usable_with_family(&p, (4, 0), 0));

        let mut f = Profile::from_text(&p.to_text()).unwrap();
        assert_eq!((f.session, f.save, f.family), (0, 0xabc, 0x777));
        assert!(usable_with_family(&f, (1, 0xabc), 0));
        assert!(!usable_with_family(&f, (0, 0), 0));
        f.save = 0;
        f.family = 0;
        assert!(!usable_with_family(&f, (5, 0), 0));
    }

    #[test]
    fn write_file_and_load_dir_create_bak_skip_chain_and_report_bad() {
        let dir = std::env::temp_dir().join(format!("vw-pswap-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = sample();
        let name = file_name(&p.lead, &p.character);
        assert_eq!(name, "lucia-vicki.txt");
        assert_eq!(file_name("lucia", "../x y"), "lucia-___x_y.txt");

        write_file(&dir, &name, &p.to_text()).unwrap();
        let mut q = p.clone();
        q.current = [0xebb9_51c3, 0x9d26_590d];
        write_file(&dir, &name, &q.to_text()).unwrap();
        std::fs::write(dir.join("chain.txt"), "; chain\r\n00000000000000aa 00000000000000bb\r\n").unwrap();
        std::fs::write(dir.join("broken.txt"), "nothing here").unwrap();
        std::fs::write(dir.join("notes.md"), "not a profile").unwrap();

        let (found, bad) = load_dir(&dir);
        assert_eq!(found, vec![q]);
        assert_eq!(bad, vec!["broken.txt".to_string()]);
        assert_eq!(Profile::from_text(&std::fs::read_to_string(dir.join(format!("{name}.bak"))).unwrap()), Some(p));
        assert!(!dir.join(format!("{name}.new")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_recall_and_start_family_continue_playthrough() {
        let _guard = STATE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        new_session();
        set_fingerprint(0xdead_beef);
        let (fam, found) = start_family(0xcafe_0001);
        assert!(!found);
        assert_eq!(fam, 0xcafe_0001);
        assert!(seen(0xcafe_0002));
        assert!(!seen(0xcafe_0002));

        let mut p = sample();
        p.character = "test-only-recall".into();
        remember(p.clone());
        let mut q = p.clone();
        q.current = [1, 2];
        remember(q.clone());
        (q.session, q.save) = session();
        q.family = family();
        assert_eq!(recall("lucia", "test-only-recall"), Some(q.clone()));
        assert_eq!(recall("jason", "test-only-recall"), None);
        assert!(!other_save("lucia", "test-only-recall"));

        // Simulate loading a later save from the same playthrough chain.
        new_session();
        set_fingerprint(0x1111_2222);
        assert!(other_save("lucia", "test-only-recall"), "before start_family, family is 0");
        let (fam2, found2) = start_family(0xcafe_0002);
        assert!(found2 && fam2 == 0xcafe_0001);
        assert_eq!(recall("lucia", "test-only-recall"), Some(q));

        // Simulate loading an unrelated save.
        new_session();
        set_fingerprint(0x3333_4444);
        let (fam3, found3) = start_family(0xbeef_9999);
        assert!(!found3 && fam3 == 0xbeef_9999);
        assert_eq!(recall("lucia", "test-only-recall"), None);
        assert!(other_save("lucia", "test-only-recall"));
    }
}
