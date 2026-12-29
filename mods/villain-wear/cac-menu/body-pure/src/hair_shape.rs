//! Hair Shape (strand grooming), the pure part: strand geometry shaping (Length, Ends Curl, Curl Start,
//! Volume, Wave Height, Wave Length, Stiffness), piece role classifier, shared UI/runtime state,
//! config parsing, and per-character/per-hairstyle persistence.
//!
//! Groom layout and strand shaping maths ported from Hair Studio (MIT, Copyright (c) 2026 Askelad7d,
//! <https://github.com/Heliumrich/hair-studio>, `src/groom.hpp`).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{LazyLock, Mutex, MutexGuard};

/// System-page magic at `sys + 0x1C` (`groom::kTag`).
pub const GROOM_TAG: u32 = 0x7D8F_3DB3;
/// Absent section sentinel in a strand graphics page (`groom::kNone`).
pub const SECTION_NONE: u32 = 0xFFFF_FFFF;
/// Bytes snapshotted from the start of a `.zsm` system page (`sys0`).
pub const SYS_SNAPSHOT_LEN: usize = 0x140;
/// Minimum header size of a strand graphics page (`gfx`).
pub const GFX_HEADER_LEN: usize = 0xC0;
/// Maximum graphics page span accepted (64 MiB safety cap).
pub const MAX_GFX_BYTES: usize = 64 << 20;

/// Hair shaping parameters (same units & defaults as Hair Studio `groom::Params`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// Length multiplier (`0.30..=2.00`, default `1.0`).
    pub length: f32,
    /// Ends curl / flip angle in degrees (`-240.0..=240.0`, default `0.0`).
    pub curl: f32,
    /// Fraction along strand where curl begins (`0.0..=0.90`, default `0.60`).
    pub curl_start: f32,
    /// Radial volume offset in metres (`-0.015..=0.040`, i.e. `-15..+40 mm`, default `0.0`).
    pub volume: f32,
    /// Wave amplitude in metres (`0.0..=0.025`, i.e. `0..25 mm`, default `0.0`).
    pub wave: f32,
    /// Wave period in metres (`0.020..=0.200`, i.e. `20..200 mm`, default `0.060`).
    pub wave_len: f32,
    /// Compliance/bend divisor (`0.1..=10.0`, default `1.0`).
    pub stiffness: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            length: 1.0,
            curl: 0.0,
            curl_start: 0.60,
            volume: 0.0,
            wave: 0.0,
            wave_len: 0.060,
            stiffness: 1.0,
        }
    }
}

impl Params {
    /// True when any geometric shaping slider differs from neutral.
    pub fn shapes(&self) -> bool {
        (self.length - 1.0).abs() > 1e-4
            || self.curl.abs() > 1e-3
            || self.volume.abs() > 1e-5
            || self.wave.abs() > 1e-5
    }

    /// True when any slider (geometry or stiffness) differs from neutral.
    pub fn any(&self) -> bool {
        self.shapes() || (self.stiffness - 1.0).abs() > 1e-4
    }

    /// Clamps every parameter to safe finite bounds.
    pub fn clamped(mut self) -> Self {
        let fix = |v: f32, lo: f32, hi: f32, def: f32| if v.is_finite() { v.clamp(lo, hi) } else { def };
        self.length = fix(self.length, 0.30, 2.00, 1.0);
        self.curl = fix(self.curl, -240.0, 240.0, 0.0);
        self.curl_start = fix(self.curl_start, 0.0, 0.90, 0.60);
        self.volume = fix(self.volume, -0.015, 0.040, 0.0);
        self.wave = fix(self.wave, 0.0, 0.025, 0.0);
        self.wave_len = fix(self.wave_len, 0.020, 0.200, 0.060);
        self.stiffness = fix(self.stiffness, 0.10, 10.0, 1.0);
        self
    }

    pub fn get(&self, idx: usize) -> f32 {
        match idx {
            0 => self.length,
            1 => self.curl,
            2 => self.curl_start,
            3 => self.volume,
            4 => self.wave,
            5 => self.wave_len,
            6 => self.stiffness,
            _ => 0.0,
        }
    }

    pub fn set(&mut self, idx: usize, val: f32) {
        if !val.is_finite() {
            return;
        }
        let c = CTLS.get(idx);
        let v = c.map_or(val, |k| val.clamp(k.lo, k.hi));
        match idx {
            0 => self.length = v,
            1 => self.curl = v,
            2 => self.curl_start = v,
            3 => self.volume = v,
            4 => self.wave = v,
            5 => self.wave_len = v,
            6 => self.stiffness = v,
            _ => {}
        }
    }

    pub fn reset_ctl(&mut self, idx: usize) {
        if let Some(c) = CTLS.get(idx) {
            self.set(idx, c.def);
        }
    }
}

/// Slider metadata for the 7 Hair Shape controls.
#[derive(Clone, Copy, Debug)]
pub struct Ctl {
    pub label: &'static str,
    pub lo: f32,
    pub hi: f32,
    pub def: f32,
    pub step: f32,
}

