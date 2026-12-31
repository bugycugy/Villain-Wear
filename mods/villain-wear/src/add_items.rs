//! Add items, game side (owner 12-11: "Can we not just add in a new hairstyle", then: ONE card per hairstyle for
//! either body). Pure logic and tests: add_items_logic.rs (dll/probe-pure). Evidence and live checklist:
//! findings/DN-adding-items.md, findings/DP-add-items-build.md.
//!
//! Config `add_items = off|dump|on` in villain-wear-render.txt (default off: nothing runs, nothing changes).
//! - `dump` (read-only): once per session, the first time the menu is open after loading, on the game's script thread
//!   (VISE tick): the type-0 table header, then the live records 935c3e48, 7ad2ae8e, 840d4b5a, 8f8bf2f1 (hex + decoded)
//!   and each element (0xb8, hex + decoded), compared field by field with the file values. Every read is
//!   ReadProcessMemory (`mem`): an unreadable address is a failed read, never a fault.
//! - `on`: the same dump; then, only if every check passed, each twin (`add_items_logic::parse_twins`: Beachy's mr1
//!   twin from 840d4b5a first, more rows from villain-wear-twins.tsv):
//!   - Element method (the item owns no elements, as Beachy): the rig var must be absent from the item's chain
//!     (0x3E47940); the game allocates one element (0x4D9C140) and copy-constructs it from our source (0x14544A0E0,
//!     deep copy of every list); then, under the game's item lock 0x1498D4618, record +0x10 pointer, +0x08 cap = 1,
//!     +0x0c count = 1 (count last: readers see 0 or the whole element). Readback + 0x3E47940(item, rig var).
//!   - Child-item fallback: the id free (our walk and 0x65FB0), free capacity and no index rehash (never a resize),
//!     Reserve 0x26A9E0(0, 1) then Add 0x3E4A090(0, &src) (both take the item lock themselves; we never hold it around
//!     a call: re-entrancy UNKNOWN). Readback.
//!   `add_items_added item=... method=...` or `add_items_refused why=...`; a fault turns the feature off for the
//!   session. Live twins go to `LIVE_TWINS`; the dress paths (coll_dress preview / build-ahead, player_wear Wear) call
//!   `twin_pairs`, so the item's single card dresses the twin on that body.
//! Nothing persists: the element / record lives in game memory until the game exits. At DLL unload an element twin is
//! detached again (count back to 0, the element leaked). Worn on the real player: allowed, logged once as
//! `add_items_warn` (whether a save keeps it is UNKNOWN).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::*};
use std::sync::Mutex;

use crate::add_items_logic::{self as al, Elem, IdState, LiveTwin, Method, Mode, Rec, Seen, Step, TableHdr, TwinSpec, ELEM, REC, TABLE};
use crate::live::ProcMem;
use crate::mem;
use crate::preview_copy::{now_ms, site_ok, Site};
use crate::probe_logic::{hex32, hex64, metaped_lookup, plausible, read_player, read_worn, Lookup, Mem, METAPED_TABLES};

static MODE: AtomicU8 = AtomicU8::new(0);
static DONE: AtomicBool = AtomicBool::new(false);
static FAULTED: AtomicBool = AtomicBool::new(false);
static WARNED: AtomicBool = AtomicBool::new(false);
static NEXT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_WAIT: Mutex<&'static str> = Mutex::new("");
static TWINS: Mutex<Vec<TwinSpec>> = Mutex::new(Vec::new());
/// The first element twin written (record address, element pointer) for the unload detach.
static DETACH_REC: AtomicUsize = AtomicUsize::new(0);
static DETACH_PTR: AtomicU64 = AtomicU64::new(0);

/// Twins refused for "not yet" (their or their donor's pack is not in the table) or lost from the table, by index in
/// `TWINS`; asked again when a pack comes in (`fur_after_pack`).
static PENDING_TWINS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static TWIN_RETRY: AtomicBool = AtomicBool::new(false);
/// The item table's record vector and count when the twins, garments and fur items were last built or verified.
static TABLE_SEEN_RECORDS: AtomicU64 = AtomicU64::new(0);
static TABLE_SEEN_COUNT: AtomicU32 = AtomicU32::new(0);
/// The fox feet patch is done (reset when the table is rebuilt and the stock record is the title's again).
static DONE_FOX_FEET: AtomicBool = AtomicBool::new(false);

/// Stock-record patches (fox feet, eye masks, Cat gloves): where, the title's own bytes and the bytes written.
/// Lock-free (read at DllMain DETACH). Slot is free while `addr` is 0.
struct PatchSlot {
    addr: AtomicUsize,
    old: AtomicU64,
    new: AtomicU64,
    len: AtomicU32,
}
const PATCH_SLOTS: usize = 64;
static PATCHES: [PatchSlot; PATCH_SLOTS] =
    [const { PatchSlot { addr: AtomicUsize::new(0), old: AtomicU64::new(0), new: AtomicU64::new(0), len: AtomicU32::new(0) } }; PATCH_SLOTS];

/// Writes `new` over a stock record's bytes at `addr`, keeping the title's own bytes for `unload` and reading the
/// result back (a write that did not take is undone). Err = nothing changed (or the old bytes were put back).
fn patch_stock(addr: usize, new: &[u8]) -> Result<(), &'static str> {
    if new.is_empty() || new.len() > 8 {
        return Err("patch_size");
    }
    let mut old = [0u8; 8];
    if !mem::bytes(addr, &mut old[..new.len()]) {
        return Err("patch_unreadable");
    }
    let slot = (0..PATCH_SLOTS).find(|&i| PATCHES[i].addr.load(Acquire) == addr).or_else(|| (0..PATCH_SLOTS).find(|&i| PATCHES[i].addr.load(Acquire) == 0)).ok_or("patch_slots_full")?;
    let s = &PATCHES[slot];
    let mut newb = [0u8; 8];
    newb[..new.len()].copy_from_slice(new);
    if !mem::write_bytes(addr, new) {
        return Err("patch_write_refused");
    }
    let mut back = [0u8; 8];
    if !mem::bytes(addr, &mut back[..new.len()]) || back[..new.len()] != *new {
        let _ = mem::write_bytes(addr, &old[..new.len()]);
        return Err("patch_readback_differs");
    }
    // the first record of an address keeps the title's own bytes; a later write there only updates what was written
    if s.addr.load(Acquire) != addr {
        s.old.store(u64::from_le_bytes(old), Release);
        s.len.store(new.len() as u32, Release);
        s.addr.store(addr, Release);
    }
    s.new.store(u64::from_le_bytes(newb), Release);
    Ok(())
}

/// DllMain DETACH: every patched stock record still holding what was written gets the title's own bytes back.
fn restore_stock() {
    for s in &PATCHES {
        let at = s.addr.swap(0, AcqRel);
        if at == 0 {
            continue;
        }
        let len = (s.len.load(Acquire) as usize).min(8);
        let (old, new) = (s.old.load(Acquire).to_le_bytes(), s.new.load(Acquire).to_le_bytes());
        let mut cur = [0u8; 8];
        if mem::bytes(at, &mut cur[..len]) && al::restore_due(&cur[..len], &new[..len]) {
            let _ = mem::write_bytes(at, &old[..len]);
        }
    }
}
/// Per-character colourways (findings/DX-colour-zones-live.md): the leads' book from the Fur tab, the children the
/// dress paths asked for and not added yet (parent, colourway), every id handed out this session, and whether the
/// session's dump verified the record layout (no colourway write otherwise).
static CW_BOOK: Mutex<Option<cac_core::colourway::ColourwayBook>> = Mutex::new(None);
static CW_WANTS: Mutex<Vec<(u32, cac_core::colourway::Colourway)>> = Mutex::new(Vec::new());
/// The colours suit sets give shared pieces when nothing was picked (`colourway_pairs`): Cat gloves the Cat suit body's
/// own rows (owner 12-20: tan with black pads did not match the suit), the Fox set's own feet black and white like its
/// gloves (their stock rows 90 00 06 draw a dark blue cuff). The Cat paws keep their stock rows, which match the suit.
const SET_DEFAULT_COLOURWAYS: [(u32, cac_core::colourway::Colourway); 2] = [
    (0xd33c_31b3, cac_core::colourway::Colourway { palette: 0x1a5e_6fbf, rows: [0xe9, 0xe8, 0xe8] }),
    (0x07e7_5ff4, cac_core::colourway::Colourway { palette: 0x1a5e_6fbf, rows: [0x00, 0x00, 0x06] }),
];
static CW_TAKEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static LAYOUT_OK: AtomicBool = AtomicBool::new(false);
/// Player-only eye colour: on while the player's character has an eye colour (`eye_colour`), the eye items its dress
/// paths asked a child for, and every eye child id handed out this session.
pub static EYE_ON: AtomicBool = AtomicBool::new(false);
static EYE_WANTS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static EYE_TAKEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// The body (1 male, 2 female, 0 unknown) each wanted eye parent was asked for on, for the swap below.
static EYE_BODY: Mutex<Vec<(u32, u8)>> = Mutex::new(Vec::new());
/// Cutscene eyes (owner 12-13: "eye color did not apply in cutscene"): the eye children standing, for the game's
/// add-a-piece hook (`pswap::wears::piece_added`): a piece that is the player's eye item goes into any state as its
/// child, so the title's own cutscene ped (and every re-dress the game makes) wears the colour. Lock-free.
static EYE_SWAP: [std::sync::atomic::AtomicU64; al::EYE_SWAP_SLOTS] = [const { std::sync::atomic::AtomicU64::new(0) }; al::EYE_SWAP_SLOTS];

/// The eye child to put in place of `item` in a piece a game state is given, while the player's eye colour is on.
pub fn eye_swap(item: u32) -> Option<u32> {
    if !EYE_ON.load(Relaxed) {
        return None;
    }
    let slots: [u64; al::EYE_SWAP_SLOTS] = std::array::from_fn(|i| EYE_SWAP[i].load(Relaxed));
    al::eye_swap_of(&slots, item, crate::probe_logic::PLAYER_BODY.load(Relaxed))
}
/// `head_copy`: a swapped lead wears a private copy of the head drawable of the person they play, so a sculpt never
/// reaches another ped that draws the same head (src/face_mesh.rs pauses on a shared head). On unless `head_copy = off`.
static HEAD_COPY: AtomicBool = AtomicBool::new(true);

pub fn configure_head_copy(on: bool) {
    HEAD_COPY.store(on, Relaxed);
}

/// The item of the private head copy to wear in place of head item `item`; None when `item` has no copy made and built.
pub fn head_swap(item: u32) -> Option<u32> {
    if !HEAD_COPY.load(Relaxed) {
        return None;
    }
    let live = al::LIVE_GARMENT.try_read().ok()?;
    live.iter().find(|g| g.item == item && cac_garment::headcopy::is_head_kit(&g.kit)).map(|g| g.id)
}

/// Skin-matched extension layer children waiting for `skin_tick`.
static SKIN_WANTS: Mutex<Vec<al::SkinKey>> = Mutex::new(Vec::new());
static SKIN_TAKEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Most colourway children added per tick (each is one Reserve + Add under the menu's pause).
const CW_PER_TICK: usize = 2;

const TICK_MS: u64 = 500;
const WARN_EVERY_MS: u64 = 2_000;

const S_RESERVE: Site = Site { rva: al::RVA_RESERVE, bytes: al::BYTES_RESERVE };
const S_ADD: Site = Site { rva: al::RVA_ADD, bytes: al::BYTES_ADD };
const S_LOOKUP: Site = Site { rva: al::RVA_LOOKUP, bytes: al::BYTES_LOOKUP };
const S_HAS_VAR: Site = Site { rva: al::RVA_HAS_VAR, bytes: al::BYTES_HAS_VAR };
const S_ALLOC: Site = Site { rva: al::RVA_ALLOC, bytes: al::BYTES_ALLOC };
const S_ELEM_COPY: Site = Site { rva: al::RVA_ELEM_COPY, bytes: al::BYTES_ELEM_COPY };
// the game's lock routines (as coll_dress)
const S_LOCK_ENTER: Site = Site { rva: 0x0000_4B40, bytes: [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c, 0x48] };
const S_LOCK_LEAVE: Site = Site { rva: 0x04D9_DAB0, bytes: [0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a, 0x49, 0xb8, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff] };

fn ev(name: &str, kv: &[(&str, String)]) {
    if crate::probe_live::log_running() {
        crate::probe_live::emit_ext(name, kv);
    } else {
        let t: Vec<String> = kv.iter().map(|(k, v)| format!("{k}={v}")).collect();
        crate::log(&format!("{name} {}", t.join(" ")));
    }
}

fn mode() -> Mode {
    match MODE.load(Relaxed) {
        1 => Mode::Dump,
        2 => Mode::On,
        _ => Mode::Off,
    }
}

/// From `probe_live::configure` with the render config text.
pub fn configure(cfg_text: &str) {
    let (m, warn) = al::parse_mode(cfg_text);
    if let Some(w) = warn {
        crate::log(&format!("add_items: {w}"));
    }
    MODE.store(
        match m {
            Mode::Off => 0,
            Mode::Dump => 1,
            Mode::On => 2,
        },
        Relaxed,
    );
    if m == Mode::Off {
        return;
    }
    let text = match crate::read_beside(al::TWINS_FILE, 1 << 16) {
        Some(Ok(t)) => t,
        Some(Err(e)) => {
            crate::log(&format!("add_items: {} not read ({e}); the built-in twin only", al::TWINS_FILE));
            String::new()
        }
        None => String::new(),
    };
    let (twins, warns) = al::parse_twins(&text);
    for w in warns.iter().take(10) {
        crate::log(&format!("add_items: {} {w}", al::TWINS_FILE));
    }
    crate::log(&format!("add_items: {} (findings/DP-add-items-build.md); {} twin(s), first {:08x} {} from {:08x}", m.as_str(), twins.len(), twins[0].item, twins[0].rig.as_str(), twins[0].donor));
    if let Ok(mut t) = TWINS.lock() {
        *t = twins;
    }
}

/// The real player's body (Wear dresses the player).
pub fn player_body() -> Option<cac_core::Gender> {
    match crate::probe_logic::PLAYER_BODY.load(Relaxed) {
        1 => Some(cac_core::Gender::Male),
        2 => Some(cac_core::Gender::Female),
        _ => None,
    }
}

/// The dress paths: pairs on the default variation of an item with a live twin for `body` take the twin. Logs
/// `add_items_twin_used` when something changed.
pub fn twin_pairs(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, path: &str) {
    if mode() != Mode::On {
        return;
    }
    let base = crate::preview_copy::base();
    let parent_of = |i: u32| match metaped_lookup(&ProcMem, base, al::ITEM_TYPE, i) {
        Ok(Lookup::Found(r)) => mem::u32(r + 4),
        _ => None,
    };
    let cards: Vec<u32> = pairs.iter().map(|p| p.0).collect();
    fur_pairs(pairs, body, path);
    crossfit_pairs(pairs, body, path);
    let changed = al::apply_live_twins(pairs, body, &parent_of);
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_twin_used", &[("path", path.into()), ("body", format!("{body:?}")), ("items", list.join(","))]);
    }
    colourway_pairs(pairs, &cards, body, path);
    eye_pairs(pairs, body, path);
    skin_pairs(pairs, path);
    if path == "wear" {
        head_pairs(pairs);
    }
}

/// The dress of the player (Wear): a head item with a private copy is worn as its copy.
fn head_pairs(pairs: &mut [(u32, u32)]) {
    let mut changed = Vec::new();
    for p in pairs.iter_mut() {
        if let Some(t) = head_swap(p.0) {
            changed.push(hex32(p.0));
            p.0 = t;
        }
    }
    if !changed.is_empty() {
        ev("add_items_head_copy_used", &[("path", "wear".into()), ("items", changed.join(","))]);
    }
}

/// Walks the `+0x04` parent chain of `item` in type-0 metaped to collect the first non-zero
/// `(drawable, colour, normal, h4c)` from its `DEFAULT_VAR` element (zero pack holds).
fn resolve_chain_skin(base: usize, start: u32) -> (u64, u64, u64, u64) {
    let (mut drawable, mut colour, mut normal, mut h4c) = (0u64, 0u64, 0u64, 0u64);
    let mut key = start;
    for _ in 0..8 {
        if key == 0 {
            break;
        }
        let Ok(Some((_, r, els))) = read_record(base, key) else { break };
        for e in &els {
            if let Some(el) = Elem::parse(e) {
                if el.var == al::DEFAULT_VAR {
                    if drawable == 0 && el.drawable != 0 {
                        drawable = el.drawable;
                    }
                    if colour == 0 && el.colour != 0 {
                        colour = el.colour;
                    }
                    if normal == 0 && el.normal != 0 {
                        normal = el.normal;
                    }
                    if h4c == 0 && el.h4c != 0 {
                        h4c = el.h4c;
                    }
                }
            }
        }
        if drawable != 0 && colour != 0 && normal != 0 && h4c != 0 {
            break;
        }
        key = Rec::parse(&r).map_or(0, |rec| rec.parent);
    }
    (drawable, colour, normal, h4c)
}

/// Dynamically matches registered extension layer items to the target ped's live
/// `bodylowers`/`bodyuppers` textures on any player or swapped model, and resolves virtual/override
/// extension cards onto working cloned child records.
fn skin_pairs(pairs: &mut [(u32, u32)], path: &str) {
    if !crate::addon_host::is_loaded() {
        return;
    }
    if !pairs.iter().any(|(i, _)| cac_core::addon::is_protected_item(*i)) {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 {
        return;
    }
    let mut lower_item = 0u32;
    let mut upper_item = 0u32;
    for &(i, _) in pairs.iter() {
        if lower_item != 0 && upper_item != 0 {
            break;
        }
        if let Ok(Lookup::Found(r)) = metaped_lookup(&ProcMem, base, al::ITEM_TYPE, i) {
            match mem::u32(r + 0x18) {
                Some(al::BODY_LOWERS_CAT) if lower_item == 0 => lower_item = i,
                Some(al::BODY_UPPERS_CAT) if upper_item == 0 => upper_item = i,
                _ => {}
            }
        }
    }
    let lower_skin = (lower_item != 0).then(|| resolve_chain_skin(base, lower_item)).and_then(|(d, c, n, h)| {
        (d != al::FO1_LOWER_DRAWABLE && c != 0).then_some((c, n, h))
    });
    let upper_skin = (upper_item != 0).then(|| resolve_chain_skin(base, upper_item)).and_then(|(_, c, n, h)| {
        (c != 0).then_some((c, n, h))
    });
    let live = al::LIVE_SKINS.read().map(|l| l.clone()).unwrap_or_default();
    let (changed, wants) = al::apply_skin_children(pairs, lower_skin, upper_skin, &live);
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_skin_used", &[("path", path.into()), ("items", list.join(","))]);
    }
    if !wants.is_empty() {
        if let Ok(mut w) = SKIN_WANTS.try_lock() {
            for x in wants {
                if !w.contains(&x) {
                    ev(
                        "add_items_skin_wanted",
                        &[
                            ("path", path.into()),
                            ("base", hex32(x.base)),
                            ("var", hex32(x.var)),
                            ("colour", hex64(x.colour)),
                        ],
                    );
                    w.push(x);
                }
            }
        }
    }
}

