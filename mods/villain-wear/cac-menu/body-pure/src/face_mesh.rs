//! Pure LOD0 protagonist head mesh vertex sculpting (jaw, chin, cheeks, nose, lips).
//!
//! Adapted from Modmee Character Editor v0.37.1 (`facemesh.inc`, `sculpt.inc`,
//! GPL-3.0-or-later, <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.
//!
//! Protagonist LOD0 head vertex blobs are 64 KiB-aligned resource buffers starting with
//! `FM_SIG_L0 = 0x03d6c42600004042`, with quantization `base: [f32; 3]` at `+0x60`,
//! `step: [f32; 3]` at `+0x70`, and quantized 8-byte xyz vertices starting at `+0x80`
//! (slot 0 = model Z 24-bit, slot 1 = model Y 24-bit, slot 2 = model X 16-bit).

use crate::face::{MeshShape, Values, WarpPt, FACE_CTLS, WARP_MAX, WARP_REACH};

/// Stream table start signature of the protagonists' LOD0 head meshes.
pub const FM_SIG_L0: u64 = 0x03d6_c426_0000_4042;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadHeader {
    pub count: usize,
    pub base: [f32; 3],
    pub step: [f32; 3],
    pub axis_mode: u32,
    pub normal_off: usize,
    pub normal_fmt: u8,
}

/// Parses a `0x80`-byte vertex blob header and validates `w0 == 0x4042` and `axis_mode <= 2`.
pub fn parse_header(hdr: &[u8; 0x80]) -> Option<HeadHeader> {
    let w0 = u32::from_le_bytes(hdr[0..4].try_into().ok()?);
    if w0 != 0x4042 {
        return None;
    }
    let axis_mode = u32::from_le_bytes(hdr[0x6c..0x70].try_into().ok()?);
    if axis_mode > 2 {
        return None;
    }
    let base = [
        f32::from_le_bytes(hdr[0x60..0x64].try_into().ok()?),
        f32::from_le_bytes(hdr[0x64..0x68].try_into().ok()?),
        f32::from_le_bytes(hdr[0x68..0x6c].try_into().ok()?),
    ];
    let step = [
        f32::from_le_bytes(hdr[0x70..0x74].try_into().ok()?),
        f32::from_le_bytes(hdr[0x74..0x78].try_into().ok()?),
        f32::from_le_bytes(hdr[0x78..0x7c].try_into().ok()?),
    ];
    if !base.iter().all(|v| v.is_finite()) || !step.iter().all(|v| v.is_finite() && *v > 0.0) {
        return None;
    }
    let mut mn = u32::MAX;
    for s in 1..23usize {
        if s * 4 >= 0x5c {
            break;
        }
        let v = u32::from_le_bytes(hdr[s * 4..s * 4 + 4].try_into().ok()?);
        let off = (v >> 8) * 2;
        if v != 0 && off > 0x80 && off < mn {
            mn = off;
        }
    }
    if mn == u32::MAX {
        return None;
    }
    let count = ((mn - 0x80) / 8) as usize;
    if count == 0 || count >= 200_000 {
        return None;
    }
    let pos_end = 0x80usize.saturating_add(count.saturating_mul(8));
    let mut normal_off = 0usize;
    let mut normal_fmt = 0u8;
    for s in 1..23usize {
        if s * 4 >= 0x5c {
            break;
        }
        let v = u32::from_le_bytes(hdr[s * 4..s * 4 + 4].try_into().ok()?);
        let off = ((v >> 8) * 2) as usize;
        let fmt = (v & 0xff) as u8;
        if v != 0 && fmt == 0x25 && off >= pos_end {
            normal_off = off;
            normal_fmt = fmt;
            break;
        }
    }
    Some(HeadHeader { count, base, step, axis_mode, normal_off, normal_fmt })
}

#[inline]
pub const fn decode_word(q: u64) -> (u32, u32, u32) {
    let a = ((((q >> 16) & 0xffff) << 8) | (q & 0xff)) as u32;
    let b = ((((q >> 32) & 0xffff) << 8) | ((q >> 8) & 0xff)) as u32;
    let c = (q >> 48) as u32;
    (a, b, c)
}

#[inline]
pub const fn encode_word(a: u32, b: u32, c: u32) -> u64 {
    (((a as u64) >> 8) << 16)
        | ((a as u64) & 0xff)
        | ((((b as u64) >> 8) & 0xffff) << 32)
        | (((b as u64) & 0xff) << 8)
        | (((c as u64) & 0xffff) << 48)
}

/// Decodes one quantized 8-byte vertex word into model `(X, Y, Z)` (face looks toward `-Y`, `+Z` up),
/// honoring `hdr.axis_mode` (`+0x6C`, Modmee `teeth_fit.inc:190-198`):
/// `0` = slots `(z, y, x)`, `1` = slots `(z, x, y)`, `2` = slots `(x, y, z)`.
#[inline]
pub fn decode_pos(hdr: &HeadHeader, q: u64) -> [f64; 3] {
    let (a, b, c) = decode_word(q);
    let s0 = hdr.base[0] as f64 + hdr.step[0] as f64 * a as f64;
    let s1 = hdr.base[1] as f64 + hdr.step[1] as f64 * b as f64;
    let s2 = hdr.base[2] as f64 + hdr.step[2] as f64 * c as f64;
    match hdr.axis_mode {
        0 => [s2, s1, s0],
        1 => [s1, s2, s0],
        _ => [s0, s1, s2],
    }
}

/// Encodes model `(X, Y, Z)` back into a quantized 8-byte vertex word honoring `hdr.axis_mode`.
#[inline]
pub fn encode_pos(hdr: &HeadHeader, x: f64, y: f64, z: f64) -> u64 {
    let quant = |v: f64, base: f32, step: f32, hi: f64| -> u32 {
        let t = ((v - base as f64) / step as f64).round();
        t.clamp(0.0, hi) as u32
    };
    let [v0, v1, v2] = match hdr.axis_mode {
        0 => [z, y, x],
        1 => [z, x, y],
        _ => [x, y, z],
    };
    encode_word(
        quant(v0, hdr.base[0], hdr.step[0], 16_777_215.0),
        quant(v1, hdr.base[1], hdr.step[1], 16_777_215.0),
        quant(v2, hdr.base[2], hdr.step[2], 65_535.0),
    )
}

/// Decodes one 4-byte octahedral vertex normal (slot 2 format `0x25`, Modmee `gs_drawable.hpp` `octa_decode`).
#[inline]
pub fn decode_octa_normal(w: u32) -> Option<[f32; 3]> {
    let mut x = (w & 1023) as f32 / 1023.0 * 2.0 - 1.0;
    let mut y = ((w >> 10) & 1023) as f32 / 1023.0 * 2.0 - 1.0;
    let z = 1.0 - x.abs() - y.abs();
    let t = (-z).max(0.0);
    x += if x >= 0.0 { -t } else { t };
    y += if y >= 0.0 { -t } else { t };
    let len = (x * x + y * y + z * z).sqrt();
    (len > 1e-6 && len.is_finite()).then_some([x / len, y / len, z / len])
}

