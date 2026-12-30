//! Look requests to the game (`RequestMetaPedAsset`, +0x007A_0E80) and their release (+0x00C3_C670, what
//! `MISC::_RELEASE_OUTFIT_REQUEST` calls), game_scarlett_master.exe 1.0.2.1.
//!
//! Every accepted request pushes one token (a `u32` taken from the 12-byte key) onto a list in the asset's entry
//! (+0x400..0x410) without checking for one already there; the entry's files stay held while the list is not empty and
//! only a release takes a token off (the first equal one). The request hands the key back as its 12-byte handle.
//! So callers that asked over and over (every second while loading, every 15 s while held) never let a pack go.
//!
//! Here a holder (a pack owner, or `SESSION` for dressing and Protagonist Swap) has at most one token per key: asking
//! again is still sent to the game, which sees the request as before, and the token it adds is given straight back.
//! Tokens are given back when the holder lets go (`release_holder`) and for the session at a save load or unload
//! (`release_all`).

use std::collections::BTreeSet;
use std::sync::Mutex;

use crate::preview_copy::{base, site_ok, Site};
use crate::probe_logic::FN_REQUEST;

/// Holder of the requests dressing and Protagonist Swap make: kept until the next save load or unload.
pub(crate) const SESSION: u64 = 0;

const S_REQUEST: Site = Site { rva: FN_REQUEST, bytes: [0x56, 0x57, 0x48, 0x83, 0xec, 0x78, 0x4c, 0x89, 0xc8, 0x4c, 0x8b, 0x8c, 0x24, 0xb8, 0x00, 0x00] };
const S_RELEASE: Site = Site { rva: 0x00C3_C670, bytes: [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83, 0x39, 0x00, 0x0f, 0x84, 0x4b, 0x01, 0x00, 0x00] };

#[repr(C, align(16))]
struct Block16([u8; 16]);
#[repr(C, align(32))]
struct Block32([u8; 32]);

/// The tokens held: (holder, key).
#[derive(Default)]
struct Held(BTreeSet<(u64, [u8; 12])>);

impl Held {
    /// A request of `holder` for `key` was accepted. True: the holder held one already, so this one is the extra.
    fn accepted(&mut self, holder: u64, key: [u8; 12]) -> bool {
        !self.0.insert((holder, key))
    }

    /// The keys `holder` holds (`None`: every holder's), forgotten.
    fn drain(&mut self, holder: Option<u64>) -> Vec<[u8; 12]> {
        let keys: Vec<(u64, [u8; 12])> = self.0.iter().filter(|(h, _)| holder.is_none_or(|x| x == *h)).copied().collect();
        for k in &keys {
            self.0.remove(k);
        }
        keys.into_iter().map(|(_, k)| k).collect()
    }
}

static HELD: Mutex<Held> = Mutex::new(Held(BTreeSet::new()));

fn held() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks the game for the look `key` (its first 12 bytes name it) for `holder`. False: the routine is not this build's
/// or the game call faulted.
pub(crate) fn ask(holder: u64, key: &[u8; 16]) -> bool {
    let b = base();
    if !site_ok(b, &S_REQUEST) {
        return false;
    }
    let f: extern "win64" fn(*mut u8, *const u8, u32, *const u8, *const u8, *const u8) = unsafe { std::mem::transmute(b + S_REQUEST.rva) };
    let k = Block16(*key);
    let mut out = Block32([0; 32]);
    let pos = Block16([0; 16]);
    let (a, c) = (Block32([0; 32]), Block32([0; 32]));
    let (o, kp, pp, ap, cp) = (out.0.as_mut_ptr(), k.0.as_ptr(), pos.0.as_ptr(), a.0.as_ptr(), c.0.as_ptr());
    // SAFETY: RequestMetaPedAsset (bytes checked) with our key, zeroed aligned position and delegate blocks
    // (as Kerosene's requestPiece); guarded.
    if crate::guard::guarded(|| f(o, kp, 0, pp, ap, cp)).is_err() {
        return false;
    }
    // the request gives the key back as its handle when it took one, a null handle when it did not
    let key12: [u8; 12] = key[..12].try_into().unwrap_or_default();
    if out.0[..12] == key12 && held().accepted(holder, key12) {
        give_back(b, &key12);
    }
    true
}

/// `holder` lets go of everything it asked for.
pub(crate) fn release_holder(holder: u64) {
    let keys = held().drain(Some(holder));
    give_all(&keys);
}

/// Every holder lets go (save load, unload).
pub(crate) fn release_all() {
    let keys = held().drain(None);
    give_all(&keys);
}

fn give_all(keys: &[[u8; 12]]) {
    let b = base();
    for k in keys {
        give_back(b, k);
    }
}

/// One token off the key's asset (a key the game no longer has, or no token left, does nothing).
fn give_back(b: usize, key: &[u8; 12]) {
    if !site_ok(b, &S_RELEASE) {
        return;
    }
    let f: extern "win64" fn(*const u8) = unsafe { std::mem::transmute(b + S_RELEASE.rva) };
    let mut k = Block16([0; 16]);
    k.0[..12].copy_from_slice(key);
    let p = k.0.as_ptr();
    // SAFETY: the game's release behind `MISC::_RELEASE_OUTFIT_REQUEST` (bytes checked), reading our 12-byte handle; guarded.
    let _ = crate::guard::guarded(|| f(p));
}

#[cfg(test)]
mod tests {
    use super::Held;

    #[test]
    fn a_holder_keeps_one_token_per_key_and_gives_each_back_once() {
        let mut h = Held::default();
        let (a, b) = ([1u8; 12], [2u8; 12]);
        assert!(!h.accepted(7, a), "the first request of a holder is kept");
        assert!(h.accepted(7, a), "asked again: the new token is the extra");
        assert!(!h.accepted(7, b));
        assert!(!h.accepted(8, a), "another holder of the same key holds its own");
        let mut mine = h.drain(Some(7));
        mine.sort_unstable();
        assert_eq!(mine, [a, b]);
        assert!(h.drain(Some(7)).is_empty(), "nothing is given back twice");
        assert_eq!(h.drain(None), [a], "the other holder's stays until it lets go");
    }
}
