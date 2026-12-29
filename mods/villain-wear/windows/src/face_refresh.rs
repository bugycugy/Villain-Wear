//! Windows only: after face_mesh rewrites a head's vertex words, hand the written range to VODKA's renderer so its GPU
//! copy follows. On PengVIn the title's memory is what the GPU reads; under VODKA the vertex stream is copied to GPU
//! memory by VODKA's fill-0 callback, which never sees a later CPU write (12-19: cheeks/jaw/nose/lips sliders did
//! nothing on Windows while head/ears/back-of-head bone sliders worked).
//!
//! Port of Modmee `face_display.inc` and `core/renderer_call.hpp` (0.43.7, GPL-3.0-or-later,
//! <https://github.com/Modmee/modmee-character-editor>): prefer a host `larp_refresh` export; otherwise follow the
//! title's detoured fill 0 to the runner's vertex-copy callback, check its call layout byte for byte (only
//! displacements may vary), or symbolically follow the callback's instructions (`walker`) on unknown runner builds
//! (e.g. Vodka Continued 1.1.1+), and call the range update it uses. Every call runs under `guard::guarded`; a fault
//! disables the refresh until restart (the runner may hold a lock it never releases).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS,
};

/// Title RVAs: fill 0 (detoured by the runner) and the renderer memory window globals.
const RVA_FILL0: usize = 0x9B_1CC0;
const RVA_WIN_A: usize = 0x9E1_DAC0;
const RVA_WIN_SIZE: usize = 0x9E1_DAC8;
const RVA_WIN_B: usize = 0x9E1_DAD0;

