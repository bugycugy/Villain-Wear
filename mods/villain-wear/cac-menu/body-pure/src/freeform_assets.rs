//! Pure-Rust Nosee Ink asset pipeline: CRC32, RFC 1950/1951 inflate, BC1/BC3/BC7 block decoders,
//! pure-Rust PNG/BMP/TGA decoder, `.ttpf` (RDS5/ETPF) read-only texture pool index and tattoo recipe
//! baker, JOAAT / MurmurHash3-64 hashes, cross-platform read-only RPF9 archive reader, body skin UV
//! mesh (`NINK` v1) builder, and tattoo-shop collision/prefab patcher.
//!
//! Ported from Nosee Ink (GPL-3.0, NoseeMods <https://github.com/NoseeMods/nosee-ink>:
//! `oyun_deseni.h`, `rpf.h`, `kurulum.h`, `rpf9.py`, `govde.py`, `kapi_ac.py`, `oda_bosalt.py`).
//! RPF9 format layout follows vicerpf `docs/FORMAT.md` (MIT, <https://github.com/0x000NULL/vicerpf>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

// ----------------------------------------------------------------------------------------------- CRC32 & hashes

static CRC32_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut t = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut v = i;
        for _ in 0..8 {
            v = if (v & 1) != 0 { (v >> 1) ^ 0xEDB8_8320 } else { v >> 1 };
        }
        t[i as usize] = v;
        i += 1;
    }
    t
});

/// Standard IEEE 802.3 CRC-32 (`rpf.h::crc32`).
pub fn crc32(data: &[u8]) -> u32 {
    let t = &*CRC32_TABLE;
    let mut c = !0u32;
    for &b in data {
        c = (c >> 8) ^ t[((c ^ u32::from(b)) & 0xFF) as usize];
    }
    !c
}

/// Jenkins one-at-a-time lowercase hash (`oyun.h::joaat`).
pub fn joaat(s: &str) -> u32 {
    let mut h = 0u32;
    for b in s.bytes() {
        let c = if b.is_ascii_uppercase() { b + 32 } else { b };
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    h
}

/// MurmurHash3 64-bit string hash used for RPF9 archive and entry names (`rpf9.py::name64`).
pub fn mm3_64(s: &str) -> u64 {
    const C1: u64 = 0x87c3_7b91_1142_53d5;
    const C2: u64 = 0x4cf5_ad43_2745_937f;

    #[inline]
    fn fmix(mut k: u64) -> u64 {
        k ^= k >> 33;
        k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
        k ^= k >> 33;
        k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        k ^ (k >> 33)
    }

    #[inline]
    fn read_le_partial(b: &[u8]) -> u64 {
        let mut buf = [0u8; 8];
        let n = b.len().min(8);
        buf[..n].copy_from_slice(&b[..n]);
        u64::from_le_bytes(buf)
    }

    let lower = s.to_lowercase();
    let key = lower.as_bytes();
    let mut h1 = 0u64;
    let mut h2 = 0u64;
    let blocks = key.len() / 16;
    for i in 0..blocks {
        let b = &key[i * 16..i * 16 + 16];
        let k1 = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let k2 = u64::from_le_bytes(b[8..16].try_into().unwrap());
        h1 ^= k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52dc_e729);
        h2 ^= k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }
    let tail = &key[blocks * 16..];
    if tail.len() > 8 {
        let k2 = read_le_partial(&tail[8..]);
        h2 ^= k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
    }
    if !tail.is_empty() {
        let k1 = read_le_partial(tail);
        h1 ^= k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
    }
    let len = key.len() as u64;
    h1 ^= len;
    h2 ^= len;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1.wrapping_add(h2)
}

// ----------------------------------------------------------------------------------------------- deflate / zlib

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    v: u64,
    n: u32,
    over: bool,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, v: 0, n: 0, over: false }
    }

    #[inline]
    fn fill(&mut self) {
        while self.n <= 56 {
            if self.pos < self.data.len() {
                self.v |= u64::from(self.data[self.pos]) << self.n;
                self.pos += 1;
                self.n += 8;
            } else {
                if self.n < 16 && self.n == 0 {
                    self.over = true;
                }
                break;
            }
        }
    }

    #[inline]
    fn get(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        if self.n < k {
            self.fill();
        }
        if self.n < k {
            self.over = true;
            return 0;
        }
        let r = (self.v & ((1u64 << k) - 1)) as u32;
        self.v >>= k;
        self.n -= k;
        r
    }
}

struct Huff {
    t: Vec<u16>,
}

impl Huff {
    fn new() -> Self {
        Self { t: vec![0u16; 1 << 15] }
    }

    fn make(&mut self, len: &[u8], count: usize) -> bool {
        let mut c = [0i32; 16];
        let mut next = [0i32; 16];
        for &l in &len[..count] {
            if l >= 16 {
                return false;
            }
            c[l as usize] += 1;
        }
        c[0] = 0;
        let mut code = 0i32;
        for b in 1..16 {
            code = (code + c[b - 1]) << 1;
            next[b] = code;
        }
        self.t.fill(0);
        for (i, &lv) in len[..count].iter().enumerate() {
            let l = lv as usize;
            if l == 0 {
                continue;
            }
            let k = next[l];
            next[l] += 1;
            if (k >> l) != 0 {
                return false;
            }
            let mut r = 0usize;
            for b in 0..l {
                r |= (((k >> b) & 1) as usize) << (l - 1 - b);
            }
            let entry = ((i as u16) << 4) | (l as u16);
            let step = 1usize << l;
            let mut j = r;
            while j < (1 << 15) {
                self.t[j] = entry;
                j += step;
            }
        }
        true
    }

    #[inline]
    fn read(&self, b: &mut Bits<'_>) -> Option<usize> {
        if b.n < 15 {
            b.fill();
        }
        let e = self.t[(b.v & 0x7FFF) as usize];
        let l = u32::from(e & 15);
        if l == 0 || l > b.n {
            b.over = true;
            return None;
        }
        b.v >>= l;
        b.n -= l;
        Some((e >> 4) as usize)
    }
}

fn inflate_raw_into(input: &[u8], out: &mut Vec<u8>) -> bool {
    const LB: [u32; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LE: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DB: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DE: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    const MAX_OUT: usize = 64 << 20;

    let mut b = Bits::new(input);
    let first = out.len();
    let mut lit = Huff::new();
    let mut dist = Huff::new();

    loop {
        let last = b.get(1) != 0;
        let kind = b.get(2);
        if b.over || kind == 3 {
            return false;
        }
        if kind == 0 {
            let align = b.n & 7;
            let _ = b.get(align);
            let len = b.get(16) as usize;
            let inv = b.get(16) as usize;
            if b.over || (len ^ inv) != 0xFFFF {
                return false;
            }
            if out.len().saturating_sub(first).saturating_add(len) > MAX_OUT {
                return false;
            }
            out.reserve(len);
            for _ in 0..len {
                let byte = b.get(8) as u8;
                out.push(byte);
            }
            if b.over {
                return false;
            }
            if last {
                break;
            }
            continue;
        }

        let mut len = [0u8; 320];
        let nl: usize;
        let nd: usize;
        if kind == 1 {
            nl = 288;
            nd = 30;
            for (i, slot) in len[..288].iter_mut().enumerate() {
                *slot = if i < 144 {
                    8
                } else if i < 256 {
                    9
                } else if i < 280 {
                    7
                } else {
                    8
                };
            }
            len[288..318].fill(5);
        } else {
            nl = b.get(5) as usize + 257;
            nd = b.get(5) as usize + 1;
            let nc = b.get(4) as usize + 4;
            if b.over || nl > 286 || nd > 30 || nc > 19 {
                return false;
            }
            let mut cl = [0u8; 19];
            for &ord in &ORDER[..nc] {
                cl[ord] = b.get(3) as u8;
            }
            if b.over || !lit.make(&cl, 19) {
                return false;
            }
            let mut i = 0usize;
            while i < nl + nd {
                let Some(s) = lit.read(&mut b) else { return false };
                if s < 16 {
                    len[i] = s as u8;
                    i += 1;
                } else {
                    if s == 16 && i == 0 {
                        return false;
                    }
                    let with = if s == 16 { len[i - 1] } else { 0 };
                    let k = match s {
                        16 => 3 + b.get(2) as usize,
                        17 => 3 + b.get(3) as usize,
                        18 => 11 + b.get(7) as usize,
                        _ => return false,
                    };
                    if b.over || i + k > nl + nd {
                        return false;
                    }
                    len[i..i + k].fill(with);
                    i += k;
                }
            }
        }
        if !lit.make(&len, nl) || !dist.make(&len[nl..], nd) {
            return false;
        }
        loop {
            let Some(s) = lit.read(&mut b) else { return false };
            if s < 256 {
                out.push(s as u8);
                if out.len() - first > MAX_OUT {
                    return false;
                }
                continue;
            }
            if s == 256 {
                break;
            }
            if s > 285 {
                return false;
            }
            let li = s - 257;
            let l = (LB[li] + b.get(LE[li])) as usize;
            let Some(d) = dist.read(&mut b) else { return false };
            if d > 29 {
                return false;
            }
            let back = DB[d] + b.get(DE[d]) as usize;
            if b.over || back > out.len() - first || out.len() - first + l > MAX_OUT {
                return false;
            }
            for _ in 0..l {
                let byte = out[out.len() - back];
                out.push(byte);
            }
        }
        if last {
            break;
        }
    }
    true
}

/// Inflates a zlib-wrapped RFC 1950/1951 stream (`oyun_deseni.h::inflate_zlib`).
pub fn inflate_zlib(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() < 2 {
        return None;
    }
    if (input[0] & 15) != 8
        || (usize::from(input[0]) * 256 + usize::from(input[1])) % 31 != 0
        || (input[1] & 32) != 0
    {
        return None;
    }
    let mut out = Vec::new();
    if !inflate_raw_into(&input[2..], &mut out) {
        return None;
    }
    Some(out)
}

/// Inflates a raw RFC 1951 deflate stream (`rpf.h::inflate_raw`).
pub fn inflate_raw(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if !inflate_raw_into(input, &mut out) {
        return None;
    }
    Some(out)
}

// ----------------------------------------------------------------------------------------------- BC1 / BC3 / BC7

/// Decodes one 8-byte BC1 4x4 block (`oyun_deseni.h::bc1_colours`).
pub fn bc1_decode_block(s: &[u8], out: &mut [[u8; 4]; 16], four_color: bool) {
    if s.len() < 8 {
        *out = [[0; 4]; 16];
        return;
    }
    let a = u32::from(s[0]) | (u32::from(s[1]) << 8);
    let b = u32::from(s[2]) | (u32::from(s[3]) << 8);
    let wide = |v: u32| -> [i32; 3] {
        let r = ((v >> 11) & 31) as i32;
        let g = ((v >> 5) & 63) as i32;
        let bl = (v & 31) as i32;
        [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (bl << 3) | (bl >> 2)]
    };
    let mut c = [[0i32; 3]; 4];
    c[0] = wide(a);
    c[1] = wide(b);
    let f = four_color || a > b;
    for k in 0..3 {
        c[2][k] = if f { (2 * c[0][k] + c[1][k]) / 3 } else { (c[0][k] + c[1][k]) / 2 };
        c[3][k] = if f { (c[0][k] + 2 * c[1][k]) / 3 } else { 0 };
    }
    let ix = u32::from_le_bytes([s[4], s[5], s[6], s[7]]);
    for (i, px) in out.iter_mut().enumerate() {
        let k = ((ix >> (2 * i)) & 3) as usize;
        *px = [c[k][0] as u8, c[k][1] as u8, c[k][2] as u8, if !f && k == 3 { 0 } else { 255 }];
    }
}

/// Decodes one 16-byte BC3 4x4 block (`oyun_deseni.h::bc3`).
pub fn bc3_decode_block(s: &[u8], out: &mut [[u8; 4]; 16]) {
    if s.len() < 16 {
        *out = [[0; 4]; 16];
        return;
    }
    bc1_decode_block(&s[8..16], out, true);
    let mut a = [0i32; 8];
    a[0] = i32::from(s[0]);
    a[1] = i32::from(s[1]);
    if a[0] > a[1] {
        for i in 1..7 {
            a[i + 1] = ((7 - i as i32) * a[0] + (i as i32) * a[1]) / 7;
        }
    } else {
        for i in 1..5 {
            a[i + 1] = ((5 - i as i32) * a[0] + (i as i32) * a[1]) / 5;
        }
        a[6] = 0;
        a[7] = 255;
    }
    let mut ix = 0u64;
    for i in 0..6 {
        ix |= u64::from(s[2 + i]) << (8 * i);
    }
    for (i, px) in out.iter_mut().enumerate() {
        px[3] = a[((ix >> (3 * i)) & 7) as usize] as u8;
    }
}

const BC7_TWO: [u16; 64] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80, 0xc800, 0xffec, 0xfe80, 0xe800,
    0xffe8, 0xff00, 0xfff0, 0xf000, 0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce,
    0x088c, 0x3110, 0x6666, 0x366c, 0x17e8, 0x0ff0, 0x718e, 0x399c, 0xaaaa, 0xf0f0, 0x5a5a, 0x33cc,
    0x3c3c, 0x55aa, 0x9696, 0xa55a, 0x73ce, 0x13c8, 0x324c, 0x3bdc, 0x6996, 0xc33c, 0x9966, 0x0660,
    0x0272, 0x04e4, 0x4e40, 0x2720, 0xc936, 0x936c, 0x39c6, 0x639c, 0x9336, 0x9cc6, 0x817e, 0xe718,
    0xccf0, 0x0fcc, 0x7744, 0xee22,
];

const BC7_THREE: [u32; 64] = [
    0xaa68_5050, 0x6a5a_5040, 0x5a5a_4200, 0x5450_a0a8, 0xa5a5_0000, 0xa0a0_5050, 0x5555_a0a0, 0x5a5a_5050,
    0xaa55_0000, 0xaa55_5500, 0xaaaa_5500, 0x9090_9090, 0x9494_9494, 0xa4a4_a4a4, 0xa9a5_9450, 0x2a0a_4250,
    0xa594_5040, 0x0a42_5054, 0xa5a5_a500, 0x55a0_a0a0, 0xa8a8_5454, 0x6a6a_4040, 0xa4a4_5000, 0x1a1a_0500,
    0x0050_a4a4, 0xaaa5_9090, 0x1469_6914, 0x6969_1400, 0xa085_85a0, 0xaa82_1414, 0x50a4_a450, 0x6a5a_0200,
    0xa9a5_8000, 0x5090_a0a8, 0xa8a0_9050, 0x2424_2424, 0x00aa_5500, 0x2492_4924, 0x2449_9224, 0x50a5_0a50,
    0x500a_a550, 0xaaaa_4444, 0x6666_0000, 0xa5a0_a5a0, 0x50a0_50a0, 0x6928_6928, 0x44aa_aa44, 0x6666_6600,
    0xaa44_4444, 0x54a8_54a8, 0x9580_9580, 0x9696_9600, 0xa854_54a8, 0x8095_9580, 0xaa14_1414, 0x9696_0000,
    0xaaaa_1414, 0xa050_50a0, 0xa0a5_a5a0, 0x9600_0000, 0x4080_4080, 0xa9a8_a9a8, 0xaaaa_aa44, 0x2a4a_5254,
];

const BC7_LESS2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const BC7_LESS3A: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];

const BC7_LESS3B: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