/// While a player eye colour is on: eye items take their eye child (queued for the tick when not added yet).
fn eye_pairs(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, path: &str) {
    if !EYE_ON.load(Relaxed) {
        return;
    }
    let base = crate::preview_copy::base();
    let is_eye = |i: u32| match metaped_lookup(&ProcMem, base, al::ITEM_TYPE, i) {
        Ok(Lookup::Found(r)) => mem::u32(r + 0x18) == Some(al::EYE_CATEGORY),
        _ => false,
    };
    let live = al::LIVE_EYES.read().map(|l| l.clone()).unwrap_or_default();
    let (changed, wants) = al::apply_eye_children(pairs, &is_eye, &live);
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_eye_used", &[("path", path.into()), ("items", list.join(","))]);
    }
    let fallback_code = match body {
        Some(cac_core::Gender::Male) => 1,
        Some(cac_core::Gender::Female) => 2,
        _ => 0,
    };
    if !wants.is_empty() {
        if let Ok(mut w) = EYE_WANTS.try_lock() {
            for x in wants {
                if !w.contains(&x) {
                    // Preserve intrinsic protagonist eye gender even while previewing the other lead in Models.
                    let code = match x {
                        0x9035_5d25 => 1,
                        0x9b09_8d4e => 2,
                        _ => fallback_code,
                    };
                    if let Ok(mut b) = EYE_BODY.try_lock() {
                        b.retain(|e| e.0 != x);
                        b.push((x, code));
                    }
                    ev("add_items_eye_wanted", &[("path", path.into()), ("parent", hex32(x))]);
                    w.push(x);
                }
            }
        }
    }
}

/// True while `EYE_ON` is enabled and at least one eye child item is still queued for `add_items::tick()` to create.
pub fn eye_wants_pending() -> bool {
    EYE_ON.load(Relaxed) && EYE_WANTS.try_lock().map_or(true, |w| !w.is_empty())
}

/// From the host when the Fur tab's colourway book changes (both leads; the dress paths pick the lead by body).
pub fn set_colourways(book: cac_core::colourway::ColourwayBook) {
    if let Ok(mut g) = CW_BOOK.lock() {
        if g.as_ref() != Some(&book) {
            ev("add_items_colourway_book", &[("entries", book.len().to_string()), ("lines", book.entries().map(|(l, i, c)| format!("{}:{}:{}", l.token(), hex32(i), c.decoded())).collect::<Vec<_>>().join(","))]);
            *g = Some(book);
        }
    }
}

/// One lead's colourway of one card, from the book the host last gave (`set_colourways`); for the fur strand zones.
pub fn colourway_of(lead: cac_core::colourway::Lead, item: u32) -> Option<cac_core::colourway::Colourway> {
    CW_BOOK.try_lock().ok()?.as_ref()?.get(lead, item)
}

/// Our colourway children standing in the table: (id, parent, colourway).
pub fn live_colourway_children() -> Vec<(u32, u32, cac_core::colourway::Colourway)> {
    al::LIVE_COLOURWAYS.read().map(|l| l.iter().filter_map(|c| Some((c.id?, al::base_card_of(c.parent), c.cw))).collect()).unwrap_or_default()
}

/// The saved colourways beside the DLL (`cac_core::colourway::FILE`); missing or unreadable: an empty book.
pub fn load_colourways() -> cac_core::colourway::ColourwayBook {
    use cac_core::colourway::{ColourwayBook, FILE};
    match crate::read_beside(FILE, 1 << 16) {
        Some(Ok(text)) => {
            let (b, bad) = ColourwayBook::from_lines(&text);
            crate::log(&format!("colourways: {} read ({} entries, {bad} bad lines skipped)", FILE, b.len()));
            b
        }
        Some(Err(e)) => {
            crate::log(&format!("colourways: {FILE} not read ({e})"));
            ColourwayBook::new()
        }
        None => ColourwayBook::new(),
    }
}

/// Writes the book beside the DLL (through a temporary file).
pub fn save_colourways(book: &cac_core::colourway::ColourwayBook) {
    let Some(path) = crate::beside(cac_core::colourway::FILE) else { return };
    let tmp = path.with_extension("txt.tmp");
    if let Err(e) = std::fs::write(&tmp, book.to_lines()).and_then(|_| std::fs::rename(&tmp, &path)) {
        crate::log(&format!("colourways: {} not written ({e})", cac_core::colourway::FILE));
    }
}

/// The lead's colourway children for the pairs (after the twins); children not added yet are queued for the tick and
/// the pair stays the plain item until then.
fn colourway_pairs(pairs: &mut [(u32, u32)], cards: &[u32], body: Option<cac_core::Gender>, path: &str) {
    let lead = body.and_then(cac_core::colourway::Lead::of_body);
    let book_guard = CW_BOOK.lock().unwrap_or_else(|e| e.into_inner());
    // Default the Fox feet (`07e75ff4`, the Fox set's since 44b716b29) to black/white (`1a5e6fbf:000006`, matching Fox gloves)
    // and Cat preset gloves (`d33c31b3`) to the Cat suit body's rows (`1a5e6fbf:e9e8e8`)
    // whenever no user colourway is set for the piece.
    const PAW_SHOES: u32 = 0x07e7_5ff4;
    const CAT_GLOVES: u32 = 0xd33c_31b3;
    const FOX_OR_GS: [u32; 3] = [0x4084_05aa, 0xc698_79c5, 0x73a6_2cb1];
    const CAT_SET: [u32; 2] = [0x1a63_cd8e, 0xf253_ef95];
    // a suit set's pieces wear that set's own colours: gloves and paws the Fox, Wolf and Shepherd sets share would
    // otherwise show the colours last picked on another set (owner 12-17 video)
    let set_book = lead.zip(cards.iter().find_map(|c| cac_core::mat_override::preset_for_mask(*c))).map(|(l, p)| {
        let mut b = book_guard.clone().unwrap_or_default();
        for &zi in p.zone_items {
            let c = book_guard.as_ref().and_then(|g| cac_core::mat_override::preset_piece_colourway(g, l, p, zi));
            b.set(l, zi, c);
        }
        b
    });
    let seen = set_book.as_ref().or(book_guard.as_ref());
    let need_dark_paws = lead.is_some()
        && cards.contains(&PAW_SHOES)
        && cards.iter().any(|c| FOX_OR_GS.contains(c))
        && seen.is_none_or(|b| b.get(lead.unwrap(), PAW_SHOES).is_none());
    let need_cat_gloves = lead.is_some()
        && cards.contains(&CAT_GLOVES)
        && cards.iter().any(|c| CAT_SET.contains(c))
        && seen.is_none_or(|b| b.get(lead.unwrap(), CAT_GLOVES).is_none());
    let (changed, wants) = if need_dark_paws || need_cat_gloves || set_book.is_some() {
        let mut overlay = set_book.unwrap_or_else(|| book_guard.clone().unwrap_or_default());
        drop(book_guard);
        if need_dark_paws {
            overlay.set(
                lead.unwrap(),
                PAW_SHOES,
                Some(SET_DEFAULT_COLOURWAYS[1].1),
            );
        }
        if need_cat_gloves {
            overlay.set(
                lead.unwrap(),
                CAT_GLOVES,
                Some(SET_DEFAULT_COLOURWAYS[0].1),
            );
        }
        let live_guard = al::LIVE_COLOURWAYS.read().ok();
        let live: &[al::LiveColourway] = live_guard.as_deref().map_or(&[], Vec::as_slice);
        log_cw_skips(pairs, cards, lead, &overlay, live);
        al::apply_colourways(pairs, cards, lead, &overlay, live)
    } else {
        let Some(b) = book_guard.as_ref().filter(|b| !b.is_empty()) else { return };
        let live_guard = al::LIVE_COLOURWAYS.read().ok();
        let live: &[al::LiveColourway] = live_guard.as_deref().map_or(&[], Vec::as_slice);
        log_cw_skips(pairs, cards, lead, b, live);
        let res = al::apply_colourways(pairs, cards, lead, b, live);
        drop(live_guard);
        drop(book_guard);
        res
    };
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_colourway_used", &[("path", path.into()), ("lead", lead.map_or("-", |l| l.token()).into()), ("items", list.join(","))]);
        for card in &changed {
            log_cw_applied(lead.map_or("-", |l| l.token()), *card);
        }
    }
    if !wants.is_empty() {
        if let Ok(mut w) = CW_WANTS.try_lock() {
            for x in wants {
                if !w.contains(&x) {
                    ev("add_items_colourway_wanted", &[("path", path.into()), ("parent", hex32(x.0)), ("colourway", x.1.decoded())]);
                    w.push(x);
                }
            }
        }
    }
}

/// Pairs the book colours but that stay plain this pass, once per item and reason a session in the main log.
fn log_cw_skips(pairs: &[(u32, u32)], cards: &[u32], lead: Option<cac_core::colourway::Lead>, book: &cac_core::colourway::ColourwayBook, live: &[al::LiveColourway]) {
    for (card, _, why) in al::colourway_skips(pairs, cards, lead, book, live) {
        log_cw_skip(lead.map_or("-", |l| l.token()), card, why);
    }
}