const ANY: u16 = 256;
const VERTEX_COPY: [u16; 146] = [
    0x55, 0x56, 0x57, 0x48, 0x83, 0xEC, 0x40, 0x48, 0x8D, 0x6C, 0x24, 0x40, 0x48, 0xC7, 0x45, 0xF8,
    0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x89, 0xCF, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0xFF, 0xD0,
    0x48, 0x89, 0xC6, 0x48, 0x8B, 0x47, 0x20, 0x48, 0x85, 0xC0, 0x74, 0x22, 0x48, 0x8B, 0x40, 0x20,
    0x48, 0x85, 0xC0, 0x74, 0x19, 0x8B, 0x48, 0x08, 0x44, 0x0F, 0xB7, 0x40, 0x0C, 0x41, 0x81, 0xE0,
    0xFF, 0x0F, 0x00, 0x00, 0x4C, 0x0F, 0xAF, 0xC1, 0x48, 0x8B, 0x50, 0x18, 0xEB, 0x05, 0x45, 0x31,
    0xC0, 0x31, 0xD2, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x00, 0x48, 0x8B, 0x0D,
    ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x09, 0x4C, 0x8B, 0x0D, ANY, ANY, ANY, ANY, 0x4D, 0x8B,
    0x09, 0x48, 0x89, 0x45, 0xE0, 0x48, 0x89, 0x4D, 0xE8, 0x4C, 0x89, 0x4D, 0xF0, 0x48, 0x8D, 0x4D,
    0xE0, 0xE8, ANY, ANY, ANY, ANY, 0x90, 0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x40, 0x5F, 0x5E,
    0x5D, 0xC3,
];
/// The combined callback of VODKA 0.9.0 to 0.9.2: the window is filled in another order, the call sits a byte earlier.
const VERTEX_COPY_090: [u16; 145] = [
    0x55, 0x56, 0x57, 0x48, 0x83, 0xEC, 0x40, 0x48, 0x8D, 0x6C, 0x24, 0x40, 0x48, 0xC7, 0x45, 0xF8,
    0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x89, 0xCF, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0xFF, 0xD0,
    0x48, 0x89, 0xC6, 0x48, 0x8B, 0x47, 0x20, 0x48, 0x85, 0xC0, 0x74, 0x22, 0x48, 0x8B, 0x40, 0x20,
    0x48, 0x85, 0xC0, 0x74, 0x19, 0x8B, 0x48, 0x08, 0x44, 0x0F, 0xB7, 0x40, 0x0C, 0x41, 0x81, 0xE0,
    0xFF, 0x0F, 0x00, 0x00, 0x4C, 0x0F, 0xAF, 0xC1, 0x48, 0x8B, 0x50, 0x18, 0xEB, 0x05, 0x45, 0x31,
    0xC0, 0x31, 0xD2, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x00, 0x48, 0x8B, 0x0D,
    ANY, ANY, ANY, ANY, 0x4C, 0x8B, 0x09, 0x48, 0x8B, 0x0D, ANY, ANY, ANY, ANY, 0x4C, 0x8B,
    0x11, 0x48, 0x8D, 0x4D, 0xE0, 0x48, 0x89, 0x01, 0x4C, 0x89, 0x49, 0x08, 0x4C, 0x89, 0x51, 0x10,
    0xE8, ANY, ANY, ANY, ANY, 0x90, 0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x40, 0x5F, 0x5E, 0x5D,
    0xC3,
];
/// The combined callback of the larp.exe with PE 6B28EF88 (from a player's log): the empty-range branch sits after the return.
const VERTEX_COPY_LARP: [u16; 145] = [
    0x55, 0x56, 0x57, 0x48, 0x83, 0xEC, 0x40, 0x48, 0x8D, 0x6C, 0x24, 0x40, 0x48, 0xC7, 0x45, 0xF8,
    0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x89, 0xCF, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0xFF, 0xD0,
    0x48, 0x89, 0xC6, 0x48, 0x8B, 0x47, 0x20, 0x48, 0x85, 0xC0, 0x74, 0x5E, 0x48, 0x8B, 0x40, 0x20,
    0x48, 0x85, 0xC0, 0x74, 0x55, 0x8B, 0x48, 0x08, 0x44, 0x0F, 0xB7, 0x40, 0x0C, 0x41, 0x81, 0xE0,
    0xFF, 0x0F, 0x00, 0x00, 0x4C, 0x0F, 0xAF, 0xC1, 0x48, 0x8B, 0x50, 0x18, 0x48, 0x8B, 0x05, ANY,
    ANY, ANY, ANY, 0x48, 0x8B, 0x00, 0x48, 0x8B, 0x0D, ANY, ANY, ANY, ANY, 0x4C, 0x8B, 0x09,
    0x48, 0x8B, 0x0D, ANY, ANY, ANY, ANY, 0x4C, 0x8B, 0x11, 0x48, 0x8D, 0x4D, 0xE0, 0x48, 0x89,
    0x01, 0x4C, 0x89, 0x49, 0x08, 0x4C, 0x89, 0x51, 0x10, 0xE8, ANY, ANY, ANY, ANY, 0x90, 0x48,
    0x89, 0xF0, 0x48, 0x83, 0xC4, 0x40, 0x5F, 0x5E, 0x5D, 0xC3, 0x45, 0x31, 0xC0, 0x31, 0xD2, 0xEB,
    0xBB,
];
/// Combined vertex-copy range updates, oldest VODKA first; UPDATE_081 = VODKA 0.8.1 (PE 6B261629).
const UPDATE: [u16; 89] = [
    0x55, 0x56, 0x57, 0x48, 0x81, 0xEC, 0xC0, 0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00,
    0x00, 0x00, 0x48, 0xC7, 0x45, 0x38, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0xB9,
    0x01, 0x00, 0x00, 0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0xAD, 0x01, 0x00, 0x00, 0x48,
    0x89, 0xD7, 0xE8, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85,
    0xC0, 0x0F, 0x84, 0x95, 0x01, 0x00, 0x00, 0xB1, 0x01, 0x31, 0xC0, 0xF0, 0x0F, 0xB0, 0x0D, ANY,
    ANY, ANY, ANY, 0x0F, 0x85, 0x29, 0x01, 0x00, 0x00,
];
const UPDATE_RBX: [u16; 90] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8, 0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80,
    0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x30, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x85, 0xD2, 0x0F, 0x84,
    0xD9, 0x01, 0x00, 0x00, 0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0xCD, 0x01, 0x00, 0x00,
    0x48, 0x89, 0xD7, 0xE8, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48,
    0x85, 0xC0, 0x0F, 0x84, 0xB5, 0x01, 0x00, 0x00, 0xB1, 0x01, 0x31, 0xC0, 0xF0, 0x0F, 0xB0, 0x0D,
    ANY, ANY, ANY, ANY, 0x0F, 0x85, 0x49, 0x01, 0x00, 0x00,
];
const UPDATE_R15: [u16; 98] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x98,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x10, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0x7F, 0x04, 0x00, 0x00, 0x4C, 0x89, 0xC6, 0x4D,
    0x85, 0xC0, 0x0F, 0x84, 0x73, 0x04, 0x00, 0x00, 0x49, 0x89, 0xD7, 0xE8, ANY, ANY, ANY, ANY,
    0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0x5B, 0x04, 0x00, 0x00,
    0xB1, 0x01, 0x31, 0xC0, 0xF0, 0x0F, 0xB0, 0x0D, ANY, ANY, ANY, ANY, 0x0F, 0x85, 0xEC, 0x03,
    0x00, 0x00,
];
const UPDATE_077: [u16; 128] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x30, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x89, 0x55, 0x20, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0x5D, 0x01, 0x00, 0x00,
    0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0x51, 0x01, 0x00, 0x00, 0xE8, ANY, ANY, ANY,
    ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0x3C, 0x01, 0x00,
    0x00, 0xE8, ANY, ANY, ANY, ANY, 0x24, 0x01, 0x48, 0x83, 0x3D, ANY, ANY, ANY, ANY, 0xFF,
    0x0F, 0x84, 0x3B, 0x01, 0x00, 0x00, 0x88, 0x45, 0x2F, 0x48, 0x8B, 0x55, 0x20, 0x48, 0x01, 0xD6,
    0x48, 0x8D, 0x4D, 0xB0, 0x48, 0x89, 0x75, 0xD0, 0x49, 0x89, 0xF0, 0xE8, ANY, ANY, ANY, ANY,
];
const UPDATE_081: [u16; 163] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x30, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0x02, 0x05, 0x00, 0x00, 0x4C, 0x89, 0xC6, 0x4D,
    0x85, 0xC0, 0x0F, 0x84, 0xF6, 0x04, 0x00, 0x00, 0x48, 0x89, 0xD7, 0xE8, ANY, ANY, ANY, ANY,
    0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0xDE, 0x04, 0x00, 0x00,
    0xB1, 0x01, 0x31, 0xC0, 0xF0, 0x0F, 0xB0, 0x0D, ANY, ANY, ANY, ANY, 0x0F, 0x85, 0x5C, 0x04,
    0x00, 0x00, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0xD1, 0xE0, 0x48, 0x85, 0xC0, 0x0F,
    0x85, 0x68, 0x04, 0x00, 0x00, 0x0F, 0xB6, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x83, 0x3D, ANY,
    ANY, ANY, ANY, 0xFF, 0x0F, 0x84, 0x89, 0x04, 0x00, 0x00, 0xC7, 0x45, 0x24, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x01, 0xFE, 0x48, 0x8D, 0x4D, 0xB0, 0x48, 0x89, 0xFA, 0x49, 0x89, 0xF0, 0xE8, ANY,
    ANY, ANY, ANY,
];
/// VODKA 0.9.1 (PE 6B2B3B97) and 0.9.2 (PE 6B2C1375); 0.9.0 has the 0.7.7 one.
const UPDATE_091: [u16; 145] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x30, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x89, 0x55, 0x18, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0x78, 0x01, 0x00, 0x00,
    0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0x6C, 0x01, 0x00, 0x00, 0xE8, ANY, ANY, ANY,
    ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0x57, 0x01, 0x00,
    0x00, 0x48, 0x8D, 0x5D, 0xE0, 0x48, 0x89, 0xD9, 0xE8, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x4B,
    0x08, 0x8A, 0x53, 0x10, 0x48, 0x83, 0x79, 0x08, 0xFF, 0x0F, 0x84, 0x4D, 0x01, 0x00, 0x00, 0x88,
    0x55, 0x2F, 0x48, 0x89, 0x4D, 0x20, 0x48, 0x8D, 0x51, 0x08, 0x4C, 0x8B, 0x45, 0x18, 0x4C, 0x01,
    0xC6, 0x48, 0x8D, 0x4D, 0xB0, 0x48, 0x89, 0x75, 0xD0, 0x49, 0x89, 0xF1, 0xE8, ANY, ANY, ANY,
    ANY,
];
/// The larp.exe with PE 6B28EF88 (from a player's log): the 0.7.7 sequence with a larger frame.
const UPDATE_LARP: [u16; 124] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x20, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x89, 0x55, 0x08, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0xB2, 0x01, 0x00, 0x00,
    0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0xA6, 0x01, 0x00, 0x00, 0xE8, ANY, ANY, ANY,
    ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0x91, 0x01, 0x00,
    0x00, 0xE8, ANY, ANY, ANY, ANY, 0x24, 0x01, 0x88, 0x45, 0x1F, 0x48, 0x83, 0x3D, ANY, ANY,
    ANY, ANY, 0xFF, 0x0F, 0x84, 0xC2, 0x01, 0x00, 0x00, 0x48, 0x8B, 0x55, 0x08, 0x48, 0x01, 0xD6,
    0x48, 0x8D, 0x4D, 0xA8, 0x49, 0x89, 0xF0, 0xE8, ANY, ANY, ANY, ANY,
];
/// The larp.exe with PE 6B28D0D3 (from a player's log): the 0.7.7 sequence with a short branch.
const UPDATE_LARP_6B28D0D3: [u16; 124] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
    0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45, 0x30, 0xFE,
    0xFF, 0xFF, 0xFF, 0x48, 0x89, 0x55, 0x20, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0x9B, 0x00, 0x00, 0x00,
    0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0x8F, 0x00, 0x00, 0x00, 0xE8, ANY, ANY, ANY,
    ANY, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x85, 0xC0, 0x74, 0x7E, 0xE8, ANY, ANY,
    ANY, ANY, 0x24, 0x01, 0x48, 0x83, 0x3D, ANY, ANY, ANY, ANY, 0xFF, 0x0F, 0x84, 0x34, 0x01,
    0x00, 0x00, 0x88, 0x45, 0x2F, 0x48, 0x8B, 0x55, 0x20, 0x48, 0x01, 0xD6, 0x48, 0x8D, 0x4D, 0xB0,
    0x48, 0x89, 0x75, 0xF8, 0x49, 0x89, 0xF0, 0xE8, ANY, ANY, ANY, ANY,
];
/// Vodka Continued 1.1.1 (win64): combined ABI with VEX-encoded XMM6 spill (`face_display.inc` 0.43.7, GPL-3.0-or-later).
const UPDATE_CONTINUED_111: [u16; 190] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
    0x01, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00, 0xC5, 0xF9, 0x7F, 0xB5, 0x20,
    0x01, 0x00, 0x00, 0x48, 0xC7, 0x85, 0x18, 0x01, 0x00, 0x00, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x85,
    0xD2, 0x0F, 0x84, 0xAB, 0x05, 0x00, 0x00, 0x4C, 0x89, 0xC6, 0x4D, 0x85, 0xC0, 0x0F, 0x84, 0x9F,
    0x05, 0x00, 0x00, 0x48, 0x89, 0xD7, 0xE8, 0x85, 0x08, 0x00, 0x00, 0x48, 0x8B, 0x05, 0x16, 0x74,
    0xD4, 0x03, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0x87, 0x05, 0x00, 0x00, 0xB1, 0x01, 0x31, 0xC0, 0xF0,
    0x0F, 0xB0, 0x0D, 0xF1, 0x02, 0xC0, 0x01, 0x0F, 0x85, 0x12, 0x05, 0x00, 0x00, 0x48, 0x8B, 0x05,
    0x74, 0xFD, 0x5B, 0x04, 0x48, 0xD1, 0xE0, 0x48, 0x85, 0xC0, 0x0F, 0x85, 0x1E, 0x05, 0x00, 0x00,
    0x0F, 0xB6, 0x05, 0xD2, 0x02, 0xC0, 0x01, 0xC7, 0x85, 0x0C, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x83, 0x3D, 0xC7, 0x02, 0xC0, 0x01, 0xFF, 0x0F, 0x84, 0x28, 0x05, 0x00, 0x00, 0x48,
    0x01, 0xFE, 0x48, 0xC7, 0x85, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0xC7, 0x45,
    0x68, 0x00, 0x00, 0x00, 0x00, 0x48, 0x39, 0xF7, 0x0F, 0x83, 0x5E, 0x03, 0x00, 0x00,
];
const SPLIT_COPY: [u16; 167] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x6C, 0x24, 0x40, 0x48, 0xC7, 0x45,
    0x00, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x89, 0xCF, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0xFF,
    0xD0, 0x48, 0x89, 0xC6, 0x48, 0x8B, 0x47, 0x20, 0x48, 0x85, 0xC0, 0x74, 0x20, 0x48, 0x8B, 0x40,
    0x20, 0x48, 0x85, 0xC0, 0x74, 0x17, 0x8B, 0x48, 0x08, 0x0F, 0xB7, 0x78, 0x0C, 0x81, 0xE7, 0xFF,
    0x0F, 0x00, 0x00, 0x48, 0x0F, 0xAF, 0xF9, 0x48, 0x8B, 0x58, 0x18, 0xEB, 0x04, 0x31, 0xFF, 0x31,
    0xDB, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x00, 0x48, 0x8B, 0x0D, ANY, ANY,
    ANY, ANY, 0x48, 0x8B, 0x09, 0x48, 0x8B, 0x15, ANY, ANY, ANY, ANY, 0x48, 0x8B, 0x12, 0x48,
    0x89, 0x45, 0xE8, 0x48, 0x89, 0x4D, 0xF0, 0x48, 0x89, 0x55, 0xF8, 0x48, 0x85, 0xFF, 0x74, 0x1B,
    0x48, 0x85, 0xDB, 0x74, 0x16, 0x48, 0x8D, 0x4D, 0xE8, 0xE8, ANY, ANY, ANY, ANY, 0x90, 0x48,
    0x89, 0xD9, 0x48, 0x89, 0xFA, 0xE8, ANY, ANY, ANY, ANY, 0x90, 0x48, 0x89, 0xF0, 0x48, 0x83,
    0xC4, 0x48, 0x5B, 0x5F, 0x5E, 0x5D, 0xC3,
];
const NOTE_WINDOWS: [u16; 56] = [
    0x56, 0x48, 0x81, 0xEC, 0x10, 0x01, 0x00, 0x00, 0x4C, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48,
    0x8B, 0x11, 0x48, 0x8B, 0x41, 0x08, 0x49, 0x39, 0xC0, 0x75, 0x1D, 0x4C, 0x8B, 0x05, ANY, ANY,
    ANY, ANY, 0x49, 0x39, 0xD0, 0x75, 0x11, 0x4C, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x4C, 0x3B,
    0x41, 0x10, 0x0F, 0x84, 0xB3, 0x01, 0x00, 0x00,
];
const UPDATE_PIECES: [u16; 128] = [
    0x55, 0x56, 0x57, 0x48, 0x81, 0xEC, 0xC0, 0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00,
    0x00, 0x00, 0x48, 0xC7, 0x45, 0x38, 0xFE, 0xFF, 0xFF, 0xFF, 0x48, 0x8B, 0x05, ANY, ANY, ANY,
    ANY, 0x48, 0x85, 0xD2, 0x0F, 0x84, 0xC2, 0x01, 0x00, 0x00, 0x48, 0x85, 0xC0, 0x0F, 0x84, 0xB9,
    0x01, 0x00, 0x00, 0x41, 0xB0, 0x01, 0x31, 0xC0, 0xF0, 0x44, 0x0F, 0xB0, 0x05, ANY, ANY, ANY,
    ANY, 0x0F, 0x85, 0x2F, 0x01, 0x00, 0x00, 0x48, 0x8B, 0x05, ANY, ANY, ANY, ANY, 0x48, 0xD1,
    0xE0, 0x48, 0x85, 0xC0, 0x0F, 0x85, 0x4A, 0x01, 0x00, 0x00, 0x31, 0xC0, 0x44, 0x0F, 0xB6, 0x05,
    ANY, ANY, ANY, ANY, 0x48, 0x83, 0x3D, ANY, ANY, ANY, ANY, 0xFF, 0x0F, 0x84, 0x5B, 0x01,
    0x00, 0x00, 0x89, 0x45, 0x30, 0x48, 0x01, 0xCA, 0x48, 0x89, 0x4D, 0x20, 0x48, 0x89, 0x55, 0x18,
];