/// Decodes one 16-byte BC7 4x4 block across all 8 modes (`oyun_deseni.h::bc7`).
pub fn bc7_decode_block(s: &[u8], out: &mut [[u8; 4]; 16]) {
    #[derive(Clone, Copy)]
    struct Mode {
        groups: usize,
        part: u32,
        rot: u32,
        sel: u32,
        colour: u32,
        alpha: u32,
        each: bool,
        shared: bool,
        ix: u32,
        ix2: u32,
    }
    const MODES: [Mode; 8] = [
        Mode { groups: 3, part: 4, rot: 0, sel: 0, colour: 4, alpha: 0, each: true,  shared: false, ix: 3, ix2: 0 },
        Mode { groups: 2, part: 6, rot: 0, sel: 0, colour: 6, alpha: 0, each: false, shared: true,  ix: 3, ix2: 0 },
        Mode { groups: 3, part: 6, rot: 0, sel: 0, colour: 5, alpha: 0, each: false, shared: false, ix: 2, ix2: 0 },
        Mode { groups: 2, part: 6, rot: 0, sel: 0, colour: 7, alpha: 0, each: true,  shared: false, ix: 2, ix2: 0 },
        Mode { groups: 1, part: 0, rot: 2, sel: 1, colour: 5, alpha: 6, each: false, shared: false, ix: 2, ix2: 3 },
        Mode { groups: 1, part: 0, rot: 2, sel: 0, colour: 7, alpha: 8, each: false, shared: false, ix: 2, ix2: 2 },
        Mode { groups: 1, part: 0, rot: 0, sel: 0, colour: 7, alpha: 7, each: true,  shared: false, ix: 4, ix2: 0 },
        Mode { groups: 2, part: 6, rot: 0, sel: 0, colour: 5, alpha: 5, each: true,  shared: false, ix: 2, ix2: 0 },
    ];
    const W2: [i32; 4] = [0, 21, 43, 64];
    const W3: [i32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    const W4: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

    if s.len() < 16 {
        *out = [[0; 4]; 16];
        return;
    }
    let mut lo = u64::from_le_bytes(s[0..8].try_into().unwrap());
    let mut hi = u64::from_le_bytes(s[8..16].try_into().unwrap());
    let mut get = |k: u32| -> i32 {
        if k == 0 {
            return 0;
        }
        let r = (lo & ((1u64 << k) - 1)) as i32;
        lo = (lo >> k) | (hi << (64 - k));
        hi >>= k;
        r
    };
    let mut m = 0usize;
    while m < 8 && get(1) == 0 {
        m += 1;
    }
    if m == 8 {
        *out = [[0; 4]; 16];
        return;
    }
    let q = MODES[m];
    let part = get(q.part) as usize;
    let rot = get(q.rot) as usize;
    let sel = get(q.sel);
    let ends = q.groups * 2;
    let mut e = [[0i32; 4]; 6];
    for c in 0..3 {
        for slot in &mut e[..ends] {
            slot[c] = get(q.colour);
        }
    }
    for slot in &mut e[..ends] {
        slot[3] = if q.alpha != 0 { get(q.alpha) } else { 255 };
    }
    let mut cb = q.colour;
    let mut ab = q.alpha;
    if q.each || q.shared {
        let mut p = [0i32; 6];
        if q.each {
            for slot in &mut p[..ends] {
                *slot = get(1);
            }
        } else {
            let mut i = 0;
            while i < ends {
                let pv = get(1);
                p[i] = pv;
                p[i + 1] = pv;
                i += 2;
            }
        }
        let ch_count = if q.alpha != 0 { 4 } else { 3 };
        for i in 0..ends {
            for v in &mut e[i][..ch_count] {
                *v = (*v << 1) | p[i];
            }
        }
        cb += 1;
        if ab != 0 {
            ab += 1;
        }
    }
    let wide = |v: i32, bits: u32| -> i32 {
        let shifted = v << (8 - bits);
        shifted | (shifted >> bits)
    };
    for slot in &mut e[..ends] {
        for v in &mut slot[..3] {
            *v = wide(*v, cb);
        }
        if ab != 0 {
            slot[3] = wide(slot[3], ab);
        }
    }
    let mut group = [0usize; 16];
    for (i, g) in group.iter_mut().enumerate() {
        *g = if q.groups == 1 {
            0
        } else if q.groups == 2 {
            ((BC7_TWO[part] >> i) & 1) as usize
        } else {
            ((BC7_THREE[part] >> (2 * i)) & 3) as usize
        };
    }
    let l1: isize = if q.groups == 2 {
        BC7_LESS2[part] as isize
    } else if q.groups == 3 {
        BC7_LESS3A[part] as isize
    } else {
        -1
    };
    let l2: isize = if q.groups == 3 { BC7_LESS3B[part] as isize } else { -1 };
    let mut one = [0usize; 16];
    let mut two = [0usize; 16];
    for (i, slot) in one.iter_mut().enumerate() {
        let anchor = i == 0 || (i as isize) == l1 || (i as isize) == l2;
        *slot = get(q.ix - u32::from(anchor)) as usize;
    }
    if q.ix2 != 0 {
        for (i, slot) in two.iter_mut().enumerate() {
            *slot = get(q.ix2 - u32::from(i == 0)) as usize;
        }
    }
    let weight = |idx: usize, bits: u32| -> i32 {
        match bits {
            2 => W2[idx],
            3 => W3[idx],
            _ => W4[idx],
        }
    };
    for i in 0..16 {
        let mut wc = weight(one[i], q.ix);
        let mut wa = wc;
        if q.ix2 != 0 {
            wa = weight(two[i], q.ix2);
            if sel != 0 {
                std::mem::swap(&mut wc, &mut wa);
            }
        }
        let a = &e[group[i] * 2];
        let b = &e[group[i] * 2 + 1];
        for c in 0..4 {
            let w = if c == 3 { wa } else { wc };
            out[i][c] = ((a[c] * (64 - w) + b[c] * w + 32) >> 6) as u8;
        }
        if rot != 0 {
            out[i].swap(3, rot - 1);
        }
    }
}

// ----------------------------------------------------------------------------------------------- PNG / BMP / TGA

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let ai = i32::from(a);
    let bi = i32::from(b);
    let ci = i32::from(c);
    let p = ai + bi - ci;
    let pa = (p - ai).abs();
    let pb = (p - bi).abs();
    let pc = (p - ci).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Pure-Rust PNG decoder using `inflate_zlib`. Supports 8-bit (plus 1/2/4-bit indexed/gray and 16-bit)
/// Gray, Gray+Alpha, RGB, RGBA, and Indexed+PLTE+tRNS, non-interlaced, all 5 filter types `0..=4`.
/// Returns straight RGBA8 (`(width, height, rgba_bytes)`).
pub fn decode_png(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if data.len() < 33 || data[..8] != SIG {
        return None;
    }
    let mut pos = 8usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut saw_ihdr = false;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let ctype = &data[pos + 4..pos + 8];
        pos += 8;
        if pos.checked_add(len)?.checked_add(4)? > data.len() {
            return None;
        }
        let payload = &data[pos..pos + len];
        pos += len + 4; // skip payload + CRC

        match ctype {
            b"IHDR" => {
                if saw_ihdr || len != 13 {
                    return None;
                }
                w = u32::from_be_bytes(payload[0..4].try_into().ok()?);
                h = u32::from_be_bytes(payload[4..8].try_into().ok()?);
                bit_depth = payload[8];
                color_type = payload[9];
                let comp = payload[10];
                let filt = payload[11];
                let interlace = payload[12];
                if w == 0 || h == 0 || w > 16384 || h > 16384 || u64::from(w) * u64::from(h) > 64_000_000 {
                    return None;
                }
                if comp != 0 || filt != 0 || interlace != 0 {
                    return None;
                }
                let valid = match color_type {
                    0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
                    2 | 4 | 6 => matches!(bit_depth, 8 | 16),
                    3 => matches!(bit_depth, 1 | 2 | 4 | 8),
                    _ => false,
                };
                if !valid {
                    return None;
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                if !len.is_multiple_of(3) || len / 3 > 256 {
                    return None;
                }
                palette.clear();
                for &chunk in payload.as_chunks::<3>().0 {
                    palette.push(chunk);
                }
            }
            b"tRNS" => {
                trns = payload.to_vec();
            }
            b"IDAT" => {
                idat.extend_from_slice(payload);
            }
            b"IEND" => break,
            _ => {}
        }
    }

    if !saw_ihdr || idat.is_empty() {
        return None;
    }
    if color_type == 3 && palette.is_empty() {
        return None;
    }

    let raw = inflate_zlib(&idat)?;
    let channels: usize = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let bits_per_pixel = channels * usize::from(bit_depth);
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_bytes = (w as usize).checked_mul(bits_per_pixel)?.div_ceil(8);
    let stride = 1 + row_bytes;
    if raw.len() < (h as usize).checked_mul(stride)? {
        return None;
    }

    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];

    let trns_gray: Option<u16> = if color_type == 0 && trns.len() >= 2 {
        Some(u16::from_be_bytes([trns[0], trns[1]]))
    } else {
        None
    };
    let trns_rgb: Option<[u16; 3]> = if color_type == 2 && trns.len() >= 6 {
        Some([
            u16::from_be_bytes([trns[0], trns[1]]),
            u16::from_be_bytes([trns[2], trns[3]]),
            u16::from_be_bytes([trns[4], trns[5]]),
        ])
    } else {
        None
    };

    for y in 0..h as usize {
        let row_in = &raw[y * stride..y * stride + stride];
        let ftype = row_in[0];
        let src = &row_in[1..];
        match ftype {
            0 => cur.copy_from_slice(src),
            1 => {
                for x in 0..row_bytes {
                    let a = if x >= bpp { cur[x - bpp] } else { 0 };
                    cur[x] = src[x].wrapping_add(a);
                }
            }
            2 => {
                for x in 0..row_bytes {
                    cur[x] = src[x].wrapping_add(prev[x]);
                }
            }
            3 => {
                for x in 0..row_bytes {
                    let a = if x >= bpp { cur[x - bpp] } else { 0 };
                    let b = prev[x];
                    cur[x] = src[x].wrapping_add(((u16::from(a) + u16::from(b)) >> 1) as u8);
                }
            }
            4 => {
                for x in 0..row_bytes {
                    let a = if x >= bpp { cur[x - bpp] } else { 0 };
                    let b = prev[x];
                    let c = if x >= bpp { prev[x - bpp] } else { 0 };
                    cur[x] = src[x].wrapping_add(paeth(a, b, c));
                }
            }
            _ => return None,
        }

        let dst_row = &mut rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        match (color_type, bit_depth) {
            (0, 8) => {
                for x in 0..w as usize {
                    let g = cur[x];
                    let a = if trns_gray == Some(u16::from(g)) { 0 } else { 255 };
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (0, 16) => {
                for x in 0..w as usize {
                    let v16 = u16::from_be_bytes([cur[x * 2], cur[x * 2 + 1]]);
                    let g = cur[x * 2];
                    let a = if trns_gray == Some(v16) { 0 } else { 255 };
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (0, d @ (1 | 2 | 4)) => {
                let mask = (1u8 << d) - 1;
                let scale = 255u8 / mask;
                let ppb = 8usize / usize::from(d);
                for x in 0..w as usize {
                    let shift = (ppb - 1 - (x % ppb)) * usize::from(d);
                    let q = (cur[x / ppb] >> shift) & mask;
                    let g = q * scale;
                    let a = if trns_gray == Some(u16::from(q)) { 0 } else { 255 };
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (2, 8) => {
                for x in 0..w as usize {
                    let r = cur[x * 3];
                    let g = cur[x * 3 + 1];
                    let b = cur[x * 3 + 2];
                    let a = if trns_rgb == Some([u16::from(r), u16::from(g), u16::from(b)]) {
                        0
                    } else {
                        255
                    };
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
            (2, 16) => {
                for x in 0..w as usize {
                    let r16 = u16::from_be_bytes([cur[x * 6], cur[x * 6 + 1]]);
                    let g16 = u16::from_be_bytes([cur[x * 6 + 2], cur[x * 6 + 3]]);
                    let b16 = u16::from_be_bytes([cur[x * 6 + 4], cur[x * 6 + 5]]);
                    let a = if trns_rgb == Some([r16, g16, b16]) { 0 } else { 255 };
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[cur[x * 6], cur[x * 6 + 2], cur[x * 6 + 4], a]);
                }
            }
            (3, d @ (1 | 2 | 4 | 8)) => {
                let mask = if d == 8 { 0xFF } else { (1u8 << d) - 1 };
                let ppb = 8usize / usize::from(d);
                for x in 0..w as usize {
                    let idx = if d == 8 {
                        usize::from(cur[x])
                    } else {
                        let shift = (ppb - 1 - (x % ppb)) * usize::from(d);
                        usize::from((cur[x / ppb] >> shift) & mask)
                    };
                    let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                    let a = trns.get(idx).copied().unwrap_or(255);
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
                }
            }
            (4, 8) => {
                for x in 0..w as usize {
                    let g = cur[x * 2];
                    let a = cur[x * 2 + 1];
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (4, 16) => {
                for x in 0..w as usize {
                    let g = cur[x * 4];
                    let a = cur[x * 4 + 2];
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[g, g, g, a]);
                }
            }
            (6, 8) => {
                dst_row.copy_from_slice(&cur);
            }
            (6, 16) => {
                for x in 0..w as usize {
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[cur[x * 8], cur[x * 8 + 2], cur[x * 8 + 4], cur[x * 8 + 6]]);
                }
            }
            _ => return None,
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    Some((w, h, rgba))
}

fn decode_bmp(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 54 || &data[0..2] != b"BM" {
        return None;
    }
    let px_off = u32::from_le_bytes(data[10..14].try_into().ok()?) as usize;
    let dib_size = u32::from_le_bytes(data[14..18].try_into().ok()?) as usize;
    if dib_size < 40 || px_off >= data.len() {
        return None;
    }
    let w_raw = i32::from_le_bytes(data[18..22].try_into().ok()?);
    let h_raw = i32::from_le_bytes(data[22..26].try_into().ok()?);
    let planes = u16::from_le_bytes(data[26..28].try_into().ok()?);
    let bpp = u16::from_le_bytes(data[28..30].try_into().ok()?);
    let comp = u32::from_le_bytes(data[30..34].try_into().ok()?);
    if planes != 1 || w_raw <= 0 || h_raw == 0 || (bpp != 24 && bpp != 32) {
        return None;
    }
    if comp != 0 && !(comp == 3 && bpp == 32) {
        return None;
    }
    let w = w_raw as u32;
    let top_down = h_raw < 0;
    let h = h_raw.unsigned_abs();
    if w > 16384 || h > 16384 || u64::from(w) * u64::from(h) > 64_000_000 {
        return None;
    }
    let bytes_per_px = usize::from(bpp / 8);
    let row_stride = ((w as usize) * bytes_per_px + 3) & !3;
    let need = px_off.checked_add(row_stride.checked_mul(h as usize)?)?;
    if need > data.len() {
        return None;
    }

    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut any_alpha = false;
    for y in 0..h as usize {
        let src_y = if top_down { y } else { (h as usize) - 1 - y };
        let src_row = &data[px_off + src_y * row_stride..px_off + (src_y + 1) * row_stride];
        let dst_row = &mut rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        if bpp == 24 {
            for x in 0..w as usize {
                dst_row[x * 4] = src_row[x * 3 + 2];
                dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                dst_row[x * 4 + 2] = src_row[x * 3];
                dst_row[x * 4 + 3] = 255;
            }
        } else {
            for x in 0..w as usize {
                let a = src_row[x * 4 + 3];
                any_alpha |= a != 0;
                dst_row[x * 4] = src_row[x * 4 + 2];
                dst_row[x * 4 + 1] = src_row[x * 4 + 1];
                dst_row[x * 4 + 2] = src_row[x * 4];
                dst_row[x * 4 + 3] = a;
            }
        }
    }
    if bpp == 32 && !any_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    Some((w, h, rgba))
}

fn decode_tga(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 18 {
        return None;
    }
    let id_len = usize::from(data[0]);
    let cmap_type = data[1];
    let img_type = data[2];
    if cmap_type != 0 || img_type != 2 {
        return None;
    }
    let w = u16::from_le_bytes([data[12], data[13]]) as u32;
    let h = u16::from_le_bytes([data[14], data[15]]) as u32;
    let bpp = data[16];
    let desc = data[17];
    if w == 0 || h == 0 || w > 16384 || h > 16384 || (bpp != 24 && bpp != 32) {
        return None;
    }
    let bytes_per_px = usize::from(bpp / 8);
    let px_off = 18usize.checked_add(id_len)?;
    let row_bytes = (w as usize).checked_mul(bytes_per_px)?;
    let need = px_off.checked_add(row_bytes.checked_mul(h as usize)?)?;
    if need > data.len() {
        return None;
    }
    let top_origin = (desc & 0x20) != 0;
    let right_origin = (desc & 0x10) != 0;
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h as usize {
        let src_y = if top_origin { y } else { (h as usize) - 1 - y };
        let src_row = &data[px_off + src_y * row_bytes..px_off + (src_y + 1) * row_bytes];
        let dst_row = &mut rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        for x in 0..w as usize {
            let sx = if right_origin { (w as usize) - 1 - x } else { x };
            let b = src_row[sx * bytes_per_px];
            let g = src_row[sx * bytes_per_px + 1];
            let r = src_row[sx * bytes_per_px + 2];
            let a = if bytes_per_px == 4 { src_row[sx * 4 + 3] } else { 255 };
            dst_row[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    Some((w, h, rgba))
}

/// Decodes PNG, 24/32-bit uncompressed BMP, or 24/32-bit uncompressed TGA to straight RGBA8.
pub fn decode_image_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() >= 8 && data[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return decode_png(data);
    }
    if data.len() >= 54 && &data[0..2] == b"BM" {
        return decode_bmp(data);
    }
    decode_tga(data)
}

// ----------------------------------------------------------------------------------------------- TTPF index & recipes

/// Recipe describing how a game `.ttpf` tattoo texture is interpreted as black and/or coloured ink
/// (`oyun_deseni.h::Recipe`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TattooRecipe {
    pub ink: [u32; 3],
    pub box_uv: [f32; 4],
    pub black: u8,
    pub dark: f32,
}

impl Default for TattooRecipe {
    fn default() -> Self {
        Self {
            ink: [0; 3],
            box_uv: [0.0, 0.0, 1.0, 1.0],
            black: 0,
            dark: 0.0,
        }
    }
}

struct TtpfStore {
    path: PathBuf,
    parts: Vec<u64>,
}

struct TtpfEntry {
    file: usize,
    d: [u32; 4],
    next: u32,
}

/// Read-only index over the title's `.ttpf` (RDS5/ETPF) ped texture pools (`oyun_deseni.h`).
pub struct TtpfIndex {
    stores: Vec<TtpfStore>,
    at: HashMap<u64, TtpfEntry>,
}

fn read_file_at(f: &mut File, offset: u64, dst: &mut [u8]) -> bool {
    if dst.len() >= (1usize << 30) {
        return false;
    }
    f.seek(SeekFrom::Start(offset)).is_ok() && f.read_exact(dst).is_ok()
}

fn collect_ttpf_paths(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttpf")) {
            out.push(p);
        }
    }
}

fn colour_of_hsv(t: u32) -> [f32; 3] {
    let h = (t & 255) as f32 / 255.0 * 6.0;
    let s = ((t >> 8) & 255) as f32 / 255.0;
    let v = ((t >> 16) & 255) as f32 / 255.0;
    let mut o = [0.0f32; 3];
    for (k, slot) in o.iter_mut().enumerate() {
        let off = match k {
            0 => 5.0f32,
            1 => 3.0f32,
            _ => 1.0f32,
        };
        let a = (h + off) % 6.0;
        *slot = v - v * s * a.min(4.0 - a).clamp(0.0, 1.0);
    }
    o
}

fn unblue(c: &mut [f32; 3]) {
    let v = c[0].max(c[1]).max(c[2]);
    let d = v - c[0].min(c[1]).min(c[2]);
    if v >= 0.5 || d < 1e-6 || v == c[0] {
        return;
    }
    let h = if v == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    } / 6.0;
    let k = ((0.5 - v) / 0.15).clamp(0.0, 1.0)
        * ((h - 0.40) / 0.03).clamp(0.0, 1.0)
        * ((0.68 - h) / 0.03).clamp(0.0, 1.0);
    let grey = (0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]) * 0.5;
    for x in c.iter_mut() {
        *x += (grey - *x) * k;
    }
}

struct RecipeInks {
    recipe: TattooRecipe,
    c: [[f32; 3]; 3],
}

impl RecipeInks {
    fn new(recipe: TattooRecipe) -> Self {
        let mut c = [[0.0f32; 3]; 3];
        for (i, slot) in c.iter_mut().enumerate() {
            let code = if (recipe.ink[i] >> 24) != 0 { recipe.ink[i] } else { recipe.ink[0] };
            *slot = colour_of_hsv(code);
        }
        Self { recipe, c }
    }

    fn point(&self, a: [u8; 4]) -> [f32; 4] {
        let o = f32::from(a[3]) / 255.0;
        if self.recipe.black == 1 || a[3] == 0 {
            return [0.0, 0.0, 0.0, o];
        }
        let mut q = [f32::from(a[0]) / 255.0, f32::from(a[1]) / 255.0, f32::from(a[2]) / 255.0];
        if (self.recipe.ink[0] >> 24) != 0 {
            let (mut two, mut three, mut shade) = (q[0], q[2], f32::from(a[1]) / 128.0);
            if a[0] > 200 && a[1] > 200 && a[2] > 200 {
                two = 0.0;
                three = 0.0;
                shade = 1.0;
            }
            let s = (two + three).max(1.0);
            for k in 0..3 {
                let m = self.c[0][k] * (1.0 - (two + three) / s)
                    + self.c[1][k] * two / s
                    + self.c[2][k] * three / s;
                q[k] = (if shade <= 1.0 { m * shade } else { m + (1.0 - m) * (shade - 1.0) }).clamp(0.0, 1.0);
            }
        }
        if self.recipe.black != 0 {
            let light = 0.3 * q[0] + 0.59 * q[1] + 0.11 * q[2];
            let denom = (1.0 - self.recipe.dark).max(1e-4);
            return [0.0, 0.0, 0.0, o * (1.0 - 0.95 * (light - self.recipe.dark) / denom).clamp(0.0, 1.0)];
        }
        if (self.recipe.ink[0] >> 24) == 0 {
            unblue(&mut q);
        }
        [q[0] * o, q[1] * o, q[2] * o, o]
    }
}

fn resolve_recipe(recipe: &TattooRecipe, w: u32, h: u32, px: &[[u8; 4]]) -> TattooRecipe {
    let mut r = *recipe;
    if r.black == 0 && (r.ink[0] >> 24) != 0 {
        let sat = (r.ink[0] >> 8) & 0xFF;
        let val = (r.ink[0] >> 16) & 0xFF;
        if sat < 45 && val < 90 && r.ink[1] == 0 && r.ink[2] == 0 {
            r.black = 1;
        }
    }
    if r.box_uv == [0.0, 0.0, 1.0, 1.0] && w > 0 && h > 0 {
        let (wu, hu) = (w as usize, h as usize);
        let (mut x0, mut y0, mut x1, mut y1) = (wu, hu, 0usize, 0usize);
        for y in 0..hu {
            let row = y * wu;
            for x in 0..wu {
                if px[row + x][3] > 10 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x1 > x0 && y1 > y0 {
            let u0 = x0 as f32 / w as f32;
            let v0 = y0 as f32 / h as f32;
            let u1 = x1 as f32 / w as f32;
            let v1 = y1 as f32 / h as f32;
            let mx = (u1 - u0) * 0.02;
            let my = (v1 - v0) * 0.02;
            r.box_uv = [(u0 - mx).max(0.0), (v0 - my).max(0.0), (u1 + mx).min(1.0), (v1 + my).min(1.0)];
        }
    }
    r
}

impl TtpfIndex {
    /// Scans `data/ttdb/peds/*.ttpf` and `pack/*/data/ttdb/peds/*.ttpf` under `game_dir` (read-only).
    pub fn open(game_dir: &Path) -> Self {
        let mut names = Vec::new();
        collect_ttpf_paths(&game_dir.join("data").join("ttdb").join("peds"), &mut names);
        if let Ok(packs) = std::fs::read_dir(game_dir.join("pack")) {
            for ent in packs.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    collect_ttpf_paths(&p.join("data").join("ttdb").join("peds"), &mut names);
                }
            }
        }
        names.sort();
        names.dedup();
        if names.len() > 200 {
            names.truncate(200);
        }

        let mut idx = Self { stores: Vec::new(), at: HashMap::new() };
        for path in names {
            let Ok(mut f) = File::open(&path) else { continue };
            let mut head_bytes = [0u8; 16];
            if !read_file_at(&mut f, 0, &mut head_bytes) || &head_bytes[0..4] != b"RDS5" {
                continue;
            }
            let part_count = u32::from_le_bytes(head_bytes[4..8].try_into().unwrap()) as usize;
            if !(3..=(1usize << 22)).contains(&part_count) {
                continue;
            }
            let mut parts_raw = vec![0u8; part_count * 8];
            if !read_file_at(&mut f, 16, &mut parts_raw) {
                continue;
            }
            let parts: Vec<u64> = parts_raw
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&c| u64::from_le_bytes(c))
                .collect();

            let at_off = (parts[0] & 0xFFFF_FFFF) << 8;
            if !read_file_at(&mut f, at_off, &mut head_bytes) || &head_bytes[0..4] != b"ETPF" {
                continue;
            }
            let count = u32::from_le_bytes(head_bytes[8..12].try_into().unwrap()) as usize;
            if count == 0 || count > (1usize << 20) {
                continue;
            }
            let mut e_raw = vec![0u8; count * 16];
            let mut h_raw = vec![0u8; count * 8];
            if !read_file_at(&mut f, at_off + 16, &mut e_raw)
                || !read_file_at(&mut f, at_off + 16 + (count as u64) * 16, &mut h_raw)
            {
                continue;
            }
            let mut entries = Vec::with_capacity(count);
            let mut pages = Vec::with_capacity(count + 1);
            for chunk in e_raw.as_chunks::<16>().0 {
                let d = [
                    u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                    u32::from_le_bytes(chunk[4..8].try_into().unwrap()),
                    u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                ];
                pages.push(d[2] & 0x1F_FFFF);
                entries.push(d);
            }
            let last_page = ((parts[parts.len() - 1] >> 30) & 0x3F_FFFF) as u32;
            pages.push(last_page);
            pages.sort_unstable();

            let store_id = idx.stores.len();
            for (i, d) in entries.into_iter().enumerate() {
                let hash = u64::from_le_bytes(h_raw[i * 8..i * 8 + 8].try_into().unwrap());
                let cur_page = d[2] & 0x1F_FFFF;
                let pos = pages.partition_point(|&p| p <= cur_page);
                let next = if pos < pages.len() { pages[pos] } else { *pages.last().unwrap() };
                idx.at.entry(hash).or_insert(TtpfEntry { file: store_id, d, next });
            }
            idx.stores.push(TtpfStore { path, parts });
        }
        idx
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    pub fn len(&self) -> usize {
        self.at.len()
    }

    pub fn has(&self, tex_hash: u64) -> bool {
        self.at.contains_key(&tex_hash)
    }

    /// Reads and detiles a BC1/BC3/BC7 texture out of the indexed `.ttpf` pools (`oyun_deseni.h::read`).
    pub fn read_rgba(&self, tex_hash: u64) -> Option<(u32, u32, Vec<[u8; 4]>)> {
        let e = self.at.get(&tex_hash)?;
        let s = self.stores.get(e.file)?;
        let w = (e.d[0] & 0x3FFF) + 1;
        let h = ((e.d[0] >> 14) & 0x3FFF) + 1;
        let format = (e.d[1] >> 3) & 127;
        let tiling = (e.d[1] >> 24) & 15;
        let b7 = (97..=99).contains(&format);
        let b3 = (76..=78).contains(&format);
        let b1 = (70..=72).contains(&format);
        if (!b7 && !b3 && !b1) || w > 4096 || h > 4096 {
            return None;
        }
        let each: usize = if b1 { 8 } else { 16 };
        let tile: usize = if tiling != 0 { 4096 } else { 65536 };
        let pattern: &[u8] = if tiling != 0 {
            if b1 { b"xyyxxyxyx" } else { b"yyxxyxyx" }
        } else if b1 {
            b"xyxxyyxyxyxyx"
        } else {
            b"xyxyyxyxyxyx"
        };
        let mut nx = 0usize;
        let mut ny = 0usize;
        for &ch in pattern {
            if ch == b'x' {
                nx += 1;
            } else {
                ny += 1;
            }
        }
        let bw = (w as usize).div_ceil(4);
        let bh = (h as usize).div_ceil(4);
        let px_tiles = (bw + (1 << nx) - 1) >> nx;
        let py_tiles = (bh + (1 << ny) - 1) >> ny;
        let need = px_tiles.checked_mul(py_tiles)?.checked_mul(tile)?;
        let base_page = e.d[2] & 0x1F_FFFF;
        if e.next < base_page {
            return None;
        }
        let whole = ((e.next - base_page) as usize).checked_mul(4096)?;
        if whole < need || whole > (64usize << 20) {
            return None;
        }

        let page_of = |i: usize| -> u32 { ((s.parts[i] >> 30) & 0x3F_FFFF) as u32 };
        let mut f = File::open(&s.path).ok()?;
        let mut all = Vec::with_capacity(whole.saturating_add(65536));
        let mut raw = Vec::new();
        let mut lo = 1usize;
        let mut hi = s.parts.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if page_of(mid) < base_page {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut i = lo;
        while i + 1 < s.parts.len() && page_of(i) < e.next {
            let a = (s.parts[i] & 0x03FF_FFFF) << 8;
            let b = (s.parts[i + 1] & 0x03FF_FFFF) << 8;
            let pad = s.parts[i] >> 52;
            let codec = (s.parts[i] >> 26) & 15;
            if b < a.saturating_add(pad) || b - a > (64u64 << 20) || (codec != 0 && codec != 8) {
                return None;
            }
            let len = (b - a - pad) as usize;
            raw.resize(len, 0);
            if !read_file_at(&mut f, a, &mut raw) {
                return None;
            }
            if codec == 8 {
                if raw.len() < 2
                    || (raw[0] & 15) != 8
                    || (usize::from(raw[0]) * 256 + usize::from(raw[1])) % 31 != 0
                    || (raw[1] & 32) != 0
                {
                    return None;
                }
                if !inflate_raw_into(&raw[2..], &mut all) {
                    return None;
                }
            } else {
                all.extend_from_slice(&raw);
            }
            i += 1;
        }
        if all.len() < whole {
            return None;
        }
        let from = &all[whole - need..whole];
        let wu = w as usize;
        let hu = h as usize;
        let mut out_px = vec![[0u8; 4]; wu * hu];
        let count = tile / each;
        for t in 0..(px_tiles * py_tiles) {
            let tx_base = (t % px_tiles) << nx;
            let ty_base = (t / px_tiles) << ny;
            for blk in 0..count {
                let mut x = 0usize;
                let mut y = 0usize;
                let mut cx = 0usize;
                let mut cy = 0usize;
                for (bit_idx, &ch) in pattern.iter().enumerate() {
                    let v = (blk >> bit_idx) & 1;
                    if ch == b'x' {
                        x |= v << cx;
                        cx += 1;
                    } else {
                        y |= v << cy;
                        cy += 1;
                    }
                }
                x += tx_base;
                y += ty_base;
                if x >= bw || y >= bh {
                    continue;
                }
                let mut decoded = [[0u8; 4]; 16];
                let p = &from[t * tile + blk * each..];
                if b7 {
                    bc7_decode_block(p, &mut decoded);
                } else if b3 {
                    bc3_decode_block(p, &mut decoded);
                } else {
                    bc1_decode_block(p, &mut decoded, false);
                }
                for (j, col) in decoded.iter().enumerate() {
                    let px_x = x * 4 + (j & 3);
                    let px_y = y * 4 + (j >> 2);
                    if px_x < wu && px_y < hu {
                        out_px[px_y * wu + px_x] = *col;
                    }
                }
            }
        }
        Some((w, h, out_px))
    }

    /// Bakes a game `.ttpf` texture into `(black_mask, dye_rgba_premul, aspect_ratio)` (`oyun_deseni.h::make`).
    pub fn make_tattoo(
        &self,
        tex_hash: u64,
        recipe: &TattooRecipe,
        size: usize,
        edge: usize,
    ) -> Option<(Vec<u8>, Vec<[u8; 4]>, f32)> {
        let (w_u32, h_u32, px) = self.read_rgba(tex_hash)?;
        let r = resolve_recipe(recipe, w_u32, h_u32, &px);
        let inner = size.checked_sub(2 * edge)?;
        let bw = r.box_uv[2] - r.box_uv[0];
        let bh = r.box_uv[3] - r.box_uv[1];
        if inner < 1 || !bw.is_finite() || bw <= 0.0 || !bh.is_finite() || bh <= 0.0 {
            return None;
        }
        let ratio = ((bw * w_u32 as f32) / (bh * h_u32 as f32).max(1e-6)).clamp(0.021, 49.0);
        let inks = RecipeInks::new(r);
        let mut f: Vec<[f32; 4]> = px.iter().map(|&p| inks.point(p)).collect();
        let mut w = w_u32 as usize;
        let mut h = h_u32 as usize;
        let half = |f: &mut Vec<[f32; 4]>, w: &mut usize, h: &mut usize, across: bool| {
            let nw = if across { *w / 2 } else { *w };
            let nh = if across { *h } else { *h / 2 };
            let mut g = vec![[0.0f32; 4]; nw * nh];
            for y in 0..nh {
                for x in 0..nw {
                    let a = if across { y * (*w) + x * 2 } else { (y * 2) * (*w) + x };
                    let b = a + if across { 1 } else { *w };
                    for k in 0..4 {
                        g[y * nw + x][k] = (f[a][k] + f[b][k]) * 0.5;
                    }
                }
            }
            *f = g;
            *w = nw;
            *h = nh;
        };
        while bw * (w as f32) > (inner as f32) * 1.5 && w > 1 {
            half(&mut f, &mut w, &mut h, true);
        }
        while bh * (h as f32) > (inner as f32) * 1.5 && h > 1 {
            half(&mut f, &mut w, &mut h, false);
        }

        let mut black = vec![0u8; size * size];
        let mut dye = if r.black == 0 { vec![[0u8; 4]; size * size] } else { Vec::new() };
        for y in 0..inner {
            let v = (r.box_uv[1] + bh * (y as f32 + 0.5) / inner as f32) * h as f32 - 0.5;
            let iv = v.floor() as isize;
            let av = v - iv as f32;
            for x in 0..inner {
                let u = (r.box_uv[0] + bw * (x as f32 + 0.5) / inner as f32) * w as f32 - 0.5;
                let iu = u.floor() as isize;
                let au = u - iu as f32;
                let mut s = [0.0f32; 4];
                for j in 0..2isize {
                    let yy = (iv + j).clamp(0, (h - 1) as isize) as usize;
                    let wy = if j != 0 { av } else { 1.0 - av };
                    for i in 0..2isize {
                        let xx = (iu + i).clamp(0, (w - 1) as isize) as usize;
                        let k = (if i != 0 { au } else { 1.0 - au }) * wy;
                        let t = f[yy * w + xx];
                        for c2 in 0..4 {
                            s[c2] += t[c2] * k;
                        }
                    }
                }
                let at = (y + edge) * size + (x + edge);
                if r.black != 0 {
                    black[at] = (s[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                } else {
                    for k in 0..4 {
                        dye[at][k] = (s[k].min(s[3]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                }
            }
        }
        Some((black, dye, ratio))
    }

    /// Generates a `side x side` straight RGBA8 UI thumbnail (`kurulum.h::small_picture`).
    pub fn make_thumb(&self, tex_hash: u64, recipe: &TattooRecipe, side: usize) -> Option<(Vec<u8>, f32)> {
        if side == 0 {
            return None;
        }
        let (pw, ph, px) = self.read_rgba(tex_hash)?;
        let r = resolve_recipe(recipe, pw, ph, &px);
        let x0 = (f64::from(r.box_uv[0]) * f64::from(pw)).round_ties_even() as isize;
        let x1 = (f64::from(r.box_uv[2]) * f64::from(pw)).round_ties_even() as isize;
        let y0 = (f64::from(r.box_uv[1]) * f64::from(ph)).round_ties_even() as isize;
        let y1 = (f64::from(r.box_uv[3]) * f64::from(ph)).round_ties_even() as isize;
        if x1 <= x0 || y1 <= y0 || x0 < 0 || y0 < 0 || x1 > pw as isize || y1 > ph as isize {
            return None;
        }
        let (x0, y0) = (x0 as usize, y0 as usize);
        let w = (x1 as usize) - x0;
        let h = (y1 as usize) - y0;
        let ratio = (w as f64 / h as f64).clamp(0.021, 49.0);
        let tw = if ratio >= 1.0 {
            side
        } else {
            ((side as f64 * ratio).round_ties_even() as usize).clamp(1, side)
        };
        let th = if ratio >= 1.0 {
            ((side as f64 / ratio).round_ties_even() as usize).clamp(1, side)
        } else {
            side
        };

        struct Span {
            a: usize,
            k: Vec<f32>,
        }
        let spans = |n: usize, m: usize| -> Vec<Span> {
            let mut o = Vec::with_capacity(m);
            let s = n as f64 / m as f64;
            let wide = s.max(1.0);
            let half = wide * 0.5;
            for i in 0..m {
                let c = (i as f64 + 0.5) * s;
                let a = ((c - half + 0.5) as isize).max(0) as usize;
                let b = ((c + half + 0.5) as isize).clamp(0, n as isize) as usize;
                let mut k = Vec::with_capacity(b.saturating_sub(a));
                let mut sum = 0.0f32;
                for j in a..b {
                    let d = (j as f64 - c + 0.5) / wide;
                    let wv = if d > -0.5 && d <= 0.5 { 1.0f32 } else { 0.0 };
                    sum += wv;
                    k.push(wv);
                }
                if sum > 0.0 {
                    for v in &mut k {
                        *v /= sum;
                    }
                }
                o.push(Span { a, k });
            }
            o
        };
        let sx = spans(w, tw);
        let sy = spans(h, th);
        let inks = RecipeInks::new(r);
        let mut across = vec![[0.0f32; 4]; tw * h];
        let mut line = vec![[0.0f32; 4]; w];
        for y in 0..h {
            let row = (y0 + y) * (pw as usize);
            for x in 0..w {
                let mut q = inks.point(px[row + x0 + x]);
                if r.black != 0 {
                    let c = (14.0 / 255.0) * q[3];
                    q[0] = c;
                    q[1] = c;
                    q[2] = c;
                }
                line[x] = q;
            }
            for x in 0..tw {
                let sp = &sx[x];
                let mut s = [0.0f32; 4];
                for (j, &kv) in sp.k.iter().enumerate() {
                    let lv = line[sp.a + j];
                    for c in 0..4 {
                        s[c] += lv[c] * kv;
                    }
                }
                across[y * tw + x] = s;
            }
        }
        let mut out = vec![0u8; side * side * 4];
        let left = (side - tw) / 2;
        let top = (side - th) / 2;
        for (y, sp) in sy.iter().enumerate() {
            for x in 0..tw {
                let mut s = [0.0f32; 4];
                for (j, &kv) in sp.k.iter().enumerate() {
                    let av = across[(sp.a + j) * tw + x];
                    for c in 0..4 {
                        s[c] += av[c] * kv;
                    }
                }
                let base = ((top + y) * side + left + x) * 4;
                let a = s[3].max(1e-3);
                for c in 0..3 {
                    out[base + c] = ((s[c] / a).clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
                }
                out[base + 3] = (s[3].clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
            }
        }
        Some((out, ratio as f32))
    }
}

// ----------------------------------------------------------------------------------------------- RPF9 reader

fn at_u16(b: &[u8], o: usize) -> u16 {
    if o.saturating_add(2) <= b.len() {
        u16::from_le_bytes([b[o], b[o + 1]])
    } else {
        0
    }
}

fn at_i16(b: &[u8], o: usize) -> i16 {
    at_u16(b, o) as i16
}

fn at_u32(b: &[u8], o: usize) -> u32 {
    if o.saturating_add(4) <= b.len() {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    } else {
        0
    }
}

fn at_u64(b: &[u8], o: usize) -> u64 {
    if o.saturating_add(8) <= b.len() {
        u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
    } else {
        0
    }
}

fn at_f32(b: &[u8], o: usize) -> f32 {
    f32::from_bits(at_u32(b, o))
}

#[derive(Clone, Copy)]
struct RpfKey {
    round: [u32; 60],
    last_off: usize,
}

/// Extracted runtime RPF9 AES-256 whitebox keys & tables from the player's own `game_scarlett_master.exe`
/// (`rpf.h::Exe`, read-only, never persisted).
pub struct RpfExe {
    rd: Vec<u8>,
    keys: BTreeMap<u32, RpfKey>,
    sets: Vec<usize>,
    dec: Option<usize>,
    enc: Option<usize>,
    iv: BTreeMap<i32, [u8; 16]>,
}

impl RpfExe {
    /// Parses `.rdata` of `<game_dir>/game_scarlett_master.exe` to locate cipher keys and table sets.
    pub fn open(game_dir: &Path) -> Result<Self, String> {
        let exe_path = game_dir.join("game_scarlett_master.exe");
        let mut f = File::open(&exe_path).map_err(|e| format!("open game_scarlett_master.exe: {e}"))?;
        let mut h = [0u8; 0x1000];
        if !read_file_at(&mut f, 0, &mut h) {
            return Err("short PE header in game_scarlett_master.exe".into());
        }
        let pe = at_u32(&h, 0x3C) as usize;
        let n = at_u16(&h, pe.saturating_add(6)) as usize;
        let opt = at_u16(&h, pe.saturating_add(20)) as usize;
        let img_base = at_u64(&h, pe.saturating_add(48));
        let mut rd = Vec::new();
        let mut va = 0u64;
        for i in 0..n {
            let s = pe + 24 + opt + i * 40;
            if s + 40 > h.len() || &h[s..s + 6] != b".rdata" {
                continue;
            }
            let size = at_u32(&h, s + 16) as usize;
            if size > (256usize << 20) {
                return Err(".rdata section exceeds 256 MiB".into());
            }
            rd.resize(size, 0);
            va = img_base.wrapping_add(u64::from(at_u32(&h, s + 12)));
            let raw_off = u64::from(at_u32(&h, s + 20));
            let mut o = 0usize;
            while o < size {
                let chunk = (size - o).min(16usize << 20);
                if !read_file_at(&mut f, raw_off + o as u64, &mut rd[o..o + chunk]) {
                    return Err("failed reading .rdata from game_scarlett_master.exe".into());
                }
                o += chunk;
            }
            break;
        }
        if rd.len() < 0x10000 {
            return Err(".rdata not found or too small".into());
        }

        let mut keys = BTreeMap::new();
        let mut o = 0usize;
        while o + 24 <= rd.len() {
            let a = at_u64(&rd, o);
            if (a as u32) == (2u32 << 24) && at_u64(&rd, o + 16) == 4340 {
                let ptr = at_u64(&rd, o + 8);
                if ptr >= va {
                    let k = (ptr - va) as usize;
                    if k < rd.len() && rd.len() - k > 4340 {
                        let magic = at_u32(&rd, k);
                        if magic == 0x4E3B_9B8E || magic == 0x2718_CE5D {
                            let mut round = [0u32; 60];
                            for (i, slot) in round.iter_mut().enumerate() {
                                *slot = at_u32(&rd, k + 4 + i * 4);
                            }
                            keys.insert((a >> 32) as u32, RpfKey { round, last_off: k + 244 });
                        }
                    }
                }
            }
            o += 8;
        }

        let mut sets = Vec::new();
        let mut run = 0usize;
        let mut before = 0usize;
        let mut any = false;
        let mut o = 0usize;
        while o + 16 <= rd.len() {
            let mut seen = [0u64; 4];
            let mut good = true;
            for i in 0..16 {
                let v = rd[o + i];
                let w = &mut seen[(v >> 6) as usize];
                let bit = 1u64 << (v & 63);
                if (*w & bit) != 0 {
                    good = false;
                    break;
                }
                *w |= bit;
            }
            run = if good { run + 1 } else { 0 };
            if run >= 256 {
                let s = o - 255 * 16;
                if (!any || s - before >= 0x1000) && s + 0x5000 <= rd.len() {
                    let mut all = true;
                    for t in 0..16 {
                        let mut m = [0u64; 4];
                        for i in 0..256 {
                            let v = rd[s + t * 256 + i];
                            m[(v >> 6) as usize] |= 1u64 << (v & 63);
                        }
                        if m != [!0u64; 4] {
                            all = false;
                            break;
                        }
                    }
                    if all {
                        sets.push(s);
                        before = s;
                        any = true;
                    }
                }
            }
            o += 16;
        }
        if keys.is_empty() || sets.is_empty() {
            return Err("no RPF9 keys or tables found in game_scarlett_master.exe".into());
        }
        Ok(Self { rd, keys, sets, dec: None, enc: None, iv: BTreeMap::new() })
    }

    fn cipher_block(&self, x: &[u8; 16], k: &RpfKey, set_idx: usize, dec: bool) -> [u8; 16] {
        let in_off = self.sets[set_idx];
        let t_off = in_off + 0x1000;
        let in_tab = &self.rd[in_off..in_off + 0x1000];
        let t_tab = &self.rd[t_off..t_off + 0x4000];
        let last_tab = &self.rd[k.last_off..k.last_off + 0x1000];

        let mut s = [0u32; 4];
        for w in 0..4 {
            let mut acc = 0u32;
            for i in 0..4 {
                acc = (acc << 8) | u32::from(in_tab[(4 * w + i) * 256 + usize::from(x[4 * w + i])]);
            }
            s[w] = acc ^ k.round[w];
        }
        let (mul, sign) = if dec { (13usize, 3usize) } else { (5usize, 1usize) };
        let mut q = 4usize;
        for _ in 0..13 {
            let mut n = [0u32; 4];
            for c in 0..4 {
                let mut a = k.round[q + c];
                for i in 0..4 {
                    let row = (4 * c + mul * i) % 16;
                    let idx = ((s[(c + sign * i) % 4] >> (24 - 8 * i)) & 255) as usize;
                    let off = (row * 256 + idx) * 4;
                    let v = u32::from_le_bytes(t_tab[off..off + 4].try_into().unwrap());
                    a ^= v;
                }
                n[c] = a;
            }
            s = n;
            q += 4;
        }
        let mut out = [0u8; 16];
        for i in 0..16 {
            let idx = ((s[(i / 4 + sign * (i % 4)) % 4] >> (24 - 8 * (i % 4))) & 255) as usize;
            out[i] = last_tab[i * 256 + idx];
        }
        out
    }

    fn cbc_decrypt(&self, p: &mut [u8], k: &RpfKey, set_idx: usize, iv: &[u8; 16]) {
        let mut last = *iv;
        let mut i = 0usize;
        while i + 16 <= p.len() {
            let now: [u8; 16] = p[i..i + 16].try_into().unwrap();
            let o = self.cipher_block(&now, k, set_idx, true);
            for j in 0..16 {
                p[i + j] = o[j] ^ last[j];
            }
            last = now;
            i += 16;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ctr_xor(
        &self,
        d: &mut [u8],
        k: &RpfKey,
        set_idx: usize,
        iv: &[u8; 16],
        head: u64,
        each: u64,
        skip: u64,
        tail: u64,
    ) {
        let n = d.len() as u64;
        let head = head.min(n);
        let end = n.saturating_sub(tail).max(head);
        let mut span = |a: u64, b: u64| {
            let mut i = a / 16;
            while i * 16 < b {
                let mut c = [0u8; 16];
                let mut carry = i;
                for j in (0..16).rev() {
                    carry += u64::from(iv[j]);
                    c[j] = carry as u8;
                    carry >>= 8;
                }
                let o = self.cipher_block(&c, k, set_idx, false);
                let q0 = a.max(i * 16);
                let q1 = b.min(i * 16 + 16);
                for q in q0..q1 {
                    d[q as usize] ^= o[(q - i * 16) as usize];
                }
                i += 1;
            }
        };
        span(0, head);
        if each != 0 {
            let mut p = head;
            while p < end {
                span(p, (p + each).min(end));
                p = p.saturating_add(each).saturating_add(skip);
            }
        }
        span(end, n);
    }
}

const RPF_NAME: u64 = 0x73BC_B72D_CE74_F11F;
const RPF_LOC24: u64 = 0x33F7_0DFA_F2C5_0989;
const RPF_LOCRSC: u64 = 0xBA18_0AFB_232D_1B4B;
const RPF_LOC16: u64 = 0x4EAA_16DD_8299_95BC;
const RPF_CIPHER: u64 = 0x2860_30A3_58A7_89FB;
const RPF_CHUNKS: u64 = 0xE0C1_2D7A_5D48_84C5;

#[derive(Clone, Copy)]
struct RpfCol {
    index: u64,
    step: u64,
    data: u64,
    size: u32,
}

#[derive(Clone, Copy, Default)]
struct RpfPlace {
    off: u64,
    stored: u64,
    size: u64,
    kind: i32,
    sys: u32,
    w0: u32,
    w1: u32,
    resource: bool,
    packed: bool,
}

/// Cross-platform read-only RPF9 archive reader (`rpf.h::Archive`).
pub struct RpfArchive {
    file: Arc<Mutex<File>>,
    base: u64,
    toc: Vec<u8>,
    n: u32,
    w: u32,
    cols: BTreeMap<u64, RpfCol>,
}

impl RpfArchive {
    fn read_raw(&self, offset: u64, dst: &mut [u8]) -> bool {
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        read_file_at(&mut f, self.base + offset, dst)
    }

    fn open_at(file: Arc<Mutex<File>>, exe: &mut RpfExe, base: u64) -> Result<Self, String> {
        let mut h = [0u8; 0x40];
        {
            let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
            if !read_file_at(&mut f, base, &mut h) || &h[0..4] != b"9FPR" {
                return Err("not an RPF9 archive".into());
            }
        }
        let total = at_u32(&h, 4) as usize;
        let tocend = at_u32(&h, 8) as usize;
        let na = at_u16(&h, 0x1A) as usize;
        let body = at_u32(&h, 0x1C) as usize;
        let nc = at_u16(&h, 0x20) as usize;
        let nt = at_u16(&h, 0x22) as usize;
        let n = at_u32(&h, 0x24);
        let w = u32::from(h[0x2C]);
        let ciph = h[0x2E];
        let rest = at_u32(&h, 0x30) as usize;
        if !(0x40..=(512usize << 20)).contains(&total) || tocend > total || nt > nc || !matches!(w, 1 | 2 | 4) {
            return Err("invalid RPF9 header".into());
        }
        let mut toc = vec![0u8; total];
        {
            let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
            if !read_file_at(&mut f, base, &mut toc) {
                return Err("failed reading RPF9 TOC".into());
            }
        }
        let aend = (0x40 + na * 8 + 15) & !15;
        if aend + body < rest {
            return Err("invalid RPF9 body/rest".into());
        }
        let stop = aend + body - rest;
        if stop < 0x40 || stop > tocend {
            return Err("invalid RPF9 cipher span".into());
        }
        if ciph != 0 {
            let kind = i32::from(ciph >> 1);
            let kid = if kind == 4 { 0x1000_0001u32 } else { 1u32 };
            let key = *exe.keys.get(&kid).ok_or_else(|| format!("missing RPF9 TOC key {kid:#x}"))?;
            if !exe.iv.contains_key(&kind) {
                let first: [u8; 16] = toc[0x40..0x50].try_into().map_err(|e| format!("short TOC: {e}"))?;
                let mut found = false;
                for s in 0..exe.sets.len() {
                    let d = exe.cipher_block(&first, &key, s, true);
                    let mut o = 0usize;
                    while o + 16 <= exe.rd.len() {
                        let r = &exe.rd[o..o + 16];
                        let mut p = [0u8; 16];
                        for j in 0..16 {
                            p[j] = r[j] ^ d[j];
                        }
                        if p[1] == 0
                            && p[2] == 0
                            && p[3] == 0
                            && p[4] == 0
                            && p[5] == 0
                            && p[6] == 0
                            && p[7] == 0
                            && p[9] == 0
                            && p[10] == 0
                            && p[11] == 0
                            && p[14] == 0
                            && p[15] == 0
                            && p[0] != 0
                            && p[0] <= 32
                            && p[8] != 0
                            && p[8] <= 32
                            && p[13] <= 15
                            && (p[12] & 7) == 0
                        {
                            if exe.dec.is_none() {
                                exe.dec = Some(s);
                            }
                            exe.iv.insert(kind, r.try_into().unwrap());
                            found = true;
                            break;
                        }
                        o += 16;
                    }
                    if found {
                        break;
                    }
                }
                if !found {
                    return Err("could not settle RPF9 TOC IV".into());
                }
            }
            let dec_set = exe.dec.ok_or("no RPF9 decrypt table set")?;
            let iv = exe.iv[&kind];
            exe.cbc_decrypt(&mut toc[0x40..stop], &key, dec_set, &iv);
        }

        for i in 0..na {
            let o = 0x40 + i * 8;
            if at_u16(&toc, o) != 1 {
                continue;
            }
            let c = aend + at_u32(&toc, o + 4) as usize;
            let kid = at_u32(&toc, c);
            let key = *exe.keys.get(&kid).ok_or_else(|| format!("missing RPF9 chunk key {kid:#x}"))?;
            let dec_set = exe.dec.ok_or("no RPF9 decrypt table set")?;
            if c + 22 > toc.len() {
                return Err("truncated RPF9 cipher chunk".into());
            }
            let iv: [u8; 16] = toc[c + 6..c + 22].try_into().unwrap();
            exe.cbc_decrypt(&mut toc[stop..tocend], &key, dec_set, &iv);
            exe.cbc_decrypt(&mut toc[tocend..total], &key, dec_set, &iv);
            break;
        }

        let c = (aend + body + 15) & !15;
        let w_u64 = u64::from(w);
        let d = (c as u64 + (nc as u64) * 24 + w_u64 - 1) & !(w_u64 - 1);
        let nm = nc - nt;
        let e = (d + u64::from(n) * (nm as u64) * w_u64 + 7) & !7;
        let et = (tocend as u64 + u64::from(n) * (nt as u64) * w_u64 + 7) & !7;
        let mut cols = BTreeMap::new();
        for i in 0..nc {
            let o = c + i * 24;
            let late = i >= nm;
            cols.insert(
                at_u64(&toc, o),
                RpfCol {
                    index: if late {
                        tocend as u64 + ((i - nm) as u64) * w_u64
                    } else {
                        d + (i as u64) * w_u64
                    },
                    step: (if late { nt } else { nm } as u64) * w_u64,
                    data: (if late { et } else { e }) + u64::from(at_u32(&toc, o + 12)),
                    size: u32::from(at_u16(&toc, o + 16)),
                },
            );
        }
        if !cols.contains_key(&RPF_NAME) {
            return Err("RPF9 TOC missing NAME column".into());
        }
        Ok(Self { file, base, toc, n, w, cols })
    }

    /// Opens a top-level `.rpf` file from disk.
    pub fn open_file(path: &Path, exe: &mut RpfExe) -> Result<Self, String> {
        let f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        Self::open_at(Arc::new(Mutex::new(f)), exe, 0)
    }

    /// Opens a nested RPF path like `"packs.rpf/packs/base/models/metapeds_hand.rpf"`.
    pub fn open_path(game_dir: &Path, rpf_path: &str, exe: &mut RpfExe) -> Result<Self, String> {
        let norm = rpf_path.replace('\\', "/");
        let parts: Vec<&str> = norm.split(".rpf").filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err("empty RPF9 path".into());
        }
        let top_path = game_dir.join(format!("{}.rpf", parts[0].trim_start_matches('/')));
        let mut arc = Self::open_file(&top_path, exe)?;
        for sub in &parts[1..] {
            arc = arc.sub_named(sub.trim_matches('/'), exe)?;
        }
        Ok(arc)
    }

    fn word(&self, o: u64, size: u32) -> u64 {
        let o = o as usize;
        let sz = size as usize;
        if o.saturating_add(sz) > self.toc.len() {
            return !0u64;
        }
        let mut buf = [0u8; 8];
        buf[..sz].copy_from_slice(&self.toc[o..o + sz]);
        u64::from_le_bytes(buf)
    }

    fn value(&self, i: u32, col: u64) -> Option<usize> {
        let c = self.cols.get(&col)?;
        let v = self.word(c.index + u64::from(i) * c.step, self.w);
        let sentinel = if self.w == 8 { !0u64 } else { (1u64 << (8 * self.w)) - 1 };
        if v == sentinel || v == !0u64 {
            return None;
        }
        let o = c.data.checked_add(v.checked_mul(u64::from(c.size))?)? as usize;
        if o.saturating_add(c.size as usize) <= self.toc.len() {
            Some(o)
        } else {
            None
        }
    }

    fn place(&self, i: u32) -> RpfPlace {
        let mut p = RpfPlace::default();
        if let Some(v) = self.value(i, RPF_LOC24) {
            let a = at_u64(&self.toc, v);
            let b = at_u64(&self.toc, v + 8);
            let c = at_u64(&self.toc, v + 16);
            p.off = (a & ((1u64 << 40) - 1)) << 4;
            p.stored = (b & ((1u64 << 40) - 1)) << 4;
            p.size = c & ((1u64 << 44) - 1);
            p.kind = i32::from(self.toc[v + 5]);
            p.packed = self.toc[v + 6] != 0;
        } else if let Some(r) = self.value(i, RPF_LOCRSC) {
            let a = at_u32(&self.toc, r);
            let b = at_u32(&self.toc, r + 4);
            p.w0 = a;
            p.w1 = b;
            p.sys = a & 0x7FFF_FFF0;
            p.off = u64::from(at_u32(&self.toc, r + 12)) << 4;
            p.stored = u64::from(at_u32(&self.toc, r + 8)) << 4;
            p.size = u64::from(b & !15u32) + u64::from(p.sys);
            p.kind = i32::from(self.toc[r + 16]);
            p.packed = self.toc[r + 17] != 0;
            p.resource = true;
        } else if let Some(s) = self.value(i, RPF_LOC16) {
            p.off = u64::from(at_u32(&self.toc, s + 4)) << 4;
            p.stored = u64::from(at_u32(&self.toc, s)) << 4;
            p.size = at_u64(&self.toc, s + 8) & ((1u64 << 48) - 1);
            p.kind = i32::from(self.toc[s + 14]);
            p.packed = self.toc[s + 15] != 0;
        } else {
            p.kind = -1;
        }
        p
    }

    fn find(&self, name: u64, kind: i32) -> Option<u32> {
        for i in 0..self.n {
            if let Some(o) = self.value(i, RPF_NAME)
                && at_u64(&self.toc, o) == name
                && self.place(i).kind == kind
            {
                return Some(i);
            }
        }
        None
    }

    fn unpack(&self, raw: &[u8], ch: Option<usize>, size: u64, packed: bool) -> Option<Vec<u8>> {
        let Some(ch) = ch else {
            if packed {
                return inflate_raw(raw);
            }
            let take = raw.len().min(size as usize);
            return Some(raw[..take].to_vec());
        };
        let mut out = Vec::with_capacity(size as usize);
        let rel = at_u32(&self.toc, ch) as usize;
        let many = at_u16(&self.toc, ch + 4) as usize;
        let form = if ch + 7 < self.toc.len() { self.toc[ch + 7] } else { 0 };
        let mut pos = 0usize;
        for i in 0..many {
            let d = at_u64(&self.toc, ch + rel + i * 8);
            let (pad, st, sz, cod) = if form == 2 {
                let pad = ((d >> 58) & 15) as usize;
                let tot = ((d >> 28) & 0x0FFF_FFF0) as usize;
                (pad, tot.checked_sub(pad)?, ((d & 0x00FF_FFFF) << 4) as usize, d >> 62)
            } else if form == 3 {
                let st = 0x10000usize.checked_sub(((d >> 16) & 0xFFFF) as usize)?;
                let pad = ((d >> 16) & 15) as usize;
                let sz = 0x10000usize.checked_sub((d & 0xFFFF) as usize)?;
                (pad, st, sz, (d >> 60) & 3)
            } else {
                let pad = ((d >> 52) & 15) as usize;
                let tot = ((d >> 24) & 0x0FFF_FFF0) as usize;
                (pad, tot.checked_sub(pad)?, (d & 0x0FFF_FFFF) as usize, (d >> 56) & 3)
            };
            if st > raw.len() || pos > raw.len() - st {
                return None;
            }
            if cod == 3 {
                let part = inflate_zlib(&raw[pos..pos + st])?;
                out.extend_from_slice(&part);
            } else {
                let take = st.min(sz);
                out.extend_from_slice(&raw[pos..pos + take]);
            }
            pos = pos.checked_add(st)?.checked_add(pad)?;
        }
        Some(out)
    }

    /// Opens a child `.rpf` archive by its `mm3_64` hash.
    pub fn sub(&self, name_hash: u64, exe: &mut RpfExe) -> Result<Self, String> {
        let i = self.find(name_hash, 0).ok_or_else(|| format!("sub-archive {name_hash:016x} not found"))?;
        let off = self.place(i).off;
        Self::open_at(Arc::clone(&self.file), exe, self.base + off)
    }

    /// Opens a child `.rpf` archive by path name (without `.rpf` suffix).
    pub fn sub_named(&self, name: &str, exe: &mut RpfExe) -> Result<Self, String> {
        self.sub(mm3_64(name), exe).map_err(|e| format!("sub-archive '{name}': {e}"))
    }

    fn read_entry_full(&self, name_hash: u64, kind: i32, exe: &mut RpfExe) -> Result<(Vec<u8>, RpfPlace), String> {
        let i = self.find(name_hash, kind).ok_or_else(|| format!("entry {name_hash:016x} (kind {kind}) not found"))?;
        let p = self.place(i);
        if p.stored > (512u64 << 20) || p.stored < 16 {
            return Err("invalid RPF9 entry stored size".into());
        }
        let mut raw = vec![0u8; p.stored as usize];
        if !self.read_raw(p.off, &mut raw) {
            return Err("failed reading RPF9 entry bytes".into());
        }
        if p.resource {
            raw.drain(..16);
        }
        let cv = self.value(i, RPF_CIPHER);
        let ch = self.value(i, RPF_CHUNKS);
        let Some(cv) = cv else {
            let out = self.unpack(&raw, ch, p.size, p.packed).ok_or("failed unpacking RPF9 entry")?;
            if out.len() as u64 != p.size {
                return Err("unpacked RPF9 entry size mismatch".into());
            }
            return Ok((out, p));
        };
        let kid = at_u32(&self.toc, cv);
        let key = *exe.keys.get(&kid).ok_or_else(|| format!("missing RPF9 entry key {kid:#x}"))?;
        let iv: [u8; 16] = self.toc[cv + 6..cv + 22].try_into().map_err(|e| format!("short entry IV: {e}"))?;
        let head = at_u64(&self.toc, cv + 0x18);
        let each = at_u64(&self.toc, cv + 0x20);
        let skip = at_u64(&self.toc, cv + 0x28);
        let tail = at_u64(&self.toc, cv + 0x30);
        for s in 0..exe.sets.len() {
            if exe.enc.is_some_and(|e| e != s) {
                continue;
            }
            let mut b = raw.clone();
            exe.ctr_xor(&mut b, &key, s, &iv, head, each, skip, tail);
            if let Some(out) = self.unpack(&b, ch, p.size, p.packed)
                && out.len() as u64 == p.size
            {
                exe.enc = Some(s);
                return Ok((out, p));
            }
        }
        Err("could not decrypt/unpack RPF9 entry".into())
    }

    /// Reads an entry by `mm3_64` hash and RPF9 extension kind. Returns `(decoded_bytes, sys_size)`.
    pub fn read_entry(&self, name_hash: u64, kind: i32, exe: &mut RpfExe) -> Result<(Vec<u8>, u32), String> {
        let (bytes, p) = self.read_entry_full(name_hash, kind, exe)?;
        Ok((bytes, p.sys))
    }

    /// Reads an entry by name (without extension) and RPF9 extension kind. Returns `(decoded_bytes, sys_size)`.
    pub fn read_named(&self, name: &str, kind: i32, exe: &mut RpfExe) -> Result<(Vec<u8>, u32), String> {
        self.read_entry(mm3_64(name), kind, exe)
            .map_err(|e| format!("{name}: {e}"))
    }
}

// ----------------------------------------------------------------------------------------------- NINK body UV builder

type D3 = [f64; 3];
type T3 = [u32; 3];
type Uv6 = [[f64; 2]; 6];

struct RawPart {
    p: Vec<D3>,
    t: Vec<T3>,
    u: Vec<Uv6>,
}

fn d3_sub(a: D3, b: D3) -> D3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn d3_cross(a: D3, b: D3) -> D3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn d3_len(a: D3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn number_keys<K: Ord + Clone>(k: &[K]) -> Vec<u32> {
    let mut s = k.to_vec();
    s.sort();
    s.dedup();
    k.iter().map(|v| s.binary_search(v).unwrap() as u32).collect()
}

fn weld_places(p: &[D3], tol: f64) -> Vec<u32> {
    let keys: Vec<[i64; 3]> = p
        .iter()
        .map(|v| [
            (v[0] / tol).round_ties_even() as i64,
            (v[1] / tol).round_ties_even() as i64,
            (v[2] / tol).round_ties_even() as i64,
        ])
        .collect();
    number_keys(&keys)
}

fn stream_bytes_of(fmt: u32) -> usize {
    match fmt {
        0x21 | 0x25 | 0x26 | 0x27 | 0x28 => 4,
        0x42 | 0x4A | 0x4B => 8,
        0x84 | 0x8C => 16,
        _ => 0,
    }
}

struct GfxBuf {
    from: usize,
    size: usize,
    streams: BTreeMap<usize, (usize, u32)>,
    nv: usize,
    mesh: bool,
}

fn find_drawable_buffers(b: &[u8], sys: usize) -> Option<(Vec<GfxBuf>, BTreeMap<usize, usize>)> {
    if sys < 0x40 || sys > b.len() {
        return None;
    }
    let gfx = b.len() - sys;
    let mut bufs = Vec::new();
    let mut by = BTreeMap::new();
    let mut p = 0usize;
    while p + 0x20 <= sys {
        let to = at_u64(b, p + 0x18);
        let off = (to & 0x0FFF_FFFF) as usize;
        let k = at_u16(b, p + 0x0E);
        if (to >> 28) != 6 || at_u16(b, p + 0x0C) != 4 || (k != 8 && k != 9) || off > gfx {
            p += 8;
            continue;
        }
        let mut size = (at_u32(b, p + 8) as usize) * 4;
        size = size.min(gfx - off);
        let from = sys + off;
        let mut streams = BTreeMap::new();
        let mut nv = 0usize;
        let mut mesh = false;
        if size >= 0x80 && at_u32(b, from) == 0x4042 {
            mesh = true;
            let mut first = usize::MAX;
            for s in 0..23usize {
                let v = at_u32(b, from + s * 4);
                if v != 0 {
                    let so = ((v >> 8) as usize) * 2;
                    streams.insert(s, (so, v & 255));
                    if so > 0x80 && so <= size {
                        first = first.min(so);
                    }
                }
            }
            nv = if first == usize::MAX { 0 } else { (first - 0x80) / 8 };
        }
        by.insert(p, bufs.len());
        bufs.push(GfxBuf { from, size, streams, nv, mesh });
        p += 0x20;
    }
    Some((bufs, by))
}

fn find_drawable_geometries(b: &[u8], sys: usize, bufs: &[GfxBuf], by: &BTreeMap<usize, usize>) -> BTreeMap<usize, usize> {
    let target = |v: u64| -> Option<usize> {
        if (v >> 28) == 5 {
            let off = (v & 0x0FFF_FFFF) as usize;
            if off < sys {
                return by.get(&off).copied();
            }
        }
        None
    };
    let mut geo = BTreeMap::new();
    let mut p = 0usize;
    while p + 0x40 <= sys {
        if let Some(v) = target(at_u64(b, p))
            && bufs[v].mesh
            && !geo.contains_key(&v)
        {
            let h = at_u64(b, p + 0x38);
            if (h >> 28) == 5 {
                let ho = (h & 0x0FFF_FFFF) as usize;
                if ho < sys
                    && let Some(i) = target(at_u64(b, ho))
                    && !bufs[i].mesh
                {
                    geo.insert(v, i);
                }
            }
        }
        p += 8;
    }
    geo
}

fn part_of(b: &[u8], sys: usize) -> Option<RawPart> {
    const STREAMS: [usize; 6] = [3, 4, 14, 15, 16, 17];
    const AXES: [[usize; 3]; 3] = [[2, 1, 0], [2, 0, 1], [0, 1, 2]];

    let (bufs, by) = find_drawable_buffers(b, sys)?;
    let geo = find_drawable_geometries(b, sys, &bufs, &by);
    let mut o = RawPart { p: Vec::new(), t: Vec::new(), u: Vec::new() };

    for (vi, ii) in geo {
        let v = &bufs[vi];
        let x = &bufs[ii];
        let nv = v.nv;
        let start = o.p.len() as u32;
        if nv == 0 || nv > 200_000 || 0x80 + nv * 8 > v.size {
            return None;
        }
        let base = [at_f32(b, v.from + 0x60), at_f32(b, v.from + 0x64), at_f32(b, v.from + 0x68)];
        let step = [at_f32(b, v.from + 0x70), at_f32(b, v.from + 0x74), at_f32(b, v.from + 0x78)];
        let mode = at_u32(b, v.from + 0x6C) as usize;
        let axis = AXES[if mode < 2 { mode } else { 2 }];
        for i in 0..nv {
            let q = at_u64(b, v.from + 0x80 + i * 8);
            let raw = [
                (((q >> 16) & 0xFFFF) << 8 | (q & 0xFF)) as f64,
                (((q >> 32) & 0xFFFF) << 8 | ((q >> 8) & 0xFF)) as f64,
                (q >> 48) as f64,
            ];
            let mut pt = [0.0f64; 3];
            for k in 0..3 {
                pt[axis[k]] = f64::from((raw[k] * f64::from(step[k]) + f64::from(base[k])) as f32);
            }
            o.p.push(pt);
        }
        let mut uv = vec![[[-99.0f64; 2]; 6]; nv];
        for (k, &slot) in STREAMS.iter().enumerate() {
            if let Some(&(so, fmt)) = v.streams.get(&slot) {
                let each = stream_bytes_of(fmt);
                if each == 0 || so + each * nv > v.size {
                    return None;
                }
                if each == 4 {
                    for (i, u) in uv.iter_mut().enumerate() {
                        for (c, dst) in u[k].iter_mut().enumerate() {
                            *dst = f64::from(at_i16(b, v.from + so + i * 4 + c * 2)) / 8192.0;
                        }
                    }
                } else if each == 8 {
                    for (i, u) in uv.iter_mut().enumerate() {
                        for (c, dst) in u[k].iter_mut().enumerate() {
                            *dst = f64::from(at_f32(b, v.from + so + i * 8 + c * 4));
                        }
                    }
                }
            }
        }
        for mut u in uv {
            for c in &mut u {
                if c[0] <= -4.5 || c[1] <= -4.5 {
                    *c = [-99.0, -99.0];
                }
            }
            o.u.push(u);
        }

        let meshlets = at_u16(b, x.from) as usize;
        let nt = at_u32(b, x.from + 4) as usize;
        let nr = at_u32(b, x.from + 8) as usize;
        let tris_off = 0x0C + 16 * meshlets;
        let remap_off = tris_off + 4 * nt;
        if nt > (1usize << 22) || nr > (1usize << 24) || remap_off + 2 * nr > x.size {
            return None;
        }
        let mut starts = Vec::with_capacity(meshlets);
        let mut wrap = 0usize;
        let mut last = 0usize;
        for m in 0..meshlets {
            let s = at_u16(b, x.from + 0x0C + 16 * m + 4) as usize;
            if s < last {
                wrap += 0x10000;
            }
            last = s;
            starts.push(s + wrap);
        }
        for t in 0..nt {
            let w = at_u32(b, x.from + tris_off + 4 * t);
            let ml = (w >> 21) as usize;
            if ml >= starts.len() {
                return None;
            }
            let mut q = [0u32; 3];
            for (k, dst) in q.iter_mut().enumerate() {
                let r = starts[ml] + ((w >> (7 * k)) & 127) as usize;
                if r >= nr {
                    return None;
                }
                let p_idx = at_u16(b, x.from + remap_off + 2 * r) as usize;
                if p_idx >= nv {
                    return None;
                }
                *dst = start + p_idx as u32;
            }
            o.t.push(q);
        }
    }
    if o.p.is_empty() || o.t.is_empty() {
        return None;
    }
    Some(o)
}

fn sieve_part(o: &mut RawPart) {
    let w = weld_places(&o.p, 2e-4);
    let keys: Vec<[i64; 3]> = (0..o.p.len())
        .map(|i| [
            i64::from(w[i]),
            (o.u[i][1][0] * 4096.0).round_ties_even() as i64,
            (o.u[i][1][1] * 4096.0).round_ties_even() as i64,
        ])
        .collect();
    let n = number_keys(&keys);
    let mut up: Vec<u32> = (0..n.len() as u32).collect();
    let find_root = |up: &mut [u32], mut i: u32| -> u32 {
        while up[i as usize] != i {
            let p = up[i as usize];
            up[i as usize] = up[p as usize];
            i = up[i as usize];
        }
        i
    };
    for &t in &o.t {
        for j in 1..3 {
            let a = find_root(&mut up, n[t[0] as usize]);
            let b = find_root(&mut up, n[t[j] as usize]);
            if a != b {
                up[a.max(b) as usize] = a.min(b);
            }
        }
    }
    #[derive(Default)]
    struct Island {
        skin: f64,
        picture: f64,
        many: usize,
    }
    let mut all: BTreeMap<u32, Island> = BTreeMap::new();
    for &t in &o.t {
        let root = find_root(&mut up, n[t[0] as usize]);
        let isl = all.entry(root).or_default();
        let p0 = o.p[t[0] as usize];
        let p1 = o.p[t[1] as usize];
        let p2 = o.p[t[2] as usize];
        let u0 = o.u[t[0] as usize][1];
        let u1 = o.u[t[1] as usize][1];
        let u2 = o.u[t[2] as usize][1];
        let ax = u1[0] - u0[0];
        let ay = u1[1] - u0[1];
        let bx = u2[0] - u0[0];
        let by = u2[1] - u0[1];
        isl.skin += d3_len(d3_cross(d3_sub(p1, p0), d3_sub(p2, p0))) * 0.5;
        isl.picture += (ax * by - ay * bx).abs() * 0.5;
        isl.many += 1;
    }
    let mut keep = Vec::with_capacity(o.t.len());
    for &t in &o.t {
        let root = find_root(&mut up, n[t[0] as usize]);
        let isl = &all[&root];
        let r = (isl.skin / isl.picture.max(1e-12)).sqrt();
        if r > 0.6 && r < 2.0 && isl.many > 200 {
            keep.push(t);
        }
    }
    o.t = keep;
}

fn build_character(files: &[(&[u8], usize); 3], out: &mut Vec<u8>) -> Result<(), String> {
    let mut ps: Vec<D3> = Vec::new();
    let mut ts: Vec<T3> = Vec::new();
    let mut us: Vec<Uv6> = Vec::new();
    let mut cs: Vec<u32> = Vec::new();

    for (c, &(bytes, sys)) in files.iter().enumerate() {
        let mut o = part_of(bytes, sys).ok_or_else(|| format!("part_of failed for category {c}"))?;
        let w = weld_places(&o.p, 2e-4);
        o.t.retain(|t| {
            w[t[0] as usize] != w[t[1] as usize]
                && w[t[1] as usize] != w[t[2] as usize]
                && w[t[0] as usize] != w[t[2] as usize]
        });
        if c < 2 {
            sieve_part(&mut o);
        }
        let base_idx = ps.len() as u32;
        let cnt = o.p.len();
        ps.extend_from_slice(&o.p);
        us.extend_from_slice(&o.u);
        cs.extend(std::iter::repeat_n(c as u32, cnt));
        for mut t in o.t {
            for v in &mut t {
                *v += base_idx;
            }
            ts.push(t);
        }
    }

    let w_raw = weld_places(&ps, 2e-4);
    let wc_keys: Vec<[u32; 2]> = w_raw.iter().zip(cs.iter()).map(|(&wi, &ci)| [wi, ci]).collect();
    let w = number_keys(&wc_keys);

    let mut f: Vec<D3> = Vec::with_capacity(ts.len());
    let mut longest = 0.0f64;
    for &t in &ts {
        let p0 = ps[t[0] as usize];
        let p1 = ps[t[1] as usize];
        let p2 = ps[t[2] as usize];
        f.push(d3_cross(d3_sub(p1, p0), d3_sub(p2, p0)));
        longest = longest
            .max(d3_len(d3_sub(p0, p2)))
            .max(d3_len(d3_sub(p1, p0)))
            .max(d3_len(d3_sub(p2, p1)));
    }
    if longest >= 0.08 {
        return Err(format!("body mesh torn (longest edge {longest:.3} m)"));
    }

    for c in 0..3u32 {
        let mut mid = [0.0f64; 3];
        let mut many = 0.0f64;
        for &t in &ts {
            if cs[t[0] as usize] == c {
                for k in 0..3 {
                    mid[k] += (ps[t[0] as usize][k] + ps[t[1] as usize][k] + ps[t[2] as usize][k]) / 3.0;
                }
                many += 1.0;
            }
        }
        let denom = many.max(1.0);
        for v in &mut mid {
            *v /= denom;
        }
        let mut sum = 0.0f64;
        for (i, &t) in ts.iter().enumerate() {
            if cs[t[0] as usize] == c {
                let cen = [
                    (ps[t[0] as usize][0] + ps[t[1] as usize][0] + ps[t[2] as usize][0]) / 3.0,
                    (ps[t[0] as usize][1] + ps[t[1] as usize][1] + ps[t[2] as usize][1]) / 3.0,
                    (ps[t[0] as usize][2] + ps[t[1] as usize][2] + ps[t[2] as usize][2]) / 3.0,
                ];
                let d = d3_sub(cen, mid);
                sum += d[0] * f[i][0] + d[1] * f[i][1] + d[2] * f[i][2];
            }
        }
        if sum < 0.0 {
            for (i, t) in ts.iter_mut().enumerate() {
                if cs[t[0] as usize] == c {
                    t.swap(1, 2);
                    for v in &mut f[i] {
                        *v = -*v;
                    }
                }
            }
        }
    }

    let spot = weld_places(&ps, 6e-4);
    let mut normals = vec![[0.0f64; 3]; ps.len()];
    for k in 0..3 {
        for (i, &t) in ts.iter().enumerate() {
            let s = spot[t[k] as usize] as usize;
            for j in 0..3 {
                normals[s][j] += f[i][j];
            }
        }
    }
    for n in &mut normals {
        let l = d3_len(*n) + 1e-20;
        for v in n.iter_mut() {
            *v /= l;
        }
    }

    out.extend_from_slice(&(ps.len() as u32).to_le_bytes());
    out.extend_from_slice(&(ts.len() as u32).to_le_bytes());
    for i in 0..ps.len() {
        for v in ps[i] {
            out.extend_from_slice(&(v as f32).to_le_bytes());
        }
        for v in normals[spot[i] as usize] {
            out.extend_from_slice(&(v as f32).to_le_bytes());
        }
        out.extend_from_slice(&cs[i].to_le_bytes());
        out.extend_from_slice(&w[i].to_le_bytes());
        for u in us[i] {
            out.extend_from_slice(&(u[0] as f32).to_le_bytes());
            out.extend_from_slice(&(u[1] as f32).to_le_bytes());
        }
    }
    for t in ts {
        for v in t {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    Ok(())
}

/// Builds the `NINK` v1 binary body-UV mesh file for Jason and Lucia from the player's own
/// `packs.rpf/packs/base/models/metapeds_{hand,f,player}.rpf` (`kurulum.h::body`, `govde.py`).
pub fn build_body_uv_bin(game_dir: &Path) -> Result<Vec<u8>, String> {
    let mut exe = RpfExe::open(game_dir)?;
    let packs = RpfArchive::open_file(&game_dir.join("packs.rpf"), &mut exe)?;
    let arc_hand = packs.sub_named("packs/base/models/metapeds_hand", &mut exe)?;
    let arc_feet = packs.sub_named("packs/base/models/metapeds_f", &mut exe)?;
    let arc_player = packs.sub_named("packs/base/models/metapeds_player", &mut exe)?;

    let specs = [
        (
            "hand_mr1_000_nude_cull+hi",
            "feet_mr1_000_nude_cull+hi",
            "player_story000_01_head_mr1_cau_000_m+hi",
        ),
        (
            "hand_fr1_000_nude_cull+hi",
            "feet_fr1_000_nude_cull+hi",
            "player_story000_00_head_fr1_lat_000_m+hi",
        ),
    ];

    let mut out = Vec::with_capacity(4 << 20);
    out.extend_from_slice(b"NINK");
    out.extend_from_slice(&1u32.to_le_bytes());
    for (hand_name, feet_name, head_name) in specs {
        let (b0, s0) = arc_hand.read_named(hand_name, 4, &mut exe)?;
        let (b1, s1) = arc_feet.read_named(feet_name, 4, &mut exe)?;
        let (b2, s2) = arc_player.read_named(head_name, 4, &mut exe)?;
        build_character(&[(&b0, s0 as usize), (&b1, s1 as usize), (&b2, s2 as usize)], &mut out)?;
    }
    Ok(out)
}

// ----------------------------------------------------------------------------------------------- shop patches (kapi_ac + oda_bosalt)

fn pt_off(b: &[u8], o: usize) -> usize {
    (at_u64(b, o) & 0x0FFF_FFFF) as usize
}

fn write_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_i16(b: &mut [u8], o: usize, v: i16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

fn write_f32(b: &mut [u8], o: usize, v: f32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn det3(v: &[[f64; 3]; 4]) -> f64 {
    let a = d3_sub(v[1], v[0]);
    let b = d3_sub(v[2], v[0]);
    let c = d3_sub(v[3], v[0]);
    a[0] * (b[1] * c[2] - b[2] * c[1])
        - a[1] * (b[0] * c[2] - b[2] * c[0])
        + a[2] * (b[0] * c[1] - b[1] * c[0])
}

fn flatten_doorway(b_in: &[u8], child: usize, shape: usize, middle: [f64; 3]) -> Result<Vec<u8>, String> {
    let mut b = b_in.to_vec();
    let c = pt_off(&b, pt_off(&b, 0x70) + 8 * child);
    let r = pt_off(&b, c + 0x88) + 16 * shape;
    if c + 0xB8 > b.len() || r + 16 > b.len() || b[c + 0x10] != 5 || (b[r + 3] & 7) != 3 {
        return Err("collision entry is not a box".into());
    }
    let sc = [f64::from(at_f32(&b, c + 0x90)), f64::from(at_f32(&b, c + 0x94)), f64::from(at_f32(&b, c + 0x98))];
    let ce = [f64::from(at_f32(&b, c + 0xA0)), f64::from(at_f32(&b, c + 0xA4)), f64::from(at_f32(&b, c + 0xA8))];
    let v_base = pt_off(&b, c + 0xB0);
    let mut at_offs = [0usize; 4];
    let mut v = [[0i16; 3]; 4];
    let mut mean = [0.0f64; 3];
    for i in 0..4 {
        let vi = at_u16(&b, r + 4 + i * 2) as usize;
        let o = v_base + 6 * vi;
        if o + 6 > b.len() {
            return Err("collision vertex out of bounds".into());
        }
        at_offs[i] = o;
        for k in 0..3 {
            v[i][k] = at_i16(&b, o + 2 * k);
            mean[k] += (f64::from(v[i][k]) * sc[k] + ce[k]) * 0.25;
        }
    }
    let max_diff = (0..3).fold(0.0f64, |acc, k| acc.max((mean[k] - middle[k]).abs()));
    if max_diff >= 0.05 {
        return Err(format!("doorway box mismatch ({max_diff:.4} m)"));
    }
    let low = v.iter().map(|p| p[2]).min().unwrap();
    let new_z = (i32::from(low) + (0.02 / sc[2]).round_ties_even() as i32).clamp(-32768, 32767) as i16;
    for i in 0..4 {
        if i32::from(v[i][2]) > i32::from(low) + 1000 {
            write_i16(&mut b, at_offs[i] + 4, new_z);
        }
    }
    Ok(b)
}

fn add_shop_room(
    b_in: &[u8],
    old: &[u8],
    child: usize,
    shape: usize,
    door: [f64; 3],
    inward: [f64; 2],
    size: [f64; 3],
) -> Result<Vec<u8>, String> {
    let mut b = b_in.to_vec();
    let c = pt_off(&b, pt_off(&b, 0x70) + 8 * child);
    let nv = at_u32(&b, c + 0xD0) as usize;
    let npoly = at_u32(&b, c + 0xD4) as usize;
    if at_u32(&b, c + 0x84) as usize != nv {
        return Err("collision vertex count mismatch".into());
    }
    let sc = [f64::from(at_f32(&b, c + 0x90)), f64::from(at_f32(&b, c + 0x94)), f64::from(at_f32(&b, c + 0x98))];
    let ce = [f64::from(at_f32(&b, c + 0xA0)), f64::from(at_f32(&b, c + 0xA4)), f64::from(at_f32(&b, c + 0xA8))];
    let lo = [f64::from(at_f32(&b, c + 0x30)), f64::from(at_f32(&b, c + 0x34)), f64::from(at_f32(&b, c + 0x38))];
    let hi = [f64::from(at_f32(&b, c + 0x20)), f64::from(at_f32(&b, c + 0x24)), f64::from(at_f32(&b, c + 0x28))];

    let flen = inward[0].hypot(inward[1]);
    let fwd = [inward[0] / flen, inward[1] / flen, 0.0];
    let side = [fwd[1], -fwd[0], 0.0];
    let up = [0.0, 0.0, 1.0];
    let t_wall = 0.25f64;
    let [half, deep, high] = size;
    let bottom = (-0.3f64).max(lo[2] + 0.01 - door[2]);
    if bottom >= -0.08 {
        return Err("no vertical room for shop floor".into());
    }
    let parts = [
        (-half - t_wall, half + t_wall, -0.05, deep + t_wall, bottom, 0.0),
        (-half - t_wall, -half, 0.15, deep + t_wall, 0.0, high),
        (half, half + t_wall, 0.15, deep + t_wall, 0.0, high),
        (-half - t_wall, half + t_wall, deep, deep + t_wall, 0.0, high),
        (-half - t_wall, half + t_wall, 0.15, deep + t_wall, high, high + 0.2),
    ];

    let ref_poly_off = pt_off(&b, c + 0x88) + 16 * shape;
    let old_v_off = pt_off(&b, c + 0xB0);
    let mut ref_v = [[0.0f64; 3]; 4];
    for (i, rv) in ref_v.iter_mut().enumerate() {
        let vi = at_u16(&b, ref_poly_off + 4 + i * 2) as usize;
        for (k, dst) in rv.iter_mut().enumerate() {
            *dst = f64::from(at_i16(old, old_v_off + 6 * vi + 2 * k)) * sc[k] + ce[k];
        }
    }
    let ref_hand = det3(&ref_v);

    let at_pt = |s: f64, d: f64, z: f64| -> [f64; 3] {
        [
            door[0] + side[0] * s + fwd[0] * d + up[0] * z,
            door[1] + side[1] * s + fwd[1] * d + up[1] * z,
            door[2] + side[2] * s + fwd[2] * d + up[2] * z,
        ]
    };

    let mut verts_bytes = Vec::new();
    let mut verts_count = 0usize;
    let mut polys_bytes = Vec::new();
    let mut polys_count = 0usize;
    let mut boxes: Vec<([f64; 3], [f64; 3])> = Vec::with_capacity(parts.len());

    for (s0, s1, d0, d1, z0, z1) in parts {
        let mut v = [at_pt(s1, d1, z0), at_pt(s0, d1, z1), at_pt(s1, d0, z1), at_pt(s0, d0, z0)];
        if det3(&v) * ref_hand < 0.0 {
            v.swap(1, 2);
        }
        let mut q = [[0i16; 3]; 4];
        for i in 0..4 {
            for k in 0..3 {
                if v[i][k] <= lo[k] - 1e-3 || v[i][k] >= hi[k] + 1e-3 {
                    return Err("room box outside collision bounds".into());
                }
                let qi = ((v[i][k] - ce[k]) / sc[k]).round_ties_even() as i32;
                if qi.abs() > 32767 {
                    return Err("quantised room vertex overflow".into());
                }
                q[i][k] = qi as i16;
            }
        }
        let k_idx = (nv + verts_count) as u16;
        let mut rec = [0u8; 16];
        rec.copy_from_slice(&b[ref_poly_off..ref_poly_off + 16]);
        write_u16(&mut rec, 4, k_idx);
        write_u16(&mut rec, 6, k_idx + 1);
        write_u16(&mut rec, 8, k_idx + 2);
        write_u16(&mut rec, 10, k_idx + 3);
        for pt in &q {
            for &coord in pt {
                verts_bytes.extend_from_slice(&coord.to_le_bytes());
            }
        }
        verts_count += 4;
        polys_bytes.extend_from_slice(&rec);
        polys_count += 1;

        let mut bmin = [f64::INFINITY; 3];
        let mut bmax = [f64::NEG_INFINITY; 3];
        for &sv in &[s0, s1] {
            for &dv in &[d0, d1] {
                for &zv in &[z0, z1] {
                    let p = at_pt(sv, dv, zv);
                    for k in 0..3 {
                        bmin[k] = bmin[k].min(p[k]);
                        bmax[k] = bmax[k].max(p[k]);
                    }
                }
            }
        }
        boxes.push((bmin, bmax));
    }

    let grow = |b: &mut Vec<u8>, at: usize, size_bytes: usize, extra: &[u8]| {
        while !b.len().is_multiple_of(16) {
            b.push(0);
        }
        let new_off = b.len();
        let s = pt_off(b, at);
        let existing = b[s..s + size_bytes].to_vec();
        b.extend_from_slice(&existing);
        b.extend_from_slice(extra);
        write_u64(b, at, 0x5000_0000 | (new_off as u64));
    };

    let kind_byte = b[pt_off(&b, c + 0x118) + shape];
    grow(&mut b, c + 0x88, 16 * npoly, &polys_bytes);
    grow(&mut b, c + 0xB0, 6 * nv, &verts_bytes);
    let kind_extra = vec![kind_byte; polys_count];
    grow(&mut b, c + 0x118, npoly, &kind_extra);

    let runs = at_u32(&b, c + 0x144) as usize;
    let runs_off = pt_off(&b, c + 0x148);
    let mut sum_many = 0usize;
    let mut who = 0u16;
    let mut found_who = false;
    let mut seen = 0usize;
    for pair in 0..(runs / 2) {
        let w_id = at_u16(&b, runs_off + pair * 4);
        let many = at_u16(&b, runs_off + pair * 4 + 2) as usize;
        sum_many += many;
        seen += many;
        if !found_who && shape < seen {
            who = w_id;
            found_who = true;
        }
    }
    if sum_many != npoly {
        return Err("collision object run sum mismatch".into());
    }
    let mut run_extra = [0u8; 4];
    write_u16(&mut run_extra, 0, who);
    write_u16(&mut run_extra, 2, polys_count as u16);
    grow(&mut b, c + 0x148, 2 * runs, &run_extra);
    write_u32(&mut b, c + 0x144, (runs + 2) as u32);

    let t = pt_off(&b, c + 0x130);
    let tc = [f64::from(at_f32(&b, t + 0x20)), f64::from(at_f32(&b, t + 0x24)), f64::from(at_f32(&b, t + 0x28))];
    let inv = [f64::from(at_f32(&b, t + 0x30)), f64::from(at_f32(&b, t + 0x34)), f64::from(at_f32(&b, t + 0x38))];
    let n = at_u32(&b, t + 0x58) as usize;
    let root = pt_off(&b, t + 0x50);
    if i32::from(at_i16(&b, root + 12)) != n as i32 || b[root + 14] != 0 || n >= 30000 {
        return Err("unexpected BVH root node".into());
    }

    let make_node = |g: &[([f64; 3], [f64; 3])], what: u16, many: u8| -> [u8; 16] {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for (a, e) in g {
            for k in 0..3 {
                mn[k] = mn[k].min(a[k]);
                mx[k] = mx[k].max(e[k]);
            }
        }
        let mut out = [0u8; 16];
        for k in 0..3 {
            let a = (((mn[k] - tc[k]) * inv[k]).floor() as i32 - 2).clamp(-32768, 32767) as i16;
            let e = (((mx[k] - tc[k]) * inv[k]).ceil() as i32 + 2).clamp(-32768, 32767) as i16;
            write_i16(&mut out, k * 2, a);
            write_i16(&mut out, 6 + k * 2, e);
        }
        write_u16(&mut out, 12, what);
        out[14] = many;
        out[15] = 0;
        out
    };

    fn build_branch(
        boxes: &[([f64; 3], [f64; 3])],
        npoly: usize,
        first: usize,
        count: usize,
        make_node: &impl Fn(&[([f64; 3], [f64; 3])], u16, u8) -> [u8; 16],
    ) -> Vec<u8> {
        let g = &boxes[first..first + count];
        if count <= 4 {
            return make_node(g, (npoly + first) as u16, count as u8).to_vec();
        }
        let mut kids = build_branch(boxes, npoly, first, 4, make_node);
        kids.extend_from_slice(&build_branch(boxes, npoly, first + 4, count - 4, make_node));
        let mut out = make_node(g, (kids.len() / 16 + 1) as u16, 0).to_vec();
        out.extend_from_slice(&kids);
        out
    }

    let new_nodes = build_branch(&boxes, npoly, 0, polys_count, &make_node);
    let total = 1 + n + new_nodes.len() / 16;
    if total >= 32768 {
        return Err("BVH node overflow".into());
    }
    let mut top = [0u8; 16];
    top.copy_from_slice(&b[root..root + 16]);
    for k in 0..3 {
        write_i16(&mut top, k * 2, -32768);
        write_i16(&mut top, 6 + k * 2, 32767);
    }
    write_u16(&mut top, 12, total as u16);

    while !b.len().is_multiple_of(16) {
        b.push(0);
    }
    let tree_at = b.len();
    let old_tree = b[root..root + 16 * n].to_vec();
    b.extend_from_slice(&top);
    b.extend_from_slice(&old_tree);
    b.extend_from_slice(&new_nodes);
    write_u64(&mut b, t + 0x50, 0x5000_0000 | (tree_at as u64));
    write_u32(&mut b, t + 0x58, total as u32);
    write_u32(&mut b, t + 0x5C, total as u32);
    write_u32(&mut b, c + 0x84, (nv + verts_count) as u32);
    write_u32(&mut b, c + 0xD0, (nv + verts_count) as u32);
    write_u32(&mut b, c + 0xD4, (npoly + polys_count) as u32);

    let pad = (0x10000 - (b.len() % 0x10000)) % 0x10000;
    b.resize(b.len() + pad, 0);
    let pm = pt_off(&b, 0x08);
    write_u32(&mut b, pm + 8, 1);
    Ok(b)
}

fn octa_encode(n: [f64; 3]) -> u32 {
    let l1 = (n[0].abs() + n[1].abs() + n[2].abs()).max(1e-12);
    let (x, y, z) = (n[0] / l1, n[1] / l1, n[2] / l1);
    let (ox, oy) = if z < 0.0 {
        (
            (1.0 - y.abs()) * if x >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - x.abs()) * if y >= 0.0 { 1.0 } else { -1.0 },
        )
    } else {
        (x, y)
    };
    let qx = (((ox + 1.0) * 0.5 * 1023.0).round_ties_even() as i32).clamp(0, 1023) as u32;
    let qy = (((oy + 1.0) * 0.5 * 1023.0).round_ties_even() as i32).clamp(0, 1023) as u32;
    qx | (qy << 10) | (1u32 << 31)
}

fn encode_position(xyz: [f64; 3], base: [f32; 3], step: [f32; 3]) -> Result<u64, String> {
    const LIM: [i64; 3] = [(1 << 24) - 1, (1 << 24) - 1, (1 << 16) - 1];
    let mut f = [0u64; 3];
    for k in 0..3 {
        let q = ((xyz[k] - f64::from(base[k])) / f64::from(step[k])).round_ties_even() as i64;
        if q < 0 || q > LIM[k] {
            return Err("position outside quantiser range".into());
        }
        f[k] = q as u64;
    }
    Ok((f[0] & 0xFF) | ((f[1] & 0xFF) << 8) | ((f[0] >> 8) << 16) | ((f[1] >> 8) << 32) | (f[2] << 48))
}

fn patch_empty_shop_drawable(data_in: &[u8], sys_len: usize, w0: u32, w1: u32) -> Result<Vec<u8>, String> {
    const AXES: [[usize; 3]; 3] = [[2, 1, 0], [2, 0, 1], [0, 1, 2]];
    const FRONT: [([usize; 4], [f64; 4]); 5] = [
        ([0, 1, 2, 3], [-2.482, -1.05, 0.001, 0.45]),
        ([25, 26, 27, 28], [1.07, 2.538, 0.001, 0.45]),
        ([45, 46, 47, 48], [-2.482, -2.23, 0.45, 2.75]),
        ([49, 50, 51, 52], [2.27, 2.535, 0.45, 2.75]),
        ([4, 5, 6, 7], [-2.482, 2.53, 2.75, 2.946]),
    ];
    const FRONT_Y: f64 = 0.012;

    if (w0 & 0x7FFF_FFF0) as usize != sys_len || (w1 & 0x7FFF_FFF0) as usize != data_in.len().saturating_sub(sys_len) {
        return Err("prefab_am_fakeint_tattoo_5m resource size mismatch".into());
    }
    let mut data = data_in.to_vec();
    let (bufs, by) = find_drawable_buffers(&data, sys_len).ok_or("prefab buffers not found")?;
    let geo: Vec<(usize, usize)> = find_drawable_geometries(&data, sys_len, &bufs, &by).into_iter().collect();

    for (k, &(vi, ii)) in geo.iter().enumerate() {
        let v = &bufs[vi];
        let x = &bufs[ii];
        let nv = v.nv;
        if nv == 0 || 0x80 + nv * 8 > v.size {
            return Err("invalid prefab vertex buffer".into());
        }
        let base = [at_f32(&data, v.from + 0x60), at_f32(&data, v.from + 0x64), at_f32(&data, v.from + 0x68)];
        let step = [at_f32(&data, v.from + 0x70), at_f32(&data, v.from + 0x74), at_f32(&data, v.from + 0x78)];
        let mode = at_u32(&data, v.from + 0x6C) as usize;
        let axis = AXES[if mode < 2 { mode } else { 2 }];
        let mut pts = vec![[0.0f32; 3]; nv];
        for (i, pt) in pts.iter_mut().enumerate() {
            let q = at_u64(&data, v.from + 0x80 + i * 8);
            let raw = [
                (((q >> 16) & 0xFFFF) << 8 | (q & 0xFF)) as f64,
                (((q >> 32) & 0xFFFF) << 8 | ((q >> 8) & 0xFF)) as f64,
                (q >> 48) as f64,
            ];
            for ax in 0..3 {
                pt[axis[ax]] = (raw[ax] * f64::from(step[ax]) + f64::from(base[ax])) as f32;
            }
        }

        let meshlets = at_u16(&data, x.from) as usize;
        let nt = at_u32(&data, x.from + 4) as usize;
        let nr = at_u32(&data, x.from + 8) as usize;
        let tris_off = x.from + 0x0C + 16 * meshlets;
        let remap_off = tris_off + 4 * nt;
        if remap_off + 2 * nr > x.from + x.size {
            return Err("invalid prefab meshlet buffer".into());
        }
        let mut starts = Vec::with_capacity(meshlets);
        let mut wrap = 0usize;
        let mut last = 0usize;
        for m in 0..meshlets {
            let s = at_u16(&data, x.from + 0x0C + 16 * m + 4) as usize;
            if s < last {
                wrap += 0x10000;
            }
            last = s;
            starts.push(s + wrap);
        }

        for t in 0..nt {
            let w = at_u32(&data, tris_off + 4 * t);
            let ml = (w >> 21) as usize;
            let mut tv = [[0.0f32; 3]; 3];
            for (c, dst) in tv.iter_mut().enumerate() {
                let r = starts[ml] + ((w >> (7 * c)) & 127) as usize;
                let idx = at_u16(&data, remap_off + 2 * r) as usize;
                *dst = pts[idx];
            }
            let keep = if matches!(k, 1..=3) {
                true
            } else {
                let lo = [
                    tv[0][0].min(tv[1][0]).min(tv[2][0]),
                    tv[0][1].min(tv[1][1]).min(tv[2][1]),
                    tv[0][2].min(tv[1][2]).min(tv[2][2]),
                ];
                let hi = [
                    tv[0][0].max(tv[1][0]).max(tv[2][0]),
                    tv[0][1].max(tv[1][1]).max(tv[2][1]),
                    tv[0][2].max(tv[1][2]).max(tv[2][2]),
                ];
                let wall = (lo[0] < -2.36 && hi[0] < -2.36) || lo[0] > 2.42 || lo[1] > 7.0 || hi[1] < 0.1;
                let cornice = lo[2] > 2.85 && (wall || (hi[0] - lo[0] > 4.8) || (hi[1] - lo[1] > 6.8));
                if k == 7 {
                    cornice
                } else if k == 10 {
                    let sz = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
                    let flat = |ax: usize| sz[ax] < 0.025;
                    let eq = |ax: usize, at_v: f32| flat(ax) && (lo[ax] - at_v).abs() < 0.02;
                    let shell = ((eq(2, 0.0) || eq(2, 2.95)) && sz[0].max(sz[1]) > 1.0)
                        || ((eq(0, -2.48) || eq(0, 2.53)) && sz[1].max(sz[2]) > 1.0)
                        || ((eq(1, 0.0) || eq(1, 7.12)) && sz[0].max(sz[2]) > 1.0);
                    shell || cornice
                } else {
                    false
                }
            };
            if !keep {
                write_u32(&mut data, tris_off + 4 * t, (w >> 21) << 21);
            }
        }
    }

    // close_front on geometry 2 (WALLS)
    let walls = &bufs[geo.get(2).ok_or("prefab missing walls geometry")?.0];
    let mode = at_u32(&data, walls.from + 0x6C);
    if walls.nv != 53 || mode != 2 {
        return Err(format!("unexpected prefab walls layout (nv={}, mode={mode})", walls.nv));
    }
    let base = [at_f32(&data, walls.from + 0x60), at_f32(&data, walls.from + 0x64), at_f32(&data, walls.from + 0x68)];
    let step = [at_f32(&data, walls.from + 0x70), at_f32(&data, walls.from + 0x74), at_f32(&data, walls.from + 0x78)];
    let s1 = walls.streams.get(&1).ok_or("missing walls stream 1")?.0;
    let s2 = walls.streams.get(&2).ok_or("missing walls stream 2")?.0;
    let s3 = walls.streams.get(&3).ok_or("missing walls stream 3")?.0;
    let s4 = walls.streams.get(&4).ok_or("missing walls stream 4")?.0;
    let s12 = walls.streams.get(&12).ok_or("missing walls stream 12")?.0;
    let up = octa_encode([0.0, 1.0, 0.0]);
    let mut ref_c1 = [0u8; 4];
    let mut ref_c12 = [0u8; 4];
    ref_c1.copy_from_slice(&data[walls.from + s1 + 4 * 33..walls.from + s1 + 4 * 33 + 4]);
    ref_c12.copy_from_slice(&data[walls.from + s12 + 4 * 33..walls.from + s12 + 4 * 33 + 4]);

    for (corners, [x0, x1, z0, z1]) in FRONT {
        let xz = [(x0, z0), (x0, z1), (x1, z1), (x1, z0)];
        for (v, (x, z)) in corners.into_iter().zip(xz) {
            let q = encode_position([x, FRONT_Y, z], base, step)?;
            write_u64(&mut data, walls.from + 128 + 8 * v, q);
            write_u32(&mut data, walls.from + s2 + 4 * v, up);
            write_f32(&mut data, walls.from + s3 + 8 * v, x as f32);
            write_f32(&mut data, walls.from + s3 + 8 * v + 4, (1.974 - z) as f32);
            write_i16(&mut data, walls.from + s4 + 4 * v, 5700);
            write_i16(&mut data, walls.from + s4 + 4 * v + 2, 6200);
            data[walls.from + s1 + 4 * v..walls.from + s1 + 4 * v + 4].copy_from_slice(&ref_c1);
            data[walls.from + s12 + 4 * v..walls.from + s12 + 4 * v + 4].copy_from_slice(&ref_c12);
        }
    }

    let ver = 0x1F00 | ((w0 & 15) << 4) | (w1 & 15);
    let mut out = Vec::with_capacity(16 + data.len());
    out.extend_from_slice(b"RSC8");
    out.extend_from_slice(&ver.to_le_bytes());
    out.extend_from_slice(&w0.to_le_bytes());
    out.extend_from_slice(&w1.to_le_bytes());
    out.extend_from_slice(&data);
    Ok(out)
}

/// Builds the 4 open-doorway/room collision patches (`kapi_ac.py`: `sn_44_0.zbn`, `sn_44_2.zbn`,
/// `sb_40_11.zbn`, `sb_40_16.zbn`) and the emptied tattoo-shop interior drawable (`oda_bosalt.py`:
/// `prefab_am_fakeint_tattoo_5m.zdr`) directly from the player's own `levels.rpf`.
pub fn build_shop_patches(game_dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut exe = RpfExe::open(game_dir)?;
    let levels = RpfArchive::open_file(&game_dir.join("levels.rpf"), &mut exe)?;
    let mut out = Vec::with_capacity(5);

    let pack_zbn = |b: &[u8], w0: u32, w1: u32| -> Vec<u8> {
        let new_w0 = (b.len() as u32) | (w0 & 15);
        let ver = 0x1F00 | ((new_w0 & 15) << 4) | (w1 & 15);
        let mut rsc = Vec::with_capacity(16 + b.len());
        rsc.extend_from_slice(b"RSC8");
        rsc.extend_from_slice(&ver.to_le_bytes());
        rsc.extend_from_slice(&new_w0.to_le_bytes());
        rsc.extend_from_slice(&w1.to_le_bytes());
        rsc.extend_from_slice(b);
        rsc
    };

    // Suburbs North studio: sn_44_0 (doorway) + sn_44_2 (room)
    {
        let sn = levels.sub_named("levels/americas/map/environment/island_01/city/suburbs_north/sn_merged", &mut exe)?;
        let (old0, p0) = sn.read_entry_full(mm3_64("sn_44_0"), 6, &mut exe)?;
        if old0.len() != (p0.w0 & 0x7FFF_FFF0) as usize {
            return Err("sn_44_0 virtual size mismatch".into());
        }
        let b0 = flatten_doorway(&old0, 5, 11, [-1220.00, 683.65, 4.54])?;
        out.push(("sn_44_0.zbn".to_string(), pack_zbn(&b0, p0.w0, p0.w1)));

        let (old2, p2) = sn.read_entry_full(mm3_64("sn_44_2"), 6, &mut exe)?;
        if old2.len() != (p2.w0 & 0x7FFF_FFF0) as usize {
            return Err("sn_44_2 virtual size mismatch".into());
        }
        let b2 = add_shop_room(&old2, &old2, 0, 1515, [-1220.1, 683.8, 3.3], [0.645, -0.764], [2.45, 7.1, 2.95])?;
        out.push(("sn_44_2.zbn".to_string(), pack_zbn(&b2, p2.w0, p2.w1)));
    }

    // South Beach studio: sb_40_11 (doorway) + sb_40_16 (room)
    {
        let sb2 = levels.sub_named("levels/americas/map/environment/island_01/city/sb2/sb2_merged", &mut exe)?;
        let (old11, p11) = sb2.read_entry_full(mm3_64("sb_40_11"), 6, &mut exe)?;
        if old11.len() != (p11.w0 & 0x7FFF_FFF0) as usize {
            return Err("sb_40_11 virtual size mismatch".into());
        }
        let b11 = flatten_doorway(&old11, 1, 1093, [1983.02, -150.62, 3.38])?;
        out.push(("sb_40_11.zbn".to_string(), pack_zbn(&b11, p11.w0, p11.w1)));

        let (old16, p16) = sb2.read_entry_full(mm3_64("sb_40_16"), 6, &mut exe)?;
        if old16.len() != (p16.w0 & 0x7FFF_FFF0) as usize {
            return Err("sb_40_16 virtual size mismatch".into());
        }
        let b16 = add_shop_room(&old16, &old16, 1, 69, [1981.055, -150.59, 1.83], [0.0, -1.0], [4.995, 8.6, 3.2])?;
        out.push(("sb_40_16.zbn".to_string(), pack_zbn(&b16, p16.w0, p16.w1)));
    }

    // Emptied tattoo shop fake interior prefab
    {
        let fake = levels.sub_named("levels/americas/props/building/am_fake_int", &mut exe)?;
        let (raw, pf) = fake.read_entry_full(mm3_64("prefab_am_fakeint_tattoo_5m"), 2, &mut exe)?;
        let patched = patch_empty_shop_drawable(&raw, pf.sys as usize, pf.w0, pf.w1)?;
        out.push(("prefab_am_fakeint_tattoo_5m.zdr".to_string(), patched));
    }

    Ok(out)
}

// ----------------------------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iris_bc7::{zlib_fixed, zlib_store};

    fn make_png(w: u32, h: u32, color_type: u8, plte: Option<&[[u8; 3]]>, trns: Option<&[u8]>, scanlines: &[u8]) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let push_chunk = |out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]| {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let mut buf = Vec::with_capacity(4 + payload.len());
            buf.extend_from_slice(tag);
            buf.extend_from_slice(payload);
            out.extend_from_slice(&crc32(&buf).to_be_bytes());
        };
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
        push_chunk(&mut out, b"IHDR", &ihdr);
        if let Some(p) = plte {
            let mut raw = Vec::with_capacity(p.len() * 3);
            for rgb in p {
                raw.extend_from_slice(rgb);
            }
            push_chunk(&mut out, b"PLTE", &raw);
        }
        if let Some(t) = trns {
            push_chunk(&mut out, b"tRNS", t);
        }
        let z = zlib_fixed(scanlines).unwrap_or_else(|| zlib_store(scanlines));
        push_chunk(&mut out, b"IDAT", &z);
        push_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32(b""), 0x0000_0000);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
    }

    #[test]
    fn joaat_and_mm3_64_match_known_values() {
        assert_eq!(joaat("player_zero"), joaat("PLAYER_ZERO"));
        assert_eq!(joaat("a"), 0xCA2E_9442);
        // Exact cross-language parity with rpf9.py::name64
        assert_eq!(mm3_64(""), 0x0000_0000_0000_0000);
        assert_eq!(mm3_64("a"), 0x8555_5565_f659_7889);
        assert_eq!(mm3_64("sn_44_0"), 0x8295_59c5_fc21_4b57);
        assert_eq!(mm3_64("sn_44_2"), 0x3fb5_a51e_1964_d8fc);
        assert_eq!(mm3_64("abcdefghijkl"), 0x8ef3_9bb1_e67a_e194);
        assert_eq!(mm3_64("packs/base/models/metapeds_hand"), 0x349c_9e73_28f8_7e97);
        assert_eq!(mm3_64("PACKS/BASE/MODELS/METAPEDS_HAND"), 0x349c_9e73_28f8_7e97);
        assert_eq!(mm3_64("prefab_am_fakeint_tattoo_5m"), 0x621c_6c4a_f5bd_6f37);
    }

    #[test]
    fn inflate_zlib_and_raw_roundtrip_stored_and_fixed() {
        let mut data = Vec::new();
        for i in 0..4096usize {
            data.push(((i * 7 + (i >> 4)) & 0xFF) as u8);
        }
        let stored = zlib_store(&data);
        assert_eq!(inflate_zlib(&stored).unwrap(), data);
        assert_eq!(inflate_raw(&stored[2..stored.len() - 4]).unwrap(), data);

        let repeated: Vec<u8> = b"Nosee Ink tattoo surface rasterizer! ".iter().copied().cycle().take(8192).collect();
        let compressed = zlib_fixed(&repeated).expect("should compress");
        assert!(compressed.len() < repeated.len());
        assert_eq!(inflate_zlib(&compressed).unwrap(), repeated);
        assert_eq!(inflate_raw(&compressed[2..compressed.len() - 4]).unwrap(), repeated);

        assert!(inflate_zlib(&[]).is_none());
        assert!(inflate_zlib(&[0x00, 0x00]).is_none());
    }

    #[test]
    fn png_decodes_all_five_color_types_and_all_five_filters() {
        // 1. RGBA8 (4x5) using filters 0, 1, 2, 3, 4 on rows 0..5
        let (w, h) = (4u32, 5u32);
        let mut expected = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = (y * w as usize + x) * 4;
                expected[p] = ((x * 50 + y * 20) & 255) as u8;
                expected[p + 1] = ((x * 30 + y * 45 + 10) & 255) as u8;
                expected[p + 2] = ((200usize.wrapping_sub(x * 25 + y * 15)) & 255) as u8;
                expected[p + 3] = if x == 0 && y == 0 { 128 } else { 255 };
            }
        }
        let row_bytes = (w * 4) as usize;
        let mut raw = Vec::new();
        for y in 0..h as usize {
            let ftype = (y % 5) as u8;
            raw.push(ftype);
            let cur = &expected[y * row_bytes..(y + 1) * row_bytes];
            let prev = if y > 0 { &expected[(y - 1) * row_bytes..y * row_bytes] } else { &[0u8; 16][..] };
            for x in 0..row_bytes {
                let a = if x >= 4 { cur[x - 4] } else { 0 };
                let b = prev[x];
                let c = if x >= 4 { prev[x - 4] } else { 0 };
                let pred = match ftype {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) >> 1) as u8,
                    _ => paeth(a, b, c),
                };
                raw.push(cur[x].wrapping_sub(pred));
            }
        }
        let png = make_png(w, h, 6, None, None, &raw);
        let (dw, dh, drgba) = decode_png(&png).expect("RGBA8 PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(drgba, expected);
        assert_eq!(decode_image_rgba(&png), Some((w, h, expected)));

        // 2. Gray8 (2x1)
        let png_g = make_png(2, 1, 0, None, None, &[0, 40, 200]);
        assert_eq!(decode_png(&png_g), Some((2, 1, vec![40, 40, 40, 255, 200, 200, 200, 255])));

        // 3. Gray+Alpha (2x1)
        let png_ga = make_png(2, 1, 4, None, None, &[0, 80, 128, 250, 0]);
        assert_eq!(decode_png(&png_ga), Some((2, 1, vec![80, 80, 80, 128, 250, 250, 250, 0])));

        // 4. RGB8 (2x1)
        let png_rgb = make_png(2, 1, 2, None, None, &[0, 10, 20, 30, 200, 150, 100]);
        assert_eq!(decode_png(&png_rgb), Some((2, 1, vec![10, 20, 30, 255, 200, 150, 100, 255])));

        // 5. Indexed + PLTE + tRNS (3x1)
        let pal = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
        let png_idx = make_png(3, 1, 3, Some(&pal), Some(&[0, 128]), &[0, 0, 1, 2]);
        assert_eq!(
            decode_png(&png_idx),
            Some((3, 1, vec![255, 0, 0, 0, 0, 255, 0, 128, 0, 0, 255, 255]))
        );
    }

    #[test]
    fn bmp_and_tga_decode_to_rgba8() {
        // 2x2 24-bit bottom-up BMP
        let mut bmp = vec![0u8; 54 + 16]; // row stride = (6 + 3) & !3 = 8 bytes * 2 rows = 16
        bmp[0..2].copy_from_slice(b"BM");
        write_u32(&mut bmp, 2, 70);
        write_u32(&mut bmp, 10, 54);
        write_u32(&mut bmp, 14, 40);
        write_u32(&mut bmp, 18, 2);
        write_u32(&mut bmp, 22, 2);
        write_u16(&mut bmp, 26, 1);
        write_u16(&mut bmp, 28, 24);
        // Bottom row (y=1): blue, green
        bmp[54..60].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        // Top row (y=0): red, white
        bmp[62..68].copy_from_slice(&[0, 0, 255, 255, 255, 255]);
        let (bw, bh, brgba) = decode_image_rgba(&bmp).expect("24-bit BMP");
        assert_eq!((bw, bh), (2, 2));
        assert_eq!(brgba, vec![255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255]);

        // 2x1 32-bit top-down TGA
        let mut tga = vec![0u8; 18 + 8];
        tga[2] = 2;
        write_u16(&mut tga, 12, 2);
        write_u16(&mut tga, 14, 1);
        tga[16] = 32;
        tga[17] = 0x20; // top-down
        tga[18..26].copy_from_slice(&[10, 20, 30, 128, 40, 50, 60, 255]);
        let (tw, th, trgba) = decode_image_rgba(&tga).expect("32-bit TGA");
        assert_eq!((tw, th), (2, 1));
        assert_eq!(trgba, vec![30, 20, 10, 128, 60, 50, 40, 255]);
    }

    #[test]
    fn bc1_bc3_bc7_decode_expected_pixels() {
        // BC1 4-color mode: c0 = pure red (0xF800), c1 = pure blue (0x001F), c0 > c1
        let bc1_blk = [0x00, 0xF8, 0x1F, 0x00, 0xE4, 0x00, 0x00, 0x00]; // indices 0,1,2,3 then 0s
        let mut out = [[0u8; 4]; 16];
        bc1_decode_block(&bc1_blk, &mut out, false);
        assert_eq!(out[0], [255, 0, 0, 255]);
        assert_eq!(out[1], [0, 0, 255, 255]);
        assert_eq!(out[2], [170, 0, 85, 255]);
        assert_eq!(out[3], [85, 0, 170, 255]);

        // BC1 3-color punchthrough alpha: c0 <= c1 -> index 3 is transparent black
        let bc1_alpha = [0x1F, 0x00, 0x00, 0xF8, 0xE4, 0x00, 0x00, 0x00];
        bc1_decode_block(&bc1_alpha, &mut out, false);
        assert_eq!(out[3], [0, 0, 0, 0]);

        // BC3 alpha interpolation: a0 = 200, a1 = 60, pixel 0 -> index 0 (200), pixel 1 -> index 1 (60)
        let mut bc3_blk = [0u8; 16];
        bc3_blk[0] = 200;
        bc3_blk[1] = 60;
        bc3_blk[2] = 0b00_001_000; // px0 = 0, px1 = 1
        bc3_blk[8..16].copy_from_slice(&bc1_blk);
        bc3_decode_block(&bc3_blk, &mut out);
        assert_eq!(out[0], [255, 0, 0, 200]);
        assert_eq!(out[1], [0, 0, 255, 60]);

        // BC7 Mode 6 (single subset, 7-bit RGBA + unique p-bit, 4-bit indices):
        // Construct solid colour endpoint e0 = (255, 128, 0, 255), e1 = (255, 128, 0, 255), all indices 0.
        let mut bc7_blk = [0u8; 16];
        let mut bitpos = 0usize;
        let mut put = |val: u32, nb: usize| {
            for i in 0..nb {
                if ((val >> i) & 1) != 0 {
                    bc7_blk[bitpos >> 3] |= 1u8 << (bitpos & 7);
                }
                bitpos += 1;
            }
        };
        put(1 << 6, 7); // mode 6
        // R0, R1 = 127 (with p=1 -> 255)
        put(127, 7); put(127, 7);
        // G0, G1 = 64 (with p=0 -> 128)
        put(64, 7); put(64, 7);
        // B0, B1 = 0
        put(0, 7); put(0, 7);
        // A0, A1 = 127
        put(127, 7); put(127, 7);
        // p0, p1 = 1, 1 -> R=255, G=129, B=1, A=255
        put(1, 1); put(1, 1);
        bc7_decode_block(&bc7_blk, &mut out);
        for px in &out {
            assert_eq!(*px, [255, 129, 1, 255]);
        }

        // Invalid mode byte (0x00) yields zeroes
        bc7_decode_block(&[0u8; 16], &mut out);
        assert_eq!(out[0], [0, 0, 0, 0]);
    }

    #[test]
    fn resolve_recipe_auto_boxes_and_detects_dark_black_ink() {
        let mut px = vec![[0u8; 4]; 100 * 100];
        for y in 20..60 {
            for x in 10..90 {
                px[y * 100 + x] = [0, 128, 0, 255];
            }
        }
        let r = TattooRecipe { ink: [0x0120_1000, 0, 0], ..Default::default() };
        let resolved = resolve_recipe(&r, 100, 100, &px);
        assert_eq!(resolved.black, 1, "dark achromatic single-ink should promote to black=1");
        assert!(resolved.box_uv[0] > 0.05 && resolved.box_uv[0] <= 0.10);
        assert!(resolved.box_uv[2] >= 0.90 && resolved.box_uv[2] < 0.95);
        assert!(resolved.box_uv[1] > 0.15 && resolved.box_uv[1] <= 0.20);
        assert!(resolved.box_uv[3] >= 0.60 && resolved.box_uv[3] < 0.65);
    }

    #[test]
    fn ttpf_index_reads_synthetic_bc3_pool_and_bakes_tattoo_and_thumb() {
        // Build a synthetic 64x64 BC3 (format 77, tiling=1 -> 1 tile = 4096 bytes) .ttpf pool
        let key = 0x1122_3344_5566_7788u64;
        let mut tile = vec![0u8; 4096];
        // Every 4x4 block: alpha=255, red=255, green=0, blue=0 (BC1 c0=0xF800, c1=0x0000, idx=0)
        for blk in tile.as_chunks_mut::<16>().0 {
            blk[0] = 255;
            blk[1] = 255;
            blk[8] = 0x00;
            blk[9] = 0xF8;
        }
        let z = zlib_fixed(&tile).unwrap_or_else(|| zlib_store(&tile));
        let pad = (256 - (z.len() % 256)) % 256;
        // 3 parts: [0]=ETPF header offset, [1]=chunk 0 (page 1), [2]=sentinel (page 2)
        let etpf_off = 256usize;
        let chunk_off = etpf_off + 4096;
        let end_off = chunk_off + z.len() + pad;
        let mut pool = vec![0u8; end_off];
        pool[0..4].copy_from_slice(b"RDS5");
        write_u32(&mut pool, 4, 3);
        let p0 = (etpf_off / 256) as u64;
        let p1 = ((chunk_off / 256) as u64) | (8u64 << 26) | (1u64 << 30) | ((pad as u64) << 52);
        let p2 = ((end_off / 256) as u64) | (8u64 << 26) | (2u64 << 30) | ((pad as u64) << 52);
        write_u64(&mut pool, 16, p0);
        write_u64(&mut pool, 24, p1);
        write_u64(&mut pool, 32, p2);
        pool[etpf_off..etpf_off + 4].copy_from_slice(b"ETPF");
        write_u32(&mut pool, etpf_off + 4, 634);
        write_u32(&mut pool, etpf_off + 8, 1);
        // d[0]: (64-1) | ((64-1) << 14); d[1]: (77 << 3) | (1 << 24); d[2]: page 1
        write_u32(&mut pool, etpf_off + 16, 63 | (63 << 14));
        write_u32(&mut pool, etpf_off + 20, (77 << 3) | (1 << 24));
        write_u32(&mut pool, etpf_off + 24, 1);
        write_u32(&mut pool, etpf_off + 28, 0);
        write_u64(&mut pool, etpf_off + 32, key);
        pool[chunk_off..chunk_off + z.len()].copy_from_slice(&z);

        let dir = std::env::temp_dir().join(format!("vw_ttpf_test_{}", std::process::id()));
        let peds = dir.join("data").join("ttdb").join("peds");
        std::fs::create_dir_all(&peds).unwrap();
        let file = peds.join("test_pool.ttpf");
        std::fs::write(&file, &pool).unwrap();

        let idx = TtpfIndex::open(&dir);
        assert!(!idx.is_empty());
        assert_eq!(idx.len(), 1);
        assert!(idx.has(key));
        let (w, h, px) = idx.read_rgba(key).expect("decode synthetic BC3 ttpf");
        assert_eq!((w, h), (64, 64));
        assert_eq!(px[0], [255, 0, 0, 255]);

        let (black, dye, ratio) = idx.make_tattoo(key, &TattooRecipe::default(), 64, 4).expect("make_tattoo");
        assert_eq!(black.len(), 64 * 64);
        assert_eq!(dye.len(), 64 * 64);
        assert!((ratio - 1.0).abs() < 0.05);
        assert_eq!(dye[32 * 64 + 32][0], 255);
        assert_eq!(dye[32 * 64 + 32][3], 255);

        let (thumb, tratio) = idx.make_thumb(key, &TattooRecipe::default(), 32).expect("make_thumb");
        assert_eq!(thumb.len(), 32 * 32 * 4);
        assert!((tratio - 1.0).abs() < 0.05);
        assert_eq!(thumb[(16 * 32 + 16) * 4], 255);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn real_game_rpf9_body_uv_shop_patches_and_ttpf() {
        let game = Path::new("/mnt/game/Games/Goose");
        if !game.join("game_scarlett_master.exe").exists() {
            return;
        }
        let body = build_body_uv_bin(game).expect("build_body_uv_bin");
        assert!(body.len() > 100_000, "NINK bin too small: {}", body.len());
        let pair = crate::freeform_tattoo::Mesh::load_pair(&body).expect("Mesh::load_pair on real NINK");
        for (i, m) in pair.iter().enumerate() {
            let sp = m.start_spot().expect("start_spot");
            let w = m.where_is(&sp);
            assert!(matches!(w, "Chest" | "Stomach"), "lead {i} start_spot landed on {w}");
            assert_eq!(m.parts_spots().len(), crate::freeform_tattoo::PART_COUNT);
            assert!(!m.regions().is_empty());
        }
        eprintln!("NINK body_uv_bin len={} crc32={:08x}", body.len(), crc32(&body));

        let patches = build_shop_patches(game).expect("build_shop_patches");
        assert_eq!(patches.len(), 5);
        for (name, bytes) in &patches {
            assert_eq!(&bytes[0..4], b"RSC8", "{name} missing RSC8 magic");
            eprintln!("shop patch {name}: len={} crc32={:08x}", bytes.len(), crc32(bytes));
        }

        let idx = TtpfIndex::open(game);
        assert!(!idx.is_empty(), "real game should have .ttpf entries");
        eprintln!("TtpfIndex entries={}", idx.len());
    }
}
