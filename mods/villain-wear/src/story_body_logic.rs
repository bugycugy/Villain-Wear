//! Story-body repair, the pure part: when the title equips a hollow story body (no eyes, head, torso or legs, only the
//! character's own remnants), a mixed `both_leads` damaged record (pieces of both leads with no anatomy), or a headless
//! story body (torso + legs present, head absent), which pieces to add or rebuild on that exact actor.
//!
//! Port of Modmee 0.43.7 `story_body.inc` (`hollow`, `both_leads`, `own_from_both`, `own_anatomy`, `inspect`, `own`,
//! the 1.0.2.1 stock tables), `repair_keeps.inc` (`with_his_own`: keeps Jason's beard/beard dye/tattoos and Lucia's
//! tattoos while stripping fresh-game stubble and donor-look pieces), and `bed_body.inc` (restore absent anatomy),
//! GPL-3.0-or-later.
//!
//! `place()` falls back to live metaped slot lookups (`probe_logic::known_slot` or caller-provided slot closure in
//! `*_with`) so unknown foreign eyes classify as `Place::Face`.

use cac_core::minor_facts::CHILD_ITEMS;
use cac_core::people_facts::{BODY_LOWER, BODY_UPPER, HEADS};

/// `joaat("player_lucia")`, `joaat("player_jason")` (as `player_wear_logic::CHAR_*`).
pub const CHAR_LUCIA: u32 = 0xD058_819F;
pub const CHAR_JASON: u32 = 0x072B_3FF4;
/// The base variant of an anatomy piece.
pub const BASE: u32 = 0x44e2_1c90;
/// Jason's eyes also come in these two variants.
const JASON_EYE_VARIANTS: [u32; 2] = [0x6fa3_4840, 0xb8cc_c339];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Face,
    Head,
    Upper,
    Lower,
    Hair,
    Colour,
    Other,
}

#[derive(Clone, Copy)]
struct Part {
    item: u32,
    place: Place,
    slot: u32,
    variant: u32,
}

/// Lucia's 1.0.2.1 fresh outfit, Modmee 0.43.7 `story_body.inc` `lucia[]` (GPL-3.0-or-later).
const LUCIA: [Part; 25] = [
    Part { item: 0xadb206b7, place: Place::Other, slot: 0xf87ba513, variant: BASE },
    Part { item: 0x9b098d4e, place: Place::Face, slot: 0xea24b45e, variant: BASE },
    Part { item: 0x144e6ee3, place: Place::Head, slot: 0x378ad10c, variant: BASE },
    Part { item: 0x9a20772d, place: Place::Other, slot: 0x96edae5c, variant: BASE },
    Part { item: 0x343c3d48, place: Place::Other, slot: 0x9d283797, variant: BASE },
    Part { item: 0x07d27af3, place: Place::Lower, slot: 0x44925bfd, variant: BASE },
    Part { item: 0x492eee75, place: Place::Upper, slot: 0x3817131d, variant: BASE },
    Part { item: 0x2e50b2e8, place: Place::Other, slot: 0x7c50ad43, variant: BASE },
    Part { item: 0x20b0fcc8, place: Place::Other, slot: 0xea89141b, variant: BASE },
    Part { item: 0x117d2b10, place: Place::Other, slot: 0x089f5a97, variant: BASE },
    Part { item: 0x09ee558b, place: Place::Other, slot: 0x56b9e6b8, variant: BASE },
    Part { item: 0x3556a951, place: Place::Other, slot: 0xdafc38d7, variant: BASE },
    Part { item: 0xc59b1098, place: Place::Other, slot: 0x7def79ea, variant: BASE },
    Part { item: 0x5305781b, place: Place::Other, slot: 0x83a664e7, variant: BASE },
    Part { item: 0x9d40f390, place: Place::Other, slot: 0x1e047664, variant: BASE },
    Part { item: 0x776b20b8, place: Place::Other, slot: 0xbc5d1108, variant: BASE },
    Part { item: 0x72c83830, place: Place::Other, slot: 0xbb5a1e47, variant: BASE },
    Part { item: 0x9df06b83, place: Place::Other, slot: 0x0458b227, variant: BASE },
    Part { item: 0xc4a50ff5, place: Place::Other, slot: 0x560bfb65, variant: BASE },
    Part { item: 0x1058a252, place: Place::Other, slot: 0xa228cc57, variant: BASE },
    Part { item: 0x5ba5864b, place: Place::Other, slot: 0xc8bc4e01, variant: BASE },
    Part { item: 0x49400ca6, place: Place::Other, slot: 0xdc6b933b, variant: BASE },
    Part { item: 0x446b58a5, place: Place::Other, slot: 0x88f6a116, variant: BASE },
    Part { item: 0x02b84ee7, place: Place::Hair, slot: 0x864b03ae, variant: BASE },
    Part { item: 0xafa8b4c2, place: Place::Colour, slot: 0x83bc550a, variant: BASE },
];

/// Jason's 1.0.2.1 fresh outfit, Modmee 0.43.7 `story_body.inc` `jason[]` (GPL-3.0-or-later).
const JASON: [Part; 32] = [
    Part { item: 0x6324c736, place: Place::Hair, slot: 0x864b03ae, variant: BASE },
    Part { item: 0x025f155a, place: Place::Other, slot: 0x7c50ad43, variant: BASE },
    Part { item: 0x5d08bce5, place: Place::Other, slot: 0x83a664e7, variant: BASE },
    Part { item: 0xc8c73da0, place: Place::Other, slot: 0x904bb7ce, variant: BASE },
    Part { item: 0xbf43d9dd, place: Place::Other, slot: 0xf87ba513, variant: BASE },
    Part { item: 0x90355d25, place: Place::Face, slot: 0xea24b45e, variant: BASE },
    Part { item: 0x9bb292b4, place: Place::Other, slot: 0x96edae5c, variant: BASE },
    Part { item: 0x1ffa54dc, place: Place::Head, slot: 0x378ad10c, variant: BASE },
    Part { item: 0xb9bab173, place: Place::Upper, slot: 0x3817131d, variant: BASE },
    Part { item: 0x25789079, place: Place::Lower, slot: 0x44925bfd, variant: BASE },
    Part { item: 0xb543c553, place: Place::Other, slot: 0x5a52cdb7, variant: BASE },
    Part { item: 0x32fe9e34, place: Place::Other, slot: 0x533a38d4, variant: BASE },
    Part { item: 0xb2024167, place: Place::Other, slot: 0x775184b7, variant: BASE },
    Part { item: 0x8595c4c1, place: Place::Other, slot: 0x1e047664, variant: BASE },
    Part { item: 0xbdbfef4d, place: Place::Other, slot: 0xbc5d1108, variant: BASE },
    Part { item: 0xbb795106, place: Place::Other, slot: 0xc551e613, variant: BASE },
    Part { item: 0x38c92bd2, place: Place::Other, slot: 0x926f8865, variant: BASE },
    Part { item: 0xaf03009b, place: Place::Other, slot: 0x0efe3892, variant: BASE },
    Part { item: 0xaf85056d, place: Place::Other, slot: 0xc23fb388, variant: BASE },
    Part { item: 0x9b355f82, place: Place::Other, slot: 0x56b9e6b8, variant: BASE },
    Part { item: 0x0a10293e, place: Place::Other, slot: 0xdafc38d7, variant: BASE },
    Part { item: 0x97cea2b6, place: Place::Other, slot: 0x7def79ea, variant: BASE },
    Part { item: 0x55a08b23, place: Place::Other, slot: 0x2b7f9bc8, variant: BASE },
    Part { item: 0x879757f2, place: Place::Other, slot: 0xea89141b, variant: BASE },
    Part { item: 0x1aa4451f, place: Place::Other, slot: 0xbb5a1e47, variant: BASE },
    Part { item: 0x404369b4, place: Place::Other, slot: 0x7b51b7c8, variant: BASE },
    Part { item: 0x4763f298, place: Place::Other, slot: 0x4db1720b, variant: BASE },
    Part { item: 0x7d49e472, place: Place::Other, slot: 0x2a7a13a4, variant: 0x339ebdba },
    Part { item: 0x76978833, place: Place::Other, slot: 0x8c8f5410, variant: BASE },
    Part { item: 0x8580b9d6, place: Place::Other, slot: 0x44d2709f, variant: BASE },
    Part { item: 0xca00e972, place: Place::Colour, slot: 0x83bc550a, variant: BASE },
    Part { item: 0xb0d52151, place: Place::Other, slot: 0x435c1aa9, variant: BASE },
];

/// Stock slot hash for any 1.0.2.1 Lucia/Jason stock table item (plus Lucia's alternate fresh hair `0xc3705dc9`).
pub fn part_slot(item: u32) -> Option<u32> {
    if item == 0xc370_5dc9 {
        return Some(HAIR_SLOT);
    }
    LUCIA.iter().chain(JASON.iter()).find(|p| p.item == item).map(|p| p.slot)
}