static CW_APPLIED_LOGGED: Mutex<Vec<(u32, &'static str)>> = Mutex::new(Vec::new());

/// A colourway child put on a worn piece, once per item and lead a session.
fn log_cw_applied(lead: &'static str, card: u32) {
    let first = CW_APPLIED_LOGGED.try_lock().is_ok_and(|mut l| {
        let new = !l.contains(&(card, lead));
        if new {
            l.push((card, lead));
        }
        new
    });
    if first {
        crate::log(&format!("colourways: {} {} applied (child worn)", lead, hex32(card)));
    }
}

static CW_SKIP_LOGGED: Mutex<Vec<(u32, &'static str)>> = Mutex::new(Vec::new());

fn log_cw_skip(lead: &str, card: u32, why: &'static str) {
    let first = CW_SKIP_LOGGED.try_lock().is_ok_and(|mut l| {
        let new = !l.contains(&(card, why));
        if new {
            l.push((card, why));
        }
        new
    });
    if first {
        crate::log(&format!("colourways: {} {} skipped ({why}); the plain item shows for now", lead, hex32(card)));
    }
}

/// On the game's script thread (VISE tick).
pub fn tick() {
    head_probe_tick();
    let m = mode();
    if m == Mode::Off {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) {
        return;
    }
    let now = now_ms();
    if now < NEXT_MS.load(Relaxed) {
        return;
    }
    NEXT_MS.store(now + TICK_MS, Relaxed);
    if al::LIVE_TWINS.read().is_ok_and(|l| !l.is_empty()) {
        warn_if_on_player(base, now);
    }
    let eye_active = EYE_ON.load(Relaxed);
    let cw_active = CW_WANTS.try_lock().is_ok_and(|w| !w.is_empty());
    let skin_active = SKIN_WANTS.try_lock().is_ok_and(|w| !w.is_empty());
    let crossfit_active = CROSSFIT_WANTS.try_lock().is_ok_and(|w| !w.is_empty());
    let f = al::Facts {
        loaded: crate::probe_logic::PLAYER_BODY.load(Relaxed) != 0,
        menu_open: crate::preview_copy::WANT.load(Relaxed),
        swap_busy: crate::model_swap::BUSY.load(Relaxed),
        done: DONE.load(Relaxed),
        faulted: FAULTED.load(Relaxed),
        eye_active: eye_active || cw_active || skin_active || crossfit_active,
    };
    match al::step(m, f) {
        Step::Nothing => {}
        Step::Wait(why) => {
            if let Ok(mut w) = LAST_WAIT.lock() {
                if *w != why {
                    *w = why;
                    ev("add_items_wait", &[("why", why.into())]);
                }
            }
        }
        Step::Run => {
            DONE.store(true, Relaxed);
            run(base, m);
        }
    }
    // the female fur items and lazy crossfit plan are built from load on, before anyone opens the studio
    if m == Mode::On && f.loaded && !f.swap_busy && !FAULTED.load(Relaxed) {
        fur_tick(base, f.menu_open);
        crossfit_tick(base, f.menu_open);
        garment_tick(base);
        fur_watch(base);
        if DONE.load(Relaxed) && LAYOUT_OK.load(Relaxed) {
            table_watch(base);
            retry_twins(base);
        }
    }
    if m == Mode::On && f.loaded && (f.menu_open || eye_active || cw_active || skin_active) && !f.swap_busy && DONE.load(Relaxed) && !FAULTED.load(Relaxed) && LAYOUT_OK.load(Relaxed) {
        patch_fox_feet(base);
        if eye_active {
            seed_player_eye_want(base);
        }
        eye_tick(base);
        if f.menu_open || cw_active {
            colourway_tick(base);
        }
        if f.menu_open || skin_active {
            skin_tick(base);
        }
    }
}

/// Clears session-local synthetic eye, colourway, and skin registries when a save-load rebuilds the item table.
pub(crate) fn on_save_load() {
    if let Ok(mut g) = al::LIVE_EYES.write() {
        g.clear();
    }
    for slot in &EYE_SWAP {
        slot.store(0, Release);
    }
    if let Ok(mut g) = EYE_TAKEN.lock() {
        g.clear();
    }
    if let Ok(mut g) = EYE_WANTS.lock() {
        g.clear();
    }
    if let Ok(mut g) = EYE_BODY.lock() {
        g.clear();
    }
    if let Ok(mut g) = al::LIVE_COLOURWAYS.write() {
        g.clear();
    }
    if let Ok(mut g) = CW_TAKEN.lock() {
        g.clear();
    }
    if let Ok(mut g) = CW_WANTS.lock() {
        g.clear();
    }
    if let Ok(mut g) = CW_LATER.lock() {
        g.clear();
    }
    if let Ok(mut g) = al::LIVE_SKINS.write() {
        g.clear();
    }
    if let Ok(mut g) = SKIN_TAKEN.lock() {
        g.clear();
    }
    if let Ok(mut g) = SKIN_WANTS.lock() {
        g.clear();
    }
    if let Ok(mut g) = al::LIVE_CROSSFIT.write() {
        g.clear();
    }
    if let Ok(mut g) = CROSSFIT_WANTS.lock() {
        g.clear();
    }
    if let Ok(mut g) = CROSSFIT_REFUSED.lock() {
        g.clear();
    }
    if let Ok(mut b) = CROSSFIT.lock() {
        b.seen_count = 0;
        b.seen_live_rev = 0;
    }
    CROSSFIT_PACK_IN.store(true, Relaxed);
    CROSSFIT_RESCAN.store(true, Relaxed);
    crate::pswap::wears::clear_eye_look_misses();
}

/// When Lead-scope eye colour is active before F5 has ever opened, enqueue the live player's worn eye item
/// so `eye_tick` creates its private eye child (`EYE_SWAP`) ahead of cutscenes and game re-dresses.
fn seed_player_eye_want(base: usize) {
    let body = crate::probe_logic::PLAYER_BODY.load(Relaxed);
    if body == 0 {
        return;
    }
    let pr = read_player(&ProcMem, base);
    let Some(meta) = pr.meta else { return };
    let Ok((worn, _)) = read_worn(&ProcMem, meta) else { return };
    let live = al::LIVE_EYES.read().map(|l| l.clone()).unwrap_or_default();
    for piece in worn {
        let item = piece.item;
        if item == 0 || al::is_eye_child(item) || live.iter().any(|l| l.parent == item) {
            continue;
        }
        if matches!(metaped_lookup(&ProcMem, base, al::ITEM_TYPE, item), Ok(Lookup::Found(r)) if mem::u32(r + 0x18) == Some(al::EYE_CATEGORY)) {
            if let Ok(mut w) = EYE_WANTS.try_lock() {
                if !w.contains(&item) {
                    if let Ok(mut b) = EYE_BODY.try_lock() {
                        b.retain(|e| e.0 != item);
                        b.push((item, body));
                    }
                    ev("add_items_eye_wanted", &[("path", "player_seed".into()), ("parent", hex32(item))]);
                    w.push(item);
                }
            }
        }
    }
}

/// Replaces `shoesnovelty_mr1_000_low_fh_full` (`0x4c2acd42a3a6cb6b`, missing MH_Toe bones -> explodes on fr1)
/// with geometrically identical `shoesnovelty_mr1_003_low_fh_full` (`0x53f8e125bf6cb0b1`, pure SKEL_* bones)
/// on base item `0x7c92_e429`, fixing `7c92e429`, `37d14207`, `07e75ff4`, and `8c896b7a` with stock tints intact.
fn patch_fox_feet(base: usize) {
    if DONE_FOX_FEET.load(Relaxed) {
        return;
    }
    const FOX_FEET_BASE: u32 = 0x7c92_e429;
    const BROKEN_MESH: u64 = 0x4c2a_cd42_a3a6_cb6b;
    const CLEAN_MESH: u64 = 0x53f8_e125_bf6c_b0b1;
    // with Lucia's own fitted copy of the fox feet live, Jason keeps the stock fox feet (the swap drew cat paws
    // on both bodies; owner 12-18)
    if crate::fur_copies::has_copy("shoesnovelty_mr1_000_low_fh_full") {
        DONE_FOX_FEET.store(true, Relaxed);
        return ev("add_items_fox_feet_patched", &[("base", hex32(FOX_FEET_BASE)), ("patched", "0 (fur copy live)".into())]);
    }
    let Ok(Some((_, raw, els))) = read_record(base, FOX_FEET_BASE) else {
        return;
    };
    let Some(rec) = Rec::parse(&raw) else { return };
    let Some(elems_addr) = plausible(rec.elems) else { return };
    let mut patched = 0usize;
    for (i, e) in els.iter().enumerate() {
        if let Some(d) = Elem::parse(e) {
            if d.drawable == BROKEN_MESH {
                let addr = elems_addr + i * ELEM + 8;
                match patch_stock(addr, &CLEAN_MESH.to_le_bytes()) {
                    Ok(()) => patched += 1,
                    Err(why) => ev("add_items_fox_feet_refused", &[("addr", hex64(addr as u64)), ("why", why.into())]),
                }
            }
        }
    }
    DONE_FOX_FEET.store(true, Relaxed);
    ev("add_items_fox_feet_patched", &[("base", hex32(FOX_FEET_BASE)), ("patched", patched.to_string())]);
}

/// Transient lookup/table errors that clear once packs finish streaming or the table settles:
/// never cache permanent `id: None` refusals for these; release the ID so a later request retries.
fn transient_child_err(why: &str) -> bool {
    matches!(
        why,
        "parent_not_in_table" | "base_not_in_table" | "table_not_built" | "not_ready" | "not_on_the_script_turn"
    )
}

/// Adds wanted skin-matched bare-layer children (one per tick) via the proven `add_child` path.
fn skin_tick(base: usize) {
    let want = match SKIN_WANTS.lock() {
        Ok(mut w) if !w.is_empty() => w.remove(0),
        _ => return,
    };
    // borrow the live and taken lists for the lookup only: `refuse` and the push below take the write lock
    let id = {
        let live_g = al::LIVE_SKINS.read().ok();
        let live: &[al::LiveSkin] = live_g.as_deref().map_or(&[], |v| v.as_slice());
        if live.iter().any(|l| l.key == want) {
            return;
        }
        let mut taken_g = SKIN_TAKEN.lock().ok();
        let taken: &[u32] = taken_g.as_deref().map_or(&[], |v| v.as_slice());
        let id = al::skin_id(live, taken, want);
        if let (Some(id), Some(t)) = (id, taken_g.as_mut()) {
            t.push(id);
        }
        id
    };
    let refuse = |id: Option<u32>, why: &str| {
        ev("add_items_skin_refused", &[("base", hex32(want.base)), ("id", id.map_or("-".into(), hex32)), ("why", why.into())]);
        if transient_child_err(why) {
            if let (Some(id), Ok(mut t)) = (id, SKIN_TAKEN.lock()) {
                t.retain(|x| *x != id);
            }
            return;
        }
        if let Ok(mut g) = al::LIVE_SKINS.write() {
            g.push(al::LiveSkin { key: want, id: None });
        }
    };
    let Some(id) = id else { return refuse(None, "skin_ids_used_up") };
    let mut raw = match read_record(base, want.base) {
        Ok(Some((_, raw, _))) => raw,
        Ok(None) => return refuse(Some(id), "base_not_in_table"),
        Err(why) => return refuse(Some(id), why),
    };
    al::ensure_white_tint(&mut raw);
    let mut chain = Vec::new();
    let mut key = want.base;
    for _ in 0..8 {
        match read_record(base, key) {
            Ok(Some((_, r, els))) => {
                chain.push(els);
                key = Rec::parse(&r).map_or(0, |r| r.parent);
                if key == 0 {
                    break;
                }
            }
            Ok(None) => break,
            Err(why) => return refuse(Some(id), why),
        }
    }
    let elem = match al::skin_element(&chain, want.var, want.drawable, want.colour, want.normal, want.h4c) {
        Ok(e) => SrcElem(e),
        Err(why) => return refuse(Some(id), why),
    };
    let drawable = Elem::parse(&elem.0).unwrap().drawable;
    let c = match calls(base) {
        Ok(c) => c,
        Err(why) => return refuse(Some(id), &why),
    };
    let t = TwinSpec { item: want.base, donor: want.base, donor_var: al::DEFAULT_VAR, rig: al::Rig::Fr1 };
    match add_child(base, &c, u32::from(al::ITEM_TYPE), &t, id, &raw, &elem, drawable) {
        Out::Done(_) => {
            if let Ok(mut g) = al::LIVE_SKINS.write() {
                g.push(al::LiveSkin { key: want, id: Some(id) });
            }
            ev(
                "add_items_skin_added",
                &[("base", hex32(want.base)), ("var", hex32(want.var)), ("id", hex32(id)), ("colour", hex64(want.colour)), ("drawable", hex64(drawable))],
            );
            crate::probe_logic::bump_takeover_pick();
        }
        Out::Refused(why) => refuse(Some(id), &why),
        Out::Fault => {}
    }
}

/// Jason's stock eye item and Modmee 0.43.7 `own_eyes.inc` Way 2 alternate donor list (GPL-3.0-or-later):
/// Jason's own eye model ignores recoloured diffuse maps, whereas these donor eye models render our
/// `private_eye_tex` cleanly on both eyes near and far.
const JASON_OWN_EYE: u32 = 0x9035_5d25;
const JASON_EYE_DONORS: [u32; 4] = [0x1ce3_4b65, 0x7e8e_71e1, 0x9ab7_318c, JASON_OWN_EYE];

/// Adds the wanted eye children (one per tick): installs `eye_save_guard` first so no save ever persists a
/// synthetic eye ID, then clones the eye item (or Way 2 donor for Jason's stock eye) with `private_eye_tex`.
fn eye_tick(base: usize) {
    let parent = match EYE_WANTS.lock() {
        Ok(mut w) if !w.is_empty() => w.remove(0),
        _ => return,
    };
    let refuse = |id: Option<u32>, why: &str| {
        ev("add_items_eye_refused", &[("parent", hex32(parent)), ("id", id.map_or("-".into(), hex32)), ("why", why.into())]);
        if transient_child_err(why) {
            if let (Some(id), Ok(mut t)) = (id, EYE_TAKEN.lock()) {
                t.retain(|x| *x != id);
            }
            return;
        }
        if let Ok(mut g) = al::LIVE_EYES.write() {
            g.push(al::LiveEye { parent, id: None });
        }
    };
    if al::LIVE_EYES.read().is_ok_and(|live| live.iter().any(|l| l.parent == parent)) {
        return;
    }
    if !crate::eye_save_guard::ensure_installed(base) {
        return refuse(None, "eye_save_guard_unavailable");
    }
    // borrow the live and taken lists for the lookup only: `refuse` and the push below take the write lock
    let id = {
        let live_g = al::LIVE_EYES.read().ok();
        let live: &[al::LiveEye] = live_g.as_deref().map_or(&[], |v| v.as_slice());
        if live.iter().any(|l| l.parent == parent) {
            return;
        }
        let mut taken_g = EYE_TAKEN.lock().ok();
        let taken: &[u32] = taken_g.as_deref().map_or(&[], |v| v.as_slice());
        let id = al::eye_id(live, taken, parent);
        if let (Some(id), Some(t)) = (id, taken_g.as_mut()) {
            t.push(id);
        }
        id
    };
    let Some(id) = id else { return refuse(None, "eye_ids_used_up") };
    let private_eye_tex = crate::platform::tex::private_eye_texture();
    let single = [parent];
    // Jason's own eye mesh (`0x9035_5d25`) ignores diffuse texture swaps on both PengVIn and Windows
    // (Modmee 0.43.7 `own_eyes.inc`), so always prefer Way 2 donor eye meshes (`0x1ce3_4b65`, `0x7e8e_71e1`, `0x9ab7_318c`).
    let donors: &[u32] = if parent == JASON_OWN_EYE { &JASON_EYE_DONORS } else { &single };
    let mut chosen: Option<(u32, [u8; REC], SrcElem)> = None;
    let mut last_why: &'static str = "parent_not_in_table";
    let mut any_transient = false;
    for &donor in donors {
        let mut raw = match read_record(base, donor) {
            Ok(Some((_, raw, _))) => raw,
            Ok(None) => {
                any_transient = true;
                last_why = "parent_not_in_table";
                continue;
            }
            Err(why) => {
                any_transient |= transient_child_err(why);
                last_why = why;
                continue;
            }
        };
        // Leaf eye records (`9b098d4e` Lucia, `90355d25` Jason, Way 2 donors) may have tint=0 and inherit white
        // (`0xffffff00`) from their parent only while count==0; once our child carries its own element, tint=0
        // multiplies the eyeball pure black.
        al::ensure_white_tint(&mut raw);
        let mut chain = Vec::new();
        let mut key = donor;
        let mut chain_err: Option<&'static str> = None;
        for _ in 0..8 {
            match read_record(base, key) {
                Ok(Some((_, r, els))) => {
                    let found = els.iter().any(|e| u32::from_le_bytes(e[0..4].try_into().unwrap()) == al::DEFAULT_VAR);
                    chain.push(els);
                    key = Rec::parse(&r).map_or(0, |r| r.parent);
                    if found || key == 0 {
                        break;
                    }
                }
                Ok(None) => break,
                Err(why) => {
                    chain_err = Some(why);
                    break;
                }
            }
        }
        if let Some(why) = chain_err {
            any_transient |= transient_child_err(why);
            last_why = why;
            continue;
        }
        match al::eye_element(&chain, private_eye_tex) {
            Ok(e) => {
                chosen = Some((donor, raw, SrcElem(e)));
                break;
            }
            Err(why) => {
                last_why = why;
            }
        }
    }
    let Some((donor, raw, elem)) = chosen else {
        let why = if any_transient && !transient_child_err(last_why) { "parent_not_in_table" } else { last_why };
        return refuse(Some(id), why);
    };
    let drawable = Elem::parse(&elem.0).unwrap().drawable;
    let c = match calls(base) {
        Ok(c) => c,
        Err(why) => return refuse(Some(id), &why),
    };
    let t = TwinSpec { item: donor, donor, donor_var: al::DEFAULT_VAR, rig: al::Rig::Fr1 };
    match add_child(base, &c, u32::from(al::ITEM_TYPE), &t, id, &raw, &elem, drawable) {
        Out::Done(_) => {
            if let Ok(mut g) = al::LIVE_EYES.write() {
                g.push(al::LiveEye { parent, id: Some(id) });
            }
            let code = EYE_BODY.lock().ok().and_then(|b| b.iter().find(|e| e.0 == parent).map(|e| e.1)).unwrap_or(0);
            if let Some(slot) = EYE_SWAP.iter().find(|s| s.load(Relaxed) == 0) {
                slot.store(al::eye_swap_pack(parent, code, id), Relaxed);
                crate::pswap::wears::clear_eye_look_misses();
            }
            ev("add_items_eye_added", &[("parent", hex32(parent)), ("donor", hex32(donor)), ("id", hex32(id)), ("drawable", hex64(drawable)), ("body", code.to_string())]);
            crate::probe_logic::bump_takeover_pick();
        }
        Out::Refused(why) => refuse(Some(id), &why),
        Out::Fault => {}
    }
}

/// Adds up to `CW_PER_TICK` wanted colourway children (menu open, layout verified, no model change).
fn colourway_tick(base: usize) {
    let batch: Vec<(u32, cac_core::colourway::Colourway)> = match CW_WANTS.lock() {
        Ok(mut w) if !w.is_empty() => {
            let n = w.len().min(CW_PER_TICK);
            w.drain(..n).collect()
        }
        _ => return,
    };
    let c = match calls(base) {
        Ok(c) => c,
        Err(why) => {
            for (p, cw) in batch {
                cw_refuse(p, cw, None, &why);
            }
            return;
        }
    };
    let mut added_any = false;
    for (parent, cw) in batch {
        // borrow the live and taken lists for the lookup only: cw_refuse and the push below take the write lock
        let id = {
            let live_g = al::LIVE_COLOURWAYS.read().ok();
            let live: &[al::LiveColourway] = live_g.as_deref().map_or(&[], |v| v.as_slice());
            if live.iter().any(|l| l.parent == parent && l.cw == cw) {
                continue;
            }
            let mut taken_g = CW_TAKEN.lock().ok();
            let taken: &[u32] = taken_g.as_deref().map_or(&[], |v| v.as_slice());
            let id = al::colourway_id(live, taken, parent, cw);
            if let (Some(id), Some(t)) = (id, taken_g.as_mut()) {
                t.push(id);
            }
            id
        };
        let Some(id) = id else {
            cw_refuse(parent, cw, None, "colourway_ids_used_up");
            continue;
        };
        match add_colourway(base, &c, parent, cw, id) {
            Out::Done(_) => {
                if let Ok(mut g) = al::LIVE_COLOURWAYS.write() {
                    g.push(al::LiveColourway { parent, cw, id: Some(id) });
                }
                // once per item and colourway a session: the main log says what a tester's colours became
                crate::log(&format!("colourways: {} {} on as child {}", hex32(parent), cw.decoded(), hex32(id)));
                added_any = true;
            }
            Out::Refused(why) => cw_refuse(parent, cw, Some(id), &why),
            Out::Fault => return,
        }
    }
    if added_any {
        crate::probe_logic::bump_takeover_pick();
    }
}

/// The female body wears the female fur items (any variation); every other body keeps the title's items. A female
/// wearer of a fur item with no female item yet is logged once per item (the item shows its male fit).
fn fur_pairs(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, path: &str) {
    let Ok(live) = al::LIVE_FUR.read() else { return };
    let changed = al::apply_fur(pairs, body, &live);
    drop(live);
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_fur_used", &[("path", path.into()), ("items", list.join(","))]);
    }
    if body == Some(cac_core::Gender::Female) {
        if let Ok(missing) = FUR_MISSING.lock() {
            for (i, _) in pairs.iter().filter(|(i, _)| missing.contains(i)) {
                if let Ok(mut said) = FUR_SAID.lock() {
                    if !said.contains(i) {
                        said.push(*i);
                        crate::log(&format!("female fur: {} has no female item (see the build line); Lucia wears its male fit", hex32(*i)));
                    }
                }
            }
        }
    }
}

/// Items that name a male fur model but got no female item (refused): logged when Lucia wears one.
static FUR_MISSING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static FUR_SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Records scanned and female items added per tick while nobody waits (500 ms ticks: a few ms each); everything
/// left is done at once when the studio opens before the build finished.
const FUR_SCAN_PER_TICK: usize = 2_000;
const FUR_ADDS_PER_TICK: usize = 32;

/// Cached scan state so pack arrivals scan only newly appended records `prev_count..cur_count`.
struct FurScanCache {
    count: usize,
    recs: Vec<(u32, u32, bool, bool, bool)>,
    pairs: Vec<(u64, u64)>,
    first_key: u32,
    last_key: u32,
}

impl FurScanCache {
    const fn new() -> Self {
        Self { count: 0, recs: Vec::new(), pairs: Vec::new(), first_key: 0, last_key: 0 }
    }

    fn clear(&mut self) {
        self.count = 0;
        self.recs.clear();
        self.pairs.clear();
        self.first_key = 0;
        self.last_key = 0;
    }
}

struct FurScanProg {
    next: usize,
    total: usize,
    check_layout: bool,
    expect_keys: Option<(u32, u32)>,
    first_key: u32,
    last_key: u32,
}

/// The female fur build, a little per tick from the moment the played character is loaded.
enum FurJob {
    Idle,
    Scan { pairs: Vec<(u64, u64)>, prog: FurScanProg },
    Add { pairs: Vec<(u64, u64)>, plan: Vec<(u32, al::FurKind)>, k: usize, made: Vec<al::LiveFur>, refused: Vec<String>, missing: Vec<u32> },
    Done,
}

struct FurBuild {
    job: FurJob,
    started: u64,
    busy_ms: u64,
    longest_ms: u64,
    ticks: u32,
    /// The item table's record count when the last build finished: a different count (a pack of the title's came
    /// in or went) builds again for the items that are new (Maxsspeaker 12-19: the Cat set comes in a fur pack only
    /// when Lucia is dressed in it, long after the first build, so it had no female items and she wore the male fit).
    seen_count: u32,
    cache: FurScanCache,
}

/// A held pack came in since the last build (`fur_after_pack`).
static FUR_PACK_IN: AtomicBool = AtomicBool::new(false);
/// Forces the next scan to start at index 0 (set when `table_watch` detects lost female fur records).
static FUR_RESCAN: AtomicBool = AtomicBool::new(false);
static FUR: Mutex<FurBuild> = Mutex::new(FurBuild { job: FurJob::Idle, started: 0, busy_ms: 0, longest_ms: 0, ticks: 0, seen_count: 0, cache: FurScanCache::new() });
/// The next female fur item id (ids are never reused within a session; every build continues from here).
static FUR_NEXT_ID: AtomicU32 = AtomicU32::new(al::FUR_FIRST);

/// Script thread, every add_items tick once the played character is loaded (the studio need not be open): every
/// item of the title's that names a male fur model with a female copy (or inherits one) gets its female item
/// (`add_items_logic` "female fur items"), a slice per tick; `hurry` (the studio is open) finishes it now.
/// Garment Studio items (`add_items_logic` "Garment Studio items"), tried again on every tick until each is made or has
/// refused `GARMENT_TRIES` times; a kit whose donor's pack is not in waits for a pack to come in, it costs no try. Not with `garment_studio = off`.
struct GarmentBuild {
    made: Vec<al::LiveGarment>,
    /// Real refusals per kit folder name (a donor whose pack is not in is not one); `GARMENT_TRIES` = refused for good.
    tries: Vec<(String, u32)>,
    /// Kits whose donor's pack is not in the table: asked again only when a pack comes in (`GARMENT_PACK_IN`).
    waiting: Vec<String>,
    said_empty: bool,
    said_warnings: bool,
}
static GARMENT: Mutex<GarmentBuild> = Mutex::new(GarmentBuild { made: Vec::new(), tries: Vec::new(), waiting: Vec::new(), said_empty: false, said_warnings: false });
const GARMENT_TRIES: u32 = 3;
/// A pack of the title's came in since the garment kits were last asked (`fur_after_pack`).
static GARMENT_PACK_IN: AtomicBool = AtomicBool::new(false);

/// Script thread, every add_items tick after the fur copies settled (the kits are registered with them): makes the
/// wardrobe item of each kit in `villain-wear-garments/`, publishes `LIVE_GARMENT`. GUESS: runs the same table calls
/// as the female fur items on a record that is a new card; not yet seen in the title.
fn garment_tick(base: usize) {
    if !crate::garment_studio_logic::enabled_now() || !crate::fur_copies::settled() {
        return;
    }
    let Ok(mut g) = GARMENT.try_lock() else { return };
    let registered = crate::fur_copies::kit_pairs();
    if registered.is_empty() {
        if !g.said_empty {
            g.said_empty = true;
            crate::log("garment items: no garment kit is registered with the title");
        }
        return;
    }
    let (plan, warn) = crate::garment_studio_logic::garment_plan();
    let (ok, warn2) = al::registered_garments(plan, &registered);
    if !g.said_warnings {
        g.said_warnings = true;
        for w in warn.iter().chain(&warn2).take(4) {
            crate::log(&format!("garment items: {w}"));
        }
    }
    if GARMENT_PACK_IN.swap(false, Relaxed) {
        g.waiting.clear();
    }
    let todo: Vec<&al::GarmentItem> = ok
        .into_iter()
        .filter(|p| !g.made.iter().any(|m| m.id == p.id) && !g.waiting.contains(&p.spec.kit) && !g.tries.iter().any(|t| t.0 == p.spec.kit && t.1 >= GARMENT_TRIES))
        .collect();
    if todo.is_empty() {
        return;
    }
    let Ok(c) = calls(base) else { return };
    let mut any = false;
    for p in todo {
        let n = g.tries.iter().position(|t| t.0 == p.spec.kit).unwrap_or_else(|| {
            g.tries.push((p.spec.kit.clone(), 0));
            g.tries.len() - 1
        });
        if g.tries[n].1 >= GARMENT_TRIES {
            continue;
        }
        let out = match read_record(base, p.spec.donor) {
            Ok(Some((_, raw, own))) => match al::garment_elements(&own, &p.spec) {
                Some(elems) => add_shared_item(base, &c, p.spec.donor, p.id, p.spec.donor, &raw, elems, al::build_garment_record),
                None => FurOut::Refused("donor_names_no_drawable_of_the_kit".into()),
            },
            Ok(None) => {
                // the donor's pack is not in the table: wait for a pack to come in, no try is spent
                g.waiting.push(p.spec.kit.clone());
                continue;
            }
            Err(why) if al::twin_not_yet(why) => continue, // the table is not built yet: next tick
            Err(why) => FurOut::Refused(why.into()),
        };
        match out {
            FurOut::Done => {
                g.made.push(al::LiveGarment { kit: p.spec.kit.clone(), label: p.spec.label.clone(), id: p.id, item: p.spec.donor, sex: p.spec.sex });
                any = true;
                crate::log(&format!("garment items: {} is item {}", p.spec.kit, hex32(p.id)));
            }
            FurOut::Refused(why) => {
                ev("add_items_garment_refused", &[("kit", p.spec.kit.clone()), ("id", hex32(p.id)), ("why", why.clone())]);
                crate::log(&format!("garment items: {} refused ({why})", p.spec.kit));
                g.tries[n].1 += 1;
            }
            FurOut::Fault => {
                g.tries[n].1 = GARMENT_TRIES;
                break;
            }
        }
    }
    if any {
        if let Ok(mut live) = al::LIVE_GARMENT.write() {
            *live = g.made.clone();
        }
        // a head copy came alive: the faces made without it are made again
        crate::pswap::wears::invalidate_face_caches();
    }
}

fn begin_fur_scan(cache: &mut FurScanCache, seen_count: u32, cur_count: u32, pairs: Vec<(u64, u64)>) -> FurJob {
    let rescan = FUR_RESCAN.swap(false, Relaxed);
    let cur = cur_count as usize;
    let can_resume = !rescan
        && cache.count > 0
        && cur > cache.count
        && cur_count > seen_count
        && !cache.recs.is_empty()
        && cache.pairs == pairs;
    if can_resume {
        let prev = cache.count;
        let expect = (cache.first_key, cache.last_key);
        cache.count = 0;
        FurJob::Scan {
            pairs,
            prog: FurScanProg { next: prev, total: 0, check_layout: true, expect_keys: Some(expect), first_key: expect.0, last_key: expect.1 },
        }
    } else {
        cache.clear();
        FurJob::Scan {
            pairs,
            prog: FurScanProg { next: 0, total: 0, check_layout: true, expect_keys: None, first_key: 0, last_key: 0 },
        }
    }
}

fn fur_tick(base: usize, hurry: bool) {
    let Ok(mut b) = FUR.try_lock() else { return };
    if !crate::fur_copies::settled() {
        return;
    }
    let t0 = now_ms();
    if matches!(b.job, FurJob::Done) {
        // built: again only when the table's record count moved since (a pack came in or went)
        let count = read_table(base).map_or(b.seen_count, |(_, h)| h.count);
        let pack_in = FUR_PACK_IN.swap(false, Relaxed);
        if count == b.seen_count && !pack_in {
            return;
        }
        let pairs = crate::fur_copies::drawable_pairs();
        if pairs.is_empty() {
            b.seen_count = count;
            return;
        }
        b.started = t0;
        b.busy_ms = 0;
        b.longest_ms = 0;
        b.ticks = 0;
        let seen = b.seen_count;
        b.job = begin_fur_scan(&mut b.cache, seen, count, pairs);
    } else if matches!(b.job, FurJob::Idle) {
        let pairs = crate::fur_copies::drawable_pairs();
        if pairs.is_empty() {
            crate::log("female fur: no fitted copies live (fur_copies off or not registered); no female fur items");
            b.job = FurJob::Done;
            return;
        }
        FUR_RESCAN.store(false, Relaxed);
        b.cache.clear();
        b.started = t0;
        b.busy_ms = 0;
        b.longest_ms = 0;
        b.ticks = 0;
        b.job = FurJob::Scan {
            pairs,
            prog: FurScanProg { next: 0, total: 0, check_layout: true, expect_keys: None, first_key: 0, last_key: 0 },
        };
    }
    let job = std::mem::replace(&mut b.job, FurJob::Done);
    b.job = fur_step(base, job, &mut b.cache, hurry);
    let spent = now_ms().saturating_sub(t0);
    b.busy_ms += spent;
    b.longest_ms = b.longest_ms.max(spent);
    b.ticks += 1;
    if let FurJob::Done = b.job {
        b.seen_count = read_table(base).map_or(0, |(_, h)| h.count);
        if LAYOUT_OK.load(Relaxed) {
            patch_direct_diffuse_masks(base);
        }
        if FUR_QUIET.swap(false, Relaxed) {
            return;
        }
        crate::log(&format!(
            "female fur: built in {} ms ({} ticks, {} ms of work, longest tick {} ms{})",
            now_ms().saturating_sub(b.started),
            b.ticks,
            b.busy_ms,
            b.longest_ms,
            if hurry { ", finished when the studio opened" } else { "" }
        ));
    }
}

/// Title fur items Lucia was found wearing in their male fit although a female item existed: each is said (and
/// dressed again) once a session.
static FUR_WATCHED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Script thread, every add_items tick: the check behind the female fur items. A female player wearing a title fur
/// item that has a female item (or a colourway of one) was dressed before that female item existed (Maxsspeaker 12-19:
/// the Cat set came in a pack after the build). The look Wear put on is worn again, so the dress paths swap the
/// female item in; without such a look the log says to press Wear.
fn fur_watch(base: usize) {
    if player_body() != Some(cac_core::Gender::Female) || crate::player_wear::busy() {
        return;
    }
    let Ok(live) = al::LIVE_FUR.try_read() else { return };
    if live.is_empty() {
        return;
    }
    let p = read_player(&ProcMem, base);
    let Some(meta) = p.meta else { return };
    let Ok((worn, _)) = read_worn(&ProcMem, meta) else { return };
    let cws = al::LIVE_COLOURWAYS.try_read().map(|l| l.clone()).unwrap_or_default();
    // the title item each worn piece draws as: itself, or a colourway child's parent
    let wrong: Vec<u32> = worn
        .iter()
        .map(|w| cws.iter().find(|c| c.id == Some(w.item)).map_or(w.item, |c| c.parent))
        .filter(|i| live.iter().any(|f| f.item == *i))
        .collect();
    drop(live);
    if wrong.is_empty() {
        return;
    }
    let Ok(mut said) = FUR_WATCHED.lock() else { return };
    let new: Vec<u32> = wrong.into_iter().filter(|i| !said.contains(i)).collect();
    if new.is_empty() {
        return;
    }
    said.extend(&new);
    drop(said);
    let again = crate::player_wear::published_base().is_some_and(|b| b.iter().any(|i| new.contains(i)));
    let list: Vec<String> = new.iter().map(|i| hex32(*i)).collect();
    crate::log(&format!(
        "female fur: Lucia wears the male fit of {} (dressed before its female item existed); {}",
        list.join(", "),
        if again { "her Wear look is put on again" } else { "press Wear to put the female fit on" }
    ));
    ev("add_items_fur_male_fit_seen", &[("items", list.join(",")), ("again", again.to_string())]);
    if again {
        crate::player_wear::request();
    }
}

/// A rebuild found nothing new: its timing line is not logged.
static FUR_QUIET: AtomicBool = AtomicBool::new(false);

// ------------------------------------------------------------------------------------------------ lazy bidirectional crossfit

static CROSSFIT_REV: AtomicU64 = AtomicU64::new(0);
static CROSSFIT_NEXT_ID: AtomicU32 = AtomicU32::new(al::CROSSFIT_FIRST);
static CROSSFIT_WANTS: Mutex<Vec<(u32, al::CrossfitRig)>> = Mutex::new(Vec::new());
static CROSSFIT_REFUSED: Mutex<Vec<(u32, al::CrossfitRig)>> = Mutex::new(Vec::new());
static CROSSFIT_PACK_IN: AtomicBool = AtomicBool::new(false);
static CROSSFIT_RESCAN: AtomicBool = AtomicBool::new(false);
static CROSSFIT_QUIET: AtomicBool = AtomicBool::new(false);
/// Maximum queued crossfit items materialized per tick (one full outfit fits in a single tick).
const CROSSFIT_WANTS_PER_TICK: usize = 16;

struct CrossfitScanCache {
    count: usize,
    male_recs: Vec<(u32, u32, bool, bool, bool)>,
    female_recs: Vec<(u32, u32, bool, bool, bool)>,
    male_pairs: Vec<(u64, u64)>,
    female_pairs: Vec<(u64, u64)>,
    first_key: u32,
    last_key: u32,
}

impl CrossfitScanCache {
    const fn new() -> Self {
        Self {
            count: 0,
            male_recs: Vec::new(),
            female_recs: Vec::new(),
            male_pairs: Vec::new(),
            female_pairs: Vec::new(),
            first_key: 0,
            last_key: 0,
        }
    }

    fn clear(&mut self) {
        self.count = 0;
        self.male_recs.clear();
        self.female_recs.clear();
        self.male_pairs.clear();
        self.female_pairs.clear();
        self.first_key = 0;
        self.last_key = 0;
    }
}

enum CrossfitJob {
    Idle,
    Scan { male_pairs: Vec<(u64, u64)>, female_pairs: Vec<(u64, u64)>, prog: FurScanProg },
    Done,
}

struct CrossfitBuild {
    job: CrossfitJob,
    started: u64,
    busy_ms: u64,
    longest_ms: u64,
    ticks: u32,
    seen_count: u32,
    seen_live_rev: u64,
    cache: CrossfitScanCache,
}

static CROSSFIT: Mutex<CrossfitBuild> = Mutex::new(CrossfitBuild {
    job: CrossfitJob::Idle,
    started: 0,
    busy_ms: 0,
    longest_ms: 0,
    ticks: 0,
    seen_count: 0,
    seen_live_rev: 0,
    cache: CrossfitScanCache::new(),
});

/// Revision counter bumped whenever `PLANNED_CROSSFIT` changes (lets the 120 Hz overlay skip unchanged refreshes).
pub fn crossfit_rev() -> u64 {
    CROSSFIT_REV.load(Acquire)
}

/// True while at least one crossfit item is queued in `CROSSFIT_WANTS` awaiting lazy materialization on the script thread.
pub fn crossfit_wants_pending() -> bool {
    CROSSFIT_WANTS.try_lock().map_or(true, |w| !w.is_empty())
}

/// True when `item` has a live or lazily-planned crossfit twin for the given target body (`female = true` => Female).
pub fn has_crossfit_for(item: u32, female: bool) -> bool {
    let rig = al::CrossfitRig::from_female(female);
    if al::LIVE_CROSSFIT
        .try_read()
        .ok()
        .is_some_and(|l| l.iter().any(|c| (c.item == item || c.id == item) && c.rig == rig))
    {
        return true;
    }
    al::PLANNED_CROSSFIT.try_read().ok().is_some_and(|p| al::planned_has(&p, item, rig))
}

/// `(male_items, female_items)` covered by the lazy crossfit plan or live crossfit twins, for `app.set_cross_fit`.
pub fn crossfit_card_ids() -> (Vec<u32>, Vec<u32>) {
    let (mut male, mut female) = (Vec::new(), Vec::new());
    if let Ok(p) = al::PLANNED_CROSSFIT.try_read() {
        for e in p.iter() {
            match e.rig {
                al::CrossfitRig::Male => male.push(e.item),
                al::CrossfitRig::Female => female.push(e.item),
            }
        }
    }
    let male_sorted_len = male.len();
    let female_sorted_len = female.len();
    if let Ok(l) = al::LIVE_CROSSFIT.try_read() {
        for c in l.iter() {
            let (dst, sorted_len) = match c.rig {
                al::CrossfitRig::Male => (&mut male, male_sorted_len),
                al::CrossfitRig::Female => (&mut female, female_sorted_len),
            };
            if dst[..sorted_len].binary_search(&c.item).is_err() && !dst[sorted_len..].contains(&c.item) {
                dst.push(c.item);
            }
        }
    }
    (male, female)
}

/// Dress-path hook: swaps already-materialized crossfit twins immediately, and queues planned-but-unmaterialized items
/// into `CROSSFIT_WANTS` for lazy creation on the next script turn.
fn crossfit_pairs(pairs: &mut [(u32, u32)], body: Option<cac_core::Gender>, path: &str) {
    let Ok(live) = al::LIVE_CROSSFIT.try_read() else { return };
    let Ok(planned) = al::PLANNED_CROSSFIT.try_read() else { return };
    if live.is_empty() && planned.is_empty() {
        return;
    }
    let refused = CROSSFIT_REFUSED.try_lock().map(|r| r.clone()).unwrap_or_default();
    let (changed, wants) = al::apply_crossfit(pairs, body, &live, &planned, &refused);
    drop(planned);
    drop(live);
    if !changed.is_empty() {
        let list: Vec<String> = changed.iter().map(|i| hex32(*i)).collect();
        ev("add_items_crossfit_used", &[("path", path.into()), ("body", format!("{body:?}")), ("items", list.join(","))]);
    }
    if !wants.is_empty() {
        let mut queued = false;
        if let Ok(mut w) = CROSSFIT_WANTS.try_lock() {
            for x in wants {
                if !w.contains(&x) {
                    ev("add_items_crossfit_wanted", &[("path", path.into()), ("item", hex32(x.0)), ("rig", x.1.as_str().into())]);
                    w.push(x);
                    queued = true;
                }
            }
        }
        if queued {
            NEXT_MS.store(0, Relaxed);
        }
    }
}

fn begin_crossfit_scan(
    cache: &mut CrossfitScanCache,
    seen_count: u32,
    cur_count: u32,
    mut male_pairs: Vec<(u64, u64)>,
    mut female_pairs: Vec<(u64, u64)>,
) -> CrossfitJob {
    male_pairs.sort_unstable_by_key(|&(o, _)| o);
    female_pairs.sort_unstable_by_key(|&(o, _)| o);
    let rescan = CROSSFIT_RESCAN.swap(false, Relaxed);
    let cur = cur_count as usize;
    let can_resume = !rescan
        && cache.count > 0
        && cur > cache.count
        && cur_count > seen_count
        && (!cache.male_recs.is_empty() || !cache.female_recs.is_empty())
        && cache.male_pairs == male_pairs
        && cache.female_pairs == female_pairs;
    if can_resume {
        let prev = cache.count;
        let expect = (cache.first_key, cache.last_key);
        cache.count = 0;
        CrossfitJob::Scan {
            male_pairs,
            female_pairs,
            prog: FurScanProg { next: prev, total: 0, check_layout: true, expect_keys: Some(expect), first_key: expect.0, last_key: expect.1 },
        }
    } else {
        cache.clear();
        CrossfitJob::Scan {
            male_pairs,
            female_pairs,
            prog: FurScanProg { next: 0, total: 0, check_layout: true, expect_keys: None, first_key: 0, last_key: 0 },
        }
    }
}

/// Scans up to `n` type-0 records in one pass, filling both `male_recs` and `female_recs` via O(log N) lookup on
/// sorted original drawable murmurs. Read-only (zero item-table writes).
fn scan_crossfit_records(
    base: usize,
    male_pairs: &[(u64, u64)],
    female_pairs: &[(u64, u64)],
    p: &mut FurScanProg,
    n: usize,
    male_out: &mut Vec<(u32, u32, bool, bool, bool)>,
    female_out: &mut Vec<(u32, u32, bool, bool, bool)>,
) -> Result<bool, &'static str> {
    let (_, hdr) = read_table(base)?;
    if hdr.built != 1 || hdr.count == 0 || hdr.count > hdr.cap {
        return Err("table_not_built");
    }
    let recs_at = plausible(hdr.records).ok_or("records_implausible")?;
    let total = hdr.count as usize;
    p.total = total;
    if p.check_layout || p.next == 0 || p.next >= total {
        let key0 = check_table_layout(base, recs_at)?;
        p.check_layout = false;
        if let Some((ek_first, ek_last)) = p.expect_keys.take() {
            let prefix_ok = p.next > 0
                && p.next < total
                && (!male_out.is_empty() || !female_out.is_empty())
                && key0 == ek_first
                && record_key_at(recs_at, p.next - 1) == Some(ek_last);
            if !prefix_ok {
                male_out.clear();
                female_out.clear();
                p.next = 0;
                p.first_key = key0;
                p.last_key = 0;
            }
        } else if p.next >= total {
            male_out.clear();
            female_out.clear();
            p.next = 0;
            p.first_key = key0;
            p.last_key = 0;
        } else if p.next == 0 {
            p.first_key = key0;
            p.last_key = 0;
        }
    }
    let from = p.next;
    let to = from.saturating_add(n).min(total);
    let mut all = vec![0u8; (to - from) * REC];
    if !mem::bytes(recs_at + from * REC, &mut all) {
        return Err("records_unreadable");
    }
    let want_m = !male_pairs.is_empty();
    let want_f = !female_pairs.is_empty();
    let mut els = Vec::new();
    for raw in all.chunks_exact(REC) {
        let Some(r) = Rec::parse(raw) else { continue };
        if r.key == 0 {
            continue;
        }
        let owns = r.count > 0 && r.elems != 0;
        let mut names_m = false;
        let mut names_f = false;
        let mut bare = false;
        if owns && r.count <= al::MAX_ELEMS && r.count <= r.cap {
            if let Some(ep) = plausible(r.elems) {
                els.resize(r.count as usize * ELEM, 0);
                if mem::bytes(ep, &mut els) {
                    let mut all_zero = true;
                    for e in els.chunks_exact(ELEM).filter_map(Elem::parse) {
                        if e.drawable != 0 {
                            all_zero = false;
                            if want_m && !names_m && male_pairs.binary_search_by_key(&e.drawable, |&(o, _)| o).is_ok() {
                                names_m = true;
                            }
                            if want_f && !names_f && female_pairs.binary_search_by_key(&e.drawable, |&(o, _)| o).is_ok() {
                                names_f = true;
                            }
                        }
                    }
                    bare = all_zero;
                }
            }
        }
        if want_m {
            male_out.push((r.key, r.parent, owns, names_m, bare));
        }
        if want_f {
            female_out.push((r.key, r.parent, owns, names_f, bare));
        }
    }
    p.last_key = all.chunks_exact(REC).last().and_then(Rec::parse).map_or(0, |r| r.key);
    p.next = to;
    Ok(to < total)
}