pub const CTLS: [Ctl; 7] = [
    Ctl { label: "Length", lo: 0.30, hi: 2.00, def: 1.00, step: 0.05 },
    Ctl { label: "Ends curl", lo: -240.0, hi: 240.0, def: 0.0, step: 10.0 },
    Ctl { label: "Curl start", lo: 0.00, hi: 0.90, def: 0.60, step: 0.05 },
    Ctl { label: "Volume", lo: -0.015, hi: 0.040, def: 0.0, step: 0.001 },
    Ctl { label: "Wave height", lo: 0.000, hi: 0.025, def: 0.0, step: 0.001 },
    Ctl { label: "Wave length", lo: 0.020, hi: 0.200, def: 0.060, step: 0.005 },
    Ctl { label: "Stiffness", lo: 0.10, hi: 10.0, def: 1.0, step: 0.10 },
];

/// Formats one control's value for UI readout.
pub fn format_value(idx: usize, val: f32) -> String {
    match idx {
        0 => format!("{:.0}%", val * 100.0),
        1 => {
            let d = val.round() as i32;
            if d == 0 {
                "0 deg".to_string()
            } else {
                format!("{d:+} deg")
            }
        }
        2 => format!("{:.0}%", val * 100.0),
        3 => {
            let mm = (val * 1000.0).round() as i32;
            if mm == 0 {
                "0 mm".to_string()
            } else {
                format!("{mm:+} mm")
            }
        }
        4 => format!("{:.0} mm", val * 1000.0),
        5 => format!("{:.0} mm", val * 1000.0),
        6 => format!("{val:.1}x"),
        _ => format!("{val:.2}"),
    }
}

/// Piece role classification (`groom::Role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Free,
    Tied,
    Short,
}

// ------------------------------------------------------------------------------------------ IEEE-754 f16 (RNE)

#[inline]
pub fn f16_to_f32(h: u16) -> f32 {
    let s = u32::from(h & 0x8000) << 16;
    let mut e = u32::from((h >> 10) & 31);
    let mut m = u32::from(h & 1023);
    let o = if e == 0 {
        if m == 0 {
            s
        } else {
            e = 113;
            while (m & 1024) == 0 {
                m <<= 1;
                e -= 1;
            }
            s | (e << 23) | ((m & 1023) << 13)
        }
    } else if e == 31 {
        s | 0x7F80_0000 | (m << 13)
    } else {
        s | ((e + 112) << 23) | (m << 13)
    };
    f32::from_bits(o)
}

/// Round-to-nearest-even `f32 -> f16`, clamping finite overflow to `0x7BFF` (safe for GPU buffers).
#[inline]
pub fn f32_to_f16(f: f32) -> u16 {
    let x = f.to_bits();
    let s = ((x >> 16) & 0x8000) as u16;
    let e = ((x >> 23) & 255) as i32;
    let mut m = x & 0x007F_FFFF;
    if e == 255 {
        return s | 0x7BFF;
    }
    let n = e - 112;
    if n >= 31 {
        return s | 0x7BFF;
    }
    if n <= 0 {
        if n < -10 {
            return s;
        }
        m |= 0x0080_0000;
        let sh = (14 - n) as u32;
        let half = 1u32 << (sh - 1);
        let rem = m & ((1u32 << sh) - 1);
        let mut r = m >> sh;
        if rem > half || (rem == half && (r & 1) != 0) {
            r += 1;
        }
        return s | (r as u16);
    }
    let mut r = ((n as u32) << 10) | (m >> 13);
    let rem = m & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (r & 1) != 0) {
        r += 1;
    }
    if r >= 0x7C00 {
        return s | 0x7BFF;
    }
    s | (r as u16)
}

// ------------------------------------------------------------------------------------------ graphics page view

#[inline]
fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

#[inline]
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[inline]
fn rd_f32(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Computes total bytes needed from a graphics-page header (`>= 0xC0` bytes) to cover all
/// read/written strand sections. Returns `0` if invalid or out of range.
pub fn need_bytes(hdr: &[u8]) -> usize {
    if hdr.len() < GFX_HEADER_LEN {
        return 0;
    }
    let s = rd_u16(hdr, 0x58) as usize;
    let t = rd_u16(hdr, 0x5A) as usize;
    let k = rd_u32(hdr, 0x5C) as usize;
    if s == 0 || k < 2 || k > 1024 {
        return 0;
    }
    let po = rd_u32(hdr, 0x44);
    if po == 0 || po == SECTION_NONE {
        return 0;
    }
    let Some(sk) = s.checked_mul(k) else { return 0 };
    let secs: [(usize, usize); 6] = [
        (0x30, s.saturating_mul(2)),
        (0x34, sk.saturating_mul(4)),
        (0x38, sk.saturating_mul(2)),
        (0x3C, s.saturating_mul(k - 1).saturating_mul(4)),
        (0x40, t.saturating_mul(6)),
        (0x44, sk.saturating_mul(8)),
    ];
    let mut n = GFX_HEADER_LEN;
    for (field, bytes) in secs {
        let o = rd_u32(hdr, field);
        if o != 0 && o != SECTION_NONE {
            let Some(end) = (o as usize).checked_add(bytes) else { return 0 };
            n = n.max(end);
        }
    }
    if n < MAX_GFX_BYTES { n } else { 0 }
}

/// Validated read-only view over a strand graphics page (`groom::View`).
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub data: &'a [u8],
    pub s: usize,
    pub t: usize,
    pub k: usize,
}