fn table(who: u32) -> Option<&'static [Part]> {
    match who {
        CHAR_LUCIA => Some(&LUCIA),
        CHAR_JASON => Some(&JASON),
        _ => None,
    }
}

/// Lucia's own brows, lashes, and the two tints that come with them. No menu row offers the first two.
const LUCIAS_FACE: [u32; 4] = [0x2e50_b2e8, 0x5305_781b, 0x776b_20b8, 0x72c8_3830];
const LUCIAS_HEAD: u32 = 0x144e_6ee3;
/// The worn slots of a head (as `fitness`), eyes, hair, and hair colour.
const HEAD_SLOTS: [u32; 3] = [0x378a_d10c, 0xc43c_d230, 0x6132_6bc9];
const EYE_SLOTS: [u32; 2] = [0xea24_b45e, 0x8c70_6db5];
const HAIR_SLOT: u32 = 0x864b_03ae;
const COLOUR_SLOT: u32 = 0x83bc_550a;

pub fn lucias_brows_or_lashes(item: u32) -> bool {
    LUCIAS_FACE[..2].contains(&item)
}

/// Saves exist in which another character's outfit holds Lucia's brows and lashes (hairs across the cheeks). Each of
/// `LUCIAS_FACE` on a head not hers gives way to what belongs there: what `pieces` has in that slot besides, then what
/// the player chose (`chosen`), then what the first of `looks` with the same head wears there, which may be nothing.
/// Jason's stock look is always the last of them. A head none of them has: left as it is.
/// When `lucia_active_head` is `Some(head)` (Lucia's deliberate same-sex Face Swap), `LUCIAS_FACE` is preserved.
/// True when `pieces` changed.
pub fn right_face_with_swap(
    pieces: &mut Vec<(u32, u32)>,
    chosen: &[(u32, u32)],
    looks: &[Vec<(u32, u32)>],
    slot: &dyn Fn(u32) -> Option<u32>,
    lucia_active_head: Option<u32>,
) -> bool {
    if !pieces.iter().any(|p| lucias_brows_or_lashes(p.0)) {
        return false;
    }
    let is_head = |i: u32| slot(i).is_some_and(|s| HEAD_SLOTS.contains(&s));
    let Some(head) = pieces
        .iter()
        .map(|p| p.0)
        .find(|&i| is_head(i))
        .filter(|&h| h != LUCIAS_HEAD && Some(h) != lucia_active_head)
    else {
        return false;
    };
    let stock: Vec<(u32, u32)> = JASON.iter().map(|p| (p.item, p.variant)).collect();
    // a look that has her brows too says nothing about the right ones
    let own = looks.iter().chain([&stock]).find(|l| l.iter().any(|p| p.0 == head) && !l.iter().any(|p| lucias_brows_or_lashes(p.0)));
    let before = pieces.clone();
    for hers in LUCIAS_FACE {
        let (Some(at), Some(place)) = (pieces.iter().position(|p| p.0 == hers), slot(hers)) else { continue };
        let there = |l: &[(u32, u32)]| l.iter().copied().find(|p| p.0 != hers && slot(p.0) == Some(place));
        if there(pieces).is_some() {
            pieces.remove(at);
            continue;
        }
        match (there(chosen), own) {
            (Some(p), _) => pieces[at] = p,
            (None, Some(own)) => match own.iter().copied().find(|p| slot(p.0) == Some(place)) {
                Some(p) => pieces[at] = p,
                None => drop(pieces.remove(at)),
            },
            (None, None) => {}
        }
    }
    *pieces != before
}

/// [`right_face_with_swap`] with no active same-sex Face Swap override.
pub fn right_face(pieces: &mut Vec<(u32, u32)>, chosen: &[(u32, u32)], looks: &[Vec<(u32, u32)>], slot: &dyn Fn(u32) -> Option<u32>) -> bool {
    right_face_with_swap(pieces, chosen, looks, slot, None)
}

fn is_child(item: u32) -> bool {
    CHILD_ITEMS.binary_search(&item).is_ok()
}

fn baked_body(item: u32) -> bool {
    HEADS.binary_search(&item).is_ok() || BODY_UPPER.binary_search(&item).is_ok() || BODY_LOWER.binary_search(&item).is_ok()
}

/// The item is a head, an upper or a lower body: the pieces that carry a character's skin. Not the eyes, nor the parts of the
/// body (hands, feet, nails, teeth) that go beside them.
pub fn brings_head_or_body(item: u32) -> bool {
    baked_body(item) || matches!(place(item), Place::Head | Place::Upper | Place::Lower)
}

fn essential(p: Place) -> bool {
    matches!(p, Place::Face | Place::Head | Place::Upper | Place::Lower)
}

fn place_of_slot(slot: u32) -> Place {
    if EYE_SLOTS.contains(&slot) {
        Place::Face
    } else if HEAD_SLOTS.contains(&slot) {
        Place::Head
    } else if slot == TORSO_SLOT {
        Place::Upper
    } else if slot == LEGS_SLOT {
        Place::Lower
    } else if slot == HAIR_SLOT {
        Place::Hair
    } else if slot == COLOUR_SLOT {
        Place::Colour
    } else {
        Place::Other
    }
}

/// Slot hash of `item`: stock table first, then caller/live slot lookup, then baked people lists.
fn slot_of_item(item: u32, live_slot: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
    part_slot(item)
        .or_else(|| live_slot(item).filter(|&s| s != 0))
        .or_else(|| {
            if HEADS.binary_search(&item).is_ok() {
                Some(HEAD_SLOTS[0])
            } else if BODY_UPPER.binary_search(&item).is_ok() {
                Some(TORSO_SLOT)
            } else if BODY_LOWER.binary_search(&item).is_ok() {
                Some(LEGS_SLOT)
            } else {
                None
            }
        })
}

/// A piece that is the body itself, whatever any learnt table says: the story tables' eyes, head, torso and legs, and
/// the baked head and body lists (Modmee `story_body::essential(place(h))` in `creator.inc` pg_cls).
pub fn is_anatomy(item: u32) -> bool {
    baked_body(item) || essential(place(item))
}

/// The place of an item: the story tables first (the story heads are not in the baked head list), then the baked lists,
/// then the caller/live metaped slot lookup (so unknown foreign eyes classify as `Place::Face`).
fn place_with(item: u32, live_slot: &dyn Fn(u32) -> Option<u32>) -> Place {
    for p in LUCIA.iter().chain(JASON.iter()) {
        if p.item == item {
            return p.place;
        }
    }
    if item == 0xc3705dc9 {
        return Place::Hair; // the fresh editor Lucia also uses this cut
    }
    if HEADS.binary_search(&item).is_ok() {
        Place::Head
    } else if BODY_UPPER.binary_search(&item).is_ok() {
        Place::Upper
    } else if BODY_LOWER.binary_search(&item).is_ok() {
        Place::Lower
    } else {
        live_slot(item).filter(|&s| s != 0).map_or(Place::Other, place_of_slot)
    }
}

fn place(item: u32) -> Place {
    place_with(item, &crate::probe_logic::known_slot)
}

#[derive(Default)]
struct Seen {
    f: Option<(u32, u32)>,
    h: Option<(u32, u32)>,
    u: Option<(u32, u32)>,
    l: Option<(u32, u32)>,
    has_lucia: bool,
    has_jason: bool,
}

impl Seen {
    /// The other lead's anatomy or identity pieces are on the row: a switch read, not this actor's own look.
    fn mixed(&self, who: u32) -> bool {
        (who == CHAR_LUCIA && self.has_jason) || (who == CHAR_JASON && self.has_lucia)
    }
}

/// The torso and the legs among `items`.
pub fn torso_and_legs(items: &[u32]) -> (Option<u32>, Option<u32>) {
    let last = |want: Place| items.iter().copied().filter(|&i| i != 0 && place(i) == want).last();
    (last(Place::Upper), last(Place::Lower))
}

fn part_at(parts: &[Part], want: Place) -> Option<u32> {
    parts.iter().find(|p| p.place == want).map(|p| p.item)
}

/// Whether a row of lead `who` holds somebody else's body: another head, or eyes, torso, legs, brows or lashes of the
/// other lead, or `others_eyes`. Deliberate active Face Swap and Body-Mesh Swap pieces for `who` are mapped back to
/// `who`'s stock anatomy via `face_swap::beneath_ids` / `body_mesh::beneath_ids` first so a swapped lead is never
/// mistaken for a corrupted/mixed body.
/// A piece that is only absent does not count (`missing_anatomy` puts those back).
pub fn anothers_body(who: u32, items: &[u32], others_eyes: &dyn Fn(u32) -> bool) -> bool {
    let (Some(own), Some(other)) = (table(who), table(if who == CHAR_LUCIA { CHAR_JASON } else { CHAR_LUCIA })) else { return false };
    let lead_idx = usize::from(who == CHAR_JASON);
    let normalized = crate::body_mesh::beneath_ids(lead_idx, &crate::face_swap::beneath_ids(lead_idx, items));
    let part = |parts: &[Part], i: u32| parts.iter().any(|p| p.item == i && matches!(p.place, Place::Face | Place::Head | Place::Upper | Place::Lower));
    normalized.iter().any(|&i| {
        !part(own, i) && (part(other, i) || place(i) == Place::Head || (who == CHAR_JASON && lucias_brows_or_lashes(i)) || others_eyes(i))
    })
}