fn crossfit_plan_step(base: usize, mut job: CrossfitJob, cache: &mut CrossfitScanCache, hurry: bool) -> CrossfitJob {
    loop {
        job = match job {
            CrossfitJob::Scan { male_pairs, female_pairs, mut prog } => match scan_crossfit_records(
                base,
                &male_pairs,
                &female_pairs,
                &mut prog,
                if hurry { usize::MAX } else { FUR_SCAN_PER_TICK },
                &mut cache.male_recs,
                &mut cache.female_recs,
            ) {
                Err(why) => {
                    cache.clear();
                    crate::log(&format!("crossfit: item table not read ({why}); no crossfit plan"));
                    return CrossfitJob::Done;
                }
                Ok(true) => CrossfitJob::Scan { male_pairs, female_pairs, prog },
                Ok(false) => {
                    cache.count = prog.total;
                    cache.male_pairs = male_pairs;
                    cache.female_pairs = female_pairs;
                    cache.first_key = prog.first_key;
                    cache.last_key = prog.last_key;
                    let planned = al::build_crossfit_plan(&cache.male_recs, &cache.female_recs);
                    if al::merge_planned_crossfit(planned) {
                        let (n_male, n_female) = al::PLANNED_CROSSFIT
                            .read()
                            .map(|g| {
                                (
                                    g.iter().filter(|p| p.rig == al::CrossfitRig::Male).count(),
                                    g.iter().filter(|p| p.rig == al::CrossfitRig::Female).count(),
                                )
                            })
                            .unwrap_or((0, 0));
                        CROSSFIT_REV.fetch_add(1, Release);
                        crate::log(&format!("crossfit: planned {n_male} male + {n_female} female item(s) (lazy, 0 table writes)"));
                    } else {
                        CROSSFIT_QUIET.store(true, Relaxed);
                    }
                    return CrossfitJob::Done;
                }
            },
            other => return other,
        };
        if !hurry {
            return job;
        }
    }
}

