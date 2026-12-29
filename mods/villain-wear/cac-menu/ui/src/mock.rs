//! A mock game with believable delays (cold pieces load for a while, equips and take-offs land a few frames
//! later), a studio over it, and the `Backend` the prototype runs on. Nothing here touches a real game.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cac_core::faces::{FaceCatalog, FaceEntry, FaceResidency, FaceSource, BASE_VAR};
use cac_core::{Appearance, Catalog, Game, GameError, Gender, Outfit, Piece, SaveGate, SaveWait, Studio, TryOnInput};

use crate::backend::{Backend, CommitInfo, Controls, ControlsApi, FaceSwapState, FrameWork, HookState, View, WardrobeMode, LOOKS};

/// Simulated frame length.
const TICK_MS: u32 = 16;

pub struct MockGame {
    pub worn: Vec<Piece>,
    pending_on: Vec<(Piece, u64)>,
    ready_at: HashMap<Piece, u64>,
    pub clock: u64,
    pub body: Gender,
    /// Frames a cold piece needs to load: derived from its id so a page of cards loads unevenly, like streaming.
    pub slow: bool,
}

impl MockGame {
    pub fn new(worn: Vec<Piece>, body: Gender) -> MockGame {
        let ready_at = worn.iter().map(|p| (*p, 0)).collect();
        MockGame { worn, pending_on: vec![], ready_at, clock: 0, body, slow: true }
    }

    fn load_frames(&self, p: Piece) -> u64 {
        if !self.slow {
            return 2;
        }
        // 8..70 frames (0.13 s .. 1.1 s), with an occasional cold one near 3 s
        let h = (p.item.wrapping_mul(2654435761) >> 7) % 100;
        if h < 6 {
            180
        } else {
            8 + (h as u64 * 62) / 100
        }
    }
}

impl Game for MockGame {
    fn body(&mut self) -> Result<Gender, GameError> {
        Ok(self.body)
    }
    fn worn(&mut self) -> Result<Vec<Piece>, GameError> {
        let now = self.clock;
        let (landed, rest): (Vec<_>, Vec<_>) = self.pending_on.drain(..).partition(|(_, at)| *at <= now);
        self.pending_on = rest;
        self.worn.extend(landed.into_iter().map(|(p, _)| p));
        Ok(self.worn.clone())
    }
    fn request(&mut self, p: Piece) -> Result<(), GameError> {
        let at = self.clock + self.load_frames(p);
        self.ready_at.entry(p).or_insert(at);
        Ok(())
    }
    fn resident(&mut self, p: Piece) -> Result<bool, GameError> {
        Ok(self.ready_at.get(&p).is_some_and(|&at| at <= self.clock))
    }
    fn equip(&mut self, p: Piece) -> Result<(), GameError> {
        self.pending_on.push((p, self.clock + 4));
        Ok(())
    }
    fn unequip(&mut self, item: u32) -> Result<(), GameError> {
        self.worn.retain(|p| p.item != item);
        Ok(())
    }
}

/// The look controls in memory (the prototype and the tests).
pub struct MockControls {
    pub state: Controls,
    pub fail_put_on: Option<String>,
}

impl MockControls {
    pub fn new() -> MockControls {
        MockControls {
            state: Controls {
                mod_on: true,
                look: 13,
                look_count: LOOKS,
                wardrobe: WardrobeMode::Off,
                saved_pieces: 0,
                commit: Some(CommitInfo { pieces: 41, body_added: 14, left_out: 2, acted: 6, left_alone: 190 }),
                hooks: HookState::Placed,
                frame_work: FrameWork::Off,
            },
            fail_put_on: None,
        }
    }
}

impl Default for MockControls {
    fn default() -> Self {
        MockControls::new()
    }
}