#[repr(C)]
struct Window {
    cpu: u64,
    size: u64,
    gpu: u64,
}

type Refresh = unsafe extern "system" fn(usize, usize) -> u32;
type Contract = unsafe extern "system" fn() -> u32;
type Filled = unsafe extern "system" fn(*const Window, u64, u64);
type Note = unsafe extern "system" fn(*const Window);
type Pieces = unsafe extern "system" fn(usize, usize);

#[derive(Clone, Copy)]
enum Path {
    Api(Refresh),
    Combined(usize),
    Split { note: usize, pieces: usize },
}

#[derive(Default)]
struct State {
    api_checked: bool,
    path: Option<Path>,
    /// True when `path` was discovered via the symbolic callback walker rather than a byte-for-byte table entry.
    followed: bool,
    /// Checked and not usable, or faulted: never looked at again this session.
    off: bool,
    again: Option<Instant>,
    why: String,
    reported: String,
}

static STATE: Mutex<State> = Mutex::new(State {
    api_checked: false,
    path: None,
    followed: false,
    off: false,
    again: None,
    why: String::new(),
    reported: String::new(),
});

/// Symbolic x86-64 callback walker ported from Modmee 0.43.7 (`core/renderer_call.hpp`, GPL-3.0-or-later):
/// follows the runner's `vertex_copy_filled` callback with symbolic value names to locate `filled` (and `note`
/// in split builds) and verifies that `filled` exits cleanly on an empty range before touching global state.
mod walker {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) enum Name {
        #[default]
        Unknown,
        Zero,
        Stack,
        Owner,
        Copy,
        Buffer,
        Count,
        Kind,
        Stride,
        Length,
        Memory,
        SlotA,
        SlotSize,
        SlotB,
        WindowA,
        WindowSize,
        WindowB,
        Windows,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct Value {
        name: Name,
        at: i64,
    }