impl<'a> View<'a> {
    pub fn open(data: &'a [u8]) -> Option<Self> {
        if data.len() < GFX_HEADER_LEN {
            return None;
        }
        let s = rd_u16(data, 0x58) as usize;
        let t = rd_u16(data, 0x5A) as usize;
        let k = rd_u32(data, 0x5C) as usize;
        if s == 0 || k < 2 || k > 1024 {
            return None;
        }
        let v = Self { data, s, t, k };
        let sk = s.checked_mul(k)?;
        if !v.fits(0x44, sk.checked_mul(8)?) {
            return None;
        }
        if t > 0 && !v.fits(0x40, t.checked_mul(6)?) {
            return None;
        }
        Some(v)
    }

    #[inline]
    pub fn off(&self, field: usize) -> usize {
        let o = rd_u32(self.data, field);
        if o == SECTION_NONE { 0 } else { o as usize }
    }

    #[inline]
    pub fn fits(&self, field: usize, bytes: usize) -> bool {
        let o = self.off(field);
        o != 0 && o.checked_add(bytes).is_some_and(|e| e <= self.data.len())
    }

    /// Returns all modified section `(offset, byte_len)` spans written by `apply`.
    pub fn write_sections(&self) -> Vec<(usize, usize)> {
        let sk = self.s * self.k;
        let defs = [
            (0x34, sk * 4),
            (0x3C, self.s * (self.k - 1) * 4),
            (0x38, sk * 2),
            (0x30, self.s * 2),
            (0x44, sk * 8),
        ];
        let mut out = Vec::with_capacity(5);
        for (field, bytes) in defs {
            if self.fits(field, bytes) {
                out.push((self.off(field), bytes));
            }
        }
        out
    }
}

// ------------------------------------------------------------------------------------------ vector & strand math