impl ControlsApi for MockControls {
    fn read(&self) -> Controls {
        self.state.clone()
    }
    fn set_mod_on(&mut self, on: bool) {
        self.state.mod_on = on;
    }
    fn set_look(&mut self, look: usize) -> bool {
        let cap = self.state.look_count.max(1);
        self.state.look = look.min(cap - 1);
        false
    }
    fn set_wardrobe(&mut self, mode: WardrobeMode) {
        self.state.wardrobe = mode;
    }
    fn save_outfit(&mut self) -> Result<usize, String> {
        self.state.saved_pieces = self.state.commit.as_ref().map_or(0, |c| c.pieces);
        if self.state.saved_pieces == 0 {
            return Err("Nothing to save yet: change something in the game's wardrobe first".into());
        }
        Ok(self.state.saved_pieces)
    }
    fn clear_outfit(&mut self) {
        self.state.saved_pieces = 0;
    }
    fn put_on_now(&mut self) -> Result<(), String> {
        if let Some(e) = &self.fail_put_on {
            return Err(e.clone());
        }
        if self.state.frame_work != FrameWork::On {
            return Err("Not available yet: it needs the in-game thread test".into());
        }
        if self.state.saved_pieces == 0 {
            return Err("No outfit is saved".into());
        }
        Ok(())
    }
}

/// In-memory Face Swap backend state for the prototype and headless UI tests.
#[derive(Debug)]
pub struct MockFaceSwap {
    pub catalog: Option<Arc<FaceCatalog>>,
    pub committed_head: Option<u32>,
    pub preview_head: Option<u32>,
    pub copied_npc_name: Option<String>,
    pub loading: bool,
    pub auto_skin_match: bool,
    pub blocked_reason: Option<String>,
    pub nearest_npc_result: Result<(u32, String), String>,
    pub preview_calls: Vec<Option<u32>>,
    pub select_calls: Vec<u32>,
    pub restore_calls: usize,
    pub copy_npc_calls: usize,
    pub auto_skin_calls: Vec<bool>,
}

impl MockFaceSwap {
    pub fn new() -> Self {
        let catalog = Arc::new(Self::default_catalog());
        Self {
            catalog: Some(catalog),
            committed_head: None,
            preview_head: None,
            copied_npc_name: None,
            loading: false,
            auto_skin_match: true,
            blocked_reason: None,
            nearest_npc_result: Ok((0x5D78_8B20, "Beach Woman 01".to_string())),
            preview_calls: Vec::new(),
            select_calls: Vec::new(),
            restore_calls: 0,
            copy_npc_calls: 0,
            auto_skin_calls: Vec::new(),
        }
    }

    pub fn default_catalog() -> FaceCatalog {
        let entry = |head_hash: u32, name: &str, gender: Gender, source: FaceSource, residency: FaceResidency, owner: u64, brightness: u8, rgb: [u8; 3]| FaceEntry {
            head_hash,
            head_var: BASE_VAR,
            name: name.to_string(),
            gender,
            source,
            residency,
            owner_model_key: owner,
            face_part: None,
            teeth: None,
            skintone: None,
            brightness: Some(brightness),
            rgb: Some(rgb),
            preview_key: format!("face:{head_hash:08x}"),
        };
        FaceCatalog::from_entries(vec![
            entry(0x5D78_8B10, "Mandy", Gender::Female, FaceSource::Story, FaceResidency::Pack, 0x1111_0001, 184, [0xD8, 0xA9, 0x8A]),
            entry(0x5D78_8B11, "Vicki", Gender::Female, FaceSource::Story, FaceResidency::Pack, 0x1111_0002, 198, [0xE4, 0xBC, 0x9E]),
            entry(0x5D78_8B12, "Rosa", Gender::Female, FaceSource::Story, FaceResidency::Pack, 0x1111_0003, 152, [0xB9, 0x84, 0x62]),
            entry(0x5D78_8B13, "Elena", Gender::Female, FaceSource::Story, FaceResidency::Base, 0, 176, [0xCE, 0x9D, 0x7D]),
            entry(0x5D78_8B20, "Beach Woman 01", Gender::Female, FaceSource::Ambient, FaceResidency::Base, 0, 170, [0xC9, 0x97, 0x76]),
            entry(0x5D78_8B21, "Club Guest 02", Gender::Female, FaceSource::Ambient, FaceResidency::Base, 0, 134, [0x9E, 0x6C, 0x4E]),
            entry(0x5D78_8B22, "Downtown Runner 03", Gender::Female, FaceSource::Ambient, FaceResidency::Base, 0, 206, [0xEC, 0xC6, 0xAC]),
            entry(0x5D78_8B23, "Ocean Drive 04", Gender::Female, FaceSource::Ambient, FaceResidency::Base, 0, 160, [0xBF, 0x8B, 0x6B]),
            entry(0x6E89_9C10, "Raul", Gender::Male, FaceSource::Story, FaceResidency::Pack, 0x2222_0001, 148, [0xB3, 0x7E, 0x5D]),
            entry(0x6E89_9C11, "Brian", Gender::Male, FaceSource::Story, FaceResidency::Pack, 0x2222_0002, 188, [0xDC, 0xB0, 0x91]),
            entry(0x6E89_9C12, "Cal", Gender::Male, FaceSource::Story, FaceResidency::Pack, 0x2222_0003, 166, [0xC6, 0x94, 0x74]),
            entry(0x6E89_9C13, "Marco", Gender::Male, FaceSource::Story, FaceResidency::Base, 0, 172, [0xCB, 0x9A, 0x79]),
            entry(0x6E89_9C20, "Ambient Male 01", Gender::Male, FaceSource::Ambient, FaceResidency::Base, 0, 150, [0xC1, 0x90, 0x70]),
            entry(0x6E89_9C21, "Lifeguard 02", Gender::Male, FaceSource::Ambient, FaceResidency::Base, 0, 180, [0xD4, 0xA4, 0x84]),
            entry(0x6E89_9C22, "Dock Worker 03", Gender::Male, FaceSource::Ambient, FaceResidency::Base, 0, 128, [0x95, 0x64, 0x47]),
        ])
    }