    impl Value {
        const fn named(name: Name) -> Self {
            Self { name, at: 0 }
        }
    }

    #[derive(Clone, Copy, Default)]
    pub(super) struct Found {
        pub(super) filled: usize,
        pub(super) note: usize,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Step {
        Stop,
        Next,
        Call,
        CallThrough,
        Return,
    }

    #[derive(Clone, Copy)]
    struct Operand {
        is_reg: bool,
        rip: bool,
        named: bool,
        reg: u8,
        rm: u8,
        disp: i32,
    }

    #[derive(Clone, Copy, Default)]
    struct Kept {
        at: i64,
        v: Value,
    }

    pub(super) struct Walk<'a> {
        code: &'a [u8],
        pc: usize,
        reg: [Value; 16],
        kept: [Kept; 32],
        used: usize,
        looked: Name,
        memory_checked: bool,
        length_checked: bool,
        one_exit: bool,
        leaves: i64,
        target: i64,
    }

    impl<'a> Walk<'a> {
        fn new(code: &'a [u8]) -> Self {
            let mut w = Self {
                code,
                pc: 0,
                reg: [Value::default(); 16],
                kept: [Kept::default(); 32],
                used: 0,
                looked: Name::Unknown,
                memory_checked: false,
                length_checked: false,
                one_exit: true,
                leaves: -1,
                target: 0,
            };
            w.reg[4] = Value::named(Name::Stack);
            w
        }

        fn on_stack(&self, at: i64) -> Value {
            for i in 0..self.used {
                if self.kept[i].at == at {
                    return self.kept[i].v;
                }
            }
            Value::default()
        }

        fn keep(&mut self, at: i64, v: Value, bytes: i32) {
            let mut k = 0usize;
            for i in 0..self.used {
                if self.kept[i].at + 8 <= at || at + i64::from(bytes) <= self.kept[i].at {
                    self.kept[k] = self.kept[i];
                    k += 1;
                }
            }
            self.used = k;
            if bytes == 8 && v.name != Name::Unknown && self.used < self.kept.len() {
                self.kept[self.used] = Kept { at, v };
                self.used += 1;
            }
        }

        fn store(&mut self, o: &Operand, v: Value, bytes: i32) -> bool {
            if !o.named || o.rip || self.reg[o.rm as usize].name != Name::Stack {
                return false;
            }
            let at = self.reg[o.rm as usize].at + i64::from(o.disp);
            self.keep(at, v, bytes);
            true
        }

        fn load<F: Fn(usize) -> Name>(&self, o: &Operand, bytes: i32, next_addr: usize, slot: &F) -> Value {
            if !o.named {
                return Value::default();
            }
            if o.rip {
                return if bytes == 8 {
                    Value::named(slot(next_addr.wrapping_add_signed(o.disp as isize)))
                } else {
                    Value::default()
                };
            }
            let from = self.reg[o.rm as usize];
            if from.name == Name::Stack {
                return if bytes == 8 { self.on_stack(from.at + i64::from(o.disp)) } else { Value::default() };
            }
            match (from.name, o.disp, bytes) {
                (Name::Owner, 32, 8) => Value::named(Name::Copy),
                (Name::Copy, 32, 8) => Value::named(Name::Buffer),
                (Name::Buffer, 24, 8) => Value::named(Name::Memory),
                (Name::Buffer, 8, 4) => Value::named(Name::Count),
                (Name::Buffer, 12, 2 | 4) => Value::named(Name::Kind),
                (Name::SlotA, 0, 8) => Value::named(Name::WindowA),
                (Name::SlotSize, 0, 8) => Value::named(Name::WindowSize),
                (Name::SlotB, 0, 8) => Value::named(Name::WindowB),
                _ => Value::default(),
            }
        }