/// Script thread: incrementally scans type-0 records into `PLANNED_CROSSFIT` (zero item-table writes at startup)
/// and lazily materializes queued `CROSSFIT_WANTS` (root-first ancestor chain) on demand.
fn crossfit_tick(base: usize, hurry: bool) {
    if !crate::fur_copies::has_crossfit_models() || !crate::fur_copies::crossfit_settled() {
        return;
    }
    if let Ok(mut b) = CROSSFIT.try_lock() {
        let t0 = now_ms();
        let live_rev = crate::fur_copies::live_rev();
        let mut run_step = true;
        if matches!(b.job, CrossfitJob::Done) {
            let count = read_table(base).map_or(b.seen_count, |(_, h)| h.count);
            let pack_in = CROSSFIT_PACK_IN.swap(false, Relaxed);
            // Ignore transient table shrinks as ambient NPC streaming packs unload; only rescan when
            // new crossfit models registered (`live_rev`), a requested pack arrived (`pack_in`), or
            // the table grew past our high-water mark (at most once every 5 s).
            let grew = count > b.seen_count && t0.saturating_sub(b.started) >= 5_000;
            if !pack_in && live_rev == b.seen_live_rev && !grew {
                run_step = false;
            } else {
                let male_pairs = crate::fur_copies::crossfit_male_pairs();
                let female_pairs = crate::fur_copies::crossfit_female_pairs();
                if male_pairs.is_empty() && female_pairs.is_empty() {
                    b.seen_count = count;
                    b.seen_live_rev = live_rev;
                    run_step = false;
                } else {
                    b.started = t0;
                    b.busy_ms = 0;
                    b.longest_ms = 0;
                    b.ticks = 0;
                    let seen = b.seen_count;
                    b.job = begin_crossfit_scan(&mut b.cache, seen, count, male_pairs, female_pairs);
                }
            }
        } else if matches!(b.job, CrossfitJob::Idle) {
            let male_pairs = crate::fur_copies::crossfit_male_pairs();
            let female_pairs = crate::fur_copies::crossfit_female_pairs();
            if male_pairs.is_empty() && female_pairs.is_empty() {
                b.seen_live_rev = live_rev;
                b.job = CrossfitJob::Done;
                run_step = false;
            } else {
                CROSSFIT_RESCAN.store(false, Relaxed);
                b.cache.clear();
                b.started = t0;
                b.busy_ms = 0;
                b.longest_ms = 0;
                b.ticks = 0;
                let mut mp = male_pairs;
                let mut fp = female_pairs;
                mp.sort_unstable_by_key(|&(o, _)| o);
                fp.sort_unstable_by_key(|&(o, _)| o);
                b.job = CrossfitJob::Scan {
                    male_pairs: mp,
                    female_pairs: fp,
                    prog: FurScanProg { next: 0, total: 0, check_layout: true, expect_keys: None, first_key: 0, last_key: 0 },
                };
            }
        }
        if run_step {
            let job = std::mem::replace(&mut b.job, CrossfitJob::Done);
            b.job = crossfit_plan_step(base, job, &mut b.cache, hurry);
            let spent = now_ms().saturating_sub(t0);
            b.busy_ms += spent;
            b.longest_ms = b.longest_ms.max(spent);
            b.ticks += 1;
            if let CrossfitJob::Done = b.job {
                let cur = read_table(base).map_or(0, |(_, h)| h.count);
                b.seen_count = b.seen_count.max(cur);
                b.seen_live_rev = live_rev;
                if !CROSSFIT_QUIET.swap(false, Relaxed) {
                    crate::log(&format!(
                        "crossfit: plan scan done in {} ms ({} ticks, {} ms of work, longest tick {} ms{})",
                        now_ms().saturating_sub(b.started),
                        b.ticks,
                        b.busy_ms,
                        b.longest_ms,
                        if hurry { ", finished when the studio opened" } else { "" }
                    ));
                }
            }
        }
    }
    crossfit_wants_tick(base);
}

/// One crossfit twin: `item`'s live record under `id`, owning swapped elements (`parent_twin == None`), keeping bare
/// elements (`keep_own`), or inheriting (`parent_twin == Some(id)`, zero own elements).
fn add_crossfit(
    base: usize,
    c: &Calls,
    item: u32,
    id: u32,
    parent_twin: Option<u32>,
    keep_own: bool,
    pairs: &[(u64, u64)],
) -> FurOut {
    let (raw, own) = match read_record(base, item) {
        Ok(Some((_, raw, own))) => (raw, own),
        Ok(None) => return FurOut::Refused("item_not_in_table".into()),
        Err(why) => return FurOut::Refused(why.into()),
    };
    let elems: Vec<[u8; ELEM]> = match parent_twin {
        Some(_) if keep_own => own,
        Some(_) => Vec::new(),
        None => match al::fur_elements(&own, pairs) {
            Some(e) => e,
            None => return FurOut::Refused("no_element_names_a_crossfit_model".into()),
        },
    };
    let parent = parent_twin.unwrap_or(item);
    add_shared_item(base, c, item, id, parent, &raw, elems, al::build_crossfit_record)
}

/// Drains up to `CROSSFIT_WANTS_PER_TICK` queued `(item, rig)` wants and materializes each item plus its root-first
/// ancestor chain (`Owns` -> `Inherits`/`OwnsBare`) via `add_shared_item`.
fn crossfit_wants_tick(base: usize) {
    let _ = crossfit_wants_tick_inner(base, true);
}

/// Script thread (`coll_dress`): synchronously materializes any queued `CROSSFIT_WANTS` right before building a
/// preview/build-ahead collection, so the very first dress uses the remeshed crossfit twin immediately without
/// flashing the un-remeshed mesh or triggering a redundant `TakeoverCmd::Refresh`.
pub fn flush_crossfit_wants_now() -> bool {
    if mode() != Mode::On || !crossfit_wants_pending() {
        return false;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) {
        return false;
    }
    crossfit_wants_tick_inner(base, false)
}

fn crossfit_wants_tick_inner(base: usize, notify_refresh: bool) -> bool {
    let batch: Vec<(u32, al::CrossfitRig)> = match CROSSFIT_WANTS.lock() {
        Ok(mut w) if !w.is_empty() => {
            let n = w.len().min(CROSSFIT_WANTS_PER_TICK);
            w.drain(..n).collect()
        }
        _ => return false,
    };
    let c = match calls(base) {
        Ok(c) => c,
        Err(why) => {
            if transient_child_err(&why) {
                if let Ok(mut w) = CROSSFIT_WANTS.lock() {
                    for x in batch {
                        if !w.contains(&x) {
                            w.push(x);
                        }
                    }
                }
            } else {
                for (item, rig) in batch {
                    ev("add_items_crossfit_refused", &[("item", hex32(item)), ("rig", rig.as_str().into()), ("why", why.clone())]);
                }
            }
            return false;
        }
    };
    let planned = al::PLANNED_CROSSFIT.read().map(|p| p.clone()).unwrap_or_default();
    let mut live = al::LIVE_CROSSFIT.read().map(|l| l.clone()).unwrap_or_default();
    let mut male_pairs: Option<Vec<(u64, u64)>> = None;
    let mut female_pairs: Option<Vec<(u64, u64)>> = None;
    let mut added_any = false;
    let mut faulted = false;

    for (want_item, want_rig) in batch {
        if faulted {
            break;
        }
        if live.iter().any(|l| l.item == want_item && l.rig == want_rig) {
            continue;
        }
        if CROSSFIT_REFUSED.lock().is_ok_and(|r| r.contains(&(want_item, want_rig))) {
            continue;
        }
        let chain = match al::crossfit_chain(want_item, want_rig, &planned, &live) {
            Ok(ch) => ch,
            Err(why) => {
                ev("add_items_crossfit_refused", &[("item", hex32(want_item)), ("rig", want_rig.as_str().into()), ("why", why.into())]);
                continue;
            }
        };
        if chain.is_empty() {
            continue;
        }
        let pairs: &[(u64, u64)] = match want_rig {
            al::CrossfitRig::Male => male_pairs.get_or_insert_with(crate::fur_copies::crossfit_male_pairs),
            al::CrossfitRig::Female => female_pairs.get_or_insert_with(crate::fur_copies::crossfit_female_pairs),
        };
        for step in chain {
            if live.iter().any(|l| l.item == step.item && l.rig == want_rig) {
                continue;
            }
            let parent_twin = match step.kind {
                al::FurKind::Owns => None,
                al::FurKind::Inherits(p) | al::FurKind::OwnsBare(p) => match live.iter().find(|l| l.item == p && l.rig == want_rig) {
                    Some(l) => Some(l.id),
                    None => break,
                },
            };
            // Check presence before reserving an ID so transient pack-not-loaded items burn no ID.
            match read_record(base, step.item) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    ev("add_items_crossfit_refused", &[("item", hex32(step.item)), ("rig", want_rig.as_str().into()), ("why", "item_not_in_table".into())]);
                    break;
                }
                Err(why) => {
                    ev("add_items_crossfit_refused", &[("item", hex32(step.item)), ("rig", want_rig.as_str().into()), ("why", why.into())]);
                    break;
                }
            }
            let id = CROSSFIT_NEXT_ID.load(Relaxed);
            if id > al::CROSSFIT_LAST {
                ev("add_items_crossfit_refused", &[("item", hex32(step.item)), ("rig", want_rig.as_str().into()), ("why", "crossfit_ids_used_up".into())]);
                if let Ok(mut r) = CROSSFIT_REFUSED.lock() {
                    if !r.contains(&(step.item, want_rig)) {
                        r.push((step.item, want_rig));
                    }
                }
                break;
            }
            CROSSFIT_NEXT_ID.store(id + 1, Relaxed);
            match add_crossfit(base, &c, step.item, id, parent_twin, matches!(step.kind, al::FurKind::OwnsBare(_)), pairs) {
                FurOut::Done => {
                    live.push(al::LiveCrossfit { item: step.item, rig: want_rig, id });
                    added_any = true;
                    ev(
                        "add_items_crossfit_added",
                        &[
                            ("item", hex32(step.item)),
                            ("rig", want_rig.as_str().into()),
                            ("id", hex32(id)),
                            ("parent", hex32(parent_twin.unwrap_or(step.item))),
                        ],
                    );
                }
                FurOut::Refused(why) => {
                    ev("add_items_crossfit_refused", &[("item", hex32(step.item)), ("rig", want_rig.as_str().into()), ("id", hex32(id)), ("why", why.clone())]);
                    if !transient_child_err(&why) && why != "item_not_in_table" {
                        if let Ok(mut r) = CROSSFIT_REFUSED.lock() {
                            if !r.contains(&(step.item, want_rig)) {
                                r.push((step.item, want_rig));
                            }
                        }
                    }
                    break;
                }
                FurOut::Fault => {
                    faulted = true;
                    break;
                }
            }
        }
    }
    if added_any {
        if let Ok(mut g) = al::LIVE_CROSSFIT.write() {
            *g = live;
        }
        if notify_refresh {
            crate::probe_logic::bump_takeover_pick();
        }
    }
    added_any
}

/// Script thread (`pack_hold`), when a pack of the title's is in: builds the female items for its fur items at once,
/// and updates the lazy crossfit plan before the next dress reads them.
pub fn fur_after_pack(base: usize) {
    // a held pack's items are in the table before their pack is (their elements come with it), so the record count
    // does not move: the build looks again (run 12-19: the fox shoes 8c896b7a came in 33 s after the build, no female item)
    FUR_PACK_IN.store(true, Relaxed);
    CROSSFIT_PACK_IN.store(true, Relaxed);
    // items refused for a pack that was not in (twins, female fur items, crossfit) are asked again; garment kits wait on this too
    TWIN_RETRY.store(true, Relaxed);
    GARMENT_PACK_IN.store(true, Relaxed);
    if let Ok(mut m) = FUR_MISSING.lock() {
        m.clear();
    }
    if let Ok(mut r) = CROSSFIT_REFUSED.lock() {
        r.clear();
    }
    // models whose original was not in the registry at start are looked at again now
    crate::fur_copies::pack_in(base);
    if mode() == Mode::On && !FAULTED.load(Relaxed) {
        fur_tick(base, true);
        crossfit_tick(base, true);
    }
}

/// Fur list items logged as having no female item (each once a session).
static FUR_SAID_NONE: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static TWINS_REV: AtomicU64 = AtomicU64::new(0);
static FUR_NO_FEMALE_REV: AtomicU64 = AtomicU64::new(0);

/// Revision counter bumped whenever `LIVE_TWINS` changes (lets the 120 Hz overlay skip unchanged lock+alloc).
pub fn twins_rev() -> u64 {
    TWINS_REV.load(Acquire)
}

/// Revision counter bumped whenever `FUR_SAID_NONE` changes.
pub fn fur_no_female_rev() -> u64 {
    FUR_NO_FEMALE_REV.load(Acquire)
}

/// Every item of the fur list (`villain-wear-furry.tsv`) that is in the table but has no female item, logged once
/// with its parent and its elements' variations and drawables: the models that still need a fitted female copy
/// (owner 12-19: "Every male fur item needs a female version"). Read-only.
/// Fur items with no female item (logged at the build): the grid does not fit them to a female body.
pub fn fur_without_female() -> Vec<u32> {
    FUR_SAID_NONE.lock().map(|g| g.clone()).unwrap_or_default()
}

fn say_fur_without_female(base: usize, made: &[al::LiveFur]) {
    let text = crate::read_data_or_builtin(crate::furry_aggro::LIST_FILE, 1024 * 1024);
    let (items, _) = text.as_deref().map(crate::furry_aggro_logic::parse_furry_list).unwrap_or_default();
    let Ok(mut said) = FUR_SAID_NONE.lock() else { return };
    let mut added = false;
    for item in items {
        if made.iter().any(|f| f.item == item) || said.contains(&item) {
            continue;
        }
        let Ok(Some((_, raw, els))) = read_record(base, item) else { continue };
        said.push(item);
        added = true;
        let parent = Rec::parse(&raw).map_or(0, |r| r.parent);
        let list: Vec<String> = els.iter().filter_map(|e| Elem::parse(e)).map(|e| format!("{}:{:016x}", hex32(e.var), e.drawable)).collect();
        for e in els.iter().filter_map(|e| Elem::parse(e)) {
            crate::fur_copies::note_uncopied(item, e.drawable);
        }
        crate::log(&format!("female fur: {} has no female item (parent {}, elements [{}])", hex32(item), hex32(parent), list.join(" ")));
    }
    if added {
        FUR_NO_FEMALE_REV.fetch_add(1, Release);
    }
}