#[inline]
fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
fn scale(a: [f64; 3], f: f64) -> [f64; 3] {
    [a[0] * f, a[1] * f, a[2] * f]
}
#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
#[inline]
fn vlen(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
#[inline]
fn smooth(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
#[inline]
fn outward(p: [f64; 3]) -> [f64; 3] {
    let n = p[0].hypot(p[1]);
    if n > 1e-4 { [p[0] / n, p[1] / n, 0.0] } else { [0.0, 1.0, 0.0] }
}

/// Reshapes one guide strand `pts[0..K]` in-place (`groom::shape_strand`).
pub fn shape_strand(pts: &mut [[f64; 3]], p: &Params) {
    let k = pts.len();
    if k < 2 {
        return;
    }
    let km1 = (k - 1) as f64;
    let mut s = vec![0.0f64; k];
    let mut d = vec![[0.0f64; 3]; k - 1];

    let compute_arc = |x: &[[f64; 3]], arc: &mut [f64]| {
        arc[0] = 0.0;
        for j in 1..x.len() {
            arc[j] = arc[j - 1] + vlen(sub(x[j], x[j - 1]));
        }
    };

    if p.length < 1.0 {
        compute_arc(pts, &mut s);
        let mut y = vec![[0.0f64; 3]; k];
        let mut i = 1usize;
        for j in 0..k {
            let t = s[j] * f64::from(p.length);
            while i < k - 1 && s[i] < t {
                i += 1;
            }
            let w = s[i] - s[i - 1];
            y[j] = if w > 0.0 {
                add(pts[i - 1], scale(sub(pts[i], pts[i - 1]), (t - s[i - 1]) / w))
            } else {
                pts[i]
            };
        }
        pts.copy_from_slice(&y);
    } else if p.length > 1.0 {
        let mut tot = 0.0;
        let mut wt = 0.0;
        let weight = |j: usize| smooth(((j as f64 + 0.5) / km1 - 0.3) / 0.4);
        for j in 0..k - 1 {
            d[j] = sub(pts[j + 1], pts[j]);
            let l = vlen(d[j]);
            tot += l;
            wt += l * weight(j);
        }
        let mult = (f64::from(p.length) - 1.0) * tot / wt.max(1e-9);
        for j in 0..k - 1 {
            d[j] = scale(d[j], 1.0 + mult * weight(j));
        }
        for j in 1..k {
            pts[j] = add(pts[j - 1], d[j - 1]);
        }
    }

    if p.volume != 0.0 {
        let vol = f64::from(p.volume);
        for j in 0..k {
            let f = vol * smooth((j as f64 / km1) / 0.35);
            pts[j] = add(pts[j], scale(outward(pts[j]), f));
        }
    }

    if p.wave != 0.0 {
        compute_arc(pts, &mut s);
        let ph = pts[0][0].atan2(pts[0][1]) * 4.0;
        let amp = f64::from(p.wave);
        let wl = f64::from(p.wave_len).max(0.005);
        for j in 0..k {
            let env = smooth((j as f64 / km1) / 0.4);
            let f = amp * env * (2.0 * PI * s[j] / wl + ph).sin();
            pts[j] = add(pts[j], scale(outward(pts[j]), f));
        }
    }

    if p.curl != 0.0 {
        let curl_rad = f64::from(p.curl) * PI / 180.0;
        let cs = f64::from(p.curl_start);
        let denom = (1.0 - cs).max(1e-3);
        for j in 0..k - 1 {
            let v = sub(pts[j + 1], pts[j]);
            let mid = scale(add(pts[j + 1], pts[j]), 0.5);
            let a_raw = cross(v, outward(mid));
            let n = vlen(a_raw);
            if n <= 1e-9 {
                d[j] = v;
                continue;
            }
            let a = scale(a_raw, 1.0 / n);
            let th = curl_rad * smooth(((j as f64 + 0.5) / km1 - cs) / denom);
            let c = th.cos();
            let q = th.sin();
            d[j] = add(add(scale(v, c), scale(cross(a, v), q)), scale(a, dot(a, v) * (1.0 - c)));
        }
        for j in 1..k {
            pts[j] = add(pts[j - 1], d[j - 1]);
        }
    }
}

/// Classifies a hair groom piece as `Free`, `Tied`, or `Short` (`groom::role`).
pub fn role(v: &View<'_>) -> Role {
    let po = v.off(0x44);
    let at = |idx: usize| -> [f64; 3] {
        let b = po + idx * 8;
        [
            f64::from(f16_to_f32(rd_u16(v.data, b))),
            f64::from(f16_to_f32(rd_u16(v.data, b + 2))),
            f64::from(f16_to_f32(rd_u16(v.data, b + 4))),
        ]
    };
    let mut lengths = vec![0.0f64; v.s];
    let mut roots = Vec::with_capacity(v.s);
    let mut tips = Vec::with_capacity(v.s);
    let mut tz = Vec::with_capacity(v.s);
    let mut rm = [0.0f64; 3];
    let mut tm = [0.0f64; 3];
    let mut zmin = 1e9f64;
    let mut zmax = -1e9f64;
    let inv_s = 1.0 / (v.s as f64);

    for i in 0..v.s {
        let base = i * v.k;
        let mut prev = at(base);
        let root = prev;
        let mut acc = 0.0;
        for j in 1..v.k {
            let cur = at(base + j);
            acc += vlen(sub(cur, prev));
            prev = cur;
        }
        lengths[i] = acc;
        roots.push(root);
        tips.push(prev);
        tz.push(prev[2]);
        rm = add(rm, scale(root, inv_s));
        tm = add(tm, scale(prev, inv_s));
        zmin = zmin.min(root[2]);
        zmax = zmax.max(root[2]);
    }
    let median = |mut a: Vec<f64>| -> f64 {
        a.sort_by(|x, y| x.total_cmp(y));
        let n = a.len();
        if n == 0 {
            0.0
        } else if n % 2 == 1 {
            a[n / 2]
        } else {
            (a[n / 2 - 1] + a[n / 2]) * 0.5
        }
    };
    if median(lengths) < 0.08 {
        return Role::Short;
    }
    let mut sr = 0.0;
    let mut st = 0.0;
    for i in 0..v.s {
        sr += vlen(sub(roots[i], rm)) * inv_s;
        st += vlen(sub(tips[i], tm)) * inv_s;
    }
    if v.s >= 24 && sr > 0.03 && st < 0.6 * sr && median(tz) > zmin + 0.25 * (zmax - zmin) {
        Role::Tied
    } else {
        Role::Free
    }
}

/// Applies `p` to an untouched graphics page `orig` + system-page snapshot `sys0`, producing
/// `(out_gfx, out_sys)` with all 5 strand sections (`0x44`, `0x30`, `0x34`, `0x38`, `0x3C`),
/// length limits (`sys+0xEA..0xEF`), and strand AABB (`sys+0x50..0x6F`) updated (`groom::apply`).
pub fn apply(orig: &[u8], sys0: &[u8; SYS_SNAPSHOT_LEN], p: &Params) -> (Vec<u8>, [u8; SYS_SNAPSHOT_LEN]) {
    let mut out = orig.to_vec();
    let mut sys = *sys0;
    if !p.any() {
        return (out, sys);
    }
    let Some(a) = View::open(orig) else {
        return (out, sys);
    };
    let s = a.s;
    let k = a.k;
    let po = a.off(0x44);
    let lo = a.off(0x30);
    let co = a.off(0x34);
    let re = a.off(0x38);
    let le = a.off(0x3C);
    let hl = a.fits(0x30, s * 2);
    let hr = a.fits(0x38, s * k * 2);
    let hs = a.fits(0x3C, s * (k - 1) * 4);
    let hc = a.fits(0x34, s * k * 4);

    let write_f16 = |buf: &mut [u8], o: usize, v: f64| {
        let h = f32_to_f16(v as f32).to_le_bytes();
        buf[o] = h[0];
        buf[o + 1] = h[1];
    };

    let mut oldmax = 0.0f64;
    let mut newmax = 0.0f64;
    let mut mn = [rd_f32(sys0, 0x50), rd_f32(sys0, 0x54), rd_f32(sys0, 0x58)];
    let mut mx = [rd_f32(sys0, 0x60), rd_f32(sys0, 0x64), rd_f32(sys0, 0x68)];
    let has_box = mn[0].is_finite() && mx[0].is_finite() && mn[0] <= mx[0] && mn[0].abs() < 1e30;

    if p.shapes() {
        let mut x = vec![[0.0f64; 3]; k];
        let mut o_pts = vec![[0.0f64; 3]; k];
        let mut seg = vec![0.0f64; k];
        for i in 0..s {
            for j in 0..k {
                let q = po + (i * k + j) * 8;
                x[j] = [
                    f64::from(f16_to_f32(rd_u16(orig, q))),
                    f64::from(f16_to_f32(rd_u16(orig, q + 2))),
                    f64::from(f16_to_f32(rd_u16(orig, q + 4))),
                ];
            }
            o_pts.copy_from_slice(&x);
            shape_strand(&mut x, p);

            for j in 0..k {
                let q = po + (i * k + j) * 8;
                write_f16(&mut out, q, x[j][0]);
                write_f16(&mut out, q + 2, x[j][1]);
                write_f16(&mut out, q + 4, x[j][2]);
                // Read back quantized f16 positions so derived rest lengths match GPU points exactly.
                x[j] = [
                    f64::from(f16_to_f32(rd_u16(&out, q))),
                    f64::from(f16_to_f32(rd_u16(&out, q + 2))),
                    f64::from(f16_to_f32(rd_u16(&out, q + 4))),
                ];
            }
            let mut total_l = 0.0;
            let mut orig_l = 0.0;
            seg[0] = 0.0;
            for j in 1..k {
                seg[j] = vlen(sub(x[j], x[j - 1]));
                total_l += seg[j];
                orig_l += vlen(sub(o_pts[j], o_pts[j - 1]));
            }
            seg[0] = total_l;

            if hl {
                write_f16(&mut out, lo + i * 2, total_l);
            }
            if hr {
                for j in 0..k {
                    write_f16(&mut out, re + (i * k + j) * 2, seg[j]);
                    let w = f64::from(f16_to_f32(f32_to_f16(seg[j] as f32))) / 10.0;
                    write_f16(&mut out, po + (i * k + j) * 8 + 6, w);
                }
            }
            if hs {
                let ratio = total_l / orig_l.max(1e-6);
                for j in 0..k - 1 {
                    let off = le + (i * (k - 1) + j) * 4 + 3;
                    let scaled = (f64::from(out[off]) * ratio).round().clamp(0.0, 255.0);
                    out[off] = scaled as u8;
                }
            }
            oldmax = oldmax.max(orig_l);
            newmax = newmax.max(total_l);
            for pt in &x {
                for q in 0..3 {
                    let c = pt[q] as f32;
                    mn[q] = mn[q].min(c);
                    mx[q] = mx[q].max(c);
                }
            }
        }
    }

    if (p.stiffness - 1.0).abs() > 1e-4 && hc {
        let div = f64::from(p.stiffness).max(0.05);
        for i in 0..(s * k * 2) {
            let off = co + i * 2;
            let cur = f64::from(f16_to_f32(rd_u16(orig, off)));
            write_f16(&mut out, off, cur / div);
        }
    }

    if p.shapes() && oldmax > 1e-6 {
        let ratio = newmax / oldmax;
        for o in [0xEAusize, 0xEC, 0xEE] {
            let x = f16_to_f32(rd_u16(&sys, o));
            if x.is_finite() && x > 0.0 && x < 100.0 {
                write_f16(&mut sys, o, f64::from(x) * ratio);
            }
        }
        if has_box {
            for q in 0..3 {
                sys[0x50 + q * 4..0x54 + q * 4].copy_from_slice(&mn[q].to_le_bytes());
                sys[0x60 + q * 4..0x64 + q * 4].copy_from_slice(&mx[q].to_le_bytes());
            }
        }
    }

    (out, sys)
}

/// Lead indices (matching `cac_body_pure::haircol::JASON` / `LUCIA`).
pub const JASON: usize = 0;
pub const LUCIA: usize = 1;

/// Returns whether a groom piece with `role` should be shaped for a hairstyle that has `has_free`
/// free-hanging pieces, given the user's `include_base` preference.
pub fn should_shape(role: Role, has_free: bool, include_base: bool) -> bool {
    match role {
        Role::Free => true,
        Role::Tied | Role::Short => include_base || !has_free,
    }
}

// ------------------------------------------------------------------------------------------ shared UI/runtime state

/// Per-character Hair Shape state (`JASON = 0`, `LUCIA = 1`), keyed by worn hair item hash (`0` = fallback).
#[derive(Clone, Debug, Default)]
pub struct LeadState {
    /// Kept (staged for Wear) parameters per hair item.
    pub kept: HashMap<u32, Params>,
    /// Last Wear-confirmed parameters per hair item (restored on Just Exit).
    pub worn: HashMap<u32, Params>,
    /// Whether short/base layers are shaped alongside free layers for this character.
    pub include_base: bool,
    pub worn_include_base: bool,
}

#[derive(Debug)]
pub struct HairShapeShared {
    pub enabled: bool,
    pub ready: bool,
    pub reason: String,
    /// Lead currently being edited in the menu (`0` = Lucia, `1` = Jason).
    pub edit_lead: usize,
    /// Currently worn head-hair item hash on the preview copy (0 if unknown/bald).
    pub active_item: u32,
    /// Live strand piece counts on the preview copy (`[free, tied, short]`).
    pub active_roles: [usize; 3],
    pub leads: [LeadState; 2],
    /// Live uncommitted slider edits on `(edit_lead, active_item)`.
    pub trial: Option<(usize, u32, Params)>,
    pub rev: u64,
    pub wear_rev: u64,
}

impl Default for HairShapeShared {
    fn default() -> Self {
        Self {
            enabled: false,
            ready: false,
            reason: String::new(),
            edit_lead: 0,
            active_item: 0,
            active_roles: [0; 3],
            leads: [LeadState::default(), LeadState::default()],
            trial: None,
            rev: 0,
            wear_rev: 0,
        }
    }
}

static SHARED: LazyLock<Mutex<HairShapeShared>> = LazyLock::new(|| Mutex::new(HairShapeShared::default()));

pub fn lock() -> MutexGuard<'static, HairShapeShared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Active parameters shown in the UI and previewed on the copy for the current `(edit_lead, active_item)`.
pub fn shown_params(g: &HairShapeShared) -> Params {
    let lead = g.edit_lead.min(1);
    let item = g.active_item;
    if let Some((tl, ti, p)) = g.trial {
        if tl == lead && ti == item {
            return p;
        }
    }
    g.leads[lead].kept.get(&item).copied().unwrap_or_default()
}

/// Parameters to apply for a given `(lead, item)` on `is_preview` (`true` = preview copy, `false` = live player).
pub fn effective_params(g: &HairShapeShared, lead: usize, item: u32, is_preview: bool) -> (Params, bool) {
    let l = lead.min(1);
    if is_preview {
        if let Some((tl, ti, p)) = g.trial {
            if tl == l && ti == item {
                return (p, g.leads[l].include_base);
            }
        }
        let p = g.leads[l].kept.get(&item).copied().unwrap_or_default();
        (p, g.leads[l].include_base)
    } else {
        let p = g.leads[l].worn.get(&item).copied().unwrap_or_default();
        (p, g.leads[l].worn_include_base)
    }
}

/// UI: sets one slider (`0..7`) on the active `(edit_lead, active_item)` trial.
pub fn ui_set(idx: usize, val: f32) -> bool {
    let mut g = lock();
    if !g.enabled || !g.ready || g.active_item == 0 {
        return false;
    }
    let mut p = shown_params(&g);
    let before = p;
    p.set(idx, val);
    if p == before {
        return false;
    }
    let lead = g.edit_lead.min(1);
    let item = g.active_item;
    g.trial = Some((lead, item, p));
    g.rev = g.rev.wrapping_add(1);
    true
}

/// UI: resets one slider (`0..7`) back to its default value.
pub fn ui_reset_ctl(idx: usize) -> bool {
    let Some(c) = CTLS.get(idx) else { return false };
    ui_set(idx, c.def)
}

/// UI: resets all 7 sliders for the active hairstyle back to neutral defaults.
pub fn ui_reset_all() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    let item = g.active_item;
    let cur = shown_params(&g);
    if !cur.any() && g.trial.is_none() && !g.leads[lead].kept.contains_key(&item) {
        return false;
    }
    g.trial = Some((lead, item, Params::default()));
    g.rev = g.rev.wrapping_add(1);
    true
}

/// UI: toggles whether short/base hair layers are also shaped for the edited lead.
pub fn ui_toggle_base() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    g.leads[lead].include_base = !g.leads[lead].include_base;
    g.rev = g.rev.wrapping_add(1);
    true
}