/// Modmee `teeth_fit.inc:208-226` `head_box` bounds (`w 0.11..=0.32`, `d 0.12..=0.40`, `h 0.15..=0.55`,
/// centered `cx.abs() <= 0.06`) to reject hair/beards/accessories when scanning non-lead head blobs.
pub fn is_head_box(pos: &[[f64; 3]]) -> bool {
    if pos.is_empty() {
        return false;
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in pos {
        for k in 0..3 {
            if !p[k].is_finite() {
                return false;
            }
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let w = (hi[0] - lo[0]) as f32;
    let d = (hi[1] - lo[1]) as f32;
    let h = (hi[2] - lo[2]) as f32;
    let cx = 0.5 * (lo[0] + hi[0]) as f32;
    (0.11..=0.32).contains(&w) && (0.12..=0.40).contains(&d) && (0.15..=0.55).contains(&h) && cx.abs() <= 0.06
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landmarks {
    pub tip_y: f32,
    pub tip_z: f32,
    pub m_z: f32,
    pub mouth_z: f32,
    pub pog_z: f32,
    pub sub_z: f32,
    /// Actual mesh bounding-box center in ped-local model space (computed in `detect_landmarks`).
    pub center: [f32; 3],
}

#[inline]
fn ss(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Detects facial landmarks directly from the decoded head mesh positions.
pub fn detect_landmarks(pos: &[[f64; 3]]) -> Option<Landmarks> {
    if pos.len() < 1000 {
        return None;
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut tip_idx = 0usize;
    for (i, p) in pos.iter().enumerate() {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
        if p[1] < pos[tip_idx][1] {
            tip_idx = i;
        }
    }
    let tip_y = pos[tip_idx][1] as f32;
    let tip_z = pos[tip_idx][2] as f32;
    let mut m_z = 1e9f32;
    for p in pos {
        let (x, y, z) = (p[0] as f32, p[1] as f32, p[2] as f32);
        if x.abs() < 0.006 && y < tip_y + 0.035 && z < tip_z && z < m_z {
            m_z = z;
        }
    }
    let l = tip_z - m_z;
    if !(l > 0.05 && l < 0.13) {
        return None;
    }
    let center = [
        ((lo[0] + hi[0]) * 0.5) as f32,
        ((lo[1] + hi[1]) * 0.5) as f32,
        ((lo[2] + hi[2]) * 0.5) as f32,
    ];
    Some(Landmarks {
        tip_y,
        tip_z,
        m_z,
        mouth_z: tip_z - 0.43 * l,
        pog_z: tip_z - 0.80 * l,
        sub_z: tip_z - 0.21 * l,
        center,
    })
}

/// Protects teeth/gums around the mouth while blending jaw/chin sliders into the sides and underside.
#[inline]
fn jaw_weight(side: f32, depth: f32, height: f32, m: &Landmarks) -> f32 {
    let front = 1.0 - ss(0.050, 0.100, depth);
    let center = 1.0 - ss(0.024, 0.070, side);
    let mouth = 1.0 - ss(0.018, m.mouth_z - m.m_z + 0.010, (height - m.mouth_z).abs());
    1.0 - front * center * mouth
}

/// Accumulates displacement `(dx, dy, dz)` for one vertex `p` under one mesh shape at value `v`.
pub fn add_field(shape: MeshShape, mut v: f32, p: [f32; 3], m: &Landmarks, d: &mut [f32; 3]) {
    if v == 0.0 {
        return;
    }
    let [x, y, z] = p;
    let ax = x.abs();
    let sx = if x < 0.0 { -1.0 } else if x > 0.0 { 1.0 } else { 0.0 };
    let ry = y - m.tip_y;

    if matches!(
        shape,
        MeshShape::JawSize
            | MeshShape::JawWidth
            | MeshShape::JawFwd
            | MeshShape::JawLen
            | MeshShape::ChinSize
            | MeshShape::ChinWidth
            | MeshShape::ChinFwd
            | MeshShape::ChinHeight
    ) {
        v *= jaw_weight(ax, ry, z, m);
    }

    let jy = 1.0 - ss(0.104, 0.144, ry);
    let jz = || ss(m.m_z - 0.03, m.m_z, z) * (1.0 - ss(m.mouth_z - 0.005, m.mouth_z + 0.03, z));
    let chin = || {
        ss(m.m_z - 0.03, m.m_z - 0.005, z)
            * (1.0 - ss(m.pog_z + 0.004, m.mouth_z - 0.007, z))
            * (1.0 - ss(0.022, 0.04, ax))
            * (1.0 - ss(0.06, 0.09, ry))
    };
    let zyg = || {
        ss(m.tip_z - 0.015, m.tip_z, z)
            * (1.0 - ss(m.tip_z + 0.012, m.tip_z + 0.024, z))
            * ss(0.035, 0.055, ax)
            * (1.0 - ss(0.09, 0.12, ry))
    };
    let tip = || {
        let r = (x * x + (z - m.tip_z) * (z - m.tip_z)).sqrt();
        (1.0 - ss(0.006, 0.026, r)) * (1.0 - ss(0.012, 0.03, ry))
    };

    match shape {
        MeshShape::JawWidth => d[0] += sx * v * jz() * jy * ss(0.015, 0.05, ax),
        MeshShape::JawFwd => {
            d[1] += -v * ss(m.m_z - 0.03, m.m_z, z) * (1.0 - ss(m.sub_z - 0.008, m.sub_z + 0.012, z)) * jy;
        }
        MeshShape::JawLen => {
            d[2] += -v * (1.0 - ss(m.m_z + 0.005, m.mouth_z - 0.004, z)) * ss(m.m_z - 0.035, m.m_z - 0.005, z) * jy;
        }
        MeshShape::JawSize => {
            let w = v * jz() * jy;
            d[0] += w * x;
            d[1] += w * (y - (m.tip_y + 0.06));
            d[2] += w * (z - m.mouth_z);
        }
        MeshShape::ChinSize => {
            let w = v * chin();
            d[0] += w * x;
            d[1] += w * (y - (m.tip_y + 0.035));
            d[2] += w * (z - m.pog_z);
        }
        MeshShape::ChinWidth => d[0] += x * v * chin(),
        MeshShape::ChinFwd => d[1] += -v * chin(),
        MeshShape::ChinHeight => d[2] += v * chin(),
        MeshShape::CheekFull => {
            let w = ss(m.mouth_z - 0.02, m.mouth_z, z)
                * (1.0 - ss(m.tip_z + 0.005, m.tip_z + 0.02, z))
                * ss(0.024, 0.04, ax)
                * (1.0 - ss(0.066, 0.08, ax))
                * (1.0 - ss(0.08, 0.11, ry));
            d[0] += sx * 0.75 * 0.02 * v * w;
            d[1] += -0.66 * 0.02 * v * w;
        }
        MeshShape::CheekOut => d[0] += sx * v * zyg(),
        MeshShape::CheekHeight => d[2] += v * zyg(),
        MeshShape::NoseWidth => {
            d[0] += x
                * v
                * ss(m.sub_z - 0.006, m.sub_z, z)
                * (1.0 - ss(m.tip_z + 0.004, m.tip_z + 0.016, z))
                * (1.0 - ss(0.018, 0.03, ax))
                * (1.0 - ss(0.025, 0.045, ry));
        }
        MeshShape::NoseLen => d[1] += -v * tip(),
        MeshShape::NoseTipHeight => d[2] += v * tip(),
        MeshShape::NoseBridge => {
            d[1] += -v
                * ss(m.tip_z + 0.006, m.tip_z + 0.014, z)
                * (1.0 - ss(m.tip_z + 0.026, m.tip_z + 0.034, z))
                * (1.0 - ss(0.006, 0.012, ax))
                * (1.0 - ss(0.025, 0.035, ry));
        }
        MeshShape::LipFull => {
            let w = ss(m.mouth_z - 0.018, m.mouth_z - 0.010, z)
                * (1.0 - ss(m.mouth_z + 0.008, m.mouth_z + 0.016, z))
                * (1.0 - ss(0.018, 0.028, ax))
                * (1.0 - ss(0.015, 0.03, ry));
            let dz = z - m.mouth_z;
            d[1] += -v * 0.012 * w;
            let sz = if dz < 0.0 { -1.0 } else if dz > 0.0 { 1.0 } else { 0.0 };
            d[2] += sz * v * 0.008 * w * ss(0.002, 0.006, dz.abs());
        }
        MeshShape::MouthWidth => {
            d[0] += x
                * v
                * ss(m.mouth_z - 0.02, m.mouth_z - 0.01, z)
                * (1.0 - ss(m.mouth_z + 0.01, m.mouth_z + 0.02, z))
                * (1.0 - ss(0.032, 0.045, ax))
                * (1.0 - ss(0.03, 0.05, ry));
        }
    }
}

/// True if any mesh-sculpt slider in `vals` is non-zero.
pub fn any_mesh_active(vals: &Values) -> bool {
    FACE_CTLS.iter().enumerate().any(|(i, c)| c.mesh.is_some() && vals.0[i] != 0.0)
}

/// Gaussian width of one warp handle's pull, metres: a handle moves the face within about 6 cm of itself.
pub const WARP_SIGMA: f64 = 0.03;
/// Added to the handle matrix's diagonal so two handles close together still solve; a lone handle then reaches
/// 1 / (1 + WARP_RIDGE) of its move (98 %).
pub const WARP_RIDGE: f64 = 0.02;

/// The free-form warp as one offset per vertex of the head, or None when no handle moves anything. Each handle is a
/// Gaussian bump centred on its own vertex; the bumps' weights are solved so every handle's vertex lands on its move
/// (a regularised radial-basis interpolation), so two handles side by side do not add up to more than either asked.
/// Handles naming a vertex the head does not have, and handles at rest, are left out.
pub fn warp_offsets(pos: &[[f64; 3]], warp: &[WarpPt]) -> Option<Vec<[f32; 3]>> {
    let pts: Vec<(&WarpPt, [f64; 3])> =
        warp.iter().filter(|w| (w.v as usize) < pos.len() && w.d != [0.0; 3]).take(WARP_MAX).map(|w| (w, pos[w.v as usize])).collect();
    let n = pts.len();
    if n == 0 {
        return None;
    }
    let two_s2 = 2.0 * WARP_SIGMA * WARP_SIGMA;
    let dist2 = |a: &[f64; 3], b: &[f64; 3]| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2);
    // K w = D with K the kernel matrix plus the ridge: symmetric positive definite, so Cholesky K = L L^T
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = (-dist2(&pts[i].1, &pts[j].1) / two_s2).exp() + if i == j { WARP_RIDGE } else { 0.0 };
            for t in 0..j {
                sum -= l[i * n + t] * l[j * n + t];
            }
            if i == j {
                if sum <= 1e-12 {
                    return None;
                }
                l[i * n + i] = sum.sqrt();
            } else {
                l[i * n + j] = sum / l[j * n + j];
            }
        }
    }
    let mut w = vec![[0.0f64; 3]; n];
    for axis in 0..3 {
        let mut y = vec![0.0f64; n];
        for i in 0..n {
            let mut sum = f64::from(pts[i].0.d[axis]);
            for t in 0..i {
                sum -= l[i * n + t] * y[t];
            }
            y[i] = sum / l[i * n + i];
        }
        for i in (0..n).rev() {
            let mut sum = y[i];
            for t in i + 1..n {
                sum -= l[t * n + i] * w[t][axis];
            }
            w[i][axis] = sum / l[i * n + i];
        }
    }
    // past 32 sigma^2 a bump is under 1e-7 of itself: not worth its exp
    let reach2 = 16.0 * two_s2;
    let mut out = vec![[0.0f32; 3]; pos.len()];
    for (o, p) in out.iter_mut().zip(pos) {
        let mut d = [0.0f64; 3];
        for (j, (_, a)) in pts.iter().enumerate() {
            let r2 = dist2(p, a);
            if r2 > reach2 {
                continue;
            }
            let g = (-r2 / two_s2).exp();
            for axis in 0..3 {
                d[axis] += w[j][axis] * g;
            }
        }
        *o = [d[0] as f32, d[1] as f32, d[2] as f32];
    }
    Some(out)
}

/// True if any mesh slider or non-zero warp handle is active.
pub fn any_active(vals: &Values, warp: &[WarpPt]) -> bool {
    any_mesh_active(vals) || warp.iter().any(|w| w.d != [0.0; 3])
}

/// Sliders only: `deform` with no warp.
pub fn deform_vertices(hdr: &HeadHeader, orig_words: &[u64], orig_pos: &[[f64; 3]], lm: &Landmarks, vals: &Values) -> Vec<u64> {
    deform(hdr, orig_words, orig_pos, lm, vals, &[])
}

/// Deforms all head vertices by the active mesh sliders in `vals` and the free-form `warp` handles (their moves add),
/// returning quantized 8-byte words.
pub fn deform(hdr: &HeadHeader, orig_words: &[u64], orig_pos: &[[f64; 3]], lm: &Landmarks, vals: &Values, warp: &[WarpPt]) -> Vec<u64> {
    let active: Vec<(MeshShape, f32)> = FACE_CTLS
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let shape = c.mesh?;
            let v = vals.0[i];
            (v != 0.0).then_some((shape, v))
        })
        .collect();
    let woff = warp_offsets(orig_pos, warp);
    if active.is_empty() && woff.is_none() {
        return orig_words.to_vec();
    }
    let mut out = Vec::with_capacity(orig_pos.len());
    for (i, &p) in orig_pos.iter().enumerate() {
        let pf = [p[0] as f32, p[1] as f32, p[2] as f32];
        let mut d = woff.as_ref().map_or([0.0f32; 3], |w| w[i]);
        for &(shape, v) in &active {
            add_field(shape, v, pf, lm, &mut d);
        }
        if d == [0.0; 3] {
            out.push(orig_words[i]);
        } else {
            out.push(encode_pos(hdr, p[0] + d[0] as f64, p[1] + d[1] as f64, p[2] + d[2] as f64));
        }
    }
    out
}

/// Deformed float positions in model space (sliders + free-form warp) for live picking & overlay handle projection.
pub fn deformed_positions(orig_pos: &[[f64; 3]], lm: &Landmarks, vals: &Values, warp: &[WarpPt]) -> Vec<[f64; 3]> {
    let active: Vec<(MeshShape, f32)> = FACE_CTLS
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let shape = c.mesh?;
            let v = vals.0[i];
            (v != 0.0).then_some((shape, v))
        })
        .collect();
    let woff = warp_offsets(orig_pos, warp);
    if active.is_empty() && woff.is_none() {
        return orig_pos.to_vec();
    }
    let mut out = Vec::with_capacity(orig_pos.len());
    for (i, &p) in orig_pos.iter().enumerate() {
        let pf = [p[0] as f32, p[1] as f32, p[2] as f32];
        let mut d = woff.as_ref().map_or([0.0f32; 3], |w| w[i]);
        for &(shape, v) in &active {
            add_field(shape, v, pf, lm, &mut d);
        }
        out.push([p[0] + d[0] as f64, p[1] + d[1] as f64, p[2] + d[2] as f64]);
    }
    out
}