/// One slice of the build (all of it with `hurry`); returns what is left.
fn fur_step(base: usize, job: FurJob, cache: &mut FurScanCache, hurry: bool) -> FurJob {
    let mut job = job;
    loop {
        job = match job {
            FurJob::Scan { pairs, mut prog } => match scan_fur_records(base, &pairs, &mut prog, if hurry { usize::MAX } else { FUR_SCAN_PER_TICK }, &mut cache.recs) {
                Err(why) => {
                    cache.clear();
                    crate::log(&format!("female fur: item table not read ({why}); no female fur items"));
                    return FurJob::Done;
                }
                Ok(true) => FurJob::Scan { pairs, prog },
                Ok(false) => {
                    cache.count = prog.total;
                    cache.pairs = pairs.clone();
                    cache.first_key = prog.first_key;
                    cache.last_key = prog.last_key;
                    // items that already have a female item (or were refused one) keep what they have
                    let made = al::LIVE_FUR.read().map(|l| l.clone()).unwrap_or_default();
                    let missing = FUR_MISSING.lock().map(|m| m.clone()).unwrap_or_default();
                    let first = made.is_empty() && missing.is_empty();
                    let plan: Vec<_> = al::fur_plan(&cache.recs).into_iter().filter(|(i, _)| !made.iter().any(|f| f.item == *i) && !missing.contains(i)).collect();
                    if plan.is_empty() {
                        if first {
                            crate::log("female fur: no item names a fur model with a fitted copy");
                        } else {
                            FUR_QUIET.store(true, Relaxed);
                        }
                        return FurJob::Done;
                    }
                    FurJob::Add { pairs, plan, k: 0, made, refused: Vec::new(), missing }
                }
            },
            FurJob::Add { pairs, plan, mut k, mut made, mut refused, mut missing } => {
                let c = match calls(base) {
                    Ok(c) => c,
                    Err(why) => {
                        crate::log(&format!("female fur: {why}; no female fur items"));
                        return FurJob::Done;
                    }
                };
                let end = if hurry { plan.len() } else { (k + FUR_ADDS_PER_TICK).min(plan.len()) };
                let mut faulted = false;
                while k < end {
                    let (item, kind) = plan[k];
                    let id = FUR_NEXT_ID.load(Relaxed);
                    k += 1;
                    if id > al::FUR_LAST {
                        refused.push(format!("{} (no ids left)", hex32(item)));
                        missing.push(item);
                        continue;
                    }
                    let parent_female = match kind {
                        al::FurKind::Owns => None,
                        al::FurKind::Inherits(p) | al::FurKind::OwnsBare(p) => match made.iter().find(|f| f.item == p) {
                            Some(f) => Some(f.id),
                            None => {
                                // its parent got none: neither does it
                                missing.push(item);
                                continue;
                            }
                        },
                    };
                    // an id once tried is never tried again (a refusal may have left it half made)
                    FUR_NEXT_ID.store(id + 1, Relaxed);
                    match add_fur(base, &c, item, id, parent_female, matches!(kind, al::FurKind::OwnsBare(_)), &pairs) {
                        FurOut::Done => made.push(al::LiveFur { item, id }),
                        FurOut::Refused(why) => {
                            ev("add_items_fur_refused", &[("item", hex32(item)), ("id", hex32(id)), ("why", why.clone())]);
                            refused.push(format!("{} ({why})", hex32(item)));
                            missing.push(item);
                        }
                        FurOut::Fault => {
                            missing.extend(plan[k..].iter().map(|p| p.0));
                            missing.push(item);
                            refused.push(format!("{} (fault; the rest skipped)", hex32(item)));
                            faulted = true;
                            break;
                        }
                    }
                }
                // what is made is worn at once, even before the rest is built
                if let Ok(mut g) = al::LIVE_FUR.write() {
                    *g = made.clone();
                }
                if k < plan.len() && !faulted {
                    return FurJob::Add { pairs, plan, k, made, refused, missing };
                }
                let owns = plan.iter().filter(|p| p.1 == al::FurKind::Owns).count();
                let new = made.iter().filter(|f| plan.iter().any(|p| p.0 == f.item)).count();
                crate::log(&format!(
                    "female fur: {new} {}female item(s) for {} fur item(s) ({owns} own a fur model, {} inherit one){}",
                    if made.len() > new { "more " } else { "" },
                    plan.len(),
                    plan.len() - owns,
                    if refused.is_empty() { String::new() } else { format!("; none for {}; item table {}", refused.join(", "), read_table(base).map_or_else(str::to_string, |t| t.1.decoded())) }
                ));
                if let Ok(mut g) = FUR_MISSING.lock() {
                    *g = missing;
                }
                say_fur_without_female(base, &made);
                crate::probe_logic::bump_takeover_pick();
                return FurJob::Done;
            }
            other => return other,
        };
        if !hurry {
            return job;
        }
    }
}

fn check_table_layout(base: usize, recs_at: usize) -> Result<u32, &'static str> {
    // the table's own lookup must find the first record where the scan reads it (layout check)
    let mut first = [0u8; REC];
    let key = if mem::bytes(recs_at, &mut first) { Rec::parse(&first).map_or(0, |r| r.key) } else { 0 };
    match metaped_lookup(&ProcMem, base, al::ITEM_TYPE, key)? {
        Lookup::Found(a) if a == recs_at && key != 0 => Ok(key),
        _ => Err("record_vector_layout_differs"),
    }
}

fn record_key_at(recs_at: usize, idx: usize) -> Option<u32> {
    let mut raw = [0u8; REC];
    mem::bytes(recs_at + idx * REC, &mut raw).then(|| Rec::parse(&raw).map_or(0, |r| r.key)).filter(|&k| k != 0)
}

/// Up to `n` records of the title's item table from `p.next`, each as (key, parent, owns elements, owns one
/// naming a male fur model in `pairs`, owns bare elements), appended to `out`. `Ok(true)` while records remain. Read-only.
fn scan_fur_records(base: usize, pairs: &[(u64, u64)], p: &mut FurScanProg, n: usize, out: &mut Vec<(u32, u32, bool, bool, bool)>) -> Result<bool, &'static str> {
    let (_, hdr) = read_table(base)?;
    if hdr.built != 1 || hdr.count == 0 || hdr.count > hdr.cap {
        return Err("table_not_built");
    }
    let recs_at = plausible(hdr.records).ok_or("records_implausible")?;
    let total = hdr.count as usize;
    p.total = total;
    if p.check_layout || p.next == 0 || p.next >= total {
        let key0 = check_table_layout(base, recs_at)?;
        p.check_layout = false;
        if let Some((ek_first, ek_last)) = p.expect_keys.take() {
            let prefix_ok = p.next > 0
                && p.next < total
                && !out.is_empty()
                && key0 == ek_first
                && record_key_at(recs_at, p.next - 1) == Some(ek_last);
            if !prefix_ok {
                out.clear();
                p.next = 0;
                p.first_key = key0;
                p.last_key = 0;
            }
        } else if p.next >= total {
            out.clear();
            p.next = 0;
            p.first_key = key0;
            p.last_key = 0;
        } else if p.next == 0 {
            p.first_key = key0;
            p.last_key = 0;
        }
    }
    let from = p.next;
    let to = from.saturating_add(n).min(total);
    let mut all = vec![0u8; (to - from) * REC];
    if !mem::bytes(recs_at + from * REC, &mut all) {
        return Err("records_unreadable");
    }
    let mut els = Vec::new();
    for raw in all.chunks_exact(REC) {
        let Some(r) = Rec::parse(raw) else { continue };
        if r.key == 0 {
            continue;
        }
        let owns = r.count > 0 && r.elems != 0;
        let mut names = false;
        let mut bare = false;
        if owns && r.count <= al::MAX_ELEMS && r.count <= r.cap {
            if let Some(ep) = plausible(r.elems) {
                els.resize(r.count as usize * ELEM, 0);
                if mem::bytes(ep, &mut els) {
                    names = els.chunks_exact(ELEM).filter_map(Elem::parse).any(|e| e.drawable != 0 && pairs.iter().any(|(o, _)| *o == e.drawable));
                    bare = els.chunks_exact(ELEM).filter_map(Elem::parse).all(|e| e.drawable == 0);
                }
            }
        }
        out.push((r.key, r.parent, owns, names, bare));
    }
    p.last_key = all.chunks_exact(REC).last().and_then(Rec::parse).map_or(0, |r| r.key);
    p.next = to;
    Ok(to < total)
}

enum FurOut {
    Done,
    Refused(String),
    Fault,
}

/// One female fur item: `item`'s live record under `id`; owning copies of its elements with the copies' models
/// (`parent_female` None, parent = the item), or inheriting from its parent's female item. Reserve + Add as the
/// colourways (only with free room, never a resize); readback.
fn add_fur(base: usize, c: &Calls, item: u32, id: u32, parent_female: Option<u32>, keep_own: bool, pairs: &[(u64, u64)]) -> FurOut {
    let (raw, own) = match read_record(base, item) {
        Ok(Some((_, raw, own))) => (raw, own),
        Ok(None) => return FurOut::Refused("item_not_in_table".into()),
        Err(why) => return FurOut::Refused(why.into()),
    };
    let elems: Vec<[u8; ELEM]> = match parent_female {
        Some(_) if keep_own => own.clone(),
        Some(_) => Vec::new(),
        None => match al::fur_elements(&own, pairs) {
            Some(e) => e,
            None => return FurOut::Refused("no_element_names_a_fur_model".into()),
        },
    };
    let parent = parent_female.unwrap_or(item);
    add_shared_item(base, c, item, id, parent, &raw, elems, al::build_fur_record)
}

/// `item`'s live record `raw` as the new item `id` (parent `parent`) owning `elems`, built by `build` (record, id,
/// parent, element pointer, count). Shared by the female fur items and the Garment Studio items.
#[allow(clippy::too_many_arguments)]
fn add_shared_item(base: usize, c: &Calls, item: u32, id: u32, parent: u32, raw: &[u8; REC], elems: Vec<[u8; ELEM]>, build: fn(&[u8; REC], u32, u32, u64, u32) -> Result<[u8; REC], &'static str>) -> FurOut {
    let ty = u32::from(al::ITEM_TYPE);
    let ptr = if elems.is_empty() { 0 } else { elems.as_ptr() as u64 };
    let src = match build(raw, id, parent, ptr, elems.len() as u32) {
        Ok(r) => SrcRec(r),
        Err(why) => return FurOut::Refused(why.into()),
    };
    let want_models: Vec<u64> = elems.iter().filter_map(|e| Elem::parse(e)).map(|e| e.drawable).collect();
    let matches = |r: &Rec, els: &[[u8; ELEM]]| {
        r.key == id && r.parent == parent && r.count as usize == elems.len() && els.iter().filter_map(|e| Elem::parse(e)).map(|e| e.drawable).eq(want_models.iter().copied())
    };
    if let Err(f) = crate::guard::guarded(|| (c.enter)(c.lock)) {
        fault("fur_lock_enter", f);
        return FurOut::Fault;
    }
    let pre = (|| -> Result<(TableHdr, Option<bool>), &'static str> {
        let (_, h) = read_table(base)?;
        let st = read_record(base, id)?.map(|(_, raw, els)| Rec::parse(&raw).is_some_and(|r| matches(&r, &els)));
        Ok((h, st))
    })();
    if let Err(f) = crate::guard::guarded(|| (c.leave)(c.lock)) {
        fault("fur_lock_leave", f);
        return FurOut::Fault;
    }
    let hdr = match pre {
        Ok((_, Some(true))) => return FurOut::Done, // ours from before (the mod reloaded in this game session)
        Ok((_, Some(false))) => return FurOut::Refused(format!("id_{id:08x}_taken")),
        Ok((h, None)) => h,
        Err(why) => return FurOut::Refused(why.into()),
    };
    if let Err(why) = hdr.room_for_one() {
        return FurOut::Refused(why.into());
    }
    match crate::guard::guarded(|| (c.lookup)(ty, id)) {
        Ok(0) => {}
        Ok(p) => return FurOut::Refused(format!("game_lookup_found_{id:08x}_at_{p:#x}")),
        Err(f) => {
            fault("fur_lookup", f);
            return FurOut::Fault;
        }
    }
    if let Err(f) = crate::guard::guarded(|| (c.reserve)(ty, 1)) {
        fault("fur_reserve", f);
        return FurOut::Fault;
    }
    match read_table(base) {
        Ok((_, h)) if h.cap == hdr.cap && h.records == hdr.records => {}
        Ok((_, h)) => {
            ev("add_items_warn", &[("what", "table_changed_at_reserve".into()), ("before", hdr.decoded()), ("after", h.decoded())]);
            return FurOut::Refused("table_changed_at_reserve".into());
        }
        Err(why) => return FurOut::Refused(why.into()),
    }
    // the title copies the record and its element list (deep) inside Add; `elems` outlives the call
    if let Err(f) = crate::guard::guarded(|| (c.add)(ty, src.0.as_ptr())) {
        fault("fur_add", f);
        return FurOut::Fault;
    }
    match read_record(base, id) {
        Ok(Some((_, raw, els))) if Rec::parse(&raw).is_some_and(|r| matches(&r, &els)) => {}
        Ok(Some((_, raw, _))) => return FurOut::Refused(format!("readback_differs_{}", Rec::parse(&raw).map_or("-".into(), |r| r.decoded()))),
        Ok(None) => return FurOut::Refused("not_found_after_add".into()),
        Err(why) => return FurOut::Refused(why.into()),
    }
    // the title resolves the default variation on the female item wherever it does on the item
    match has_var(c, ty, item, al::DEFAULT_VAR).and_then(|on_item| Ok(!on_item || has_var(c, ty, id, al::DEFAULT_VAR)?)) {
        Ok(true) => FurOut::Done,
        Ok(false) => FurOut::Refused("default_variation_not_found_after_add".into()),
        Err(f) => {
            fault("fur_has_var", f);
            FurOut::Fault
        }
    }
}

/// Refusals that only mean "not yet": the item's pack is not in the table yet (fur pack 2571 comes in after the first
/// looks are built) or the table is not built. Such a pair is asked again by a later dress pass.
fn cw_not_yet(why: &str) -> bool {
    why == "parent_not_in_table" || why == "table_not_built"
}

/// Pairs refused for "not yet", logged once each; at most `CW_RETRIES` refusals before the refusal stays.
static CW_LATER: Mutex<Vec<(u32, cac_core::colourway::Colourway, u32)>> = Mutex::new(Vec::new());
const CW_RETRIES: u32 = 40;

/// A refused colourway is remembered (id None): the pair stays the plain item, never retried this session. A "not
/// yet" refusal (`cw_not_yet`) frees its id and is not remembered, so the next dress pass asks for it again.
fn cw_refuse(parent: u32, cw: cac_core::colourway::Colourway, id: Option<u32>, why: &str) {
    if cw_not_yet(why) {
        let tries = CW_LATER.lock().map_or(CW_RETRIES, |mut l| match l.iter_mut().find(|x| x.0 == parent && x.1 == cw) {
            Some(x) => {
                x.2 += 1;
                x.2
            }
            None => {
                l.push((parent, cw, 1));
                1
            }
        });
        if tries < CW_RETRIES {
            if let (Some(id), Ok(mut t)) = (id, CW_TAKEN.lock()) {
                t.retain(|x| *x != id);
            }
            if tries == 1 && crate::probe_live::log_running() {
                crate::log(&format!("colourways: {} {} waits ({why}); asked again once the item is in", hex32(parent), cw.decoded()));
            }
            return;
        }
    }
    ev("add_items_colourway_refused", &[("parent", hex32(parent)), ("colourway", cw.decoded()), ("id", id.map_or("-".into(), hex32)), ("why", why.into())]);
    // the pair is never retried this session (below), so this is once per item and colourway
    if crate::probe_live::log_running() {
        crate::log(&format!("colourways: {} {} refused ({why}); the plain item is worn", hex32(parent), cw.decoded()));
    }
    if let Ok(mut g) = al::LIVE_COLOURWAYS.write() {
        g.push(al::LiveColourway { parent, cw, id: None });
    }
}

/// One colourway child: the parent's live record copied with our key, parent, no elements and the colourway's
/// palette + rows; Reserve + Add as the twin fallback (only with free room, never a resize); readback.
fn add_colourway(base: usize, c: &Calls, parent: u32, cw: cac_core::colourway::Colourway, id: u32) -> Out {
    let ty = u32::from(al::ITEM_TYPE);
    let parent_raw = match read_record(base, parent) {
        Ok(Some((_, raw, _))) => raw,
        Ok(None) => return Out::Refused("parent_not_in_table".into()),
        Err(why) => return Out::Refused(why.into()),
    };
    let src = match al::build_colourway_record(&parent_raw, id, parent, cw) {
        Ok(r) => SrcRec(r),
        Err(why) => return Out::Refused(why.into()),
    };
    if let Err(f) = crate::guard::guarded(|| (c.enter)(c.lock)) {
        fault("cw_lock_enter", f);
        return Out::Fault;
    }
    let pre = (|| -> Result<(TableHdr, IdState), &'static str> {
        let (_, h) = read_table(base)?;
        let st = match read_record(base, id)? {
            None => IdState::Free,
            Some((_, raw, _)) => al::colourway_id_state(Rec::parse(&raw).as_ref(), &src.0),
        };
        Ok((h, st))
    })();
    if let Err(f) = crate::guard::guarded(|| (c.leave)(c.lock)) {
        fault("cw_lock_leave", f);
        return Out::Fault;
    }
    let (hdr, st) = match pre {
        Ok(x) => x,
        Err(why) => return Out::Refused(why.into()),
    };
    let done = LiveTwin { item: parent, rig: al::Rig::Mr1, method: Method::ChildItem(id) };
    match st {
        IdState::Ours => {
            ev("add_items_colourway_added", &[("parent", hex32(parent)), ("id", hex32(id)), ("colourway", cw.decoded()), ("how", "already_in_table_this_session".into())]);
            return Out::Done(done);
        }
        IdState::Foreign => return Out::Refused(format!("id_{id:08x}_taken")),
        IdState::Free => {}
    }
    if let Err(why) = hdr.room_for_one() {
        return Out::Refused(why.into());
    }
    match crate::guard::guarded(|| (c.lookup)(ty, id)) {
        Ok(0) => {}
        Ok(p) => return Out::Refused(format!("game_lookup_found_{id:08x}_at_{p:#x}")),
        Err(f) => {
            fault("cw_lookup", f);
            return Out::Fault;
        }
    }
    ev("add_items_colourway_plan", &[("parent", hex32(parent)), ("id", hex32(id)), ("colourway", cw.decoded()), ("parent_hex", al::hex(&parent_raw)), ("source", al::hex(&src.0)), ("hdr", hdr.decoded())]);
    if let Err(f) = crate::guard::guarded(|| (c.reserve)(ty, 1)) {
        fault("cw_reserve", f);
        return Out::Fault;
    }
    match read_table(base) {
        Ok((_, h)) if h.cap == hdr.cap && h.records == hdr.records => {}
        Ok((_, h)) => {
            ev("add_items_warn", &[("what", "table_changed_at_reserve".into()), ("before", hdr.decoded()), ("after", h.decoded())]);
            return Out::Refused("table_changed_at_reserve".into());
        }
        Err(why) => return Out::Refused(why.into()),
    }
    if let Err(f) = crate::guard::guarded(|| (c.add)(ty, src.0.as_ptr())) {
        fault("cw_add", f);
        return Out::Fault;
    }
    let raw = match read_record(base, id) {
        Ok(Some((_, raw, _))) => raw,
        Ok(None) => return Out::Refused("not_found_after_add".into()),
        Err(why) => return Out::Refused(why.into()),
    };
    let r = Rec::parse(&raw).unwrap();
    let var_ok = match has_var(c, ty, id, al::DEFAULT_VAR) {
        Ok(v) => v,
        Err(f) => {
            fault("cw_has_var", f);
            return Out::Fault;
        }
    };
    ev("add_items_colourway_readback", &[("parent", hex32(parent)), ("id", hex32(id)), ("hex", al::hex(&raw)), ("decoded", r.decoded()), ("default_via_parent", var_ok.to_string())]);
    if let Err(why) = al::verify_colourway(&r, &src.0) {
        return Out::Refused(format!("readback:{why}"));
    }
    if !var_ok {
        return Out::Refused("variation_check_says_no".into());
    }
    if let Some(ft) = crate::probe_logic::FIT_TABLE.get() {
        ft.set_answer(id, true);
    }
    ev("add_items_colourway_added", &[("parent", hex32(parent)), ("id", hex32(id)), ("colourway", cw.decoded())]);
    Out::Done(done)
}