/// A lead's whole fresh outfit, (item, variant).
pub fn fresh_outfit(who: u32) -> Vec<(u32, u32)> {
    table(who).unwrap_or_default().iter().map(|p| (p.item, p.variant)).collect()
}

/// The torso and legs that belong to a lead's own head.
pub fn own_body_of_head(head: u32) -> Option<(u32, Option<u32>)> {
    let own = [&LUCIA[..], &JASON[..]].into_iter().find(|t| part_at(t, Place::Head) == Some(head))?;
    Some((part_at(own, Place::Upper)?, part_at(own, Place::Lower)))
}

/// Whether `torso` is a lead's own.
pub fn is_leads_torso(torso: u32) -> bool {
    own_legs_of_torso(torso).is_some()
}

/// The legs of the lead whose torso this is.
pub fn own_legs_of_torso(torso: u32) -> Option<u32> {
    let own = [&LUCIA[..], &JASON[..]].into_iter().find(|t| part_at(t, Place::Upper) == Some(torso))?;
    part_at(own, Place::Lower)
}

/// The title's slots of a torso and of legs (`bodyuppers`, `bodylowers`).
const TORSO_SLOT: u32 = 0x3817_131d;
const LEGS_SLOT: u32 = 0x4492_5bfd;
/// `fullbody` and the other forms of the three: a body made another way, which lacks nothing.
const OTHER_BODY_SLOTS: [u32; 7] = [0xAC82_AD6B, 0x20AA_FA4D, 0x5E03_C64B, 0xCFDF_F07D, 0x4B89_4C48, 0x71D8_70AD, 0xA684_DF51];
/// Two people whose own outfit has a torso and no legs, with the legs every other body with that torso has (Modmee
/// `story_body.inc` `complete_lower`).
const LEGS_OF: [(u32, u32); 2] = [(0x7333_67a8, 0x53a7_5c53), (0x8c35_2341, 0x6326_fdcb)];

/// The torso or the legs `items` lack while they have the other of the two, None when nothing is missing or nobody knows
/// what belongs there. A lead's own half first, then that of the first of `looks` holding the half that is there. No
/// outfit of the title's has one without the other: a piece whose files were late is silently left off a dress.
pub fn missing_half(items: &[u32], slot: &dyn Fn(u32) -> Option<u32>, looks: &[&[u32]]) -> Option<u32> {
    let have = lone_half(items, slot)?;
    let want = if half(have, slot) == Some(Place::Upper) { Place::Lower } else { Place::Upper };
    let leads = [&LUCIA[..], &JASON[..]].into_iter().find(|t| t.iter().any(|p| p.item == have)).and_then(|t| part_at(t, want));
    leads
        .or_else(|| looks.iter().filter(|l| l.contains(&have)).find_map(|l| find_half(l, want, slot)))
        .or_else(|| LEGS_OF.iter().find(|p| want == Place::Lower && p.0 == have).map(|p| p.1))
        .filter(|&i| !is_child(i))
}

/// Whether an item is a torso or legs: the tables first, then the slot it is worn in.
fn half(item: u32, slot: &dyn Fn(u32) -> Option<u32>) -> Option<Place> {
    match place(item) {
        p @ (Place::Upper | Place::Lower) => Some(p),
        Place::Other => match slot(item)? {
            TORSO_SLOT => Some(Place::Upper),
            LEGS_SLOT => Some(Place::Lower),
            _ => None,
        },
        _ => None,
    }
}

fn find_half(items: &[u32], want: Place, slot: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
    items.iter().copied().find(|&i| i != 0 && half(i, slot) == Some(want))
}

/// The torso worn without legs, or the legs worn without a torso.
pub fn lone_half(items: &[u32], slot: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
    let have = match (find_half(items, Place::Upper, slot), find_half(items, Place::Lower, slot)) {
        (Some(one), None) | (None, Some(one)) => one,
        _ => return None,
    };
    (!items.iter().any(|&i| slot(i).is_some_and(|s| OTHER_BODY_SLOTS.contains(&s)))).then_some(have)
}

/// Both halves are in a worn list of (item, slot).
pub fn is_whole(worn: &[(u32, u32)]) -> bool {
    let items: Vec<u32> = worn.iter().map(|p| p.0).collect();
    let slot = |i: u32| worn.iter().find(|p| p.0 == i).map(|p| p.1);
    find_half(&items, Place::Upper, &slot).is_some() && find_half(&items, Place::Lower, &slot).is_some()
}

/// Whether an outfit has a body to show: a torso and legs, anybody's, or a body made another way.
pub fn shows_body(items: &[u32], slot: &dyn Fn(u32) -> Option<u32>) -> bool {
    (find_half(items, Place::Upper, slot).is_some() && find_half(items, Place::Lower, slot).is_some())
        || items.iter().any(|&i| slot(i).is_some_and(|s| OTHER_BODY_SLOTS.contains(&s)))
}

fn identity_piece(parts: &[Part], item: u32) -> bool {
    parts.iter().any(|p| p.item == item && p.place != Place::Hair && p.place != Place::Colour)
}