/// Extracts mesh slider + warp values for change-detection.
pub fn signature(vals: &Values, warp: &[WarpPt]) -> Vec<u32> {
    let mut sig = mesh_signature(vals);
    for w in warp.iter().filter(|w| w.d != [0.0; 3]).take(WARP_MAX) {
        sig.push(w.v);
        sig.push(w.d[0].to_bits());
        sig.push(w.d[1].to_bits());
        sig.push(w.d[2].to_bits());
    }
    sig
}

/// Extracts only the 17 mesh slider values for change-detection.
pub fn mesh_signature(vals: &Values) -> Vec<u32> {
    FACE_CTLS
        .iter()
        .enumerate()
        .filter(|(_, c)| c.mesh.is_some())
        .map(|(i, _)| vals.0[i].to_bits())
        .collect()
}

// ----------------------------------------------------------------------------- in-game Sims 4 sculpt projection & drag

/// Live studio camera snapshot for projecting head vertices into normalized screen coordinates `[0..1, 0..1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CamBasis {
    pub pos: [f32; 3],
    pub right: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
    /// Vertical field of view in degrees.
    pub fov_deg: f32,
    /// Viewport width / height.
    pub aspect: f32,
}

/// Live head pose in world space, anchored directly to the ped's animated head/eye bones so picking & dots
/// track idle sway, head turns, and every character's exact height with zero heading guesswork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PedPose {
    /// World position of the eye midpoint (`(FB_L_EYEBALL + FB_R_EYEBALL) * 0.5`), or estimated from `SKEL_HEAD`.
    pub eye_mid: [f32; 3],
    /// Unit vector pointing toward the character's left (`model +X`).
    pub side: [f32; 3],
    /// Unit vector pointing up (`model +Z`).
    pub up: [f32; 3],
    /// Unit vector pointing forward out of the face (`model -Y`).
    pub fwd: [f32; 3],
}

impl PedPose {
    /// Builds a live `PedPose` from world bone positions (`FB_L_EYEBALL`, `FB_R_EYEBALL`, `SKEL_HEAD`, `SKEL_NECK1`).
    pub fn from_bones(el: [f32; 3], er: [f32; 3], head: [f32; 3], neck: [f32; 3]) -> Option<Self> {
        let [side, up, fwd] = crate::face::head_frame(el, er, head, neck)?;
        let eye_mid = [(el[0] + er[0]) * 0.5, (el[1] + er[1]) * 0.5, (el[2] + er[2]) * 0.5];
        Some(Self { eye_mid, side, up, fwd })
    }

    /// Fallback live `PedPose` when eyeball bones are absent (e.g. NPCs like Cal or Jason):
    /// derives head axes from `SKEL_L_UPPERARM`, `SKEL_R_UPPERARM`, `SKEL_HEAD`, and `SKEL_NECK1`
    /// (matching `face_sculpt.rs`) and estimates `eye_mid` forward/up from `SKEL_HEAD`.
    pub fn from_arms(l_arm: [f32; 3], r_arm: [f32; 3], head: [f32; 3], neck: [f32; 3]) -> Option<Self> {
        let [side, up, fwd] = crate::face::head_frame_from_arms(l_arm, r_arm, head, neck)?;
        let eye_mid = [
            head[0] + fwd[0] * 0.08 + up[0] * 0.02,
            head[1] + fwd[1] * 0.08 + up[1] * 0.02,
            head[2] + fwd[2] * 0.08 + up[2] * 0.02,
        ];
        Some(Self { eye_mid, side, up, fwd })
    }

    /// Fallback pose from entity origin (`GET_ENTITY_COORDS`) + heading (radians, ped forward = `(-sin h, cos h)`).
    pub fn from_entity(origin: [f32; 3], heading: f32, lm: &Landmarks) -> Self {
        let (s, c) = heading.sin_cos();
        let fwd = [-s, c, 0.0];
        let side = [-c, -s, 0.0];
        let up = [0.0, 0.0, 1.0];
        let anchor = eye_anchor_model(lm);
        let eye_mid = [
            origin[0] + side[0] * anchor[0] - fwd[0] * anchor[1],
            origin[1] + side[1] * anchor[0] - fwd[1] * anchor[1],
            origin[2] + anchor[2],
        ];
        Self { eye_mid, side, up, fwd }
    }
}

/// Approximate midpoint between the two eyes in ped-local head mesh space (`model -Y` forward, `+Z` up).
#[inline]
pub fn eye_anchor_model(lm: &Landmarks) -> [f32; 3] {
    [0.0, lm.tip_y + 0.036, lm.tip_z + 0.032]
}

/// Mesh bounding-box center in ped-local head mesh space (for front-hemisphere culling).
#[inline]
pub fn head_center_model(lm: &Landmarks) -> [f32; 3] {
    lm.center
}

/// Transforms a ped-local head vertex `(model faces -Y, +Z up, +X ped-left)` to GTA world space,
/// scaling displacements from the eye anchor by `body_size` (defaulting to `1.0` if `<= 0` or non-finite).
#[inline]
pub fn model_to_world_scaled(pos: [f32; 3], lm: &Landmarks, pose: &PedPose, body_size: f32) -> [f32; 3] {
    let s = if body_size.is_finite() && body_size > 0.0 { body_size } else { 1.0 };
    let a = eye_anchor_model(lm);
    let dx = (pos[0] - a[0]) * s;
    let dy = (pos[1] - a[1]) * s;
    let dz = (pos[2] - a[2]) * s;
    [
        pose.eye_mid[0] + pose.side[0] * dx - pose.fwd[0] * dy + pose.up[0] * dz,
        pose.eye_mid[1] + pose.side[1] * dx - pose.fwd[1] * dy + pose.up[1] * dz,
        pose.eye_mid[2] + pose.side[2] * dx - pose.fwd[2] * dy + pose.up[2] * dz,
    ]
}

/// Transforms a ped-local head vertex `(model faces -Y, +Z up, +X ped-left)` to GTA world space at unit scale.
#[inline]
pub fn model_to_world(pose: &PedPose, lm: &Landmarks, p: [f64; 3]) -> [f32; 3] {
    model_to_world_scaled([p[0] as f32, p[1] as f32, p[2] as f32], lm, pose, 1.0)
}

/// True when `pos_model` lies on the camera-facing front hemisphere relative to the mesh bounding-box center `lm.center`.
/// Used by both vertex picking and the overlay sculpt-dot renderer to cull back-of-head points.
#[inline]
pub fn is_front_facing(pos_model: [f32; 3], lm: &Landmarks, pose: &PedPose, cam_pos: [f32; 3], body_size: f32) -> bool {
    let s = if body_size.is_finite() && body_size > 0.0 { body_size } else { 1.0 };
    let center_w = model_to_world_scaled(lm.center, lm, pose, s);
    let w = model_to_world_scaled(pos_model, lm, pose, s);
    let to_cam = [cam_pos[0] - center_w[0], cam_pos[1] - center_w[1], cam_pos[2] - center_w[2]];
    let tc_len = (to_cam[0] * to_cam[0] + to_cam[1] * to_cam[1] + to_cam[2] * to_cam[2]).sqrt();
    if !tc_len.is_finite() || tc_len <= 1e-4 {
        return false;
    }
    let to_cam = [to_cam[0] / tc_len, to_cam[1] / tc_len, to_cam[2] / tc_len];
    let v = [w[0] - center_w[0], w[1] - center_w[1], w[2] - center_w[2]];
    v[0] * to_cam[0] + v[1] * to_cam[1] + v[2] * to_cam[2] > 0.02 * s
}