/// DllMain DETACH (loader lock: no logging, no locks): an element twin is detached (count 0, element leaked) so the
/// game never meets a var the next DLL does not know about. A failure is a failed write, never a fault.
pub fn unload() {
    restore_stock();
    let at = DETACH_REC.swap(0, AcqRel);
    if at == 0 {
        return;
    }
    if mem::u64(at + 0x10) == Some(DETACH_PTR.load(Acquire)) && mem::u32(at + 0xc) == Some(1) {
        let zero = 0u32.to_le_bytes();
        let _ = crate::mem::write_bytes(at + 0xc, &zero);
    }
}

/// One record through the memory replica of the game's lookup: its address, bytes and elements (bounded).
pub(crate) fn read_record(base: usize, id: u32) -> Result<Option<(usize, [u8; REC], Vec<[u8; ELEM]>)>, &'static str> {
    let at = match metaped_lookup(&ProcMem, base, al::ITEM_TYPE, id)? {
        Lookup::Found(a) => a,
        Lookup::Absent => return Ok(None),
        Lookup::NotBuilt => return Err("table_not_built"),
    };
    let mut raw = [0u8; REC];
    if !mem::bytes(at, &mut raw) {
        return Err("record_unreadable");
    }
    let r = Rec::parse(&raw).ok_or("record_short")?;
    let mut els = Vec::new();
    if r.count > 0 {
        if r.count > al::MAX_ELEMS || r.count > r.cap {
            return Err("element_count_implausible");
        }
        let p = plausible(r.elems).ok_or("element_pointer_implausible")?;
        let mut all = vec![0u8; r.count as usize * ELEM];
        if !mem::bytes(p, &mut all) {
            return Err("elements_unreadable");
        }
        els = all.chunks_exact(ELEM).map(|c| c.try_into().unwrap()).collect();
    }
    Ok(Some((at, raw, els)))
}

fn read_table(base: usize) -> Result<(usize, TableHdr), &'static str> {
    let tables = plausible(ProcMem.u64(base + METAPED_TABLES).ok_or("tables_unreadable")?).ok_or("tables_implausible")?;
    let tbl = tables + usize::from(al::ITEM_TYPE) * TABLE;
    let mut b = [0u8; TABLE];
    if !mem::bytes(tbl, &mut b) {
        return Err("table_unreadable");
    }
    Ok((tbl, TableHdr::parse(&b).ok_or("table_short")?))
}

/// Step 1, read-only. Returns what each record showed.
fn dump(base: usize) -> Vec<(u32, Seen)> {
    match read_table(base) {
        Ok((at, h)) => ev("add_items_table", &[("type", al::ITEM_TYPE.to_string()), ("at", hex64(at as u64)), ("hdr", h.decoded()), ("room_for_one", h.room_for_one().err().unwrap_or("yes").into())]),
        Err(why) => ev("add_items_table", &[("type", al::ITEM_TYPE.to_string()), ("error", why.into())]),
    }
    let mut out = Vec::new();
    for (id, label, file_rec, file_els) in al::DUMPED {
        let mut s = Seen::default();
        match read_record(base, id) {
            Ok(Some((at, raw, els))) => {
                let r = Rec::parse(&raw).unwrap();
                ev("add_items_record", &[("id", hex32(id)), ("what", label.into()), ("at", hex64(at as u64)), ("hex", al::hex(&raw)), ("file", al::hex(file_rec)), ("decoded", r.decoded())]);
                s.checks = al::check_record(&r, file_rec);
                for (i, e) in els.iter().enumerate() {
                    let d = Elem::parse(e).unwrap();
                    ev("add_items_element", &[("id", hex32(id)), ("i", i.to_string()), ("at", hex64(r.elems + (i * ELEM) as u64)), ("hex", al::hex(e)), ("decoded", d.decoded())]);
                    s.elems.push(d);
                }
                s.checks.extend(al::check_elements(&s.elems, file_els));
                for c in s.checks.iter().filter(|c| !c.ok()) {
                    ev("add_items_check", &[("id", hex32(id)), ("field", c.what.clone()), ("live", hex64(c.live)), ("file", hex64(c.file)), ("match", "no".into())]);
                }
                ev("add_items_checked", &[("id", hex32(id)), ("fields", s.checks.len().to_string()), ("all_match", if s.all_ok() { "yes" } else { "no" }.into())]);
                s.rec = Some(r);
                s.raw = Some(raw);
                s.raw_elems = els;
            }
            Ok(None) => ev("add_items_record", &[("id", hex32(id)), ("what", label.into()), ("found", "no".into())]),
            Err(why) => ev("add_items_record", &[("id", hex32(id)), ("what", label.into()), ("error", why.into())]),
        }
        out.push((id, s));
    }
    out
}

fn refuse(t: &TwinSpec, why: &str) {
    ev("add_items_refused", &[("item", hex32(t.item)), ("rig", t.rig.as_str().into()), ("donor", hex32(t.donor)), ("why", why.into())]);
}

fn fault(step: &str, f: crate::guard::Fault) {
    FAULTED.store(true, Relaxed);
    ev("add_items_fault", &[("step", step.into()), ("code", hex32(f.code)), ("at", hex64(f.address as u64)), ("data", hex64(f.data as u64)), ("feature", "off_for_the_session".into())]);
}

#[repr(C, align(16))]
struct SrcRec([u8; REC]);
#[repr(C, align(16))]
struct SrcElem([u8; ELEM]);

/// The game routines, after their bytes were checked.
struct Calls {
    lock: usize,
    enter: extern "win64" fn(usize),
    leave: extern "win64" fn(usize),
    lookup: extern "win64" fn(u32, u32) -> u64,
    reserve: extern "win64" fn(u32, u64),
    add: extern "win64" fn(u32, *const u8),
    has_var: extern "win64" fn(u32, u32, u32) -> u8,
    alloc: extern "win64" fn(u32, u64) -> u64,
    elem_copy: extern "win64" fn(u64, *const u8) -> u64,
}

fn calls(base: usize) -> Result<Calls, String> {
    // the item lock is the title's; taken from any other thread it races the script thread's own use
    if !crate::script_host::on_script_turn() {
        return Err("not_on_the_script_turn".into());
    }
    for s in [&S_RESERVE, &S_ADD, &S_LOOKUP, &S_HAS_VAR, &S_ALLOC, &S_ELEM_COPY, &S_LOCK_ENTER, &S_LOCK_LEAVE] {
        if !site_ok(base, s) {
            return Err(format!("routine_bytes_differ_at_{:#x}", s.rva));
        }
    }
    // SAFETY: each routine's first 16 bytes were checked against game_scarlett_master.exe 1.0.2.1; every call is
    // guarded and passes our own buffers or game records read just before.
    unsafe {
        Ok(Calls {
            lock: base + al::RVA_ITEM_LOCK,
            enter: std::mem::transmute(base + S_LOCK_ENTER.rva),
            leave: std::mem::transmute(base + S_LOCK_LEAVE.rva),
            lookup: std::mem::transmute(base + S_LOOKUP.rva),
            reserve: std::mem::transmute(base + S_RESERVE.rva),
            add: std::mem::transmute(base + S_ADD.rva),
            has_var: std::mem::transmute(base + S_HAS_VAR.rva),
            alloc: std::mem::transmute(base + S_ALLOC.rva),
            elem_copy: std::mem::transmute(base + S_ELEM_COPY.rva),
        })
    }
}

/// A fault stops everything (feature off for the session).
enum Out {
    Done(LiveTwin),
    Refused(String),
    Fault,
}

/// Switches M7 (`86d1eaad`, Fox Custom Eyes) and M9 (`e97fe5f6`, Cat Custom Eyes) from 3-zone palette
/// tinting (`0xa7c8d8e0`, tint `0x00000000`) to direct-RGB diffuse (`0xfcef23e3`, tint `0x00ffffff`),
/// matching German Shepherd (`73a62cb1`) and Mask 4 (`b6f2da7a`) so `texture_override` renders full live
/// RGB fur zones and 256px swappable eyes cleanly without grayscale/palette scrambling.
pub(crate) fn patch_direct_diffuse_masks(base: usize) {
    const DIRECT_PALETTE: u32 = 0xfcef_23e3;
    const DIRECT_TINT: u32 = 0x00ff_ffff;
    for item in with_female_fur(&[0x86d1_eaad_u32, 0xe97f_e5f6_u32]) {
        let Ok(Some((at, raw, _))) = read_record(base, item) else { continue };
        let Some(rec) = Rec::parse(&raw) else { continue };
        if rec.palette == DIRECT_PALETTE && rec.tint == DIRECT_TINT {
            continue;
        }
        let ok_p = patch_stock(at + 0x1c, &DIRECT_PALETTE.to_le_bytes()).is_ok();
        let ok_t = patch_stock(at + 0x20, &DIRECT_TINT.to_le_bytes()).is_ok();
        crate::log(&format!(
            "add_items: patched custom-eye mask {} to direct-RGB diffuse (0xfcef23e3) old_palette={} old_tint={} ok_p={ok_p} ok_t={ok_t}",
            hex32(item),
            hex32(rec.palette),
            hex32(rec.tint),
        ));
    }
    // Pre-build set default colourways (Cat gloves -> Cat suit body, Fox feet -> Fox suit body) for both the male
    // stock items and their live Lucia female fur copies, only once each parent record is actually in the table so
    // `colourway_tick` never burns retries before pack 2571 loads. Standalone picks, Jason outside the Cat set, and
    // Reset keep the stock Cat gloves record untouched (blue `[0x90, 0x00, 0x06, 0x00]`).
    if let Ok(mut w) = CW_WANTS.lock() {
        let live_guard = al::LIVE_COLOURWAYS.read().ok();
        let live = live_guard.as_deref().map_or(&[][..], Vec::as_slice);
        for (item, cw) in SET_DEFAULT_COLOURWAYS {
            for parent in with_female_fur(&[item]) {
                if !matches!(read_record(base, parent), Ok(Some(_))) {
                    continue;
                }
                let x = (parent, cw);
                if !w.contains(&x) && !live.iter().any(|l| l.parent == parent && l.cw == cw) {
                    w.push(x);
                }
            }
        }
    }
}

/// `items` and their female fur items: a female item is a copy of the item's record made at the build, so a patch
/// of the item made after it never reaches Lucia (run 12-19: Cat gloves in the fox tint, Fox Mask with the stock
/// palette's pixelated eyes). The patches run again after every female build.
fn with_female_fur(items: &[u32]) -> Vec<u32> {
    let mut out = items.to_vec();
    if let Ok(l) = al::LIVE_FUR.read() {
        out.extend(l.iter().filter(|f| items.contains(&f.item)).map(|f| f.id));
    }
    out
}

fn run(base: usize, m: Mode) {
    let seen = dump(base);
    let by: Vec<(u32, &Seen)> = seen.iter().map(|(i, s)| (*i, s)).collect();
    let layout = al::layout_verified(&by);
    ev("add_items_layout", &[("verified", if layout.is_ok() { "yes" } else { "no" }.into()), ("why", layout.clone().err().unwrap_or_default()), ("var_at", "+0x00".into()), ("drawable_at", "+0x08".into())]);
    if m != Mode::On {
        ev("add_items_done", &[("mode", "dump".into()), ("writes", "0".into())]);
        return;
    }
    LAYOUT_OK.store(layout.is_ok(), Relaxed);
    if layout.is_ok() {
        patch_direct_diffuse_masks(base);
    }
    let twins = TWINS.lock().map(|t| t.clone()).unwrap_or_default();
    if let Err(why) = layout {
        for t in &twins {
            refuse(t, &format!("layout_not_verified:{why}"));
        }
        return;
    }
    let c = match calls(base) {
        Ok(c) => c,
        Err(why) => {
            for t in &twins {
                refuse(t, &why);
            }
            return;
        }
    };
    let all: Vec<usize> = (0..twins.len()).collect();
    let live = add_twins(base, &c, &twins, &all);
    note_table_seen(base);
    ev("add_items_done", &[("mode", "on".into()), ("twins", twins.len().to_string()), ("live", live.to_string())]);
}

/// Adds the twins `which` (indexes into `twins`); one refused for "not yet" is kept in `PENDING_TWINS` for the next
/// pack-in. Returns how many are live now.
fn add_twins(base: usize, c: &Calls, twins: &[TwinSpec], which: &[usize]) -> usize {
    let mut live = 0;
    for &i in which {
        let Some(t) = twins.get(i) else { continue };
        if al::LIVE_TWINS.read().is_ok_and(|l| l.iter().any(|x| x.item == t.item && x.rig == t.rig)) {
            continue;
        }
        match add_twin(base, c, t, i) {
            Out::Done(l) => {
                live += 1;
                if let Ok(mut g) = al::LIVE_TWINS.write() {
                    g.push(l);
                    TWINS_REV.fetch_add(1, Release);
                }
                if let Ok(mut p) = PENDING_TWINS.lock() {
                    p.retain(|x| *x != i);
                }
            }
            Out::Refused(why) => {
                if al::twin_not_yet(&why) {
                    if let Ok(mut p) = PENDING_TWINS.lock() {
                        if !p.contains(&i) {
                            p.push(i);
                        }
                    }
                }
                refuse(t, &why)
            }
            Out::Fault => break,
        }
    }
    live
}

/// Records the item table's identity (record vector, count): what a later read-back compares against.
fn note_table_seen(base: usize) {
    if let Ok((_, h)) = read_table(base) {
        TABLE_SEEN_RECORDS.store(h.records, Release);
        TABLE_SEEN_COUNT.store(h.count, Release);
    }
}

/// Script thread, every tick once built: when the table's record vector or count differs from the one our records were
/// built against, every twin, garment and female fur item is read back; the ones that no longer read are made again
/// (twins by `add_twins`, garments by `garment_tick`, fur items by the next fur build), and their stock patches are
/// done again. Kerosene/ExtendedShops method: verify against the live table, never assume the earlier write stayed.
fn table_watch(base: usize) {
    let Ok((_, h)) = read_table(base) else { return };
    let seen = (TABLE_SEEN_RECORDS.load(Acquire), TABLE_SEEN_COUNT.load(Acquire));
    if seen == (0, 0) {
        return note_table_seen(base);
    }
    if !al::table_moved(seen, &h) {
        return;
    }
    TABLE_SEEN_RECORDS.store(h.records, Release);
    TABLE_SEEN_COUNT.store(h.count, Release);
    let twins = al::LIVE_TWINS.read().map(|l| l.clone()).unwrap_or_default();
    let all = TWINS.lock().map(|t| t.clone()).unwrap_or_default();
    let mut lost_twins = Vec::new();
    for t in &twins {
        let ok = match t.method {
            al::Method::ChildItem(id) => read_record(base, id),
            al::Method::Element => read_record(base, t.item),
        };
        // an unreadable table is not proof that a record is gone
        if let Ok(found) = ok {
            if !found.is_some_and(|(_, raw, els)| Rec::parse(&raw).is_some_and(|r| al::twin_present(t, &r, &els))) {
                lost_twins.push(*t);
            }
        }
    }
    let mut lost_garments = 0;
    if let Ok(mut g) = GARMENT.try_lock() {
        let before = g.made.len();
        let kept: Vec<al::LiveGarment> = g
            .made
            .iter()
            .filter(|m| match read_record(base, m.id) {
                Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| al::item_present(&r, m.id, m.item))),
                Err(_) => true,
            })
            .cloned()
            .collect();
        lost_garments = before - kept.len();
        if lost_garments > 0 {
            let gone: Vec<String> = g.made.iter().filter(|m| !kept.iter().any(|k| k.id == m.id)).map(|m| m.kit.clone()).collect();
            g.tries.retain(|t| !gone.contains(&t.0));
            g.made = kept;
            if let Ok(mut live) = al::LIVE_GARMENT.write() {
                *live = g.made.clone();
            }
        }
    }
    let mut lost_fur = 0;
    if let Ok(mut live) = al::LIVE_FUR.write() {
        let before = live.len();
        live.retain(|f| match read_record(base, f.id) {
            Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| r.key == f.id)),
            Err(_) => true,
        });
        lost_fur = before - live.len();
    }
    if lost_fur > 0 {
        FUR_PACK_IN.store(true, Relaxed);
        FUR_RESCAN.store(true, Relaxed);
    }
    let mut lost_crossfit = 0;
    if let Ok(mut live) = al::LIVE_CROSSFIT.write() {
        let before = live.len();
        live.retain(|c| match read_record(base, c.id) {
            Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| r.key == c.id)),
            Err(_) => true,
        });
        lost_crossfit = before - live.len();
    }
    if lost_crossfit > 0 {
        CROSSFIT_PACK_IN.store(true, Relaxed);
        CROSSFIT_RESCAN.store(true, Relaxed);
        if let Ok(mut r) = CROSSFIT_REFUSED.lock() {
            r.clear();
        }
    }
    let mut evicted_eyes = Vec::new();
    if let Ok(mut live) = al::LIVE_EYES.write() {
        live.retain(|e| {
            let Some(id) = e.id else { return true };
            let keep = match read_record(base, id) {
                Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| r.key == id)),
                Err(_) => true,
            };
            if !keep {
                evicted_eyes.push(id);
            }
            keep
        });
    }
    if !evicted_eyes.is_empty() {
        for slot in &EYE_SWAP {
            let v = slot.load(Acquire);
            if v != 0 && evicted_eyes.contains(&(al::EYE_FIRST + (v & 0xff) as u32)) {
                slot.store(0, Release);
            }
        }
        if let Ok(mut t) = EYE_TAKEN.lock() {
            t.retain(|id| !evicted_eyes.contains(id));
        }
        crate::pswap::wears::clear_eye_look_misses();
    }
    let mut evicted_cw = Vec::new();
    if let Ok(mut live) = al::LIVE_COLOURWAYS.write() {
        live.retain(|c| {
            let Some(id) = c.id else { return true };
            let keep = match read_record(base, id) {
                Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| r.key == id && r.parent == c.parent)),
                Err(_) => true,
            };
            if !keep {
                evicted_cw.push(id);
            }
            keep
        });
    }
    if !evicted_cw.is_empty() {
        if let Ok(mut t) = CW_TAKEN.lock() {
            t.retain(|id| !evicted_cw.contains(id));
        }
    }
    let mut evicted_skins = Vec::new();
    if let Ok(mut live) = al::LIVE_SKINS.write() {
        live.retain(|s| {
            let Some(id) = s.id else { return true };
            let keep = match read_record(base, id) {
                Ok(found) => found.is_some_and(|(_, raw, _)| Rec::parse(&raw).is_some_and(|r| r.key == id && r.parent == s.key.base)),
                Err(_) => true,
            };
            if !keep {
                evicted_skins.push(id);
            }
            keep
        });
    }
    if !evicted_skins.is_empty() {
        if let Ok(mut t) = SKIN_TAKEN.lock() {
            t.retain(|id| !evicted_skins.contains(id));
        }
    }
    if lost_twins.is_empty() && lost_garments == 0 && lost_fur == 0 && lost_crossfit == 0 && evicted_eyes.is_empty() && evicted_cw.is_empty() && evicted_skins.is_empty() {
        return;
    }
    if let Ok(mut l) = al::LIVE_TWINS.write() {
        l.retain(|t| !lost_twins.contains(t));
        TWINS_REV.fetch_add(1, Release);
    }
    if let Ok(mut p) = PENDING_TWINS.lock() {
        for t in &lost_twins {
            if let Some(i) = all.iter().position(|x| x.item == t.item && x.rig == t.rig) {
                if !p.contains(&i) {
                    p.push(i);
                }
            }
        }
    }
    if !lost_twins.is_empty() {
        TWIN_RETRY.store(true, Relaxed);
    }
    // the stock records of a rebuilt table are the title's again
    DONE_FOX_FEET.store(false, Relaxed);
    if LAYOUT_OK.load(Relaxed) {
        patch_direct_diffuse_masks(base);
    }
    ev(
        "add_items_table_moved",
        &[
            ("hdr", h.decoded()),
            ("twins_lost", lost_twins.len().to_string()),
            ("garments_lost", lost_garments.to_string()),
            ("fur_lost", lost_fur.to_string()),
            ("crossfit_lost", lost_crossfit.to_string()),
            ("eyes_lost", evicted_eyes.len().to_string()),
            ("cw_lost", evicted_cw.len().to_string()),
            ("skins_lost", evicted_skins.len().to_string()),
        ],
    );
}