/// UI: Keep button — promotes active trial into `kept` for the edited lead.
pub fn ui_keep() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    let Some((tl, item, p)) = g.trial.take() else { return false };
    if tl != lead {
        g.trial = Some((tl, item, p));
        return false;
    }
    if p.any() {
        g.leads[lead].kept.insert(item, p);
    } else {
        g.leads[lead].kept.remove(&item);
    }
    g.rev = g.rev.wrapping_add(1);
    true
}

/// Wear confirmed: promotes any active trial + `kept` into `worn` and signals the runtime to save to disk.
pub fn commit_wear(lead: usize) -> bool {
    let mut g = lock();
    let l = lead.min(1);
    if let Some((tl, item, p)) = g.trial.take() {
        let target = tl.min(1);
        if p.any() {
            g.leads[target].kept.insert(item, p);
        } else {
            g.leads[target].kept.remove(&item);
        }
    }
    let changed = g.leads[l].worn != g.leads[l].kept || g.leads[l].worn_include_base != g.leads[l].include_base;
    g.leads[l].worn = g.leads[l].kept.clone();
    g.leads[l].worn_include_base = g.leads[l].include_base;
    if changed {
        g.wear_rev = g.wear_rev.wrapping_add(1);
        g.rev = g.rev.wrapping_add(1);
    }
    changed
}