/// Transforms a world-space displacement vector back into ped-local model space (exact inverse of `model_to_world`).
#[inline]
pub fn world_delta_to_model(pose: &PedPose, d: [f32; 3]) -> [f32; 3] {
    let dot3 = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    [
        dot3(d, pose.side),
        -dot3(d, pose.fwd),
        dot3(d, pose.up),
    ]
}

/// Projects a world point to normalized screen `(sx, sy)` in `[0..1, 0..1]` and forward depth `t` (metres).
pub fn project_world(cam: &CamBasis, world: [f32; 3]) -> Option<(f32, f32, f32)> {
    if cam.aspect <= 1e-4 || !(5.0..=120.0).contains(&cam.fov_deg) {
        return None;
    }
    let q = [world[0] - cam.pos[0], world[1] - cam.pos[1], world[2] - cam.pos[2]];
    let t = q[0] * cam.forward[0] + q[1] * cam.forward[1] + q[2] * cam.forward[2];
    if t <= 0.02 || !t.is_finite() {
        return None;
    }
    let rx = q[0] * cam.right[0] + q[1] * cam.right[1] + q[2] * cam.right[2];
    let uy = q[0] * cam.up[0] + q[1] * cam.up[1] + q[2] * cam.up[2];
    let tan_y = (cam.fov_deg.to_radians() * 0.5).tan();
    let tan_x = tan_y * cam.aspect;
    let sx = 0.5 + (rx / (t * tan_x)) * 0.5;
    let sy = 0.5 - (uy / (t * tan_y)) * 0.5;
    (sx.is_finite() && sy.is_finite()).then_some((sx, sy, t))
}

/// Clamps a warp handle displacement to `WARP_REACH` (25 mm).
pub fn clamp_warp(d: [f32; 3]) -> [f32; 3] {
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !len.is_finite() {
        [0.0; 3]
    } else if len > WARP_REACH {
        let s = WARP_REACH / len;
        [d[0] * s, d[1] * s, d[2] * s]
    } else {
        d
    }
}

/// Converts normalized screen drag `(dmx, dmy)` + depth drag `d_depth` (metres toward camera) into a model-space delta,
/// accounting for `body_size` (defaulting to `1.0` if `<= 0` or non-finite).
pub fn drag_delta_model_scaled(
    cam: &CamBasis,
    pose: &PedPose,
    depth_t: f32,
    dmx: f32,
    dmy: f32,
    d_depth: f32,
    body_size: f32,
) -> [f32; 3] {
    let s = if body_size.is_finite() && body_size > 0.0 { body_size } else { 1.0 };
    let tan_y = (cam.fov_deg.to_radians() * 0.5).tan();
    let span_y = 2.0 * depth_t * tan_y;
    let span_x = span_y * cam.aspect;
    let dx_m = dmx * span_x;
    let dy_m = -dmy * span_y;
    let world = [
        cam.right[0] * dx_m + cam.up[0] * dy_m - cam.forward[0] * d_depth,
        cam.right[1] * dx_m + cam.up[1] * dy_m - cam.forward[1] * d_depth,
        cam.right[2] * dx_m + cam.up[2] * dy_m - cam.forward[2] * d_depth,
    ];
    let dm = world_delta_to_model(pose, world);
    [dm[0] / s, dm[1] / s, dm[2] / s]
}

/// Converts normalized screen drag `(dmx, dmy)` + depth drag `d_depth` (metres toward camera) into a model-space delta.
pub fn drag_delta_model(cam: &CamBasis, pose: &PedPose, depth_t: f32, dmx: f32, dmy: f32, d_depth: f32) -> [f32; 3] {
    drag_delta_model_scaled(cam, pose, depth_t, dmx, dmy, d_depth, 1.0)
}

/// Symmetry twin vertex across the head midline (`x = 0`), on the rest head positions; returns `v` on the midline.
pub fn across_vertex(orig_pos: &[[f64; 3]], v: u32) -> u32 {
    let Some(&p) = orig_pos.get(v as usize) else { return v };
    if p[0].abs() < 0.0015 {
        return v;
    }
    let target = [-p[0], p[1], p[2]];
    let mut best = v;
    let mut best_d2 = f64::INFINITY;
    for (i, q) in orig_pos.iter().enumerate() {
        let d2 = (q[0] - target[0]).powi(2) + (q[1] - target[1]).powi(2) + (q[2] - target[2]).powi(2);
        if d2 < best_d2 {
            best_d2 = d2;
            best = i as u32;
        }
    }
    best
}

/// Picks the handle or camera-facing front-hemisphere head vertex nearest to normalized screen point `(mx, my)`,
/// with optional per-vertex outward model normals and `body_size` scaling.
/// Returns `(vertex_idx, depth_t, is_existing_handle)`.
#[allow(clippy::too_many_arguments)]
pub fn pick_vertex_with_normals(
    deformed_pos: &[[f64; 3]],
    normals: Option<&[[f32; 3]]>,
    lm: &Landmarks,
    warp: &[WarpPt],
    pose: &PedPose,
    cam: &CamBasis,
    mx: f32,
    my: f32,
    body_size: f32,
) -> Option<(u32, f32, bool)> {
    let s = if body_size.is_finite() && body_size > 0.0 { body_size } else { 1.0 };
    let aspect = cam.aspect.max(0.1);
    let center = model_to_world_scaled(lm.center, lm, pose, s);
    let to_cam = [cam.pos[0] - center[0], cam.pos[1] - center[1], cam.pos[2] - center[2]];
    let tc_len = (to_cam[0] * to_cam[0] + to_cam[1] * to_cam[1] + to_cam[2] * to_cam[2]).sqrt().max(1e-4);
    let to_cam = [to_cam[0] / tc_len, to_cam[1] / tc_len, to_cam[2] / tc_len];
    let front_facing = |idx: usize, w: [f32; 3]| -> bool {
        let v = [w[0] - center[0], w[1] - center[1], w[2] - center[2]];
        if v[0] * to_cam[0] + v[1] * to_cam[1] + v[2] * to_cam[2] <= 0.02 * s {
            return false;
        }
        if let Some(nm) = normals.filter(|ns| ns.len() == deformed_pos.len()).and_then(|ns| ns.get(idx)) {
            let nw = [
                pose.side[0] * nm[0] - pose.fwd[0] * nm[1] + pose.up[0] * nm[2],
                pose.side[1] * nm[0] - pose.fwd[1] * nm[1] + pose.up[1] * nm[2],
                pose.side[2] * nm[0] - pose.fwd[2] * nm[1] + pose.up[2] * nm[2],
            ];
            let vc = [cam.pos[0] - w[0], cam.pos[1] - w[1], cam.pos[2] - w[2]];
            if nw[0] * vc[0] + nw[1] * vc[1] + nw[2] * vc[2] <= 0.0 {
                return false;
            }
        }
        true
    };

    let handle_r2 = 0.018f32 * 0.018f32;
    let mut best_h: Option<(u32, f32, f32)> = None;
    for w in warp.iter().filter(|w| w.d != [0.0; 3]) {
        let idx = w.v as usize;
        let Some(&p) = deformed_pos.get(idx) else { continue };
        let wp = model_to_world_scaled([p[0] as f32, p[1] as f32, p[2] as f32], lm, pose, s);
        if !front_facing(idx, wp) {
            continue;
        }
        let Some((sx, sy, t)) = project_world(cam, wp) else { continue };
        let dx = (sx - mx) * aspect;
        let dy = sy - my;
        let d2 = dx * dx + dy * dy;
        if d2 <= handle_r2 && best_h.is_none_or(|b| d2 < b.2) {
            best_h = Some((w.v, t, d2));
        }
    }
    if let Some((v, t, _)) = best_h {
        return Some((v, t, true));
    }
    let mesh_r2 = 0.012f32 * 0.012f32;
    let mut best_v: Option<(u32, f32, f32)> = None;
    for (i, &p) in deformed_pos.iter().enumerate() {
        let wp = model_to_world_scaled([p[0] as f32, p[1] as f32, p[2] as f32], lm, pose, s);
        if !front_facing(i, wp) {
            continue;
        }
        let Some((sx, sy, t)) = project_world(cam, wp) else { continue };
        let dx = (sx - mx) * aspect;
        let dy = sy - my;
        let d2 = dx * dx + dy * dy;
        if d2 <= mesh_r2 {
            // Strictly prefer the closest-to-camera front-facing vertex along the ray, breaking ties within 2 mm by screen proximity
            let better = best_v.is_none_or(|b| t < b.1 - 0.002 || ((t - b.1).abs() <= 0.002 && d2 < b.2));
            if better {
                best_v = Some((i as u32, t, d2));
            }
        }
    }
    best_v.map(|(v, t, _)| (v, t, false))
}

/// Picks the handle or camera-facing front-hemisphere head vertex nearest to `(mx, my)` with `body_size` scaling.
#[allow(clippy::too_many_arguments)]
pub fn pick_vertex_scaled(
    deformed_pos: &[[f64; 3]],
    lm: &Landmarks,
    warp: &[WarpPt],
    pose: &PedPose,
    cam: &CamBasis,
    mx: f32,
    my: f32,
    body_size: f32,
) -> Option<(u32, f32, bool)> {
    pick_vertex_with_normals(deformed_pos, None, lm, warp, pose, cam, mx, my, body_size)
}

