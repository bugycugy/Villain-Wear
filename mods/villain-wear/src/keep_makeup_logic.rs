//! Keep makeup on (src/keep_makeup.rs): the decisions, with no access to the title.
//!
//! Idea and addresses in the title from Persistent Makeup by Vausito (MIT, https://github.com/Vausito/persistent-makeup),
//! reduced to the persistence: Lucia's makeup is not worn down by the everyday scripts (swimming, sweat, hits, a day
//! passing) and not taken off by the sink, the shower or sleep. A mission's own script keeps its say.

/// Lucia's character id, the makeup item category, the record's "worn outfit" slot and the state "not worn".
pub const LUCIA: u32 = 0xD058_819F;
pub const MAKEUP: u32 = 0x0063_6E10;
pub const WORN_SLOT: u32 = 0x3DB5_F65A;
pub const CLEAN: u32 = 0x44E2_1C90;

/// The two scripts behind everyday wear and washing (name hashes of the programs).
pub const SHARED: u32 = 0x08D1_7348;
pub const GAMEMODES: u32 = 0x17CA_1D94;

/// How long the record-only clean-up waits before it may run again (a save load leaves a clean piece on her face
/// while the record still holds the old wear).
pub const RECORD_ONLY_EVERY_MS: u64 = 60_000;

/// Who makes the call: the script nearest in the interpreter's frames. `None` = the frames could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    Everyday,
    Mission,
    Unknown,
}

pub fn caller(nearest_program: Option<u32>) -> Caller {
    match nearest_program {
        Some(SHARED | GAMEMODES) => Caller::Everyday,
        Some(_) => Caller::Mission,
        None => Caller::Unknown,
    }
}

/// What to do with "wear `who`'s makeup down to level `want`".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wear {
    /// The call goes on untouched.
    PassThrough,
    /// Refused; a worn piece is put back to clean.
    Block,
    /// A mission wears it down on purpose: the call goes on, and the wear stays until the piece is gone or clean.
    Mission,
}

pub fn wear(on: bool, who: u32, want: u32, caller: Caller) -> Wear {
    if !on || who != LUCIA || want == 0 {
        return Wear::PassThrough;
    }
    match caller {
        Caller::Everyday => Wear::Block,
        Caller::Mission => Wear::Mission,
        Caller::Unknown => Wear::PassThrough,
    }
}

/// Whether the answer to "is this category worn?" becomes "no" (the sink, the shower and sleep ask before they take it off).
pub fn hide_worn_makeup(on: bool, category: u32, caller: Caller) -> bool {
    on && category == MAKEUP && caller == Caller::Everyday
}

/// What the clean-up does with Lucia's record and piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clean {
    Nothing,
    /// The piece is clean already; only the record is set (at most once a minute).
    RecordOnly,
    /// The piece is set to clean, then the record.
    PieceAndRecord,
}

/// `keep`: the makeup item a mission wore down on purpose (0 = none). `item`, `state`: Lucia's record. `level`: the wear
/// on her face, -1 when she has no makeup piece. `recent`: the record-only clean-up ran within the last minute.
/// Returns the new `keep` and what to do.
pub fn plan_clean(keep: u32, item: u32, state: u32, level: i32, recent: bool) -> (u32, Clean) {
    let keep = if keep != 0 && (item != keep || level == 0) { 0 } else { keep };
    if level < 0 || keep != 0 || (level == 0 && state == CLEAN) {
        return (keep, Clean::Nothing);
    }
    if level == 0 {
        return (keep, if recent { Clean::Nothing } else { Clean::RecordOnly });
    }
    (keep, Clean::PieceAndRecord)
}

/// The makeup to keep worn after a mission's own wear call: the item, when it is worn down now; else none.
pub fn keep_after_mission(item: u32, level: i32) -> u32 {
    if item != 0 && level > 0 { item } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JASON: u32 = 0x072B_3FF4;
    const OTHER_SCRIPT: u32 = 0x1234_5678;

    #[test]
    fn only_the_everyday_scripts_wear_down_or_wash_off_lucias_makeup() {
        // (on, who, want, nearest script) -> wear verdict, and whether "is makeup worn?" is answered no
        let table = [
            (true, LUCIA, 2, Some(SHARED), Wear::Block),
            (true, LUCIA, 2, Some(GAMEMODES), Wear::Block),
            (true, LUCIA, 2, Some(OTHER_SCRIPT), Wear::Mission),
            (true, LUCIA, 2, None, Wear::PassThrough),
            (true, LUCIA, 0, Some(SHARED), Wear::PassThrough),
            (true, JASON, 2, Some(SHARED), Wear::PassThrough),
            (false, LUCIA, 2, Some(SHARED), Wear::PassThrough),
        ];
        for (on, who, want, script, expect) in table {
            assert_eq!(wear(on, who, want, caller(script)), expect, "on={on} who={who:#x} want={want} script={script:x?}");
        }
        for (on, category, script, hidden) in [
            (true, MAKEUP, Some(SHARED), true),
            (true, MAKEUP, Some(OTHER_SCRIPT), false),
            (true, MAKEUP, None, false),
            (true, 0x1234, Some(SHARED), false),
            (false, MAKEUP, Some(SHARED), false),
        ] {
            assert_eq!(hide_worn_makeup(on, category, caller(script)), hidden, "on={on} category={category:#x} script={script:x?}");
        }
    }

    #[test]
    fn the_clean_up_follows_the_pieces_wear_and_what_a_mission_did_on_purpose() {
        // (keep, item, record state, level on her face, ran within the minute) -> (keep after, what to do)
        let table = [
            (0, 0xAB, 0x11, 2, false, (0, Clean::PieceAndRecord)),
            (0, 0, 0, -1, false, (0, Clean::Nothing)),
            (0, 0xAB, CLEAN, 0, false, (0, Clean::Nothing)),
            (0, 0xAB, 0x11, 0, false, (0, Clean::RecordOnly)),
            (0, 0xAB, 0x11, 0, true, (0, Clean::Nothing)),
            // a mission wore it down: kept while that piece stays worn
            (0xAB, 0xAB, 0x11, 2, false, (0xAB, Clean::Nothing)),
            (0xAB, 0xCD, 0x11, 2, false, (0, Clean::PieceAndRecord)),
            (0xAB, 0xAB, 0x11, 0, false, (0, Clean::RecordOnly)),
        ];
        for (keep, item, state, level, recent, expect) in table {
            assert_eq!(plan_clean(keep, item, state, level, recent), expect, "keep={keep:#x} item={item:#x} state={state:#x} level={level}");
        }
        assert_eq!([keep_after_mission(0xAB, 2), keep_after_mission(0xAB, 0), keep_after_mission(0, 2)], [0xAB, 0, 0]);
    }
}