/// True when any lead has uncommitted trial or kept-vs-worn Hair Shape edits.
pub fn has_unworn() -> bool {
    let g = lock();
    if !g.enabled {
        return false;
    }
    if g.trial.is_some() {
        return true;
    }
    g.leads.iter().any(|l| l.kept != l.worn || l.include_base != l.worn_include_base)
}

/// True when any lead has any non-default kept, worn, or trial Hair Shape parameters.
pub fn has_any_active(g: &HairShapeShared) -> bool {
    g.trial.as_ref().is_some_and(|(_, _, p)| p.any())
        || g.leads.iter().any(|l| l.kept.values().any(Params::any) || l.worn.values().any(Params::any))
}

/// Menu closed without Wear ("Just exit"): drops uncommitted trial and restores `kept` from `worn`.
pub fn revert_unworn_all() -> bool {
    let mut g = lock();
    let mut changed = g.trial.take().is_some();
    for l in 0..2 {
        if g.leads[l].kept != g.leads[l].worn || g.leads[l].include_base != g.leads[l].worn_include_base {
            g.leads[l].kept = g.leads[l].worn.clone();
            g.leads[l].include_base = g.leads[l].worn_include_base;
            changed = true;
        }
    }
    if changed {
        g.rev = g.rev.wrapping_add(1);
    }
    changed
}