/// Script thread: asks the twins that were refused for "not yet", or lost from the table, again.
fn retry_twins(base: usize) {
    if !TWIN_RETRY.swap(false, Relaxed) {
        return;
    }
    let which = PENDING_TWINS.lock().map(|p| p.clone()).unwrap_or_default();
    if which.is_empty() {
        return;
    }
    let twins = TWINS.lock().map(|t| t.clone()).unwrap_or_default();
    let Ok(c) = calls(base) else { return };
    let live = add_twins(base, &c, &twins, &which);
    ev("add_items_twins_retried", &[("asked", which.len().to_string()), ("live", live.to_string())]);
}

fn add_twin(base: usize, c: &Calls, t: &TwinSpec, index: usize) -> Out {
    let ty = u32::from(al::ITEM_TYPE);
    let var = t.rig.var();
    let (at, raw) = match read_record(base, t.item) {
        Ok(Some((at, raw, _))) => (at, raw),
        Ok(None) => return Out::Refused("item_not_in_table".into()),
        Err(why) => return Out::Refused(why.into()),
    };
    let target = Rec::parse(&raw).unwrap();
    let donor_els = match read_record(base, t.donor) {
        Ok(Some((_, _, els))) => els,
        Ok(None) => return Out::Refused("donor_not_in_table".into()),
        Err(why) => return Out::Refused(why.into()),
    };
    let method = al::method_for(&target, index);
    let (src_var, want) = (if method == Method::Element { var } else { al::DEFAULT_VAR }, al::file_drawable(t.donor, t.donor_var));
    let elem = match al::build_element(&donor_els, t.donor_var, src_var, want) {
        Ok(e) => SrcElem(e),
        Err(why) => return Out::Refused(why.into()),
    };
    let drawable = Elem::parse(&elem.0).unwrap().drawable;
    match method {
        Method::Element => add_element(c, ty, t, at, &target, &elem, drawable),
        Method::ChildItem(id) => add_child(base, c, ty, t, id, &raw, &elem, drawable),
    }
}

fn has_var(c: &Calls, ty: u32, item: u32, var: u32) -> Result<bool, crate::guard::Fault> {
    crate::guard::guarded(|| (c.has_var)(ty, item, var)).map(|v| v != 0)
}

/// Method::Element: one game-allocated element, then three fields of the item's record under the item lock.
fn add_element(c: &Calls, ty: u32, t: &TwinSpec, at: usize, target: &Rec, elem: &SrcElem, drawable: u64) -> Out {
    let var = t.rig.var();
    let in_chain = match has_var(c, ty, t.item, var) {
        Ok(v) => v,
        Err(f) => {
            fault("has_var_before", f);
            return Out::Fault;
        }
    };
    if let Err(why) = al::element_write_ok(target, in_chain) {
        return Out::Refused(why.into());
    }
    let ptr = match crate::guard::guarded(|| (c.alloc)(8, ELEM as u64)) {
        Ok(p) if plausible(p).is_some() && p % 8 == 0 => p,
        Ok(p) => return Out::Refused(format!("alloc_returned_{p:#x}")),
        Err(f) => {
            fault("alloc", f);
            return Out::Fault;
        }
    };
    if let Err(f) = crate::guard::guarded(|| (c.elem_copy)(ptr, elem.0.as_ptr())) {
        fault("element_copy", f);
        return Out::Fault;
    }
    let mut copied = [0u8; ELEM];
    let e = mem::bytes(ptr as usize, &mut copied).then(|| Elem::parse(&copied)).flatten();
    if e.is_none_or(|e| e.var != var || e.drawable != drawable) {
        return Out::Refused("element_copy_readback_differs".into()); // the allocation is leaked, nothing attached
    }
    ev("add_items_plan", &[("item", hex32(t.item)), ("method", "element".into()), ("rig", t.rig.as_str().into()), ("var", hex32(var)), ("element", format!("{ptr:#x}")), ("from", format!("{:08x}:{:08x}", t.donor, t.donor_var)), ("record", hex64(at as u64)), ("before", target.decoded())]);
    // the write, under the item lock: pointer, cap, then count (aligned stores; the record vector is the game's heap)
    if let Err(f) = crate::guard::guarded(|| (c.enter)(c.lock)) {
        fault("lock_enter", f);
        return Out::Fault;
    }
    let mut now_raw = [0u8; REC];
    let still = mem::bytes(at, &mut now_raw) && Rec::parse(&now_raw) == Some(*target);
    let w = if still {
        // SAFETY: `at` is the live record read just before (8-aligned vector slot, read-write heap); guarded.
        crate::guard::guarded(|| unsafe {
            std::ptr::write_volatile((at + 0x10) as *mut u64, ptr);
            std::ptr::write_volatile((at + 0x08) as *mut u32, 1);
            std::ptr::write_volatile((at + 0x0c) as *mut u32, 1);
        })
    } else {
        Ok(())
    };
    let left = crate::guard::guarded(|| (c.leave)(c.lock));
    if let Err(f) = w {
        fault("record_write", f);
        return Out::Fault;
    }
    if let Err(f) = left {
        fault("lock_leave", f);
        return Out::Fault;
    }
    if !still {
        return Out::Refused("record_changed_before_write".into());
    }
    DETACH_PTR.store(ptr, Release);
    let _ = DETACH_REC.compare_exchange(0, at, AcqRel, Acquire);
    // readback
    let mut back = [0u8; REC];
    if !mem::bytes(at, &mut back) {
        return Out::Refused("record_unreadable_after_write".into());
    }
    let r = Rec::parse(&back).unwrap();
    let var_ok = match has_var(c, ty, t.item, var) {
        Ok(v) => v,
        Err(f) => {
            fault("has_var_after", f);
            return Out::Fault;
        }
    };
    let default_ok = has_var(c, ty, t.item, al::DEFAULT_VAR).unwrap_or(false);
    let hat_ok = has_var(c, ty, t.item, al::HAT_VAR).unwrap_or(false);
    ev("add_items_readback", &[("item", hex32(t.item)), ("hex", al::hex(&back)), ("decoded", r.decoded()), ("element", e.map_or("-".into(), |e| e.decoded())), ("has_rig_var", var_ok.to_string()), ("default_via_parent", default_ok.to_string()), ("hat_via_parent", hat_ok.to_string())]);
    if let Err(why) = al::verify_element_write(&r, e.as_ref(), var, drawable, ptr) {
        return Out::Refused(format!("readback:{why}"));
    }
    if !var_ok || !default_ok {
        return Out::Refused("variation_check_says_no".into());
    }
    ev("add_items_added", &[("item", hex32(t.item)), ("method", "element".into()), ("rig", t.rig.as_str().into()), ("var", hex32(var)), ("drawable", hex64(drawable))]);
    Out::Done(LiveTwin { item: t.item, rig: t.rig, method: Method::Element })
}

/// Method::ChildItem: Reserve + Add of a hidden child record (only with free room, never a resize).
#[allow(clippy::too_many_arguments)]
fn add_child(base: usize, c: &Calls, ty: u32, t: &TwinSpec, id: u32, target_raw: &[u8; REC], elem: &SrcElem, drawable: u64) -> Out {
    let src = match al::build_child_record(target_raw, id, elem.0.as_ptr() as u64) {
        Ok(r) => SrcRec(r),
        Err(why) => return Out::Refused(why.into()),
    };
    if let Err(f) = crate::guard::guarded(|| (c.enter)(c.lock)) {
        fault("lock_enter", f);
        return Out::Fault;
    }
    let pre = (|| -> Result<(TableHdr, IdState), &'static str> {
        let (_, h) = read_table(base)?;
        let st = match read_record(base, id)? {
            None => IdState::Free,
            Some((_, raw, els)) => {
                let r = Rec::parse(&raw).unwrap();
                let e = els.first().and_then(|e| Elem::parse(e));
                al::id_state(Some((&r, e.as_ref())), id, t.item, drawable)
            }
        };
        Ok((h, st))
    })();
    if let Err(f) = crate::guard::guarded(|| (c.leave)(c.lock)) {
        fault("lock_leave", f);
        return Out::Fault;
    }
    let (hdr, st) = match pre {
        Ok(x) => x,
        Err(why) => return Out::Refused(why.into()),
    };
    let done = LiveTwin { item: t.item, rig: t.rig, method: Method::ChildItem(id) };
    match st {
        IdState::Ours => {
            ev("add_items_added", &[("item", hex32(t.item)), ("method", "child".into()), ("id", hex32(id)), ("how", "already_in_table_this_session".into())]);
            return Out::Done(done);
        }
        IdState::Foreign => return Out::Refused(format!("id_{id:08x}_taken")),
        IdState::Free => {}
    }
    if let Err(why) = hdr.room_for_one() {
        return Out::Refused(why.into());
    }
    match crate::guard::guarded(|| (c.lookup)(ty, id)) {
        Ok(0) => {}
        Ok(p) => return Out::Refused(format!("game_lookup_found_{id:08x}_at_{p:#x}")),
        Err(f) => {
            fault("lookup", f);
            return Out::Fault;
        }
    }
    ev("add_items_plan", &[("item", hex32(t.item)), ("method", "child".into()), ("id", hex32(id)), ("source", al::hex(&src.0)), ("hdr", hdr.decoded())]);
    if let Err(f) = crate::guard::guarded(|| (c.reserve)(ty, 1)) {
        fault("reserve", f);
        return Out::Fault;
    }
    match read_table(base) {
        Ok((_, h)) if h.cap == hdr.cap && h.records == hdr.records => {}
        Ok((_, h)) => {
            ev("add_items_warn", &[("what", "table_changed_at_reserve".into()), ("before", hdr.decoded()), ("after", h.decoded())]);
            return Out::Refused("table_changed_at_reserve".into());
        }
        Err(why) => return Out::Refused(why.into()),
    }
    if let Err(f) = crate::guard::guarded(|| (c.add)(ty, src.0.as_ptr())) {
        fault("add", f);
        return Out::Fault;
    }
    let (raw, els) = match read_record(base, id) {
        Ok(Some((_, raw, els))) => (raw, els),
        Ok(None) => return Out::Refused("not_found_after_add".into()),
        Err(why) => return Out::Refused(why.into()),
    };
    let r = Rec::parse(&raw).unwrap();
    let e = els.first().and_then(|e| Elem::parse(e));
    let var_ok = match has_var(c, ty, id, al::DEFAULT_VAR) {
        Ok(v) => v,
        Err(f) => {
            fault("has_var", f);
            return Out::Fault;
        }
    };
    ev("add_items_readback", &[("item", hex32(t.item)), ("id", hex32(id)), ("hex", al::hex(&raw)), ("decoded", r.decoded()), ("element", e.map_or("-".into(), |e| e.decoded())), ("has_default_var", var_ok.to_string()), ("table", read_table(base).map(|(_, h)| h.decoded()).unwrap_or_default())]);
    if let Err(why) = al::verify_child(&r, e.as_ref(), &src.0, drawable) {
        return Out::Refused(format!("readback:{why}"));
    }
    if !var_ok {
        return Out::Refused("variation_check_says_no".into());
    }
    if let Some(ft) = crate::probe_logic::FIT_TABLE.get() {
        ft.set_answer(id, true);
    }
    ev("add_items_added", &[("item", hex32(t.item)), ("method", "child".into()), ("id", hex32(id)), ("rig", t.rig.as_str().into()), ("drawable", hex64(drawable))]);
    Out::Done(done)
}

/// Wear on the real player is allowed; logged once (a save may not keep an added variation or id: UNKNOWN).
fn warn_if_on_player(base: usize, now: u64) {
    if WARNED.load(Relaxed) || now % WARN_EVERY_MS >= TICK_MS {
        return;
    }
    let pr = read_player(&ProcMem, base);
    let Some(meta) = pr.meta else { return };
    let Ok((w, _)) = read_worn(&ProcMem, meta) else { return };
    let live = al::LIVE_TWINS.read().map(|l| l.clone()).unwrap_or_default();
    let body = player_body().and_then(al::Rig::of_body);
    let hit = w.iter().find(|s| al::is_added(s.item) || al::is_colourway(s.item) || al::is_skin_child(s.item) || live.iter().any(|t| t.item == s.item && Some(t.rig) == body));
    if let Some(s) = hit {
        WARNED.store(true, Relaxed);
        ev("add_items_warn", &[("what", "worn_by_the_player".into()), ("item", hex32(s.item)), ("note", "live_only_saves_may_not_keep_it".into())]);
    }
}


/// `head_probe = on` (diagnostic, read-only): once the played character has been seen for a while, logs which of the
/// worn items' records name a head drawable the head table (`catalog-heads.tsv`) knows, following the record's parent when
/// it owns no elements. It is what a private head copy would be made from (src/head_copy.rs).
static HEAD_PROBE: AtomicBool = AtomicBool::new(false);
static HEAD_PROBE_AT: AtomicU64 = AtomicU64::new(0);
static HEAD_PROBE_DONE: AtomicU32 = AtomicU32::new(0);

pub fn configure_head_probe(on: bool) {
    HEAD_PROBE.store(on, Relaxed);
}

fn head_probe_tick() {
    if !HEAD_PROBE.load(Relaxed) || HEAD_PROBE_DONE.load(Relaxed) >= 4 {
        return;
    }
    let base = crate::preview_copy::base();
    if base == 0 || crate::vise_link::save_loading(base) {
        return;
    }
    let now = now_ms();
    if HEAD_PROBE_AT.load(Relaxed) == 0 {
        HEAD_PROBE_AT.store(now + 25_000, Relaxed);
    }
    if now < HEAD_PROBE_AT.load(Relaxed) {
        return;
    }
    HEAD_PROBE_AT.store(now + 20_000, Relaxed);
    let Some(text) = crate::data_files::read_data_or_builtin("catalog-heads.tsv", 4 << 20) else {
        crate::log("head_probe: no head table");
        HEAD_PROBE_DONE.store(99, Relaxed);
        return;
    };
    let (heads, _) = cac_garment::headcopy::parse_table(&text);
    let names: Vec<(u64, &str, usize)> = heads
        .iter()
        .flat_map(|h| (0..3).map(move |l| (cac_garment::util::name64(&format!("{}{}", h.name, cac_garment::headcopy::LEVELS[l])), h.name.as_str(), l)))
        .chain(heads.iter().map(|h| (cac_garment::util::name64(&cac_garment::headcopy::copy_name(&h.name)), "COPY of ", 0)))
        .collect();
    let meta = read_player(&ProcMem, base).meta;
    let Some(worn) = meta.and_then(|m| read_worn(&ProcMem, m).ok()).map(|(w, _)| w) else {
        crate::log("head_probe: the played character's worn list is not readable yet");
        return;
    };
    HEAD_PROBE_DONE.fetch_add(1, Relaxed);
    let model = crate::face_sculpt::model_of(mem::u64(base + 0x0ab5_6e38).unwrap_or(0) as usize).unwrap_or(0);
    crate::log(&format!("head_probe: {} heads in the table, {} items worn, player model {model:#018x}", heads.len(), worn.len()));
    for w in &worn {
        let mut at = w.item;
        for depth in 0..4 {
            match read_record(base, at) {
                Ok(Some((_, raw, els))) => {
                    let Some(r) = Rec::parse(&raw) else { break };
                    let hits: Vec<String> = els
                        .iter()
                        .filter_map(|e| Elem::parse(e))
                        .filter_map(|e| names.iter().find(|n| n.0 == e.drawable).map(|n| format!("{}{} var {:#x} drawable {:016x}", n.1, cac_garment::headcopy::LEVELS[n.2], e.var, e.drawable)))
                        .collect();
                    if depth == 0 && HEAD_PROBE_DONE.load(Relaxed) == 1 {
                        let d: Vec<String> = els.iter().filter_map(|e| Elem::parse(e)).take(4).map(|e| format!("{:016x}", e.drawable)).collect();
                        crate::log(&format!("head_probe: worn {} slot {:#x} cat? record {} parent {} elems {} drawables {}", hex32(w.item), w.cat, hex32(at), hex32(r.parent), r.count, d.join(" ")));
                    }
                    if !hits.is_empty() {
                        crate::log(&format!("head_probe: item {} (slot {:#x}) -> record {} parent {} elems {} cat {:#x}: {}", hex32(w.item), w.cat, hex32(at), hex32(r.parent), r.count, r.category, if hits.is_empty() { "no head".into() } else { hits.join(", ") }));
                    }
                    if r.count > 0 || r.parent == 0 || r.parent == at {
                        break;
                    }
                    at = r.parent;
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
    }
}