        fn low(v: Value) -> Value {
            if matches!(v.name, Name::Zero | Name::Count | Name::Kind | Name::Stride) {
                v
            } else {
                Value::default()
            }
        }

        fn masked(v: Value, with: i32) -> Value {
            if v.name == Name::Kind && with == 0xFFF {
                Value::named(Name::Stride)
            } else {
                Value::default()
            }
        }

        fn number(&self, p: &mut usize, bytes: usize) -> Option<i32> {
            if bytes == 0 {
                return Some(0);
            }
            if self.code.len().saturating_sub(*p) < bytes {
                return None;
            }
            let out = match bytes {
                1 => i32::from(self.code[*p] as i8),
                4 => i32::from_le_bytes(self.code[*p..*p + 4].try_into().ok()?),
                _ => return None,
            };
            *p += bytes;
            Some(out)
        }

        fn operand(&self, p: &mut usize, rex: u8) -> Option<Operand> {
            if *p >= self.code.len() {
                return None;
            }
            let m = self.code[*p];
            *p += 1;
            let md = m >> 6;
            let mut o = Operand {
                is_reg: false,
                rip: false,
                named: true,
                reg: ((m >> 3) & 7) | ((rex & 4) << 1),
                rm: (m & 7) | ((rex & 1) << 3),
                disp: 0,
            };
            if md == 3 {
                o.is_reg = true;
                return Some(o);
            }
            if (m & 7) == 4 {
                if *p >= self.code.len() {
                    return None;
                }
                let s = self.code[*p];
                *p += 1;
                if (s & 7) == 5 && md == 0 {
                    return None;
                }
                o.rm = (s & 7) | ((rex & 1) << 3);
                o.named = (((s >> 3) & 7) | ((rex & 2) << 2)) == 4;
            } else if (m & 7) == 5 && md == 0 {
                o.rip = true;
            }
            let k = if md == 1 {
                1
            } else if md == 2 || o.rip {
                4
            } else {
                0
            };
            o.disp = self.number(p, k)?;
            Some(o)
        }

        fn next(&mut self, p: usize) -> Step {
            self.pc = p;
            if self.reg[4].name == Name::Stack { Step::Next } else { Step::Stop }
        }

        fn leave(&mut self, p: usize, by: i32) -> Step {
            let to = (p as i64) + i64::from(by);
            if to < (p as i64) || to >= (self.code.len() as i64) {
                return Step::Stop;
            }
            self.next(to as usize)
        }

        fn branch(&mut self, p: usize, by: i32, if_zero: bool) -> Step {
            let what = self.looked;
            if !matches!(what, Name::Copy | Name::Buffer | Name::Memory | Name::Length) {
                return Step::Stop;
            }
            if matches!(what, Name::Memory | Name::Length) {
                let to = if if_zero { (p as i64) + i64::from(by) } else { p as i64 };
                if self.leaves != -1 && self.leaves != to {
                    self.one_exit = false;
                }
                self.leaves = to;
                if what == Name::Memory {
                    self.memory_checked = true;
                } else {
                    self.length_checked = true;
                }
            }
            if if_zero { self.next(p) } else { self.leave(p, by) }
        }