// ------------------------------------------------------------------------------------------ config & persistence

/// `hair_shape = on|off`, default `on`.
pub fn parse_config(cfg: &str) -> bool {
    let mut on = true;
    for line in cfg.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("hair_shape") {
                on = !matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "no" | "false");
            }
        }
    }
    on
}

pub fn file_name(lead: usize) -> &'static str {
    if lead == JASON {
        "villain-wear-hairshape-jason.txt"
    } else {
        "villain-wear-hairshape-lucia.txt"
    }
}

pub fn to_text(items: &HashMap<u32, Params>, include_base: bool) -> String {
    let mut out = String::from("# Villain Wear Hair Shape (item_hex length curl curl_start volume_m wave_m wave_len_m stiffness)\n");
    if include_base {
        out.push_str("include_base = on\n");
    }
    let mut keys: Vec<u32> = items.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        if let Some(p) = items.get(&k).filter(|p| p.any()) {
            out.push_str(&format!(
                "h {:08x} {:.4} {:.2} {:.4} {:.5} {:.5} {:.4} {:.3}\n",
                k, p.length, p.curl, p.curl_start, p.volume, p.wave, p.wave_len, p.stiffness
            ));
        }
    }
    out
}

pub fn from_text(text: &str) -> (HashMap<u32, Params>, bool, usize) {
    let mut map = HashMap::new();
    let mut include_base = false;
    let mut refused = 0usize;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("include_base") {
                include_base = matches!(v.trim().to_ascii_lowercase().as_str(), "on" | "1" | "yes" | "true");
                continue;
            }
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 9 && parts[0] == "h" {
            let parsed = (|| -> Option<(u32, Params)> {
                let item = u32::from_str_radix(parts[1], 16).ok()?;
                let p = Params {
                    length: parts[2].parse().ok()?,
                    curl: parts[3].parse().ok()?,
                    curl_start: parts[4].parse().ok()?,
                    volume: parts[5].parse().ok()?,
                    wave: parts[6].parse().ok()?,
                    wave_len: parts[7].parse().ok()?,
                    stiffness: parts[8].parse().ok()?,
                }
                .clamped();
                Some((item, p))
            })();
            match parsed {
                Some((item, p)) if item != 0 && p.any() => {
                    map.insert(item, p);
                }
                _ => refused += 1,
            }
        } else {
            refused += 1;
        }
    }
    (map, include_base, refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_gfx(s: usize, k: usize, strand_len: f32) -> (Vec<u8>, [u8; SYS_SNAPSHOT_LEN]) {
        let po = 0xC0usize;
        let lo = po + s * k * 8;
        let re = lo + s * 2;
        let co = re + s * k * 2;
        let le = co + s * k * 4;
        let total = le + s * (k - 1) * 4;
        let mut buf = vec![0u8; total];
        buf[0x58..0x5A].copy_from_slice(&(s as u16).to_le_bytes());
        buf[0x5A..0x5C].copy_from_slice(&0u16.to_le_bytes());
        buf[0x5C..0x60].copy_from_slice(&(k as u32).to_le_bytes());
        buf[0x30..0x34].copy_from_slice(&(lo as u32).to_le_bytes());
        buf[0x34..0x38].copy_from_slice(&(co as u32).to_le_bytes());
        buf[0x38..0x3C].copy_from_slice(&(re as u32).to_le_bytes());
        buf[0x3C..0x40].copy_from_slice(&(le as u32).to_le_bytes());
        buf[0x40..0x44].copy_from_slice(&SECTION_NONE.to_le_bytes());
        buf[0x44..0x48].copy_from_slice(&(po as u32).to_le_bytes());

        let step = strand_len / (k - 1) as f32;
        for i in 0..s {
            let ang = (i as f32) * 0.25;
            let rx = 0.08 * ang.cos();
            let ry = 0.08 * ang.sin();
            for j in 0..k {
                let q = po + (i * k + j) * 8;
                let z = 0.10 - step * j as f32;
                buf[q..q + 2].copy_from_slice(&f32_to_f16(rx).to_le_bytes());
                buf[q + 2..q + 4].copy_from_slice(&f32_to_f16(ry).to_le_bytes());
                buf[q + 4..q + 6].copy_from_slice(&f32_to_f16(z).to_le_bytes());
                let w = if j == 0 { strand_len / 10.0 } else { step / 10.0 };
                buf[q + 6..q + 8].copy_from_slice(&f32_to_f16(w).to_le_bytes());
                let ro = re + (i * k + j) * 2;
                buf[ro..ro + 2].copy_from_slice(&f32_to_f16(if j == 0 { strand_len } else { step }).to_le_bytes());
                let c0 = co + (i * k + j) * 4;
                buf[c0..c0 + 2].copy_from_slice(&f32_to_f16(0.5).to_le_bytes());
                buf[c0 + 2..c0 + 4].copy_from_slice(&f32_to_f16(0.25).to_le_bytes());
            }
            buf[lo + i * 2..lo + i * 2 + 2].copy_from_slice(&f32_to_f16(strand_len).to_le_bytes());
            for j in 0..k - 1 {
                let off = le + (i * (k - 1) + j) * 4 + 3;
                buf[off] = 100;
            }
        }
        let mut sys0 = [0u8; SYS_SNAPSHOT_LEN];
        sys0[0x1A] = 3;
        sys0[0x1C..0x20].copy_from_slice(&GROOM_TAG.to_le_bytes());
        sys0[0xEA..0xEC].copy_from_slice(&f32_to_f16(strand_len).to_le_bytes());
        for q in 0..3 {
            sys0[0x50 + q * 4..0x54 + q * 4].copy_from_slice(&(-0.2f32).to_le_bytes());
            sys0[0x60 + q * 4..0x64 + q * 4].copy_from_slice(&0.2f32.to_le_bytes());
        }
        (buf, sys0)
    }

    #[test]
    fn f16_roundtrip_and_overflow_clamp() {
        for &v in &[0.0f32, -0.0, 0.06, 0.25, 1.0, -1.5, 10.0, 0.0005] {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!((back - v).abs() <= 0.01, "v={v} back={back}");
        }
        assert!(f16_to_f32(f32_to_f16(1e9)).is_finite());
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_finite());
    }

    #[test]
    fn apply_length_stiffness_and_role_behave_as_expected() {
        let (orig, sys0) = make_synthetic_gfx(16, 12, 0.30);
        assert_eq!(need_bytes(&orig[..GFX_HEADER_LEN]), orig.len());
        let v = View::open(&orig).expect("valid synthetic gfx");
        assert_eq!(role(&v), Role::Free);

        // Short hair classifies as Role::Short
        let (short_gfx, _) = make_synthetic_gfx(16, 8, 0.04);
        assert_eq!(role(&View::open(&short_gfx).unwrap()), Role::Short);

        // Neutral params are a verbatim copy
        let (out0, sys_out0) = apply(&orig, &sys0, &Params::default());
        assert_eq!(out0, orig);
        assert_eq!(sys_out0, sys0);

        // 150% length + 2.0x stiffness updates points, rest lengths, compliance, leash, and sys limit
        let p = Params { length: 1.5, stiffness: 2.0, ..Default::default() };
        let (out, sys_out) = apply(&orig, &sys0, &p);
        let v2 = View::open(&out).unwrap();
        let l0 = f16_to_f32(rd_u16(&out, v2.off(0x30)));
        assert!((l0 - 0.45).abs() < 0.02, "expected ~0.45m strand length, got {l0}");
        let c0 = f16_to_f32(rd_u16(&out, v2.off(0x34)));
        assert!((c0 - 0.25).abs() < 0.01, "expected compliance 0.5/2=0.25, got {c0}");
        let leash0 = out[v2.off(0x3C) + 3];
        assert!((145..=155).contains(&leash0), "expected leash ~150, got {leash0}");
        let lim = f16_to_f32(rd_u16(&sys_out, 0xEA));
        assert!((lim - 0.45).abs() < 0.02, "expected sys limit ~0.45, got {lim}");
    }

    #[test]
    fn persistence_roundtrips_and_clamps_bad_values() {
        let mut map = HashMap::new();
        map.insert(0x1234_5678, Params { length: 1.35, curl: -90.0, curl_start: 0.55, volume: 0.012, wave: 0.008, wave_len: 0.075, stiffness: 2.5 });
        let text = to_text(&map, true);
        let (loaded, base, refused) = from_text(&text);
        assert_eq!(refused, 0);
        assert!(base);
        let got = loaded.get(&0x1234_5678).unwrap();
        assert!((got.length - 1.35).abs() < 1e-3);
        assert!((got.curl - -90.0).abs() < 1e-1);
        assert!((got.stiffness - 2.5).abs() < 1e-2);
        assert!(parse_config(""));
        assert!(!parse_config("hair_shape = off"));
        assert_eq!(file_name(JASON), "villain-wear-hairshape-jason.txt");
        assert_eq!(file_name(LUCIA), "villain-wear-hairshape-lucia.txt");
        assert!(should_shape(Role::Free, true, false));
        assert!(!should_shape(Role::Short, true, false));
        assert!(should_shape(Role::Short, false, false));
        assert!(should_shape(Role::Short, true, true));
    }
}