    pub fn state(&self) -> FaceSwapState {
        let active_head = self.preview_head.or(self.committed_head);
        let active_name = active_head.map(|h| {
            self.catalog
                .as_deref()
                .and_then(|c| c.by_head(h))
                .map(|e| e.name.clone())
                .or_else(|| self.copied_npc_name.clone())
                .unwrap_or_else(|| format!("Face {h:08X}"))
        });
        FaceSwapState {
            active_head,
            active_name,
            loading: self.loading,
            auto_skin_match: self.auto_skin_match,
            blocked_reason: self.blocked_reason.clone(),
        }
    }
}

impl Default for MockFaceSwap {
    fn default() -> Self {
        Self::new()
    }
}

pub struct MockBackend {
    controls: Box<dyn ControlsApi>,
    catalog: Arc<Catalog>,
    studio: Studio,
    game: MockGame,
    face_swap: Arc<Mutex<MockFaceSwap>>,
    now_ms: u64,
    acc_ms: u32,
}

/// Item ids that stand for body and base pieces: worn, never in the catalog, never removable.
pub const BASE_PIECES: [u32; 3] = [0xB0D1_0001, 0xB0D1_0002, 0xB0D1_0003];

impl MockBackend {
    /// `start` are catalog items the character wears at the start, in addition to the base pieces.
    pub fn new(catalog: Arc<Catalog>, start: &[u32], body: Gender) -> MockBackend {
        Self::new_with_controls(catalog, start, body, Box::new(MockControls::new()))
    }

    /// Like [`MockBackend::new`], supplying `controls` directly so release builds never construct or link `MockControls`.
    pub fn new_with_controls(catalog: Arc<Catalog>, start: &[u32], body: Gender, controls: Box<dyn ControlsApi>) -> MockBackend {
        let mut pieces: Vec<Piece> = BASE_PIECES.iter().map(|&i| Piece::new(i)).collect();
        pieces.extend(start.iter().map(|&i| Piece::new(i)));
        let mut look = Appearance::new();
        look.outfit = Outfit::from_pieces(pieces.iter().copied());
        MockBackend {
            controls,
            studio: Studio::new(catalog.clone(), look),
            game: MockGame::new(pieces, body),
            catalog,
            face_swap: Arc::new(Mutex::new(MockFaceSwap::new())),
            now_ms: 0,
            acc_ms: 0,
        }
    }