        fn step<F: Fn(usize) -> Name>(&mut self, at: usize, slot: &F) -> Step {
            let mut p = self.pc;
            let n = self.code.len();
            let word = p < n && self.code[p] == 0x66;
            if word {
                p += 1;
            }
            let mut rex = 0u8;
            if p < n && (self.code[p] & 0xF0) == 0x40 {
                rex = self.code[p];
                p += 1;
            }
            if p >= n {
                return Step::Stop;
            }
            let wide = (rex & 8) != 0;
            let size = if wide { 8 } else { 4 };
            let op = self.code[p];
            p += 1;
            // 2-byte VEX XMM spills/loads on stack (e.g. Vodka Continued 1.1.1 `vmovdqa [rbp+0x120], xmm6`).
            if !word && rex == 0 && op == 0xC5 {
                if p + 2 > n {
                    return Step::Stop;
                }
                let vex2 = self.code[p];
                let vop = self.code[p + 1];
                p += 2;
                let vrex = ((vex2 >> 7) ^ 1) << 2;
                let Some(o) = self.operand(&mut p, vrex) else { return Step::Stop };
                return match vop {
                    0x10 | 0x28 | 0x6F => self.next(p),
                    0x11 | 0x29 | 0x7F => {
                        if o.is_reg || self.store(&o, Value::default(), 16) {
                            self.next(p)
                        } else {
                            Step::Stop
                        }
                    }
                    _ => Step::Stop,
                };
            }
            if op == 0x0F {
                if p >= n {
                    return Step::Stop;
                }
                let second = self.code[p];
                p += 1;
                if second == 0x1F {
                    return if self.operand(&mut p, rex).is_some() { self.next(p) } else { Step::Stop };
                }
                if word {
                    return Step::Stop;
                }
                return match second {
                    0x84 | 0x85 => match self.number(&mut p, 4) {
                        Some(by) => self.branch(p, by, second == 0x84),
                        None => Step::Stop,
                    },
                    0xB7 => {
                        let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                        self.reg[o.reg as usize] = if o.is_reg {
                            let v = self.reg[o.rm as usize];
                            if v.name == Name::Kind { v } else { Value::default() }
                        } else {
                            self.load(&o, 2, at.wrapping_add(p), slot)
                        };
                        self.next(p)
                    }
                    0xAF => {
                        let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                        let a = self.reg[o.reg as usize].name;
                        let b = if o.is_reg { self.reg[o.rm as usize].name } else { Name::Unknown };
                        let both = wide
                            && ((a == Name::Count && b == Name::Stride) || (a == Name::Stride && b == Name::Count));
                        self.reg[o.reg as usize] = Value::named(if both { Name::Length } else { Name::Unknown });
                        self.looked = Name::Unknown;
                        self.next(p)
                    }
                    0x10 | 0x28 => {
                        if self.operand(&mut p, rex).is_some() { self.next(p) } else { Step::Stop }
                    }
                    0x11 | 0x29 => {
                        let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                        if o.is_reg || self.store(&o, Value::default(), 16) { self.next(p) } else { Step::Stop }
                    }
                    _ => Step::Stop,
                };
            }
            if op == 0x90 {
                return self.next(p);
            }
            if word {
                return Step::Stop;
            }
            if (0x50..=0x5F).contains(&op) {
                let r = ((op & 7) | ((rex & 1) << 3)) as usize;
                if r == 4 {
                    return Step::Stop;
                }
                if op < 0x58 {
                    self.reg[4].at -= 8;
                    let at_s = self.reg[4].at;
                    let rv = self.reg[r];
                    self.keep(at_s, rv, 8);
                } else {
                    self.reg[r] = self.on_stack(self.reg[4].at);
                    self.reg[4].at += 8;
                }
                return self.next(p);
            }
            if (0xB8..=0xBF).contains(&op) {
                let r = ((op & 7) | ((rex & 1) << 3)) as usize;
                self.reg[r] = Value::default();
                p += if wide { 8 } else { 4 };
                return if p <= n { self.next(p) } else { Step::Stop };
            }
            match op {
                0x89 => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    if o.is_reg {
                        let rv = self.reg[o.reg as usize];
                        self.reg[o.rm as usize] = if wide { rv } else { Self::low(rv) };
                    } else if !self.store(&o, self.reg[o.reg as usize], size) {
                        return Step::Stop;
                    }
                    self.next(p)
                }
                0x8B => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    self.reg[o.reg as usize] = if !o.is_reg {
                        self.load(&o, size, at.wrapping_add(p), slot)
                    } else if wide {
                        self.reg[o.rm as usize]
                    } else {
                        Self::low(self.reg[o.rm as usize])
                    };
                    self.next(p)
                }
                0x8D => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    if o.is_reg {
                        return Step::Stop;
                    }
                    let from = if o.rip || !o.named || !wide { Value::default() } else { self.reg[o.rm as usize] };
                    self.reg[o.reg as usize] = if from.name == Name::Stack {
                        Value { name: Name::Stack, at: from.at + i64::from(o.disp) }
                    } else {
                        Value::default()
                    };
                    self.next(p)
                }
                0x85 => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    self.looked = if o.is_reg && o.rm == o.reg && wide {
                        self.reg[o.rm as usize].name
                    } else {
                        Name::Unknown
                    };
                    self.next(p)
                }
                0x31 | 0x33 => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    if !o.is_reg {
                        return Step::Stop;
                    }
                    let dst = if op == 0x31 { o.rm } else { o.reg } as usize;
                    self.reg[dst] = Value::named(if o.rm == o.reg { Name::Zero } else { Name::Unknown });
                    self.looked = Name::Unknown;
                    self.next(p)
                }
                0x25 => {
                    let Some(by) = self.number(&mut p, 4) else { return Step::Stop };
                    self.reg[0] = Self::masked(self.reg[0], by);
                    self.looked = Name::Unknown;
                    self.next(p)
                }
                0x81 | 0x83 => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    let Some(by) = self.number(&mut p, if op == 0x81 { 4 } else { 1 }) else { return Step::Stop };
                    let what = o.reg & 7;
                    self.looked = Name::Unknown;
                    if what == 7 {
                        return self.next(p);
                    }
                    if !o.is_reg || !matches!(what, 0 | 4 | 5) {
                        return Step::Stop;
                    }
                    let v = &mut self.reg[o.rm as usize];
                    if what == 4 {
                        *v = Self::masked(*v, by);
                    } else if wide && v.name == Name::Stack && (0..=0x10000).contains(&by) {
                        v.at += if what != 0 { -i64::from(by) } else { i64::from(by) };
                    } else {
                        *v = Value::default();
                    }
                    self.next(p)
                }
                0xC7 => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    if (o.reg & 7) != 0 {
                        return Step::Stop;
                    }
                    let Some(by) = self.number(&mut p, 4) else { return Step::Stop };
                    if o.is_reg {
                        self.reg[o.rm as usize] = Value::named(if by != 0 { Name::Unknown } else { Name::Zero });
                    } else if !self.store(&o, Value::default(), size) {
                        return Step::Stop;
                    }
                    self.next(p)
                }
                0x74 | 0x75 => match self.number(&mut p, 1) {
                    Some(by) => self.branch(p, by, op == 0x74),
                    None => Step::Stop,
                },
                0xEB => match self.number(&mut p, 1) {
                    Some(by) => self.leave(p, by),
                    None => Step::Stop,
                },
                0xE9 => match self.number(&mut p, 4) {
                    Some(by) => self.leave(p, by),
                    None => Step::Stop,
                },
                0xE8 => {
                    let Some(by) = self.number(&mut p, 4) else { return Step::Stop };
                    self.target = (p as i64) + i64::from(by);
                    if self.next(p) == Step::Next { Step::Call } else { Step::Stop }
                }
                0xFF => {
                    let Some(o) = self.operand(&mut p, rex) else { return Step::Stop };
                    if (o.reg & 7) != 2 {
                        return Step::Stop;
                    }
                    if self.next(p) == Step::Next { Step::CallThrough } else { Step::Stop }
                }
                0xC3 => {
                    if self.reg[4] == Value::named(Name::Stack) { Step::Return } else { Step::Stop }
                }
                _ => Step::Stop,
            }
        }

        fn called(&mut self) {
            for r in [0usize, 1, 2, 8, 9, 10, 11] {
                self.reg[r] = Value::default();
            }
            self.looked = Name::Unknown;
        }

        fn windows(&self, v: Value) -> bool {
            v.name == Name::Stack
                && self.on_stack(v.at).name == Name::WindowA
                && self.on_stack(v.at + 8).name == Name::WindowSize
                && self.on_stack(v.at + 16).name == Name::WindowB
        }

        pub(super) fn callback<F: Fn(usize) -> Name>(code: &[u8], at: usize, slot: F) -> Option<Found> {
            let mut w = Walk::new(code);
            w.reg[1] = Value::named(Name::Owner);
            let mut filled_by_game = false;
            let mut f = Found::default();
            for _ in 0..128 {
                let a = w.reg[1].name;
                match w.step(at, &slot) {
                    Step::Next => {}
                    Step::CallThrough => {
                        if filled_by_game || a != Name::Owner {
                            return None;
                        }
                        filled_by_game = true;
                        w.called();
                    }
                    Step::Call => {
                        if !filled_by_game || f.filled != 0 {
                            return None;
                        }
                        let to = at.wrapping_add_signed(w.target as isize);
                        let (b, c) = (w.reg[2].name, w.reg[8].name);
                        if w.windows(w.reg[1]) && f.note == 0 {
                            if b == Name::Memory && c == Name::Length {
                                f.filled = to;
                            } else {
                                f.note = to;
                            }
                        } else if f.note != 0 && a == Name::Memory && b == Name::Length && w.memory_checked && w.length_checked {
                            f.filled = to;
                        } else {
                            return None;
                        }
                        w.called();
                    }
                    Step::Return => return (f.filled != 0).then_some(f),
                    Step::Stop => return None,
                }
            }
            None
        }

        pub(super) fn filled(code: &[u8], with_windows: bool) -> bool {
            let mut w = Walk::new(code);
            w.reg[1] = Value::named(if with_windows { Name::Windows } else { Name::Memory });
            w.reg[2] = Value::named(if with_windows { Name::Memory } else { Name::Length });
            if with_windows {
                w.reg[8] = Value::named(Name::Length);
            }
            let none = |_: usize| Name::Unknown;
            for _ in 0..64 {
                if w.step(0, &none) != Step::Next {
                    return false;
                }
                if w.length_checked && (w.memory_checked || !with_windows) {
                    return w.one_exit;
                }
            }
            false
        }
    }
}