/// Picks the handle or camera-facing front-hemisphere head vertex nearest to normalized screen point `(mx, my)`.
/// Returns `(vertex_idx, depth_t, is_existing_handle)`.
/// Back-of-head vertices (on the far hemisphere facing away from the camera) are culled so hovering the face never
/// grabs points on the back of the head.
pub fn pick_vertex(
    deformed_pos: &[[f64; 3]],
    lm: &Landmarks,
    warp: &[WarpPt],
    pose: &PedPose,
    cam: &CamBasis,
    mx: f32,
    my: f32,
) -> Option<(u32, f32, bool)> {
    pick_vertex_with_normals(deformed_pos, None, lm, warp, pose, cam, mx, my, 1.0)
}

/// Applies a drag delta `move_d` onto vertex `v` (and optional mirror `twin`) starting from `base` handles.
pub fn apply_drag_handles(base: &[WarpPt], v: u32, twin: Option<u32>, move_d: [f32; 3]) -> Vec<WarpPt> {
    let mut out = base.to_vec();
    let get = |id: u32| base.iter().find(|p| p.v == id).map_or([0.0f32; 3], |p| p.d);
    let set = |list: &mut Vec<WarpPt>, id: u32, d: [f32; 3]| {
        if let Some(e) = list.iter_mut().find(|p| p.v == id) {
            e.d = d;
        } else if list.len() < WARP_MAX {
            list.push(WarpPt { v: id, d });
        }
    };
    let own = get(v);
    let mut d = clamp_warp([own[0] + move_d[0], own[1] + move_d[1], own[2] + move_d[2]]);
    if twin == Some(v) {
        d[0] = 0.0; // midline vertex stays on the midline under mirror symmetry
    }
    set(&mut out, v, d);
    if let Some(tw) = twin {
        if tw != v {
            let was = get(tw);
            let td = clamp_warp([was[0] - move_d[0], was[1] + move_d[1], was[2] + move_d[2]]);
            set(&mut out, tw, td);
        }
    }
    out
}

// ----------------------------------------------------------------------------- Sims 4 anatomical zone sculpting

/// Anatomical facial region under the cursor for Sims 4 CAS-style direct sculpting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceZone {
    NoseTip,
    NoseBridge,
    Lips,
    Chin,
    Jaw,
    Cheekbones,
    Cheeks,
    Eyes,
    Ears,
    Head,
    NeckBack,
}

impl FaceZone {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoseTip => "Nose Tip",
            Self::NoseBridge => "Nose Bridge",
            Self::Lips => "Lips",
            Self::Chin => "Chin",
            Self::Jaw => "Jaw",
            Self::Cheekbones => "Cheekbones",
            Self::Cheeks => "Cheeks",
            Self::Eyes => "Eyes",
            Self::Ears => "Ears",
            Self::Head => "Head",
            Self::NeckBack => "Neck & Back",
        }
    }

    /// Face slider keys reset when the user right-clicks this zone.
    pub const fn reset_keys(self) -> &'static [&'static str] {
        match self {
            Self::NoseTip => &["nose_w", "nose_l", "nose_u"],
            Self::NoseBridge => &["nose_b", "nose_w", "nose_l"],
            Self::Lips => &["lip_f", "mouth_w"],
            Self::Chin => &["chin_w", "chin_u", "chin_f", "chin_s"],
            Self::Jaw => &["jaw_wm", "jaw_u", "jaw_f", "jaw_s"],
            Self::Cheekbones => &["cheek_o", "cheek_u", "cheek_s"],
            Self::Cheeks => &["cheek_s", "cheek_o", "cheek_u"],
            Self::Eyes => &["eye_o", "eye_u", "eye_f", "eye_s"],
            Self::Ears => &["ear_o", "ear_u", "ear_s", "ear_lobe"],
            Self::Head => &["head_w", "head_h", "head_d"],
            Self::NeckBack => &["neck_w", "occ", "throat"],
        }
    }
}

/// Classifies a ped-local head surface vertex (`model -Y` forward, `+Z` up, `x = 0` midline) into a Sims 4 facial zone.
pub fn classify_face_zone(pos_model: [f32; 3], lm: &Landmarks) -> FaceZone {
    let [x, y, z] = pos_model;
    let ax = x.abs();
    let ry = y - lm.tip_y;

    if ax < 0.024 && ry < 0.038 && z >= lm.sub_z - 0.006 && z <= lm.tip_z + 0.014 {
        return FaceZone::NoseTip;
    }
    if ax < 0.020 && ry < 0.052 && z > lm.tip_z + 0.014 && z <= lm.tip_z + 0.044 {
        return FaceZone::NoseBridge;
    }
    if ax >= 0.014 && ax <= 0.058 && ry < 0.072 && z > lm.tip_z + 0.012 && z <= lm.tip_z + 0.054 {
        return FaceZone::Eyes;
    }
    if ax < 0.044 && ry < 0.058 && z >= lm.mouth_z - 0.018 && z < lm.sub_z - 0.004 {
        return FaceZone::Lips;
    }
    if ax < 0.036 && ry < 0.078 && z >= lm.m_z - 0.034 && z < lm.mouth_z - 0.016 {
        return FaceZone::Chin;
    }
    if ax >= 0.060 && (0.062..=0.148).contains(&ry) && z >= lm.mouth_z - 0.012 && z <= lm.tip_z + 0.046 {
        return FaceZone::Ears;
    }
    if ax >= 0.028 && ry < 0.138 && z >= lm.m_z - 0.036 && z <= lm.mouth_z + 0.012 {
        return FaceZone::Jaw;
    }
    if ax >= 0.032 && ry < 0.108 && z > lm.tip_z - 0.014 && z <= lm.tip_z + 0.028 {
        return FaceZone::Cheekbones;
    }
    if ax >= 0.026 && ry < 0.108 && z > lm.mouth_z - 0.010 && z <= lm.tip_z - 0.014 {
        return FaceZone::Cheeks;
    }
    if z < lm.m_z - 0.024 || ry > 0.142 {
        return FaceZone::NeckBack;
    }
    FaceZone::Head
}

/// True when the camera is turned sideways (> ~55 deg off face front) so dragging adjusts profile/depth sliders.
pub fn is_profile_view(cam: &CamBasis, pose: &PedPose) -> bool {
    let front_dot = -(cam.forward[0] * pose.fwd[0] + cam.forward[1] * pose.fwd[1] + cam.forward[2] * pose.fwd[2]);
    front_dot.abs() < 0.58
}

/// One control bound to a drag axis: `(FACE_CTLS index, sign * range_scale)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneAxis {
    pub ctl: usize,
    /// `+1.0` or `-1.0` direction multiplier applied to the normalized drag delta.
    pub sign: f32,
}

/// Active Sims 4 drag mapping for a hovered/grabbed facial zone at the current camera angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneDragMap {
    pub zone: FaceZone,
    pub profile: bool,
    /// Horizontal mouse drag control (screen +X = right).
    pub h: Option<ZoneAxis>,
    /// Vertical mouse drag control (screen +Y = down).
    pub v: Option<ZoneAxis>,
    /// Scroll wheel / Shift+drag control (wheel up = positive).
    pub w: Option<ZoneAxis>,
    /// Human-readable active axes hint (e.g. `"Width / Length"` or `"Forward / Height"`).
    pub axes: &'static str,
}

impl ZoneDragMap {
    pub fn dirs(&self) -> u8 {
        u8::from(self.h.is_some()) | (u8::from(self.v.is_some()) << 1) | (u8::from(self.w.is_some()) << 2)
    }
}