    /// Replaces the look controls (the DLL passes its own).
    pub fn with_controls(mut self, controls: Box<dyn ControlsApi>) -> MockBackend {
        self.controls = controls;
        self
    }

    /// Supplies a shared `MockFaceSwap` handle for headless tests.
    pub fn with_face_swap(mut self, face_swap: Arc<Mutex<MockFaceSwap>>) -> MockBackend {
        self.face_swap = face_swap;
        self
    }

    /// Shared handle to this mock backend's in-memory Face Swap state.
    pub fn face_swap_handle(&self) -> Arc<Mutex<MockFaceSwap>> {
        self.face_swap.clone()
    }

    pub fn game_mut(&mut self) -> &mut MockGame {
        &mut self.game
    }
}

impl Backend for MockBackend {
    fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    fn view(&self) -> View {
        let mut actual = self.game.worn.clone();
        actual.extend(self.game.pending_on.iter().filter(|(_, at)| *at <= self.game.clock).map(|(p, _)| *p));
        View {
            status: self.studio.status(),
            preview: self.studio.preview_piece(),
            committed: self.studio.committed().clone(),
            actual,
            safe_to_save: self.studio.session().safe_to_save(),
        }
    }

    fn send(&mut self, input: TryOnInput) {
        self.studio.input(input, self.now_ms);
    }

    fn set_committed(&mut self, look: Appearance) {
        self.studio.set_committed(look, self.now_ms);
    }

    fn try_save(&mut self) -> Result<Appearance, SaveWait> {
        match self.studio.request_save(&mut self.game, self.now_ms) {
            SaveGate::Go(token) => {
                let look = self.studio.committed().clone();
                self.studio.end_save(token);
                Ok(look)
            }
            SaveGate::Wait(w) => Err(w),
        }
    }

    fn controls(&self) -> Controls {
        self.controls.read()
    }

    fn controls_mut(&mut self) -> &mut dyn ControlsApi {
        &mut *self.controls
    }

    fn advance(&mut self, dt_ms: u32) {
        self.acc_ms += dt_ms.min(250);
        while self.acc_ms >= TICK_MS {
            self.acc_ms -= TICK_MS;
            self.now_ms += TICK_MS as u64;
            self.game.clock += 1;
            self.studio.frame(&mut self.game, self.now_ms);
        }
    }

    fn face_catalog(&self) -> Option<Arc<FaceCatalog>> {
        self.face_swap.lock().unwrap().catalog.clone()
    }

    fn face_swap_state(&self) -> FaceSwapState {
        self.face_swap.lock().unwrap().state()
    }

    fn preview_face(&mut self, head_hash: Option<u32>) {
        let mut fs = self.face_swap.lock().unwrap();
        fs.preview_calls.push(head_hash);
        fs.preview_head = head_hash;
    }

    fn select_face(&mut self, head_hash: u32) {
        let mut fs = self.face_swap.lock().unwrap();
        fs.select_calls.push(head_hash);
        fs.committed_head = Some(head_hash);
        fs.preview_head = None;
        fs.copied_npc_name = None;
    }

    fn restore_stock_face(&mut self) {
        let mut fs = self.face_swap.lock().unwrap();
        fs.restore_calls += 1;
        fs.committed_head = None;
        fs.preview_head = None;
        fs.copied_npc_name = None;
    }

    fn copy_nearest_npc_face(&mut self) -> Result<String, String> {
        let mut fs = self.face_swap.lock().unwrap();
        fs.copy_npc_calls += 1;
        if let Some(reason) = &fs.blocked_reason {
            return Err(reason.clone());
        }
        match fs.nearest_npc_result.clone() {
            Ok((head, name)) => {
                fs.committed_head = Some(head);
                fs.preview_head = None;
                fs.copied_npc_name = Some(name.clone());
                Ok(format!("Copied face from {name}"))
            }
            Err(e) => Err(e),
        }
    }

    fn set_face_auto_skin(&mut self, on: bool) {
        let mut fs = self.face_swap.lock().unwrap();
        fs.auto_skin_calls.push(on);
        fs.auto_skin_match = on;
    }
}