/// Callback-walker fallback for unknown runner builds (`face_display.inc` `follow`, Modmee 0.43.7).
fn follow(base: usize, hook: usize) -> Option<Path> {
    let code = local(hook, 0x100, true).then(|| read(hook, 0x100)).flatten()?;
    let slot = |at: usize| -> walker::Name {
        if !local(at, 8, false) {
            return walker::Name::Unknown;
        }
        let Some(to) = crate::mem::u64(at).map(|v| v as usize) else {
            return walker::Name::Unknown;
        };
        if to == base + RVA_WIN_A {
            walker::Name::SlotA
        } else if to == base + RVA_WIN_SIZE {
            walker::Name::SlotSize
        } else if to == base + RVA_WIN_B {
            walker::Name::SlotB
        } else {
            walker::Name::Unknown
        }
    };
    let f = walker::Walk::callback(&code, hook, slot)?;
    if f.note != 0 && !local(f.note, 16, true) {
        return None;
    }
    let start = local(f.filled, 0x80, true).then(|| read(f.filled, 0x80)).flatten()?;
    if !walker::Walk::filled(&start, f.note == 0) {
        return None;
    }
    Some(if f.note != 0 { Path::Split { note: f.note, pieces: f.filled } } else { Path::Combined(f.filled) })
}

fn matches(code: &[u8], layout: &[u16]) -> bool {
    code.len() >= layout.len() && layout.iter().zip(code).all(|(&l, &c)| l == ANY || l == c as u16)
}

/// rel32 at `bytes[offset]` of code at `src`, resolved.
fn target(src: usize, bytes: &[u8], offset: usize) -> usize {
    let rel = i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    (src + offset + 4).wrapping_add(rel as isize as usize)
}

/// `n` bytes at `a` lie in one committed region of the host executable's image, code or data as asked.
fn local(a: usize, n: usize, code: bool) -> bool {
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let sz = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: VirtualQuery only reads the process's own page tables.
    if unsafe { VirtualQuery(a as *const _, &mut m, sz) } != sz
        || m.AllocationBase as usize != unsafe { GetModuleHandleW(std::ptr::null()) } as usize
        || m.State != MEM_COMMIT
        || m.Type != MEM_IMAGE
        || m.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
    {
        return false;
    }
    let access = m.Protect & 0xff;
    let exec = matches!(access, PAGE_EXECUTE_READ | PAGE_EXECUTE | PAGE_EXECUTE_WRITECOPY | PAGE_EXECUTE_READWRITE);
    let off = a.wrapping_sub(m.BaseAddress as usize);
    exec == code && n <= m.RegionSize && off <= m.RegionSize - n
}

fn read(a: usize, n: usize) -> Option<Vec<u8>> {
    let mut v = vec![0u8; n];
    crate::mem::bytes(a, &mut v).then_some(v)
}

fn update_matches(at: usize, layout: &[u16]) -> bool {
    local(at, layout.len(), true) && read(at, layout.len()).is_some_and(|c| matches(&c, layout))
}

/// The code of a renderer callback this version does not know, and of what it calls: enough to add its layout from a
/// player's log.
fn log_code(hook: usize) {
    const N: usize = 192;
    let dump = |name: &str, at: usize| -> Option<Vec<u8>> {
        let v = local(at, N, true).then(|| read(at, N)).flatten()?;
        let hex: String = v.iter().map(|b| format!("{b:02x}")).collect();
        crate::log(&format!("face_refresh: code {name} {hex}"));
        Some(v)
    };
    let Some(v) = dump("callback", hook) else { return crate::log("face_refresh: code callback not readable") };
    for i in (0..N - 5).filter(|&i| v[i] == 0xE8) {
        let _ = dump(&format!("call+{i:#x}"), target(hook, &v, i + 1));
    }
}

impl State {
    fn later(&mut self, why: &str) {
        self.again = Some(Instant::now() + Duration::from_secs(2));
        self.why = format!("{why} (looked at again in 2 s)");
    }

    fn no(&mut self, why: &str) {
        self.off = true;
        self.why = why.to_string();
    }

    /// The host's own range refresh API, if it has one (VODKA 0.7.6 / 0.8.1 export none).
    fn check_api(&mut self) {
        if self.api_checked {
            return;
        }
        self.api_checked = true;
        // SAFETY: lookups in the host executable's export table.
        let (f, q) = unsafe {
            let host = GetModuleHandleW(std::ptr::null());
            (GetProcAddress(host, c"larp_refresh".as_ptr().cast()), GetProcAddress(host, c"larp_refresh_version".as_ptr().cast()))
        };
        let (Some(f), Some(q)) = (f, q) else { return };
        // SAFETY: exported with these signatures by a host that implements the contract; faults are caught.
        let (f, q): (Refresh, Contract) = unsafe { (std::mem::transmute(f), std::mem::transmute(q)) };
        match crate::guard::guarded(|| unsafe { q() }) {
            Ok(1) => self.path = Some(Path::Api(f)),
            Ok(_) => {}
            Err(_) => self.no("renderer API query failed"),
        }
    }