/// Builds the angle-aware Sims 4 drag mapping for `zone` at hit point `hit_model`.
/// Pulling outward away from the face midline widens symmetric features; in profile view, pulling in the face's
/// forward direction extends nose/chin/jaw/head forward regardless of whether the character faces left or right.
pub fn zone_drag_map(
    zone: FaceZone,
    hit_model: [f32; 3],
    lm: &Landmarks,
    pose: &PedPose,
    cam: &CamBasis,
    body_size: f32,
) -> ZoneDragMap {
    let profile = is_profile_view(cam, pose);
    // Screen outward sign for symmetric width sliders: pulling away from the projected head midline widens (+1).
    let outward_sign = match (
        project_world(cam, model_to_world_scaled(lm.center, lm, pose, body_size)),
        project_world(cam, model_to_world_scaled(hit_model, lm, pose, body_size)),
    ) {
        (Some((cx, _, _)), Some((hx, _, _))) if (hx - cx).abs() > 0.006 => {
            if hx >= cx { 1.0 } else { -1.0 }
        }
        _ => 1.0,
    };
    // Screen forward sign for profile depth sliders: dragging in the direction the face points extends forward (+1).
    let fwd_dot = cam.right[0] * pose.fwd[0] + cam.right[1] * pose.fwd[1] + cam.right[2] * pose.fwd[2];
    let fwd_sign = if fwd_dot >= 0.0 { 1.0 } else { -1.0 };

    let ax = |key: &str, sign: f32| crate::face::find(key).map(|ctl| ZoneAxis { ctl, sign });
    let (h, v, w, axes) = match (zone, profile) {
        (FaceZone::NoseTip, false) => (ax("nose_w", outward_sign), ax("nose_u", -1.0), ax("nose_l", 1.0), "Width / Tip Height"),
        (FaceZone::NoseTip, true) => (ax("nose_l", fwd_sign), ax("nose_u", -1.0), ax("nose_w", 1.0), "Length / Tip Height"),
        (FaceZone::NoseBridge, false) => (ax("nose_w", outward_sign), ax("nose_b", -1.0), ax("nose_l", 1.0), "Width / Bridge"),
        (FaceZone::NoseBridge, true) => (ax("nose_b", fwd_sign), ax("nose_u", -1.0), ax("nose_l", 1.0), "Bridge / Tip Height"),
        (FaceZone::Lips, false) => (ax("mouth_w", outward_sign), ax("lip_f", -1.0), ax("lip_f", 1.0), "Mouth Width / Lip Fullness"),
        (FaceZone::Lips, true) => (ax("lip_f", fwd_sign), ax("lip_f", -1.0), ax("mouth_w", 1.0), "Lip Fullness"),
        (FaceZone::Chin, false) => (ax("chin_w", outward_sign), ax("chin_u", -1.0), ax("chin_s", 1.0), "Width / Height"),
        (FaceZone::Chin, true) => (ax("chin_f", fwd_sign), ax("chin_u", -1.0), ax("chin_s", 1.0), "Forward / Height"),
        (FaceZone::Jaw, false) => (ax("jaw_wm", outward_sign), ax("jaw_u", 1.0), ax("jaw_s", 1.0), "Width / Length"),
        (FaceZone::Jaw, true) => (ax("jaw_f", fwd_sign), ax("jaw_u", 1.0), ax("jaw_s", 1.0), "Forward / Length"),
        (FaceZone::Cheekbones, false) => (ax("cheek_o", outward_sign), ax("cheek_u", -1.0), ax("cheek_s", 1.0), "Cheekbones / Height"),
        (FaceZone::Cheekbones, true) => (ax("cheek_s", fwd_sign), ax("cheek_u", -1.0), ax("cheek_o", 1.0), "Fullness / Height"),
        (FaceZone::Cheeks, false) => (ax("cheek_s", outward_sign), ax("cheek_u", -1.0), ax("cheek_o", 1.0), "Fullness / Height"),
        (FaceZone::Cheeks, true) => (ax("cheek_s", fwd_sign), ax("cheek_u", -1.0), ax("cheek_o", 1.0), "Fullness / Height"),
        (FaceZone::Eyes, false) => (ax("eye_o", outward_sign), ax("eye_u", -1.0), ax("eye_s", 1.0), "Spacing / Height • Wheel: Size"),
        (FaceZone::Eyes, true) => (ax("eye_f", fwd_sign), ax("eye_u", -1.0), ax("eye_s", 1.0), "Depth / Height • Wheel: Size"),
        (FaceZone::Ears, false) => (ax("ear_o", outward_sign), ax("ear_u", -1.0), ax("ear_s", 1.0), "Flare / Height • Wheel: Size"),
        (FaceZone::Ears, true) => (ax("ear_o", -fwd_sign), ax("ear_u", -1.0), ax("ear_s", 1.0), "Flare / Height • Wheel: Size"),
        (FaceZone::Head, false) => (ax("head_w", outward_sign), ax("head_h", -1.0), ax("head_d", 1.0), "Width / Height"),
        (FaceZone::Head, true) => (ax("head_d", fwd_sign), ax("head_h", -1.0), ax("head_w", 1.0), "Depth / Height"),
        (FaceZone::NeckBack, false) => (ax("neck_w", outward_sign), ax("throat", -1.0), ax("occ", 1.0), "Neck Width / Throat"),
        (FaceZone::NeckBack, true) => {
            if hit_model[1] > lm.center[1] {
                (ax("occ", -fwd_sign), ax("neck_w", -1.0), ax("head_d", 1.0), "Back of Head")
            } else {
                (ax("throat", fwd_sign), ax("neck_w", -1.0), ax("jaw_f", 1.0), "Throat")
            }
        }
    };
    ZoneDragMap { zone, profile, h, v, w, axes }
}

/// Formats one face slider value cleanly (`+12%` for scales, `-1.4 mm` for moves).
pub fn format_ctl_value(ctl: usize, v: f32) -> String {
    use crate::face::FKind::*;
    let Some(c) = FACE_CTLS.get(ctl) else { return String::new() };
    match c.kind {
        ScaleSide | ScaleUp | ScaleFwd | ScaleAll => format!("{:+.0}%", v * 100.0),
        _ => format!("{:+.1} mm", v * 1000.0),
    }
}

/// Applies normalized screen drag `(dmx, dmy)` + accumulated wheel/depth steps onto `base` slider values using `map`.
/// Full slider span corresponds to ~`0.16` normalized screen drag (~250 px at 1080p) for smooth, tactile Sims 4 control.
pub fn apply_zone_drag(
    base: &Values,
    map: &ZoneDragMap,
    dmx: f32,
    dmy: f32,
    wheel_steps: f32,
    shift_held: bool,
) -> (Values, String) {
    const DRAG_SPAN: f32 = 0.16;
    const WHEEL_STEP_SHARE: f32 = 0.08;
    let mut vals = *base;
    let mut apply_axis = |axis: ZoneAxis, delta_norm: f32| -> Option<(usize, f32)> {
        let c = FACE_CTLS.get(axis.ctl)?;
        let span = c.hi - c.lo;
        let next = (vals.0[axis.ctl] + axis.sign * delta_norm * span).clamp(c.lo, c.hi);
        vals.set(axis.ctl, next);
        Some((axis.ctl, vals.0[axis.ctl]))
    };

    let mut parts: Vec<String> = Vec::with_capacity(2);
    if shift_held {
        if let Some(w_ax) = map.w {
            let delta = (-dmy / DRAG_SPAN) + wheel_steps * WHEEL_STEP_SHARE;
            if let Some((i, v)) = apply_axis(w_ax, delta) {
                parts.push(format!("{} {}", FACE_CTLS[i].label, format_ctl_value(i, v)));
            }
        }
    } else {
        if let Some(h_ax) = map.h {
            if let Some((i, v)) = apply_axis(h_ax, dmx / DRAG_SPAN) {
                parts.push(format_ctl_value(i, v));
            }
        }
        if let Some(v_ax) = map.v {
            // Avoid double-applying when lips profile maps both H and V to lip_f.
            if map.h.is_none_or(|h| h.ctl != v_ax.ctl) {
                if let Some((i, v)) = apply_axis(v_ax, dmy / DRAG_SPAN) {
                    parts.push(format_ctl_value(i, v));
                }
            }
        }
        if wheel_steps.abs() > 1e-4 {
            if let Some(w_ax) = map.w {
                if let Some((i, v)) = apply_axis(w_ax, wheel_steps * WHEEL_STEP_SHARE) {
                    if map.h.is_none_or(|h| h.ctl != i) && map.v.is_none_or(|v| v.ctl != i) {
                        parts.push(format!("{} {}", FACE_CTLS[i].label, format_ctl_value(i, v)));
                    }
                }
            }
        }
    }
    (vals, parts.join("  /  "))
}

/// What a head's position words hold right now, against the game's own words and the last words we wrote there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Exactly the game's own words.
    Stock,
    /// Exactly what we last wrote.
    Ours,
    /// Anything else (a freed blob handed to another object, a reloaded head): never written over, the head is
    /// dropped and searched for again (Modmee facemesh.inc fm_holds; a freed blob keeps its header: two crashes 12-10).
    Foreign,
}

/// The whole word block read just before a write or restore. `ours` is the last write (None when we hold none).
pub fn held(now: &[u64], stock: &[u64], ours: Option<&[u64]>) -> Held {
    if now.len() != stock.len() {
        Held::Foreign
    } else if now == stock {
        Held::Stock
    } else if ours.is_some_and(|o| o == now) {
        Held::Ours
    } else {
        Held::Foreign
    }
}