fn inspect_with(items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Seen {
    let mut s = Seen::default();
    for &(item, var) in items {
        s.has_lucia |= identity_piece(&LUCIA, item);
        s.has_jason |= identity_piece(&JASON, item);
        match place_with(item, live_slot) {
            Place::Face => s.f = Some((item, var)),
            Place::Head => s.h = Some((item, var)),
            Place::Upper => s.u = Some((item, var)),
            Place::Lower => s.l = Some((item, var)),
            _ => {}
        }
    }
    s
}

fn own_eye(who: u32, item: u32, var: u32) -> bool {
    if who == CHAR_LUCIA {
        (item, var) == (0x9b09_8d4e, BASE)
    } else if who == CHAR_JASON {
        item == 0x9035_5d25 && (var == BASE || JASON_EYE_VARIANTS.contains(&var))
    } else {
        false
    }
}

/// True when `items` holds `who`'s complete stock anatomy (own eyes, head, torso, legs) and nothing of the other lead
/// (port of Modmee 0.43.7 `story_body::own`, GPL-3.0-or-later). Active deliberate Body-Mesh Swap upper/lower pieces
/// for `who` are normalized via `body_mesh::beneath` so intentional torso/leg swaps validate cleanly.
pub fn own_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> bool {
    let Some(parts) = table(who) else { return false };
    let lead_idx = usize::from(who == CHAR_JASON);
    let normalized = crate::body_mesh::beneath(lead_idx, items);
    let s = inspect_with(&normalized, live_slot);
    !s.mixed(who)
        && s.f.is_some_and(|(f, v)| own_eye(who, f, v))
        && s.h == part_at(parts, Place::Head).map(|i| (i, BASE))
        && s.u == part_at(parts, Place::Upper).map(|i| (i, BASE))
        && s.l == part_at(parts, Place::Lower).map(|i| (i, BASE))
}

pub fn own(who: u32, items: &[(u32, u32)]) -> bool {
    own_with(who, items, &crate::probe_logic::known_slot)
}

/// The character's own pieces that are neither anatomy nor salon choices (teeth, join, brows, shape and so on).
fn own_marks(parts: &[Part], items: &[(u32, u32)]) -> usize {
    parts
        .iter()
        .filter(|p| !matches!(p.place, Place::Face | Place::Head | Place::Upper | Place::Lower | Place::Hair | Place::Colour))
        .filter(|p| items.iter().any(|i| i.0 == p.item))
        .count()
}

/// A story outfit the game left without its anatomy: no head, torso or legs, and no eyes (or the character's own),
/// with at least two of the character's own non-anatomy pieces and nothing of the other lead. Refused: a list under 8
/// or over 255 pieces (streaming, or not a story row), an empty or child item, any piece the baked people lists know
/// as a head, torso or legs, a foreign eyes piece. Port of Modmee 0.43.7 `story_body::hollow` (GPL-3.0-or-later).
pub fn hollow_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> bool {
    let Some(parts) = table(who) else { return false };
    if items.len() < 8 || items.len() > 255 {
        return false;
    }
    if items.iter().any(|&(i, _)| i == 0 || is_child(i) || baked_body(i)) {
        return false;
    }
    let s = inspect_with(items, live_slot);
    if s.mixed(who) || s.h.is_some() || s.u.is_some() || s.l.is_some() {
        return false;
    }
    if let Some((f, v)) = s.f {
        if !own_eye(who, f, v) {
            return false;
        }
    }
    own_marks(parts, items) >= 2
}

pub fn hollow(who: u32, items: &[(u32, u32)]) -> bool {
    hollow_with(who, items, &crate::probe_logic::known_slot)
}

/// The pieces to add to a hollow row: the stock pieces of the places it lacks (eyes, head, torso, legs), in stock-table
/// order. Empty when the row is not hollow or the result would not be this character's whole body. Port of Modmee 0.43.7
/// `story_body::fill` without a selected look and `bed_body.inc` (GPL-3.0-or-later).
pub fn missing_anatomy_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Vec<(u32, u32)> {
    let Some(parts) = table(who) else { return Vec::new() };
    if !hollow_with(who, items, live_slot) {
        return Vec::new();
    }
    let s = inspect_with(items, live_slot);
    let mut out = Vec::new();
    for p in parts {
        let have = match p.place {
            Place::Face => s.f.is_some(),
            Place::Head => s.h.is_some(),
            Place::Upper => s.u.is_some(),
            Place::Lower => s.l.is_some(),
            _ => continue,
        };
        if !have {
            out.push((p.item, p.variant));
        }
    }
    let mut all = items.to_vec();
    all.extend_from_slice(&out);
    if out.is_empty() || all.len() > 255 || !own_with(who, &all, live_slot) {
        return Vec::new();
    }
    out
}

pub fn missing_anatomy(who: u32, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    missing_anatomy_with(who, items, &crate::probe_logic::known_slot)
}

/// Which story character a hollow row is: the one whose own pieces it holds (`hollow` needs two of them and nothing of
/// the other lead), so a row never reads as both.
pub fn who_of_with(items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
    [CHAR_LUCIA, CHAR_JASON].into_iter().find(|w| hollow_with(*w, items, live_slot))
}

pub fn who_of(items: &[(u32, u32)]) -> Option<u32> {
    who_of_with(items, &crate::probe_logic::known_slot)
}

/// Damaged record or live outfit with pieces of BOTH leads and none of the four essential anatomy places (no eyes,
/// head, torso, or legs; 8..=255 pieces; no zero, child, or baked body items). Port of Modmee 0.43.7
/// `story_body::both_leads` (GPL-3.0-or-later).
pub fn both_leads_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> bool {
    if table(who).is_none() || items.len() < 8 || items.len() > 255 {
        return false;
    }
    if items.iter().any(|&(i, _)| i == 0 || is_child(i) || baked_body(i)) {
        return false;
    }
    let s = inspect_with(items, live_slot);
    s.has_lucia && s.has_jason && s.f.is_none() && s.h.is_none() && s.u.is_none() && s.l.is_none()
}

pub fn both_leads(who: u32, items: &[(u32, u32)]) -> bool {
    both_leads_with(who, items, &crate::probe_logic::known_slot)
}

/// Rebuilds a `both_leads` damaged row as `who`'s own complete body: strips the other lead's stock pieces (including
/// their hair, hair colour, and Lucia's alternate fresh hair `0xc3705dc9`), keeps `who`'s garments and choices in
/// original order and variant, and fills every vacated stock slot with `who`'s stock piece. Returns empty if `items` is
/// not `both_leads` or the result does not satisfy `own_with`. Port of Modmee 0.43.7 `story_body::own_from_both` and
/// `rebuild` (GPL-3.0-or-later).
pub fn own_from_both_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Vec<(u32, u32)> {
    let Some(parts) = table(who) else { return Vec::new() };
    if !both_leads_with(who, items, live_slot) {
        return Vec::new();
    }
    let theirs = |h: u32| {
        if who == CHAR_LUCIA {
            JASON.iter().any(|p| p.item == h)
        } else {
            LUCIA.iter().any(|p| p.item == h) || h == 0xc370_5dc9
        }
    };
    let mut rest: Vec<(u32, u32)> = Vec::new();
    for &(item, var) in items {
        if item == 0 || is_child(item) {
            return Vec::new();
        }
        if theirs(item) {
            continue;
        }
        if !essential(place_with(item, live_slot)) && !baked_body(item) && !rest.iter().any(|p| p.0 == item) {
            rest.push((item, var));
        }
    }
    let mut out: Vec<(u32, u32)> = Vec::new();
    for p in parts {
        if !rest.iter().any(|&(ri, _)| slot_of_item(ri, live_slot) == Some(p.slot)) {
            out.push((p.item, p.variant));
        }
    }
    out.extend(rest);
    if out.len() > 255 || !own_with(who, &out, live_slot) {
        return Vec::new();
    }
    out
}

pub fn own_from_both(who: u32, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    own_from_both_with(who, items, &crate::probe_logic::known_slot)
}

/// Replaces any essential anatomy (and baked body items) in `items` with `who`'s stock four anatomy pieces in
/// stock-table order, keeping every other piece's order and variant. Refuses rows holding the other lead's identity
/// pieces, zero/child items, or invalid results. Port of Modmee 0.43.7 `story_body::own_anatomy` (GPL-3.0-or-later).
pub fn own_anatomy_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Vec<(u32, u32)> {
    let Some(parts) = table(who) else { return Vec::new() };
    if items.is_empty() || items.len() > 255 {
        return Vec::new();
    }
    let other = if who == CHAR_LUCIA { &JASON[..] } else { &LUCIA[..] };
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &(item, var) in items {
        if item == 0 || is_child(item) || identity_piece(other, item) {
            return Vec::new();
        }
        if essential(place_with(item, live_slot)) || baked_body(item) {
            continue;
        }
        out.push((item, var));
    }
    for p in parts {
        if essential(p.place) {
            out.push((p.item, p.variant));
        }
    }
    if out.len() > 255 || !own_with(who, &out, live_slot) {
        return Vec::new();
    }
    out
}

/// Headless lead detection: torso and legs match `who`'s own body, no other-lead identity pieces, no head (`s.h` is
/// `None`), and eyes are absent or `who`'s own. Returns the stock head (and stock eye if absent) to restore, in
/// stock-table order. Empty when the row is not headless or belongs to another character.
pub fn missing_head_with(who: u32, items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Vec<(u32, u32)> {
    let Some(parts) = table(who) else { return Vec::new() };
    if items.len() < 4 || items.len() > 255 {
        return Vec::new();
    }
    if items.iter().any(|&(i, _)| i == 0 || is_child(i)) {
        return Vec::new();
    }
    let s = inspect_with(items, live_slot);
    if s.mixed(who) || s.h.is_some() {
        return Vec::new();
    }
    if s.u.map(|p| p.0) != part_at(parts, Place::Upper) || s.l.map(|p| p.0) != part_at(parts, Place::Lower) {
        return Vec::new();
    }
    if let Some((f, v)) = s.f {
        if !own_eye(who, f, v) {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    for p in parts {
        match p.place {
            Place::Face if s.f.is_none() => out.push((p.item, p.variant)),
            Place::Head => out.push((p.item, p.variant)),
            _ => {}
        }
    }
    if out.is_empty() || items.len() + out.len() > 255 {
        return Vec::new();
    }
    out
}

pub fn missing_head(who: u32, items: &[(u32, u32)]) -> Vec<(u32, u32)> {
    missing_head_with(who, items, &crate::probe_logic::known_slot)
}

/// Which lead a headless row belongs to (by matching that lead's own torso and legs).
pub fn who_headless_with(items: &[(u32, u32)], live_slot: &dyn Fn(u32) -> Option<u32>) -> Option<u32> {
    [CHAR_LUCIA, CHAR_JASON].into_iter().find(|&w| !missing_head_with(w, items, live_slot).is_empty())
}

pub fn who_headless(items: &[(u32, u32)]) -> Option<u32> {
    who_headless_with(items, &crate::probe_logic::known_slot)
}

/// Preserves Jason's beard, beard dye, and tattoos and Lucia's tattoos across full-body rebuilds while stripping
/// fresh-game stubble (`0x8580b9d6`, `0x5d08bce5`, `0x55a08b23`) and donor-look pieces.
///
/// Port of Modmee 0.43.7 `repair_keeps.inc` (GPL-3.0-or-later).
pub mod repair_keeps {
    use super::*;

    /// Jason's fresh-game chin stubble item (`0x8580b9d6`, slot `0x44d2709f`) and companion stubble parts.
    pub const CHIN: u32 = 0x8580_b9d6;
    pub const STUBBLE: [u32; 3] = [CHIN, 0x5d08_bce5, 0x55a0_8b23];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum KeepKind {
        None,
        Beard,
        BeardDye,
        Ink,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct KeptRepair {
        pub row: Vec<(u32, u32)>,
        /// Pieces kept directly from the live worn list.
        pub worn: usize,
        /// Pieces restored from the game's saved appearance record.
        pub saved: usize,
    }

    pub fn stubble(h: u32) -> bool {
        STUBBLE.contains(&h)
    }

    /// Classifies an item for `repair_keeps` from its metaped slot hash and/or catalog category.
    pub fn kind_for_slot_and_cat(slot: Option<u32>, cat: Option<&str>) -> KeepKind {
        if slot.is_some_and(crate::parlor_logic::is_tattoo_slot) || cat.is_some_and(crate::probe_logic::is_tattoo_category) {
            return KeepKind::Ink;
        }
        if cat == Some("Facial Hair") || matches!(slot, Some(0x44d2_709f | 0x1a19_ee85 | 0x129c_4311 | 0x2b7f_9bc8 | 0x435c_1aa9)) {
            return KeepKind::Beard;
        }
        if cat == Some("Facial Hair & Brow Color") || matches!(slot, Some(0x8c8f_5410 | 0x904b_b7ce)) {
            return KeepKind::BeardDye;
        }
        KeepKind::None
    }

    /// Overlays `who`'s own beard, beard dye, and tattoos from `worn` and `saved` onto the repaired outfit `want`,
    /// removing fresh-game stubble when Jason wears a salon beard or saved face without stubble, and skipping any
    /// non-shop or donor-look piece. Falls back to `want` unchanged if the result is not a valid `own_with` body.
    #[allow(clippy::too_many_arguments)]
    pub fn with_his_own(
        who: u32,
        worn: &[(u32, u32)],
        saved: &[(u32, u32)],
        want: &[(u32, u32)],
        slot: &dyn Fn(u32) -> Option<u32>,
        kind_of: &dyn Fn(u32) -> KeepKind,
        is_shop_piece: &dyn Fn(u32) -> bool,
        is_donor_piece: &dyn Fn(u32) -> bool,
    ) -> KeptRepair {
        if want.is_empty() {
            return KeptRepair::default();
        }
        let stubble_place = |h: u32| -> bool {
            let Some(at) = slot_of_item(h, slot) else { return false };
            STUBBLE.iter().any(|&s| slot_of_item(s, slot) == Some(at))
        };
        let asked_for = |h: u32| -> bool {
            if h == 0 || is_child(h) || essential(place_with(h, slot)) || baked_body(h) {
                return false;
            }
            let k = kind_of(h);
            k == KeepKind::Ink || (who == CHAR_JASON && (matches!(k, KeepKind::Beard | KeepKind::BeardDye) || stubble_place(h)))
        };
        let same_place = |a: u32, b: u32| -> bool {
            if a == b {
                return true;
            }
            let at = slot_of_item(a, slot);
            at.is_some() && at == slot_of_item(b, slot) && kind_of(a) != KeepKind::Ink && kind_of(b) != KeepKind::Ink
        };
        let contains_id = |list: &[(u32, u32)], id: u32| list.iter().any(|p| p.0 == id);

        let mut out = KeptRepair { row: want.to_vec(), worn: 0, saved: 0 };
        let mut his: Vec<(u32, u32)> = Vec::new();
        let mut newer_beard = false;
        let mut newer_beard_dye = false;

        // Walk worn in reverse so the last piece wins its slot.
        for &item in worn.iter().rev() {
            if !asked_for(item.0) || his.iter().any(|p| same_place(p.0, item.0)) {
                continue;
            }
            if !contains_id(saved, item.0) {
                if stubble(item.0) || !is_shop_piece(item.0) || is_donor_piece(item.0) {
                    continue;
                }
                match kind_of(item.0) {
                    KeepKind::Beard => newer_beard = true,
                    KeepKind::BeardDye => newer_beard_dye = true,
                    _ => {}
                }
            }
            his.push(item);
            out.worn += 1;
        }
        his.reverse();

        for &item in saved {
            let k = kind_of(item.0);
            if !asked_for(item.0)
                || his.iter().any(|p| same_place(p.0, item.0))
                || (k == KeepKind::Beard && newer_beard)
                || (k == KeepKind::BeardDye && newer_beard_dye)
                || (stubble(item.0) && newer_beard)
            {
                continue;
            }
            his.push(item);
            out.saved += 1;
        }

        for item in &his {
            out.row.retain(|o| !same_place(o.0, item.0));
            out.row.push(*item);
        }

        if who == CHAR_JASON && (newer_beard || !saved.is_empty()) {
            out.row.retain(|o| !(stubble(o.0) && !contains_id(saved, o.0) && (o.0 == CHIN || !contains_id(worn, o.0))));
        }

        if out.row.len() > 255 || !own_with(who, &out.row, slot) {
            return KeptRepair { row: want.to_vec(), worn: 0, saved: 0 };
        }
        out
    }
}

/// `story_body_repair = on|off` in the render config; on when the line is missing or not understood.
pub fn repair_enabled(cfg: &str) -> bool {
    let mut on = true;
    for line in cfg.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim().eq_ignore_ascii_case("story_body_repair") {
            on = !v.trim().eq_ignore_ascii_case("off");
        }
    }
    on
}

/// A hash of the row (order-blind): one hollow episode is one actor with one row hash.
pub fn row_hash(items: &[(u32, u32)]) -> u64 {
    let mut v = items.to_vec();
    v.sort_unstable();
    v.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &(i, w)| (h ^ (u64::from(i) << 32 | u64::from(w))).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Applies of one hollow episode at most (the first and two retries), as Modmee re-reads what is shown, discards and
/// retries (`dressgate.inc` 2576-2600) but never without end.
pub const MAX_TRIES: u8 = 3;
/// Wait before the retry after apply number `n` (1-based), ms: backs off.
pub fn backoff_ms(n: u8) -> u64 {
    1_500u64 << n.saturating_sub(1).min(4)
}

/// What the repair of one actor slot remembers: the row hash tried, how many applies it had, when the next retry is
/// due. A row that is no longer hollow (the game dressed the body, or the repair took) ends the episode.
#[derive(Default)]
pub struct Episode {
    hash: Option<u64>,
    tries: u8,
    retry_at: u64,
}

impl Episode {
    /// `hollow_row`: the actor's row when it is hollow, else None. True: repair it now (counts as one apply).
    pub fn should_repair(&mut self, hollow_row: Option<&[(u32, u32)]>, now: u64) -> bool {
        let Some(row) = hollow_row else {
            *self = Episode::default();
            return false;
        };
        let h = row_hash(row);
        if self.hash != Some(h) {
            *self = Episode { hash: Some(h), ..Episode::default() };
        }
        if self.tries >= MAX_TRIES || now < self.retry_at {
            return false;
        }
        self.tries += 1;
        self.retry_at = now + backoff_ms(self.tries);
        true
    }

    /// The row read back after an apply: still hollow keeps the episode (and its count) on that row, whole ends it.
    pub fn read_back(&mut self, hollow_row: Option<&[(u32, u32)]>) {
        match hollow_row {
            None => *self = Episode::default(),
            Some(r) => self.hash = Some(row_hash(r)),
        }
    }

    /// Refunds a try burned when an in-flight collection load was transiently blocked (e.g. pause/menu opened while
    /// the actor's worn items stayed unchanged), clearing backoff so the repair retries promptly once free.
    pub fn refund_try(&mut self) {
        self.tries = self.tries.saturating_sub(1);
        self.retry_at = 0;
    }
}

/// One log line for the repair of `who`: what was found and added.
pub fn log_line(who: &str, worn: usize, added: &[(u32, u32)]) -> String {
    let ids: Vec<String> = added.iter().map(|(i, v)| format!("{i:08x}/{v:08x}")).collect();
    format!("story body: {who} without a whole body ({worn} worn), adding absent anatomy {}", ids.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stock(who: u32, skip: &[Place]) -> Vec<(u32, u32)> {
        table(who).unwrap().iter().filter(|p| !skip.contains(&p.place)).map(|p| (p.item, p.variant)).collect()
    }
    const ANATOMY: [Place; 4] = [Place::Face, Place::Head, Place::Upper, Place::Lower];

    /// A player as Mandy: an outfit from the wardrobe with her body in it held 25 of her look's 39 pieces, since most of
    /// the others are that look's clothes, and was taken for one without a body.
    #[test]
    fn an_outfit_with_other_clothes_still_shows_its_body() {
        const HEAD: u32 = 0xda41_b1ae;
        const TORSO: u32 = 0x806b_7d17;
        const LEGS: u32 = 0x2d33_8191;
        const CLOTHES: [u32; 4] = [0x6df7_6a12, 0x92d3_d2bd, 0xe675_6d72, 0x4110_2f7b];
        let none = |_: u32| None;
        let with = |body: &[u32]| [body, &CLOTHES].concat();
        assert!(shows_body(&with(&[HEAD, TORSO, LEGS]), &none));
        assert!(!shows_body(&with(&[HEAD]), &none), "floating clothes");
        assert!(!shows_body(&with(&[HEAD, TORSO]), &none));
        assert!(!shows_body(&with(&[HEAD, LEGS]), &none));
        // a body nobody has listed, by its slots
        assert!(shows_body(&with(&[0xA1, 0xA2]), &|i| match i {
            0xA1 => Some(TORSO_SLOT),
            0xA2 => Some(LEGS_SLOT),
            _ => None,
        }));
        assert!(shows_body(&with(&[0xA3]), &|i| (i == 0xA3).then_some(OTHER_BODY_SLOTS[0])), "one piece for all of it");
    }

    #[test]
    fn a_save_with_two_bodies_in_it_is_told_from_a_leads_own() {
        const SHIRT: u32 = 0x1234_5678;
        const EYES: u32 = 0x2345_6789;
        let eyes = |i: u32| i == EYES;
        for (who, other) in [(CHAR_JASON, CHAR_LUCIA), (CHAR_LUCIA, CHAR_JASON)] {
            let own: Vec<u32> = fresh_outfit(who).iter().map(|p| p.0).collect();
            assert!(!anothers_body(who, &own, &eyes));
            assert!(!anothers_body(who, &[&own[..], &[SHIRT]].concat(), &eyes), "other clothes are the player's choice");
            assert!(!anothers_body(who, &own[..own.len() / 3], &eyes), "absent pieces are not another's");
            for place in [Place::Face, Place::Head, Place::Upper, Place::Lower] {
                let theirs = part_at(table(other).unwrap(), place).unwrap();
                assert!(anothers_body(who, &[&own[..], &[theirs]].concat(), &eyes), "{theirs:08x}");
            }
            assert!(anothers_body(who, &[&own[..], &[HEADS[0]]].concat(), &eyes), "a passer-by's head");
            assert!(anothers_body(who, &[&own[..], &[EYES]].concat(), &eyes));
        }
        let jason: Vec<u32> = fresh_outfit(CHAR_JASON).iter().map(|p| p.0).collect();
        assert!(anothers_body(CHAR_JASON, &[&jason[..], &LUCIAS_FACE[..1]].concat(), &eyes), "her brows on him");
    }

    #[test]
    fn half_a_body_gets_its_other_half() {
        const TORSO: u32 = 0x492e_ee75;
        const LEGS: u32 = 0x07d2_7af3;
        const SHORTS: u32 = 0x1234_5678;
        let none = |_: u32| None;
        assert_eq!(missing_half(&[TORSO, SHORTS], &none, &[]), Some(LEGS), "Lucia in shorts without her legs");
        assert_eq!(missing_half(&[SHORTS, LEGS], &none, &[]), Some(TORSO));
        assert_eq!(missing_half(&[TORSO, LEGS, SHORTS], &none, &[]), None, "whole");
        assert_eq!(missing_half(&[SHORTS], &none, &[]), None, "no body at all is `hollow`'s");

        // another person: from a look that has the half that is there
        let slot = |i: u32| match i {
            0xA1 => Some(TORSO_SLOT),
            0xA2 | 0xB2 => Some(LEGS_SLOT),
            0xF0 => Some(OTHER_BODY_SLOTS[0]),
            _ => None,
        };
        let looks: [&[u32]; 3] = [&[0xB1, 0xB2], &[0xA1, SHORTS], &[0xA1, 0xA2]];
        assert_eq!(missing_half(&[0xA1, SHORTS], &slot, &looks), Some(0xA2));
        assert_eq!(missing_half(&[0xA1, SHORTS], &slot, &looks[..2]), None, "nobody knows");
        assert_eq!(missing_half(&[0xA1, 0xA2], &slot, &looks), None);
        assert_eq!(missing_half(&[0xA1, 0xF0], &slot, &looks), None, "a body in one piece");
        assert_eq!(missing_half(&[LEGS_OF[0].0], &none, &[]), Some(LEGS_OF[0].1));
        assert!(is_whole(&[(0xA1, TORSO_SLOT), (0xA2, LEGS_SLOT)]) && !is_whole(&[(TORSO, TORSO_SLOT), (SHORTS, 7)]));
    }

    #[test]
    fn brows_and_lashes_follow_the_head() {
        const HIS: [u32; 4] = [0x025f_155a, 0x5d08_bce5, 0xbdbf_ef4d, 0x1aa4_451f];
        const JASONS_HEAD: u32 = 0x1ffa_54dc;
        const RONNYS: [(u32, u32); 3] = [(0xA0, BASE), (0xA1, 5), (0xA2, 6)]; // head, brows, lashes; no tints
        let slot = |i: u32| {
            let face = LUCIAS_FACE.iter().position(|&f| f == i).or(HIS.iter().position(|&f| f == i));
            match i {
                JASONS_HEAD | LUCIAS_HEAD | 0xA0 | 0xC0 => Some(HEAD_SLOTS[0]),
                0xA1 | 0xB1 => Some(1),
                0xA2 => Some(2),
                _ => face.map(|n| n as u32 + 1),
            }
        };
        let hers = || LUCIAS_FACE.map(|i| (i, BASE));
        let own = stock(CHAR_JASON, &[]);
        let body: Vec<_> = own.iter().copied().filter(|p| !HIS.contains(&p.0)).collect();
        let on = |head: &[(u32, u32)]| head.iter().copied().chain(hers()).collect::<Vec<_>>();
        let sorted = |mut v: Vec<(u32, u32)>| {
            v.sort_unstable();
            v
        };

        let mut fine = own.clone();
        assert!(!right_face(&mut fine, &[(0xB1, 7)], &[], &slot), "his own face stays");
        let mut wrong = on(&body);
        assert!(right_face(&mut wrong, &[], &[], &slot));
        assert_eq!(sorted(wrong), sorted(own.clone()));
        let mut both = on(&own);
        assert!(right_face(&mut both, &[], &[], &slot));
        assert_eq!(both, own);

        let mut chosen = on(&body);
        assert!(right_face(&mut chosen, &[(0xB1, 7)], &[], &slot));
        assert!(chosen.contains(&(0xB1, 7)) && !chosen.iter().any(|p| p.0 == HIS[0]), "the brows chosen, in their colour");
        assert!(chosen.contains(&(HIS[1], BASE)), "his own lashes with them");

        // the look he had before, unless it is damaged as well
        let had: Vec<_> = body.iter().copied().chain([(0xB1, 3)]).collect();
        let mut before = on(&body);
        assert!(right_face(&mut before, &[], &[on(&body), had], &slot));
        assert!(before.contains(&(0xB1, 3)));

        let mut ronny = on(&RONNYS[..1]);
        assert!(right_face(&mut ronny, &[], &[own.clone(), RONNYS.to_vec()], &slot));
        assert_eq!(ronny, RONNYS, "another head gets its own, and no tints it never had");
        let mut unknown = on(&[(0xC0, BASE)]);
        assert!(!right_face(&mut unknown, &[], &[own.clone()], &slot), "nothing known of that head");
        let mut lucia = on(&[(LUCIAS_HEAD, BASE)]);
        assert!(!right_face(&mut lucia, &[], &[own.clone()], &slot));

        // Lucia wearing an active same-sex Face Swap keeps her brows & lashes (`LUCIAS_FACE`).
        let mut lucia_swapped = on(&RONNYS[..1]);
        let before_swap = lucia_swapped.clone();
        assert!(!right_face_with_swap(&mut lucia_swapped, &[], &[own, RONNYS.to_vec()], &slot, Some(0xA0)));
        assert_eq!(lucia_swapped, before_swap, "LUCIAS_FACE preserved on Lucia's active Face Swap head");
    }

    #[test]
    fn anothers_body_treats_active_face_swap_as_healthy_own_body() {
        let _g = crate::face_swap::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut lucia: Vec<u32> = fresh_outfit(CHAR_LUCIA).iter().map(|p| p.0).collect();
        // Use HEADS[1] (not HEADS[0]) so parallel tests checking HEADS[0] never observe our temporary swap.
        let mandy_head = HEADS[1];
        let mandy_face = 0x9342_c964u32;
        let spec = cac_core::faces::FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (mandy_head, BASE),
            face_part: Some((mandy_face, BASE)),
            teeth: None,
            name: "Mandy".into(),
            brightness: Some(150),
        };
        for item in &mut lucia {
            if *item == LUCIAS_HEAD {
                *item = mandy_head;
            } else if *item == 0x9b09_8d4e {
                *item = mandy_face;
            }
        }
        let others_eyes = |i: u32| i == mandy_face;
        // Without an active Face Swap, Mandy's head+face on Lucia looks like another's body.
        crate::face_swap::set_committed(0, None);
        assert!(anothers_body(CHAR_LUCIA, &lucia, &others_eyes));
        // With Mandy set as Lucia's deliberate Face Swap, beneath_ids maps them back to Lucia's stock head+face.
        crate::face_swap::set_committed(0, Some(spec));
        assert!(!anothers_body(CHAR_LUCIA, &lucia, &others_eyes));
        crate::face_swap::set_committed(0, None);
    }

    #[test]
    fn hollow_lucia_gets_her_four_pieces_and_nothing_else() {
        let row = stock(CHAR_LUCIA, &ANATOMY);
        assert!(hollow(CHAR_LUCIA, &row));
        let add = missing_anatomy(CHAR_LUCIA, &row);
        assert_eq!(add, vec![(0x9b09_8d4e, BASE), (0x144e_6ee3, BASE), (0x07d2_7af3, BASE), (0x492e_ee75, BASE)]);
    }

    #[test]
    fn hollow_jason_gets_his_four_pieces() {
        let row = stock(CHAR_JASON, &ANATOMY);
        let add = missing_anatomy(CHAR_JASON, &row);
        let ids: Vec<u32> = add.iter().map(|a| a.0).collect();
        assert_eq!(ids, vec![0x9035_5d25, 0x1ffa_54dc, 0xb9ba_b173, 0x2578_9079]);
    }

    #[test]
    fn whole_body_or_partial_body_is_left_alone() {
        assert!(missing_anatomy(CHAR_LUCIA, &stock(CHAR_LUCIA, &[])).is_empty());
        // a bare head keeps its torso and legs: only the head is absent here, still not "hollow" (head piece is a story head)
        let mut row = stock(CHAR_LUCIA, &[Place::Head, Place::Upper, Place::Lower, Place::Face]);
        row.push((0x144e_6ee3, BASE));
        assert!(!hollow(CHAR_LUCIA, &row));
    }

    #[test]
    fn eyes_present_are_kept_and_not_added_twice() {
        let row = stock(CHAR_LUCIA, &[Place::Head, Place::Upper, Place::Lower]);
        let add = missing_anatomy(CHAR_LUCIA, &row);
        assert_eq!(add.len(), 3);
        assert!(add.iter().all(|a| a.0 != 0x9b09_8d4e));
    }

    #[test]
    fn worn_garments_do_not_block_and_are_not_returned() {
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((0x1234_5678, 0x1111_1111));
        let add = missing_anatomy(CHAR_LUCIA, &row);
        assert_eq!(add.len(), 4);
        assert!(!add.iter().any(|a| a.0 == 0x1234_5678));
    }

    #[test]
    fn other_lead_foreign_eyes_short_row_and_child_refuse() {
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((0x1ffa_54dc, BASE)); // Jason's head on Lucia
        assert!(!hollow(CHAR_LUCIA, &row));
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((0x9035_5d25, BASE)); // Jason's eyes
        assert!(!hollow(CHAR_LUCIA, &row));
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((0x9b09_8d4e, 0x6fa3_4840)); // her eyes, wrong variant
        assert!(!hollow(CHAR_LUCIA, &row));
        assert!(!hollow(CHAR_LUCIA, &stock(CHAR_LUCIA, &ANATOMY)[..7]));
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((CHILD_ITEMS[0], BASE));
        assert!(!hollow(CHAR_LUCIA, &row));
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((0, 0));
        assert!(!hollow(CHAR_LUCIA, &row));
    }

    #[test]
    fn a_baked_torso_means_not_hollow_and_a_non_story_actor_is_refused() {
        let mut row = stock(CHAR_JASON, &ANATOMY);
        row.push((BODY_UPPER[0], BASE));
        assert!(!hollow(CHAR_JASON, &row));
        assert!(!hollow(0x1234_5678, &stock(CHAR_JASON, &ANATOMY)));
        assert!(missing_anatomy(0x1234_5678, &stock(CHAR_JASON, &ANATOMY)).is_empty());
    }

    #[test]
    fn jason_eye_variants_and_two_remnants_are_required() {
        let mut row = stock(CHAR_JASON, &ANATOMY);
        row.push((0x9035_5d25, 0x6fa3_4840));
        assert!(hollow(CHAR_JASON, &row));
        let few: Vec<(u32, u32)> = (0..9).map(|i| (0x7000_0000 + i, BASE)).chain([(0x025f_155a, BASE)]).collect();
        assert!(!hollow(CHAR_JASON, &few), "one own remnant is not enough");
    }

    #[test]
    fn story_heads_are_story_places_not_baked() {
        for h in [0x144e_6ee3u32, 0x1ffa_54dc] {
            assert!(!baked_body(h));
            assert_eq!(place(h), Place::Head);
        }
    }

    #[test]
    fn log_line_names_the_character() {
        assert!(log_line("player", 12, &[(1, 2)]).contains("player without a whole body (12 worn)"));
    }

    #[test]
    fn episode_repairs_until_the_row_changes_or_clears() {
        let row = stock(CHAR_LUCIA, &ANATOMY);
        let mut e = Episode::default();
        assert!(e.should_repair(Some(&row), 0));
        assert!(!e.should_repair(Some(&row), 10), "no retry storm");
        let mut other = row.clone();
        other.reverse();
        assert!(!e.should_repair(Some(&other), 20), "order does not make a new episode");
        other.push((0x1234_5678, 1));
        assert!(e.should_repair(Some(&other), 30), "a changed hollow row is a new episode");
        assert!(!e.should_repair(None, 40));
        assert!(e.should_repair(Some(&row), 50), "after the body was whole, a new hollow is a new episode");
    }

    #[test]
    fn failed_apply_is_retried_with_backoff_three_times_at_most() {
        let row = stock(CHAR_LUCIA, &ANATOMY);
        let mut e = Episode::default();
        assert!(e.should_repair(Some(&row), 0));
        e.read_back(Some(&row));
        assert!(!e.should_repair(Some(&row), backoff_ms(1) - 1), "too early");
        assert!(e.should_repair(Some(&row), backoff_ms(1)), "retry 1");
        let t2 = backoff_ms(1) + backoff_ms(2);
        assert!(backoff_ms(2) > backoff_ms(1));
        assert!(!e.should_repair(Some(&row), t2 - 1));
        assert!(e.should_repair(Some(&row), t2), "retry 2");
        assert!(!e.should_repair(Some(&row), 10_000_000), "no fourth apply");
        e.read_back(None);
        assert!(e.should_repair(Some(&row), 10_000_001), "healed then hollow again is new");
    }

    #[test]
    fn read_back_still_hollow_keeps_the_count_on_the_new_row() {
        let row = stock(CHAR_LUCIA, &ANATOMY);
        let mut part = row.clone();
        part.push((0x1234_5678, 1));
        let mut e = Episode::default();
        assert!(e.should_repair(Some(&row), 0));
        e.read_back(Some(&part));
        assert!(!e.should_repair(Some(&part), 1), "counted, backing off");
        assert!(e.should_repair(Some(&part), backoff_ms(1)));
    }

    #[test]
    fn who_of_and_switch() {
        assert_eq!(who_of(&stock(CHAR_JASON, &ANATOMY)), Some(CHAR_JASON));
        assert_eq!(who_of(&stock(CHAR_LUCIA, &ANATOMY)), Some(CHAR_LUCIA));
        assert_eq!(who_of(&stock(CHAR_LUCIA, &[])), None);
        assert!(repair_enabled(""));
        assert!(repair_enabled("story_body_repair = maybe"));
        assert!(!repair_enabled("Story_Body_Repair = off # x"));
        assert!(repair_enabled("story_body_repair = off\nstory_body_repair = on"));
    }

    #[test]
    fn both_leads_detects_mixed_anatomy_less_record_and_rebuilds_cleanly() {
        // Damaged Lucia row holding remnants of BOTH leads, a garment, and none of the four anatomy places.
        let mut damaged = stock(CHAR_LUCIA, &ANATOMY);
        damaged.push((0x9bb2_92b4, BASE)); // Jason identity remnant
        damaged.push((0x6324_c736, BASE)); // Jason hair
        damaged.push((0xca00_e972, BASE)); // Jason hair colour
        damaged.push((0x5555_1111, 0x2222_3333)); // Lucia's garment
        assert!(!hollow(CHAR_LUCIA, &damaged), "hollow refuses mixed leads");
        assert!(both_leads(CHAR_LUCIA, &damaged));
        assert!(both_leads(CHAR_JASON, &damaged));

        let rebuilt = own_from_both(CHAR_LUCIA, &damaged);
        assert!(own(CHAR_LUCIA, &rebuilt), "rebuilt Lucia must satisfy own()");
        assert!(rebuilt.contains(&(0x5555_1111, 0x2222_3333)), "garment and variant kept");
        assert!(!rebuilt.iter().any(|p| p.0 == 0x9bb2_92b4 || p.0 == 0x6324_c736 || p.0 == 0xca00_e972), "Jason pieces stripped");
        assert!(rebuilt.contains(&(0x144e_6ee3, BASE)) && rebuilt.contains(&(0x9b09_8d4e, BASE)));
        assert!(rebuilt.contains(&(0x492e_ee75, BASE)) && rebuilt.contains(&(0x07d2_7af3, BASE)));

        // Adding Lucia's head means it is NOT both_leads (switch read, not damaged).
        let mut with_head = damaged.clone();
        with_head.push((0x144e_6ee3, BASE));
        assert!(!both_leads(CHAR_LUCIA, &with_head));
        assert!(own_from_both(CHAR_LUCIA, &with_head).is_empty());

        // Jason rebuild strips Lucia's alternate hair 0xc3705dc9 too.
        let mut j_damaged = stock(CHAR_JASON, &ANATOMY);
        j_damaged.push((0x9a20_772d, BASE)); // Lucia identity remnant
        j_damaged.push((0xc370_5dc9, BASE)); // Lucia alt fresh hair
        let j_rebuilt = own_from_both(CHAR_JASON, &j_damaged);
        assert!(own(CHAR_JASON, &j_rebuilt));
        assert!(!j_rebuilt.iter().any(|p| p.0 == 0x9a20_772d || p.0 == 0xc370_5dc9));
    }

    #[test]
    fn live_slot_fallback_classifies_unknown_foreign_eye_as_face() {
        const FOREIGN_EYE: u32 = 0x9342_c964;
        let slot = |i: u32| (i == FOREIGN_EYE).then_some(EYE_SLOTS[0]);
        let mut row = stock(CHAR_LUCIA, &ANATOMY);
        row.push((FOREIGN_EYE, BASE));
        assert!(!hollow_with(CHAR_LUCIA, &row, &slot), "unknown foreign eyes via slot must refuse hollow");
        assert!(!both_leads_with(CHAR_LUCIA, &[&row[..], &[(0x9bb2_92b4, BASE)]].concat(), &slot));
        // own_anatomy_with strips the foreign eye and installs Lucia's stock four anatomy pieces.
        let fixed = own_anatomy_with(CHAR_LUCIA, &row, &slot);
        assert!(own_with(CHAR_LUCIA, &fixed, &slot));
        assert!(!fixed.iter().any(|p| p.0 == FOREIGN_EYE));
    }

    #[test]
    fn headless_lead_restores_head_and_eyes_only_when_own_body_present() {
        // Lucia with torso + legs, missing head and eyes -> restores both eyes + head.
        let headless = stock(CHAR_LUCIA, &[Place::Head, Place::Face]);
        assert!(!hollow(CHAR_LUCIA, &headless));
        assert_eq!(who_headless(&headless), Some(CHAR_LUCIA));
        assert_eq!(missing_head(CHAR_LUCIA, &headless), vec![(0x9b09_8d4e, BASE), (0x144e_6ee3, BASE)]);

        // Lucia with eyes present, only head missing -> restores only head.
        let no_head = stock(CHAR_LUCIA, &[Place::Head]);
        assert_eq!(missing_head(CHAR_LUCIA, &no_head), vec![(0x144e_6ee3, BASE)]);

        // Jason with foreign eyes -> must NOT stamp Jason's head over an NPC's eyes.
        const NPC_EYE: u32 = 0x9342_c964;
        let slot = |i: u32| (i == NPC_EYE).then_some(EYE_SLOTS[0]);
        let mut j_npc_eye = stock(CHAR_JASON, &[Place::Head, Place::Face]);
        j_npc_eye.push((NPC_EYE, BASE));
        assert!(missing_head_with(CHAR_JASON, &j_npc_eye, &slot).is_empty());

        // Whole body -> not headless.
        assert!(missing_head(CHAR_JASON, &stock(CHAR_JASON, &[])).is_empty());
    }

    #[test]
    fn repair_keeps_preserves_jasons_beard_dye_and_tattoos_and_strips_stubble_and_donor() {
        use repair_keeps::{with_his_own, KeepKind, CHIN, STUBBLE};
        const SALON_BEARD: u32 = 0xAAAA_0001;
        const SALON_DYE: u32 = 0xAAAA_0002;
        const JASON_INK: u32 = 0xAAAA_0003;
        const DONOR_BEARD: u32 = 0xBBBB_0001;
        const LUCIA_INK: u32 = 0xCCCC_0001;
        const TATTOO_SLOT: u32 = 0x0d1f_1b4d;
        const BEARD_SLOT: u32 = 0x44d2_709f;
        const DYE_SLOT: u32 = 0x8c8f_5410;

        let slot = |i: u32| match i {
            SALON_BEARD | DONOR_BEARD => Some(BEARD_SLOT),
            SALON_DYE => Some(DYE_SLOT),
            JASON_INK | LUCIA_INK => Some(TATTOO_SLOT),
            _ => part_slot(i),
        };
        let kind = |i: u32| match i {
            SALON_BEARD | DONOR_BEARD => KeepKind::Beard,
            SALON_DYE => KeepKind::BeardDye,
            JASON_INK | LUCIA_INK => KeepKind::Ink,
            _ => KeepKind::None,
        };
        let is_shop = |i: u32| matches!(i, SALON_BEARD | SALON_DYE | JASON_INK | DONOR_BEARD | LUCIA_INK);
        let is_donor = |i: u32| i == DONOR_BEARD;

        let want = fresh_outfit(CHAR_JASON);
        let worn = vec![(SALON_BEARD, 0x11), (SALON_DYE, 0x22), (JASON_INK, BASE), (DONOR_BEARD, BASE)];
        let res = with_his_own(CHAR_JASON, &worn, &[], &want, &slot, &kind, &is_shop, &is_donor);
        assert!(own_with(CHAR_JASON, &res.row, &slot));
        assert!(res.row.contains(&(SALON_BEARD, 0x11)), "Jason's salon beard kept");
        assert!(res.row.contains(&(SALON_DYE, 0x22)), "Jason's beard dye kept");
        assert!(res.row.contains(&(JASON_INK, BASE)), "Jason's tattoo kept");
        assert!(!res.row.iter().any(|p| p.0 == DONOR_BEARD), "donor beard stripped");
        assert!(!res.row.iter().any(|p| p.0 == CHIN), "fresh-game chin stubble stripped");
        for &s in &STUBBLE {
            assert!(!res.row.iter().any(|p| p.0 == s), "all fresh stubble {s:#x} stripped when salon beard present");
        }

        // Lucia keeps tattoos, never Jason's beard.
        let l_want = fresh_outfit(CHAR_LUCIA);
        let l_worn = vec![(LUCIA_INK, BASE), (SALON_BEARD, 0x11)];
        let l_res = with_his_own(CHAR_LUCIA, &l_worn, &[], &l_want, &slot, &kind, &is_shop, &is_donor);
        assert!(own_with(CHAR_LUCIA, &l_res.row, &slot));
        assert!(l_res.row.contains(&(LUCIA_INK, BASE)), "Lucia keeps her tattoo");
        assert!(!l_res.row.iter().any(|p| p.0 == SALON_BEARD), "Lucia never takes a beard");
    }

    #[test]
    fn episode_refund_try_restores_attempt_and_clears_backoff() {
        let row = stock(CHAR_LUCIA, &ANATOMY);
        let mut e = Episode::default();
        assert!(e.should_repair(Some(&row), 1_000));
        assert!(!e.should_repair(Some(&row), 1_010));
        e.refund_try();
        assert!(e.should_repair(Some(&row), 1_010), "refunded try fires immediately without burning an attempt");
    }

    #[test]
    fn active_body_mesh_swap_is_exempt_in_own_with_and_anothers_body() {
        let _g = crate::body_mesh::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cg = crate::probe_logic::TEST_COPY_SLOT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const CAL_UPPER: u32 = 0x7333_67a8;
        const CAL_LOWER: u32 = 0x53a7_5c53;
        const JASON_UPPER: u32 = 0xb9ba_b173;
        const JASON_LOWER: u32 = 0x2578_9079;

        crate::body_mesh::set_slot(1, cac_body_pure::body_mesh::BodyMeshSlot::Upper, Some((CAL_UPPER, 0x78b2_6fde_4636_0cd8)));
        crate::body_mesh::set_slot(1, cac_body_pure::body_mesh::BodyMeshSlot::Lower, Some((CAL_LOWER, 0x78b2_6fde_4636_0cd8)));

        let mut row = fresh_outfit(CHAR_JASON);
        for p in &mut row {
            if p.0 == JASON_UPPER {
                p.0 = CAL_UPPER;
            } else if p.0 == JASON_LOWER {
                p.0 = CAL_LOWER;
            }
        }
        assert!(own_with(CHAR_JASON, &row, &|_| None), "deliberate body-mesh swap passes own_with");
        let ids: Vec<u32> = row.iter().map(|p| p.0).collect();
        assert!(!anothers_body(CHAR_JASON, &ids, &|_| false), "deliberate body-mesh swap is not anothers_body");

        crate::body_mesh::reset_stock(1);
        assert!(!own_with(CHAR_JASON, &row, &|_| None), "after reset, foreign upper/lower fails own_with");
    }
}