    /// Finds and checks the runner's vertex-copy callback behind the title's fill 0.
    fn check_callback(&mut self, base: usize) {
        if self.again.is_some_and(|t| Instant::now() < t) {
            return;
        }
        if base == 0 {
            return self.later("waiting for game memory");
        }
        let Some(j) = read(base + RVA_FILL0, 5).filter(|j| j[0] == 0xE9) else {
            return self.later("the game's fill 0 is not detoured (no E9)");
        };
        // the five-byte jump goes to the hook where it is in reach, else to a relay "jmp [rip+0]; <hook>"
        let to = target(base + RVA_FILL0, &j, 1);
        let mut hook = to;
        if !local(hook, VERTEX_COPY.len(), true) {
            match read(to, 14) {
                Some(r) if r[..6] == [0xFF, 0x25, 0, 0, 0, 0] => hook = u64::from_le_bytes(r[6..14].try_into().unwrap()) as usize,
                _ => return self.later("waiting for the renderer callback"),
            }
        }
        let fallback = |s: &mut Self, why: &str| {
            if let Some(p) = follow(base, hook) {
                s.path = Some(p);
                s.followed = true;
                s.why.clear();
            } else {
                log_code(hook);
                s.no(why);
            }
        };
        // each known callback with the offsets of its first window global and of its call to the range update
        let known: [(&[u16], usize, usize, bool); 4] = [
            (&VERTEX_COPY, 0x56, 0x82, true),
            (&VERTEX_COPY_090, 0x56, 0x81, true),
            (&VERTEX_COPY_LARP, 0x4f, 0x7a, true),
            (&SPLIT_COPY, 0x54, 0x96, false),
        ];
        let Some((v, first, call, combined)) = known.iter().find_map(|&(l, first, call, combined)| {
            let v = local(hook, l.len(), true).then(|| read(hook, l.len())).flatten()?;
            matches(&v, l).then_some((v, first, call, combined))
        }) else {
            return fallback(self, "renderer has no compatible vertex-copy callback or refresh API");
        };
        let globals = target(hook, &v, first);
        if !local(globals, 24, false) || target(hook, &v, first + 10) != globals + 8 || target(hook, &v, first + 20) != globals + 16 {
            return fallback(self, "renderer window layout differs");
        }
        let filled = target(hook, &v, call);
        let path = if combined {
            let known: [&[u16]; 9] = [
                &UPDATE,
                &UPDATE_RBX,
                &UPDATE_R15,
                &UPDATE_077,
                &UPDATE_081,
                &UPDATE_091,
                &UPDATE_LARP,
                &UPDATE_LARP_6B28D0D3,
                &UPDATE_CONTINUED_111,
            ];
            if !known.iter().any(|l| update_matches(filled, l)) {
                return fallback(self, "renderer range update has a different calling sequence");
            }
            Path::Combined(filled)
        } else {
            let note = target(hook, &v, 0x8a);
            if !update_matches(note, &NOTE_WINDOWS) || !update_matches(filled, &UPDATE_PIECES) {
                return fallback(self, "renderer split window/range update has a different calling sequence");
            }
            Path::Split { note, pieces: filled }
        };
        let wg = read(globals, 24).map(|b| [0, 8, 16].map(|o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) as usize));
        if wg != Some([base + RVA_WIN_A, base + RVA_WIN_SIZE, base + RVA_WIN_B]) {
            return self.later("the runner's window globals do not name the title's window globals");
        }
        self.path = Some(path);
        self.followed = false;
        self.why.clear();
    }

    /// 1 submitted, 0 not now, -1 off for good.
    fn submit(&mut self, base: usize, mem: usize, len: usize) -> i32 {
        if self.off {
            return -1;
        }
        self.check_api();
        if self.path.is_none() && !self.off {
            self.check_callback(base);
        }
        let Some(path) = self.path else { return if self.off { -1 } else { 0 } };
        let fault = |s: &mut Self, why: &str| {
            s.path = None;
            s.no(why);
            -1
        };
        if let Path::Api(f) = path {
            return match crate::guard::guarded(|| unsafe { f(mem, len) }) {
                Ok(0) => {
                    self.why = "renderer API declined the range, retry pending".into();
                    0
                }
                Ok(_) => 1,
                Err(_) => fault(self, "renderer API failed, disabled until restart"),
            };
        }
        let word = |rva| crate::mem::u64(base + rva).unwrap_or(0);
        let w = Window { cpu: word(RVA_WIN_A), size: word(RVA_WIN_SIZE), gpu: word(RVA_WIN_B) };
        if w.size == 0 {
            self.why = "waiting for the renderer memory window".into();
            return 0;
        }
        // SAFETY: both entry points were checked byte for byte above; a fault comes back as Err.
        let r = crate::guard::guarded(|| unsafe {
            match path {
                Path::Combined(f) => std::mem::transmute::<usize, Filled>(f)(&w, mem as u64, len as u64),
                Path::Split { note, pieces } => {
                    std::mem::transmute::<usize, Note>(note)(&w);
                    std::mem::transmute::<usize, Pieces>(pieces)(mem, len);
                }
                Path::Api(_) => unreachable!(),
            }
        });
        match r {
            Ok(()) => 1,
            Err(_) => fault(self, "renderer callback faulted, disabled until restart"),
        }
    }

    fn report(&mut self, r: i32) {
        let via = if self.followed { ", followed" } else { "" };
        let status = match (r, self.path) {
            (1, Some(Path::Api(_))) => "refresh 1 (renderer API)".to_string(),
            (1, Some(Path::Split { .. })) => format!("refresh 1 (split renderer callback{via})"),
            (1, _) => format!("refresh 1 (renderer callback{via})"),
            _ => format!(
                "{}: {}",
                if self.off { "refresh disabled" } else { "refresh pending" },
                if self.why.is_empty() { "waiting for renderer" } else { &self.why }
            ),
        };
        if status != self.reported {
            crate::log(&format!("face_refresh: {status} | host PE={:08X}", host_stamp()));
            self.reported = status;
        }
    }
}

fn host_stamp() -> u32 {
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    crate::mem::u32(base + 0x3c)
        .filter(|&o| o <= 0x10000)
        .and_then(|o| crate::mem::u32(base + o as usize + 8))
        .unwrap_or(0)
}

/// Tells the renderer that `len` bytes at `mem` (a head blob, header included) were rewritten. True when submitted
/// or when it never can be (no compatible renderer: the write stays, as before); false = try again later.
pub(crate) fn mesh_written(mem: usize, len: usize) -> bool {
    if mem == 0 || len == 0 || len > 256 << 20 || mem.checked_add(len).is_none() {
        return true;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let r = st.submit(crate::script_host::base(), mem, len);
    st.report(r);
    r != 0
}