/// The face values in memory belong to one model (`values_model`); they are written onto a head only while that is
/// the model of the ped the head belongs to (Modmee sculpt.inc 494-521: another character's values never land on this
/// head after a switch).
pub fn values_fit(values_model: u64, ped_model: Option<u64>) -> bool {
    values_model != 0 && ped_model == Some(values_model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_words() {
        let stock = [1u64, 2, 3];
        let ours = [1u64, 9, 3];
        assert_eq!(held(&stock, &stock, None), Held::Stock);
        assert_eq!(held(&stock, &stock, Some(&ours)), Held::Stock);
        assert_eq!(held(&ours, &stock, Some(&ours)), Held::Ours);
        assert_eq!(held(&ours, &stock, None), Held::Foreign);
        assert_eq!(held(&[1, 9, 4], &stock, Some(&ours)), Held::Foreign);
        assert_eq!(held(&[1, 2], &stock, None), Held::Foreign, "a shorter block is not this head");
    }

    #[test]
    fn sims4_zone_classification_and_outward_sign() {
        let lm = Landmarks {
            tip_y: -0.11,
            tip_z: 1.65,
            m_z: 1.56,
            mouth_z: 1.611,
            pog_z: 1.578,
            sub_z: 1.631,
            center: [0.0, -0.02, 1.65],
        };
        assert_eq!(classify_face_zone([0.0, -0.108, 1.65], &lm), FaceZone::NoseTip);
        assert_eq!(classify_face_zone([0.0, -0.095, 1.675], &lm), FaceZone::NoseBridge);
        assert_eq!(classify_face_zone([0.032, -0.085, 1.685], &lm), FaceZone::Eyes);
        assert_eq!(classify_face_zone([0.010, -0.095, 1.610], &lm), FaceZone::Lips);
        assert_eq!(classify_face_zone([0.010, -0.085, 1.575], &lm), FaceZone::Chin);
        assert_eq!(classify_face_zone([0.055, -0.060, 1.580], &lm), FaceZone::Jaw);
        assert_eq!(classify_face_zone([0.050, -0.065, 1.655], &lm), FaceZone::Cheekbones);
        assert_eq!(classify_face_zone([0.075, -0.020, 1.660], &lm), FaceZone::Ears);
        assert_eq!(classify_face_zone([0.0, -0.070, 1.730], &lm), FaceZone::Head);

        // Front camera looking at face (-Y forward -> world +Y), ped left = -X (screen right), right = +X (screen left).
        let pose = PedPose {
            eye_mid: [0.0, 0.0, 1.68],
            side: [1.0, 0.0, 0.0],
            up: [0.0, 0.0, 1.0],
            fwd: [0.0, 1.0, 0.0],
        };
        let cam_front = CamBasis {
            pos: [0.0, 0.65, 1.68],
            right: [1.0, 0.0, 0.0],
            forward: [0.0, -1.0, 0.0],
            up: [0.0, 0.0, 1.0],
            fov_deg: 24.0,
            aspect: 16.0 / 9.0,
        };
        assert!(!is_profile_view(&cam_front, &pose));
        // Right side of screen (+X) widens when dragging right (+dmx); left side (-X) widens when dragging left (-dmx).
        let m_right = zone_drag_map(FaceZone::Jaw, [0.055, -0.06, 1.58], &lm, &pose, &cam_front, 1.0);
        let m_left = zone_drag_map(FaceZone::Jaw, [-0.055, -0.06, 1.58], &lm, &pose, &cam_front, 1.0);
        assert_eq!(m_right.h.unwrap().sign, 1.0);
        assert_eq!(m_left.h.unwrap().sign, -1.0);
        let (v_out, _) = apply_zone_drag(&Values::default(), &m_left, -0.08, 0.0, 0.0, false);
        assert!(v_out.0[m_left.h.unwrap().ctl] > 0.0, "pulling left jaw outward widens jaw");

        // Profile camera from the side -> profile=true, dragging chin forward increases chin_f.
        let cam_side = CamBasis {
            pos: [0.65, 0.0, 1.68],
            right: [0.0, 1.0, 0.0],
            forward: [-1.0, 0.0, 0.0],
            up: [0.0, 0.0, 1.0],
            fov_deg: 24.0,
            aspect: 16.0 / 9.0,
        };
        assert!(is_profile_view(&cam_side, &pose));
        let m_chin = zone_drag_map(FaceZone::Chin, [0.0, -0.085, 1.575], &lm, &pose, &cam_side, 1.0);
        assert!(m_chin.profile);
        assert_eq!(m_chin.h.unwrap().ctl, crate::face::find("chin_f").unwrap());
        let (v_fwd, _) = apply_zone_drag(&Values::default(), &m_chin, 0.08, 0.0, 0.0, false);
        assert!(v_fwd.0[m_chin.h.unwrap().ctl] > 0.0, "pulling chin forward in profile increases chin_f");
    }

    #[test]
    fn values_belong_to_their_model() {
        assert!(values_fit(0xAA, Some(0xAA)));
        assert!(!values_fit(0xAA, Some(0xBB)), "after a switch the other character's values are not written");
        assert!(!values_fit(0, Some(0)), "nothing loaded");
        assert!(!values_fit(0xAA, None));
    }

    #[test]
    fn word_quantization_round_trip() {
        for &(a, b, c) in &[(0, 0, 0), (0x00ff_ffff, 0x00ff_ffff, 0xffff), (0x123456, 0xabcdef, 0x4321)] {
            let q = encode_word(a, b, c);
            assert_eq!(decode_word(q), (a, b, c));
        }
    }

    #[test]
    fn parse_header_and_deform_nose_and_chin() {
        let mut hdr_bytes = [0u8; 0x80];
        hdr_bytes[0..8].copy_from_slice(&FM_SIG_L0.to_le_bytes());
        // stream 1 offset = 0x80 + 1200 * 8 = 9728 => v = (9728 / 2) << 8 = 4864 << 8
        let s1 = (4864u32) << 8;
        hdr_bytes[4..8].copy_from_slice(&s1.to_le_bytes());
        let base = [0.40f32, -0.15f32, -0.12f32];
        let step = [1e-7f32, 1e-7f32, 1e-5f32];
        for i in 0..3 {
            hdr_bytes[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&base[i].to_le_bytes());
            hdr_bytes[0x70 + i * 4..0x74 + i * 4].copy_from_slice(&step[i].to_le_bytes());
        }
        let hdr = parse_header(&hdr_bytes).unwrap();
        assert_eq!(hdr.count, 1200);

        // Synthetic head point cloud: nose tip at (0, -0.10, 0.58), chin menton at (0, -0.08, 0.50), plus fillers
        let mut pos = vec![[0.05, 0.0, 0.55]; 1200];
        pos[0] = [0.0, -0.10, 0.58]; // nose tip
        pos[1] = [0.0, -0.08, 0.50]; // menton (chin bottom)
        pos[2] = [0.045, -0.05, 0.58]; // cheekbone
        let orig_words: Vec<u64> = pos.iter().map(|p| encode_pos(&hdr, p[0], p[1], p[2])).collect();
        let lm = detect_landmarks(&pos).unwrap();
        assert!((lm.tip_y - (-0.10)).abs() < 1e-5);
        assert!((lm.m_z - 0.50).abs() < 1e-5);

        // Zero values: byte-identical
        let zero = Values::default();
        assert_eq!(deform_vertices(&hdr, &orig_words, &pos, &lm, &zero), orig_words);

        // Raise nose tip height (+5 mm) and push cheekbones out (+8 mm)
        let mut vals = Values::default();
        vals.set(crate::face::find("nose_u").unwrap(), 0.005);
        vals.set(crate::face::find("cheek_o").unwrap(), 0.008);
        let out = deform_vertices(&hdr, &orig_words, &pos, &lm, &vals);
        let p0 = decode_pos(&hdr, out[0]);
        assert!(p0[2] > pos[0][2] + 0.003, "nose tip should move up: {} vs {}", p0[2], pos[0][2]);
        let p2 = decode_pos(&hdr, out[2]);
        assert!(p2[0] > pos[2][0] + 0.001, "cheekbone should move outward: {} vs {}", p2[0], pos[2][0]);
    }

    #[test]
    fn only_a_face_shaped_mesh_has_landmarks() {
        // a flat sheet and a body-sized piece in the same vertex format are no heads
        let sheet: Vec<[f64; 3]> = (0..2000).map(|i| [f64::from(i % 50) * 0.01, 0.0, f64::from(i / 50) * 0.01]).collect();
        assert!(detect_landmarks(&sheet).is_none());
        let body: Vec<[f64; 3]> = (0..2000).map(|i| [0.0, if i == 0 { -0.3 } else { 0.0 }, f64::from(i) * 0.001]).collect();
        assert!(detect_landmarks(&body).is_none());
        assert!(detect_landmarks(&sheet[..900]).is_none(), "too few vertices");
    }

    fn test_hdr() -> HeadHeader {
        let mut b = [0u8; 0x80];
        b[0..8].copy_from_slice(&FM_SIG_L0.to_le_bytes());
        let s1 = (4864u32) << 8;
        b[4..8].copy_from_slice(&s1.to_le_bytes());
        let base = [-0.20f32, -0.20f32, -0.20f32];
        let step = [1e-6f32, 1e-6f32, 1e-5f32];
        for i in 0..3 {
            b[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&base[i].to_le_bytes());
            b[0x70 + i * 4..0x74 + i * 4].copy_from_slice(&step[i].to_le_bytes());
        }
        parse_header(&b).unwrap()
    }

    fn lms() -> Landmarks {
        Landmarks { tip_y: -0.10, tip_z: 0.58, m_z: 0.50, mouth_z: 0.54, pog_z: 0.51, sub_z: 0.55, center: [0.0, 0.015, 0.595] }
    }

    fn patch() -> Vec<[f64; 3]> {
        (0..1200).map(|i| [f64::from(i % 40) * 0.01, f64::from(i / 40) * 0.01, 0.0]).collect()
    }

    #[test]
    fn warp_with_no_handles_changes_nothing() {
        let pos = patch();
        assert!(warp_offsets(&pos, &[]).is_none());
        assert!(warp_offsets(&pos, &[WarpPt { v: 5, d: [0.0; 3] }]).is_none(), "a handle at rest");
        assert!(warp_offsets(&pos, &[WarpPt { v: 5000, d: [0.01, 0.0, 0.0] }]).is_none(), "a vertex the head lacks");
        let hdr = test_hdr();
        let words: Vec<u64> = pos.iter().map(|p| encode_pos(&hdr, p[0], p[1], p[2])).collect();
        let lm = lms();
        assert_eq!(deform(&hdr, &words, &pos, &lm, &Values::default(), &[]), words);
    }

    #[test]
    fn one_handle_moves_its_vertex_and_fades_with_distance() {
        let pos = patch();
        let at = 15 * 40 + 20;
        let off = warp_offsets(&pos, &[WarpPt { v: at as u32, d: [0.0, 0.0, 0.010] }]).unwrap();
        let own = off[at][2];
        assert!((own - 0.010 / (1.0 + WARP_RIDGE as f32)).abs() < 2e-4, "handle vertex reaches its move: {own}");
        assert!(off[at][0].abs() < 1e-7 && off[at][1].abs() < 1e-7);
        let row: Vec<f32> = (0..10).map(|k| off[at + k][2]).collect();
        assert!(row.windows(2).all(|w| w[1] < w[0]), "fades with distance: {row:?}");
        assert_eq!(off[0][2], 0.0);
        assert!((off[at + 4][2] - off[at - 4][2]).abs() < 1e-6);
    }

    #[test]
    fn two_handles_each_land_on_their_move() {
        let pos = patch();
        let (a, b) = (15 * 40 + 10, 15 * 40 + 14);
        let off = warp_offsets(&pos, &[WarpPt { v: a as u32, d: [0.0, 0.0, 0.010] }, WarpPt { v: b as u32, d: [0.0, 0.0, -0.010] }]).unwrap();
        assert!((off[a][2] - 0.010).abs() < 1.5e-3, "a: {}", off[a][2]);
        assert!((off[b][2] + 0.010).abs() < 1.5e-3, "b: {}", off[b][2]);
        assert!(off[a + 2][2].abs() < 0.003);
        let off2 = warp_offsets(&pos, &[WarpPt { v: a as u32, d: [0.0, 0.0, 0.010] }, WarpPt { v: b as u32, d: [0.0, 0.0, 0.010] }]).unwrap();
        assert!(off2[a + 2][2] < 0.0125 && off2[a + 2][2] > 0.008);
    }

    #[test]
    fn warp_counts_as_active_and_changes_the_signature() {
        let v = Values::default();
        assert!(!any_active(&v, &[]));
        assert!(!any_active(&v, &[WarpPt { v: 1, d: [0.0; 3] }]));
        assert!(any_active(&v, &[WarpPt { v: 1, d: [0.001, 0.0, 0.0] }]));
        let a = signature(&v, &[WarpPt { v: 1, d: [0.001, 0.0, 0.0] }]);
        let b = signature(&v, &[WarpPt { v: 1, d: [0.002, 0.0, 0.0] }]);
        let c = signature(&v, &[WarpPt { v: 2, d: [0.001, 0.0, 0.0] }]);
        assert!(a != b && a != c && b != c && a != signature(&v, &[]));
    }

    #[test]
    fn model_to_world_and_delta_round_trip_and_pick_prefers_front_surface() {
        let lm = lms();
        let pose = PedPose::from_entity([10.0, 20.0, 5.0], 1.1, &lm);
        let p0 = [0.04, -0.10, 0.58];
        let dm = [0.005f32, -0.003, 0.004];
        let w0 = model_to_world(&pose, &lm, p0);
        let w1 = model_to_world(&pose, &lm, [p0[0] + dm[0] as f64, p0[1] + dm[1] as f64, p0[2] + dm[2] as f64]);
        let dw = [w1[0] - w0[0], w1[1] - w0[1], w1[2] - w0[2]];
        let back = world_delta_to_model(&pose, dw);
        for k in 0..3 {
            assert!((back[k] - dm[k]).abs() < 1e-5, "axis {k}: {} vs {}", back[k], dm[k]);
        }

        // Camera in front of ped at heading=0 (ped faces +Y, camera stands at +Y looking -Y)
        let pose0 = PedPose::from_entity([0.0, 0.0, 0.0], 0.0, &lm);
        let cam = CamBasis {
            pos: [0.0, 0.60, 0.58],
            right: [-1.0, 0.0, 0.0],
            forward: [0.0, -1.0, 0.0],
            up: [0.0, 0.0, 1.0],
            fov_deg: 32.0,
            aspect: 16.0 / 9.0,
        };
        let verts = vec![
            [0.0, -0.10, 0.58], // v0: nose tip (front hemisphere)
            [0.0, 0.10, 0.58],  // v1: back of skull (back hemisphere — must be culled!)
            [0.05, -0.08, 0.58], // v2: left cheek
            [-0.05, -0.08, 0.58], // v3: right cheek
        ];
        // Picking at screen center (0.5, 0.5) must hit front nose tip v0, never back of skull v1.
        let hit = pick_vertex(&verts, &lm, &[], &pose0, &cam, 0.5, 0.5).unwrap();
        assert_eq!(hit.0, 0);
        assert!(!hit.2);
        // Even if only back-of-head vertices exist, front-hemisphere culling refuses to grab the back of the head!
        assert!(pick_vertex(&[[0.0, 0.10, 0.58]], &lm, &[], &pose0, &cam, 0.5, 0.5).is_none());
        // Existing handle on v2 wins when clicking near v2.
        let (sx2, sy2, _) = project_world(&cam, model_to_world(&pose0, &lm, verts[2])).unwrap();
        let h_hit = pick_vertex(&verts, &lm, &[WarpPt { v: 2, d: [0.004, 0.0, 0.0] }], &pose0, &cam, sx2 + 0.002, sy2).unwrap();
        assert_eq!(h_hit.0, 2);
        assert!(h_hit.2);
        // Symmetry twin & mirrored drag
        assert_eq!(across_vertex(&verts, 0), 0);
        assert_eq!(across_vertex(&verts, 2), 3);
        let moved = apply_drag_handles(&[], 2, Some(3), [0.005, -0.002, 0.003]);
        assert_eq!(moved.len(), 2);
        assert_eq!(moved[0], WarpPt { v: 2, d: [0.005, -0.002, 0.003] });
        assert_eq!(moved[1], WarpPt { v: 3, d: [-0.005, -0.002, 0.003] });
        // Midline vertex stays x=0 under mirror symmetry
        let mid = apply_drag_handles(&[], 0, Some(0), [0.008, -0.004, 0.002]);
        assert_eq!(mid[0], WarpPt { v: 0, d: [0.0, -0.004, 0.002] });
        // Front-facing dot helper matches pick_vertex culling
        assert!(is_front_facing([0.0, -0.10, 0.58], &lm, &pose0, cam.pos, 1.0));
        assert!(!is_front_facing([0.0, 0.10, 0.58], &lm, &pose0, cam.pos, 1.0));
    }

    #[test]
    fn axis_mode_encode_decode_round_trip_all_modes_and_rejects_invalid() {
        let make_hdr = |mode: u32| -> [u8; 0x80] {
            let mut b = [0u8; 0x80];
            b[0..4].copy_from_slice(&0x4042u32.to_le_bytes());
            let s1 = (4864u32) << 8;
            b[4..8].copy_from_slice(&s1.to_le_bytes());
            let base = [-0.50f32, -0.50f32, -0.50f32];
            let step = [1e-7f32, 1e-7f32, 2e-5f32];
            for i in 0..3 {
                b[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&base[i].to_le_bytes());
                b[0x70 + i * 4..0x74 + i * 4].copy_from_slice(&step[i].to_le_bytes());
            }
            b[0x6c..0x70].copy_from_slice(&mode.to_le_bytes());
            b
        };
        assert!(parse_header(&make_hdr(3)).is_none(), "axis_mode > 2 must be rejected");
        assert!(parse_header(&make_hdr(99)).is_none());

        let sample = [0.042, -0.115, 0.573];
        for mode in 0..=2u32 {
            let hdr = parse_header(&make_hdr(mode)).expect("valid mode");
            assert_eq!(hdr.axis_mode, mode);
            let q = encode_pos(&hdr, sample[0], sample[1], sample[2]);
            let back = decode_pos(&hdr, q);
            for k in 0..3 {
                assert!(
                    (back[k] - sample[k]).abs() < 2e-5,
                    "mode {mode} axis {k}: got {} expected {}",
                    back[k],
                    sample[k]
                );
            }
            // Verify the 16-bit slot (c) actually carries axis `mode` (0->X, 1->Y, 2->Z)
            let (_, _, c) = decode_word(q);
            let c_val = hdr.base[2] as f64 + hdr.step[2] as f64 * c as f64;
            assert!(
                (c_val - sample[mode as usize]).abs() < 2e-5,
                "mode {mode}: 16-bit slot c decoded {c_val} vs sample[{mode}]={}",
                sample[mode as usize]
            );
        }
    }

    #[test]
    fn head_box_and_scaled_backface_and_arm_pose() {
        let head_cloud = [
            [-0.088, -0.105, 0.44],
            [0.088, 0.105, 0.73],
        ];
        assert!(is_head_box(&head_cloud));
        // Too small (accessory / earring)
        assert!(!is_head_box(&[[0.07, -0.02, 0.58], [0.09, 0.0, 0.62]]));
        // Too large (full body)
        assert!(!is_head_box(&[[-0.25, -0.15, -0.90], [0.25, 0.15, 0.75]]));
        // Off-center
        assert!(!is_head_box(&[[0.02, -0.10, 0.44], [0.22, 0.10, 0.73]]));

        // PedPose::from_arms matches PedPose::from_bones axes when facing +Y
        let head = [0.0, 0.0, 1.68];
        let neck = [0.0, 0.0, 1.55];
        let p_arms = PedPose::from_arms([-0.18, 0.0, 1.40], [0.18, 0.0, 1.40], head, neck).unwrap();
        assert!((p_arms.fwd[1] - 1.0).abs() < 1e-4);
        assert!((p_arms.up[2] - 1.0).abs() < 1e-4);
        assert!((p_arms.side[0] + 1.0).abs() < 1e-4);

        // Scaled model_to_world doubles displacement from eye anchor at body_size=2.0
        let lm = lms();
        let w1 = model_to_world_scaled([0.05, -0.10, 0.58], &lm, &p_arms, 1.0);
        let w2 = model_to_world_scaled([0.05, -0.10, 0.58], &lm, &p_arms, 2.0);
        let d1 = w1[0] - p_arms.eye_mid[0];
        let d2 = w2[0] - p_arms.eye_mid[0];
        assert!((d2 - 2.0 * d1).abs() < 1e-5);
        // Non-positive body_size falls back to 1.0
        assert_eq!(model_to_world_scaled([0.05, -0.10, 0.58], &lm, &p_arms, 0.0), w1);
        assert_eq!(model_to_world_scaled([0.05, -0.10, 0.58], &lm, &p_arms, -1.0), w1);

        // Outward normal culling rejects an interior/back-facing vertex even in front of center
        let cam = CamBasis {
            pos: [0.0, 0.60, 0.58],
            right: [-1.0, 0.0, 0.0],
            forward: [0.0, -1.0, 0.0],
            up: [0.0, 0.0, 1.0],
            fov_deg: 32.0,
            aspect: 16.0 / 9.0,
        };
        let pose0 = PedPose::from_entity([0.0, 0.0, 0.0], 0.0, &lm);
        let verts = [[0.0, -0.10, 0.58], [0.0, -0.095, 0.58]];
        // v0 has inward-facing normal (+Y in model space -> -Y world, away from camera); v1 faces camera (-Y model -> +Y world)
        let normals = [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0]];
        let hit = pick_vertex_with_normals(&verts, Some(&normals), &lm, &[], &pose0, &cam, 0.5, 0.5, 1.0).unwrap();
        assert_eq!(hit.0, 1, "back-facing normal must be culled in favor of front-facing surface");
    }
}
