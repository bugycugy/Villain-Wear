//! Pure-Rust Nosee Ink core engine: body skin surface geometry, geodesic unrolling & ARAP
//! relaxation, limb-wrap cylindrical projection, UV texel rasterizer with island continuity
//! checking, palette discovery & recolouring, custom RGBA-to-tattoo converter, shared UI/runtime
//! state, config parsing, and per-lead persistence.
//!
//! Ported from Nosee Ink (GPL-3.0, NoseeMods <https://github.com/NoseeMods/nosee-ink>:
//! `yerlesim.h`, `tuval.h`, `boya.h`, `resim.h`, `nosee_ink.cpp`).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH) <https://github.com/Villain-GH>, GPL-3.0-or-later.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::f32::consts::TAU;
use std::ops::{Add, Mul, Sub};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::freeform_assets::TattooRecipe;

// ----------------------------------------------------------------------------------------------- constants

pub const JASON: usize = 0;
pub const LUCIA: usize = 1;
pub const CATS: usize = 3;
pub const FINE_SIZE: usize = 2048;
pub const DRAFT_SIZE: usize = 1024;
pub const MOST_INKS: usize = 4;
pub const K_SET: u32 = 1 << 24;
pub const K_INK_PIXEL: u32 = 0x0000_8000;
pub const PART_COUNT: usize = 27;

const K_SETS: usize = 6;
const K_TARGET: [usize; CATS] = [1, 1, 0];
const K_CELL: f32 = 0.03;
const K_BLEED: usize = 4;
const K_SOFT: f32 = 0.0003;
const K_RING: usize = 48;
const RAD_TO_DEG: f32 = 57.295_78;
const MAX_UNDO: usize = 32;

// ----------------------------------------------------------------------------------------------- math & geometry types

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Add for V3 {
    type Output = Self;
    #[inline]
    fn add(self, b: Self) -> Self {
        Self { x: self.x + b.x, y: self.y + b.y, z: self.z + b.z }
    }
}

impl Sub for V3 {
    type Output = Self;
    #[inline]
    fn sub(self, b: Self) -> Self {
        Self { x: self.x - b.x, y: self.y - b.y, z: self.z - b.z }
    }
}

impl Mul<f32> for V3 {
    type Output = Self;
    #[inline]
    fn mul(self, s: f32) -> Self {
        Self { x: self.x * s, y: self.y * s, z: self.z * s }
    }
}

#[inline]
fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[inline]
fn cross(a: V3, b: V3) -> V3 {
    v3(a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x)
}

#[inline]
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}

#[inline]
fn norm(a: V3) -> V3 {
    let l = len(a);
    if l > 1e-9 { a * (1.0 / l) } else { v3(0.0, 0.0, 1.0) }
}

#[inline]
fn flat(v: V3, n: V3) -> V3 {
    v - n * dot(v, n)
}

#[inline]
fn mirrored(v: V3, side: f32) -> V3 {
    if side < 0.0 { v3(-v.x, v.y, v.z) } else { v }
}

#[inline]
fn ieee_remainder(x: f32, y: f32) -> f32 {
    x - (x / y).round_ties_even() * y
}

#[inline]
fn cell_key(x: i32, y: i32, z: i32) -> u64 {
    (((x + 512) as u64) << 40) | (((y + 512) as u64) << 20) | ((z + 512) as u64)
}

#[inline]
fn ci(v: f32) -> i32 {
    (v / K_CELL).floor() as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spot {
    pub p: V3,
    pub n: V3,
    pub up: V3,
}

#[derive(Clone, Copy, Debug)]
pub struct BodyPart {
    pub name: &'static str,
    pub dir: V3,
}

pub const PARTS: [BodyPart; PART_COUNT] = [
    BodyPart { name: "Chest", dir: V3 { x: 0.0, y: -1.0, z: 0.0 } },
    BodyPart { name: "Stomach", dir: V3 { x: 0.0, y: -1.0, z: 0.0 } },
    BodyPart { name: "Left side", dir: V3 { x: 1.0, y: 0.0, z: 0.0 } },
    BodyPart { name: "Right side", dir: V3 { x: -1.0, y: 0.0, z: 0.0 } },
    BodyPart { name: "Back", dir: V3 { x: 0.0, y: 1.0, z: 0.0 } },
    BodyPart { name: "Lower back", dir: V3 { x: 0.0, y: 1.0, z: 0.0 } },
    BodyPart { name: "Neck", dir: V3 { x: 0.0, y: 1.0, z: 0.0 } },
    BodyPart { name: "Face", dir: V3 { x: 0.75, y: -0.66, z: 0.0 } },
    BodyPart { name: "Head", dir: V3 { x: 1.0, y: 0.0, z: 0.0 } },
    BodyPart { name: "Left shoulder", dir: V3 { x: 0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Left upper arm", dir: V3 { x: 0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Left forearm", dir: V3 { x: 0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Left hand", dir: V3 { x: 0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Right shoulder", dir: V3 { x: -0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Right upper arm", dir: V3 { x: -0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Right forearm", dir: V3 { x: -0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Right hand", dir: V3 { x: -0.75, y: 0.0, z: 0.66 } },
    BodyPart { name: "Left hip", dir: V3 { x: 1.0, y: 0.0, z: 0.0 } },
    BodyPart { name: "Left thigh", dir: V3 { x: 0.5, y: -0.86, z: 0.0 } },
    BodyPart { name: "Left knee", dir: V3 { x: 0.0, y: -1.0, z: 0.0 } },
    BodyPart { name: "Left calf", dir: V3 { x: 0.6, y: 0.8, z: 0.0 } },
    BodyPart { name: "Left foot", dir: V3 { x: 0.0, y: -0.6, z: 0.8 } },
    BodyPart { name: "Right hip", dir: V3 { x: -1.0, y: 0.0, z: 0.0 } },
    BodyPart { name: "Right thigh", dir: V3 { x: -0.5, y: -0.86, z: 0.0 } },
    BodyPart { name: "Right knee", dir: V3 { x: 0.0, y: -1.0, z: 0.0 } },
    BodyPart { name: "Right calf", dir: V3 { x: -0.6, y: 0.8, z: 0.0 } },
    BodyPart { name: "Right foot", dir: V3 { x: 0.0, y: -0.6, z: 0.8 } },
];

#[derive(Clone, Copy)]
struct MinItem(f32, u32);

impl PartialEq for MinItem {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits() && self.1 == other.1
    }
}
impl Eq for MinItem {}
impl PartialOrd for MinItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MinItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then_with(|| other.1.cmp(&self.1))
    }
}

// ----------------------------------------------------------------------------------------------- Mesh (yerlesim.h)

#[derive(Clone, Copy)]
struct Tri {
    v: [u32; 3],
    cat: u8,
    area: f32,
}

#[derive(Clone, Copy, Default)]
struct Tie {
    node: u32,
    at: [u32; 3],
    w: [f32; 3],
    over: bool,
}

#[derive(Clone, Default)]
struct Limb {
    c: Vec<V3>,
    t: Vec<V3>,
    s: Vec<f32>,
    from: f32,
    to: f32,
    ring: Vec<f32>,
    part: Vec<[f32; K_RING + 1]>,
}

#[derive(Clone, Copy)]
struct Roll {
    s: f32,
    u: f32,
    ring: f32,
    out: f32,
    away: V3,
    along: V3,
}

impl Default for Roll {
    fn default() -> Self {
        Self { s: 0.0, u: 0.0, ring: 1.0, out: 9.0, away: V3::default(), along: V3::default() }
    }
}

#[derive(Clone, Copy)]
struct OnLimb {
    s: f32,
    angle: f32,
    out: f32,
    along: V3,
    away: V3,
}

#[derive(Clone, Copy)]
struct Hit {
    tri: i32,
    p: V3,
    n: V3,
}

/// Body skin surface mesh for one protagonist (`yerlesim.h::Mesh` + body-part tables).
pub struct Mesh {
    p: Vec<V3>,
    n: Vec<V3>,
    cat: Vec<u32>,
    node: Vec<u32>,
    same: Vec<u32>,
    uv: Vec<[V2; K_SETS]>,
    t: Vec<Tri>,
    np: Vec<V3>,
    nn: Vec<V3>,
    cp: Vec<V3>,
    cn: Vec<V3>,
    adj_at: Vec<u32>,
    adj: Vec<u32>,
    ties: Vec<Tie>,
    face: Vec<f32>,
    hand: Vec<f32>,
    pit: V3,
    limb: V3,
    joint: V3,
    flank: Vec<f32>,
    arm: Vec<u8>,
    line: [Limb; 3],
    on: Vec<u8>,
    roll: [Vec<Roll>; 2],
    grid: HashMap<u64, Vec<u32>>,
    top: [f32; CATS],
    wide: f32,
    parts_spots: Vec<Spot>,
    regions: Vec<u8>,
}

impl Default for Mesh {
    fn default() -> Self {
        Self {
            p: Vec::new(),
            n: Vec::new(),
            cat: Vec::new(),
            node: Vec::new(),
            same: Vec::new(),
            uv: Vec::new(),
            t: Vec::new(),
            np: Vec::new(),
            nn: Vec::new(),
            cp: Vec::new(),
            cn: Vec::new(),
            adj_at: Vec::new(),
            adj: Vec::new(),
            ties: Vec::new(),
            face: Vec::new(),
            hand: Vec::new(),
            pit: V3::default(),
            limb: V3::default(),
            joint: V3::default(),
            flank: Vec::new(),
            arm: Vec::new(),
            line: [Limb::default(), Limb::default(), Limb::default()],
            on: Vec::new(),
            roll: [Vec::new(), Vec::new()],
            grid: HashMap::new(),
            top: [0.0; CATS],
            wide: 0.0,
            parts_spots: Vec::new(),
            regions: Vec::new(),
        }
    }
}

fn closest(p: V3, a: V3, b: V3, c: V3) -> V3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return v3(1.0, 0.0, 0.0);
    }
    let bp = p - b;
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return v3(0.0, 1.0, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return v3(1.0 - v, v, 0.0);
    }
    let cp = p - c;
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return v3(0.0, 0.0, 1.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return v3(1.0 - w, 0.0, w);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return v3(0.0, 1.0 - w, w);
    }
    let s = va + vb + vc;
    if !s.is_finite() || s.abs() <= 1e-20 {
        return v3(1.0, 0.0, 0.0);
    }
    v3(va / s, vb / s, vc / s)
}

fn on_limb(l: &Limb, p: V3) -> OnLimb {
    let mut sum = 0.0f32;
    let mut s_acc = 0.0f32;
    let mut along = V3::default();
    let mut mid = V3::default();
    for i in 0..l.c.len() {
        let d = p - l.c[i];
        let w = (-dot(d, d) / (0.05 * 0.05)).exp() + 1e-12;
        let k = dot(d, l.t[i]);
        sum += w;
        s_acc += w * (l.s[i] + k);
        along = along + l.t[i] * w;
        mid = mid + (l.c[i] + l.t[i] * k) * w;
    }
    let s = s_acc / sum;
    let along = norm(along);
    let d = p - mid * (1.0 / sum);
    let e1 = norm(flat(v3(0.0, 1.0, 0.0), along));
    let out = len(d);
    let away = norm(d);
    let angle = dot(d, cross(along, e1)).atan2(dot(d, e1));
    OnLimb { s, angle, out, along, away }
}

fn round_at(l: &Limb, s: f32, angle: f32) -> (f32, f32) {
    let mut i = 0usize;
    while i + 2 < l.s.len() && l.s[i + 1] < s {
        i += 1;
    }
    let denom = l.s[i + 1] - l.s[i];
    let k = if denom.abs() > 1e-12 { ((s - l.s[i]) / denom).clamp(0.0, 1.0) } else { 0.0 };
    let ring = l.ring[i] * (1.0 - k) + l.ring[i + 1] * k;
    let at = ((angle / TAU + 0.5) * K_RING as f32).clamp(0.0, K_RING as f32 - 1e-3);
    let b = at as usize;
    let f = at - b as f32;
    let p0 = l.part[i][b] * (1.0 - f) + l.part[i][b + 1] * f;
    let p1 = l.part[i + 1][b] * (1.0 - f) + l.part[i + 1][b + 1] * f;
    (p0 * (1.0 - k) + p1 * k, ring)
}

fn measure_rings(m: &Mesh, l: &mut Limb, body: bool, takes: impl Fn(usize) -> bool) {
    let s_cnt = l.c.len();
    let mut sum = vec![[0.0f32; K_RING]; s_cnt];
    let mut n = vec![[0.0f32; K_RING]; s_cnt];
    for t in &m.t {
        if !takes(m.node[t.v[0] as usize] as usize)
            || !takes(m.node[t.v[1] as usize] as usize)
            || !takes(m.node[t.v[2] as usize] as usize)
        {
            continue;
        }
        let a = m.p[t.v[0] as usize];
        let b = m.p[t.v[1] as usize] - a;
        let c = m.p[t.v[2] as usize] - a;
        let k = ((len(b).max(len(c)).max(len(b - c)) / 0.006) as i32 + 1).clamp(1, 12);
        let kf = k as f32;
        for i in 0..k {
            for j in 0..(k - i) {
                let p = a + b * ((i as f32 + 0.33) / kf) + c * ((j as f32 + 0.33) / kf);
                if !body && p.x < 0.0 {
                    continue;
                }
                let o = on_limb(l, p);
                let mut at = 0usize;
                for q in 1..s_cnt {
                    if (l.s[q] - o.s).abs() < (l.s[at] - o.s).abs() {
                        at = q;
                    }
                }
                if (l.s[at] - o.s).abs() > 0.02 {
                    continue;
                }
                let angles = [o.angle, -o.angle];
                let count = if body { 2 } else { 1 };
                for &w in &angles[..count] {
                    let r = (((w / TAU + 0.5) * K_RING as f32) as i32).clamp(0, (K_RING - 1) as i32) as usize;
                    let w_area = t.area / (kf * kf);
                    sum[at][r] += o.out * w_area;
                    n[at][r] += w_area;
                }
            }
        }
    }
    let mut far_ = vec![[0.0f32; K_RING]; s_cnt];
    for (i, row) in far_.iter_mut().enumerate() {
        for (r, cell) in row.iter_mut().enumerate() {
            let mut sv = 0.0f32;
            let mut wv = 0.0f32;
            for wide in 1..14i32 {
                if wv > 0.0 {
                    break;
                }
                for di in -wide..=wide {
                    for dr in -wide..=wide {
                        let y = (i as i32 + di).clamp(0, (s_cnt - 1) as i32) as usize;
                        let x = ((r as i32 + dr + K_RING as i32) % K_RING as i32) as usize;
                        let g = ((wide + 1 - di.abs()) * (wide + 1 - dr.abs())) as f32;
                        sv += sum[y][x] * g;
                        wv += n[y][x] * g;
                    }
                }
            }
            *cell = if wv > 0.0 { sv / wv } else { 0.05 };
        }
    }
    for _ in 0..6 {
        let was = far_.clone();
        for i in 0..s_cnt {
            let im = i.saturating_sub(1);
            let ip = (i + 1).min(s_cnt - 1);
            for r in 0..K_RING {
                far_[i][r] = was[i][r] * 0.4
                    + (was[im][r] + was[ip][r] + was[i][(r + 1) % K_RING] + was[i][(r + K_RING - 1) % K_RING]) * 0.15;
            }
        }
    }
    l.ring = vec![0.0; s_cnt];
    l.part = vec![[0.0; K_RING + 1]; s_cnt];
    for i in 0..s_cnt {
        let mut way = 0.0f32;
        for r in 0..K_RING {
            let a = (far_[i][r] + far_[i][(r + K_RING - 1) % K_RING]) * 0.5;
            let b = (far_[i][r] + far_[i][(r + 1) % K_RING]) * 0.5;
            way += (b - a).hypot((a + b) * 0.5 * TAU / K_RING as f32);
            l.part[i][r + 1] = way;
        }
        let inv = if way > 1e-12 { 1.0 / way } else { 1.0 };
        for v in &mut l.part[i] {
            *v *= inv;
        }
        l.ring[i] = way;
    }
}

fn part_hands(m: &mut Mesh) {
    #[derive(Clone, Copy)]
    struct BoxUv {
        u0: f32,
        u1: f32,
        v0: f32,
        v1: f32,
    }
    const SIDES: [[BoxUv; 6]; 2] = [
        [
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.010, v1: 0.027 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.050, v1: 0.068 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.089, v1: 0.104 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.126, v1: 0.145 },
            BoxUv { u0: 0.517, u1: 0.540, v0: 0.192, v1: 0.206 },
            BoxUv { u0: 0.530, u1: 0.585, v0: 0.030, v1: 0.140 },
        ],
        [
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.385, v1: 0.401 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.347, v1: 0.364 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.311, v1: 0.327 },
            BoxUv { u0: 0.500, u1: 0.527, v0: 0.278, v1: 0.293 },
            BoxUv { u0: 0.517, u1: 0.532, v0: 0.236, v1: 0.249 },
            BoxUv { u0: 0.530, u1: 0.575, v0: 0.280, v1: 0.390 },
        ],
    ];
    let n = m.np.len();
    const FAR_OFF: f32 = 9.0;
    let wide = m.p.iter().fold(0.0f32, |acc, p| acc.max(p.x.abs()));
    let mut way = [vec![FAR_OFF; n], vec![FAR_OFF; n]];
    for k in 0..2 {
        let mut pq = BinaryHeap::new();
        for i in 0..m.p.len() {
            if m.cat[i] != 0 || m.p[i].x.abs() < 0.7 * wide {
                continue;
            }
            let uv = m.uv[i][K_TARGET[0]];
            let u = uv.x + if m.p[i].x > 0.0 { 0.0 } else { 0.5 };
            let ni = m.node[i] as usize;
            for b in &SIDES[k] {
                if u > b.u0 && u < b.u1 && uv.y > b.v0 && uv.y < b.v1 && way[k][ni] > 0.0 {
                    way[k][ni] = 0.0;
                    pq.push(MinItem(0.0, ni as u32));
                }
            }
        }
        while let Some(MinItem(d, i_u32)) = pq.pop() {
            let i = i_u32 as usize;
            if d > way[k][i] || d > 0.6 {
                continue;
            }
            for a in m.adj_at[i]..m.adj_at[i + 1] {
                let j = m.adj[a as usize] as usize;
                let e = d + len(m.np[i] - m.np[j]);
                if e < way[k][j] {
                    way[k][j] = e;
                    pq.push(MinItem(e, j as u32));
                }
            }
        }
    }
    m.face = vec![0.0; n];
    m.hand = vec![FAR_OFF; n];
    for i in 0..n {
        if way[0][i] < FAR_OFF && way[1][i] < FAR_OFF {
            m.face[i] = (way[1][i] - way[0][i]) * 0.5;
            m.hand[i] = way[0][i].min(way[1][i]);
        }
    }
    for _ in 0..4 {
        let was = m.face.clone();
        for i in 0..n {
            if m.hand[i] > 0.5 {
                continue;
            }
            let mut s = was[i];
            for a in m.adj_at[i]..m.adj_at[i + 1] {
                s += was[m.adj[a as usize] as usize];
            }
            m.face[i] = s / (1 + m.adj_at[i + 1] - m.adj_at[i]) as f32;
        }
    }
}

fn part_arms(m: &mut Mesh) {
    let n = m.np.len();
    m.flank = vec![0.01; n];
    m.arm = vec![0; n];
    let mut top = vec![0u8; n];
    for i in 0..m.p.len() {
        if m.cat[i] == 0 {
            top[m.node[i] as usize] = 1;
        }
    }
    let slice = |x: f32, half: f32| -> (f32, V3) {
        let mut lo = v3(9.0, 9.0, 9.0);
        let mut hi = v3(-9.0, -9.0, -9.0);
        for i in 0..n {
            if top[i] != 0 && (m.np[i].x - x).abs() < half {
                lo.y = lo.y.min(m.np[i].y);
                lo.z = lo.z.min(m.np[i].z);
                hi.y = hi.y.max(m.np[i].y);
                hi.z = hi.z.max(m.np[i].z);
            }
        }
        (lo.z, v3(x, (lo.y + hi.y) * 0.5, (lo.z + hi.z) * 0.5))
    };
    let mut x = 0.12f32;
    let (low, _) = slice(0.10, 0.01);
    while x < 0.26 && slice(x, 0.006).0 < low + 0.2 {
        x += 0.004;
    }
    let (_, joint) = slice(x + 0.03, 0.012);
    let (_, far_mid) = slice(x + 0.20, 0.012);
    m.joint = joint;
    m.limb = norm(far_mid - joint);
    m.pit = v3(x, joint.y, slice(x, 0.006).0);
    for i in 0..n {
        if top[i] == 0 {
            continue;
        }
        let side = if m.np[i].x < 0.0 { -1.0 } else { 1.0 };
        let p = mirrored(m.np[i], side);
        let nv = mirrored(m.nn[i], side);
        let way = p - m.joint;
        let out = flat(way, m.limb);
        let is_arm = p.x > m.pit.x - 0.04
            && dot(p - m.pit, m.limb) > 0.0
            && (p.x > m.pit.x + 0.08 || (len(out) < 0.1 && dot(nv, norm(out)) > -0.1));
        m.arm[i] = u8::from(is_arm);
        if is_arm || p.x < 0.04 || p.z > m.pit.z + 0.05 {
            continue;
        }
        let off = p - m.joint - m.limb * dot(p - m.joint, m.limb).max(0.0);
        m.flank[i] = ((dot(nv, norm(off)) + 0.1) * 0.1).min(0.01);
    }
}

fn find_limbs(m: &mut Mesh) {
    let n = m.np.len();
    let mut cat = vec![0u32; n];
    for i in 0..m.p.len() {
        cat[m.node[i] as usize] = m.cat[i];
    }
    m.on = cat.iter().map(|&c| c as u8).collect();
    for leg in 0..2usize {
        let mut l = Limb::default();
        let down = if leg != 0 { v3(0.0, 0.0, -1.0) } else { m.limb };
        let zero = if leg != 0 { v3(0.0, 0.0, -0.13) } else { m.pit + m.limb * 0.02 };
        let e1 = norm(flat(v3(0.0, 1.0, 0.0), down));
        let e2 = cross(down, e1);
        for i in 0..45 {
            let at = 0.02 * i as f32;
            if leg != 0 && at > 0.77 {
                break;
            }
            let mut lo = [9.0f32; 2];
            let mut hi = [-9.0f32; 2];
            let mut cnt = 0usize;
            let mut ends = false;
            for k in 0..n {
                let d = m.np[k] - zero;
                if m.np[k].x < 0.0
                    || cat[k] != leg as u32
                    || (leg == 0 && m.arm[k] == 0)
                    || (dot(d, down) - at).abs() > 0.014
                {
                    continue;
                }
                if leg == 0 && m.hand[k] < 0.07 {
                    ends = true;
                }
                let x = dot(d, e1);
                let y = dot(d, e2);
                lo[0] = lo[0].min(x);
                lo[1] = lo[1].min(y);
                hi[0] = hi[0].max(x);
                hi[1] = hi[1].max(y);
                cnt += 1;
            }
            if ends {
                break;
            }
            if cnt >= 8 {
                l.c.push(zero + down * at + e1 * ((lo[0] + hi[0]) * 0.5) + e2 * ((lo[1] + hi[1]) * 0.5));
            }
        }
        if l.c.len() < 5 {
            m.line[leg] = Limb::default();
            continue;
        }
        if leg == 0 {
            let mut inside = Vec::new();
            let mut x = l.c[0].x - 0.015;
            while x > 0.07 {
                let mut top_v = v3(0.0, 0.0, -9.0);
                for i in 0..n {
                    if cat[i] == 0 && m.arm[i] == 0 && (m.np[i].x - x).abs() < 0.012 && m.np[i].z > top_v.z {
                        top_v = m.np[i];
                    }
                }
                if top_v.z > 0.0 {
                    inside.push(v3(x, top_v.y, top_v.z - 0.07));
                }
                x -= 0.015;
            }
            inside.reverse();
            let in_n = inside.len();
            inside.extend_from_slice(&l.c);
            l.c = inside;
            for _ in 0..25 {
                let was = l.c.clone();
                let limit = (in_n + 4).min(was.len().saturating_sub(1));
                for i in 1..limit {
                    l.c[i] = (was[i - 1] + was[i] * 2.0 + was[i + 1]) * 0.25;
                }
            }
        }
        for _ in 0..6 {
            let was = l.c.clone();
            for i in 1..was.len().saturating_sub(1) {
                l.c[i] = (was[i - 1] + was[i] * 2.0 + was[i + 1]) * 0.25;
            }
        }
        for i in 0..l.c.len() {
            let prev = i.saturating_sub(1);
            let next = (i + 1).min(l.c.len() - 1);
            l.t.push(norm(l.c[next] - l.c[prev]));
            let s_val = if i > 0 { l.s[i - 1] + len(l.c[i] - l.c[i - 1]) } else { 0.0 };
            l.s.push(s_val);
        }
        l.from = if leg != 0 { 0.0 } else { on_limb(&l, m.pit).s };
        l.to = *l.s.last().unwrap_or(&0.0);
        let l_snap = l.clone();
        measure_rings(m, &mut l, false, |i| {
            if cat[i] != leg as u32 {
                return false;
            }
            if leg != 0 || m.arm[i] != 0 {
                return true;
            }
            if m.np[i].x < 0.05 || m.flank[i] < 0.0 {
                return false;
            }
            let o = on_limb(&l_snap, m.np[i]);
            o.out < 0.14 && o.away.z > -0.2 && dot(o.away, m.nn[i]) > 0.0
        });
        m.line[leg] = l;
    }

    // Body centerline (line[2])
    let mut lb = Limb::default();
    let mut z = m.pit.z + 0.10;
    while z > -0.13 {
        let mut lo = 9.0f32;
        let mut hi = -9.0f32;
        for i in 0..n {
            if cat[i] < 2 && m.arm[i] == 0 && m.np[i].x.abs() < m.pit.x && (m.np[i].z - z).abs() < 0.014 {
                lo = lo.min(m.np[i].y);
                hi = hi.max(m.np[i].y);
            }
        }
        if hi > lo {
            lb.c.push(v3(0.0, (lo + hi) * 0.5, z));
        }
        z -= 0.02;
    }
    if lb.c.len() < 5 {
        lb = Limb::default();
    }
    for _ in 0..20 {
        let was = lb.c.clone();
        for i in 1..was.len().saturating_sub(1) {
            lb.c[i].y = (was[i - 1].y + was[i].y * 2.0 + was[i + 1].y) * 0.25;
        }
    }
    if !lb.c.is_empty() {
        let z0 = lb.c[0].z;
        for &c in &lb.c {
            lb.t.push(v3(0.0, 0.0, -1.0));
            lb.s.push(z0 - c.z);
        }
        lb.to = *lb.s.last().unwrap_or(&0.0);
        measure_rings(m, &mut lb, true, |i| {
            cat[i] < 2 && m.arm[i] == 0 && (m.np[i].z < m.pit.z - 0.1 || m.np[i].x.abs() < m.pit.x + 0.03)
        });
    }
    m.line[2] = lb;

    for k in 0..2 {
        m.roll[k] = vec![Roll::default(); n];
        for i in 0..n {
            if cat[i] > 1 {
                continue;
            }
            let on = &m.line[if k != 0 { 2 } else { cat[i] as usize }];
            if on.c.is_empty() {
                continue;
            }
            let o = on_limb(on, if k != 0 { m.np[i] } else { mirrored(m.np[i], m.np[i].x) });
            let (u, ring) = round_at(on, o.s, o.angle);
            m.roll[k][i] = Roll { s: o.s, u, ring, out: o.out, away: o.away, along: o.along };
        }
    }
}

fn limb_end(m: &Mesh, limb: usize, s: f32, away: V3, x: f32) -> f32 {
    let l = &m.line[limb];
    if limb == 0 {
        (s - l.from).max((away.z + 0.45) * 0.15).min(l.to - s).min(x - 0.06)
    } else {
        (s - l.from + 0.12 * (0.4 + away.x).clamp(0.0, 1.0)).min(l.to - s)
    }
}

fn limb_of(m: &Mesh, s: &Spot) -> i32 {
    let p = mirrored(s.p, s.p.x);
    let n = mirrored(s.n, s.p.x);
    for k in 0..2usize {
        let on_arm_side = p.x > m.pit.x && p.z > -0.1 && (p.x > m.pit.x + 0.06 || dot(p - m.pit, m.limb) > -0.12);
        if m.line[k].c.is_empty() || (k == 0) != on_arm_side {
            continue;
        }
        let o = on_limb(&m.line[k], p);
        if limb_end(m, k, o.s, o.away, p.x) > 0.02
            && (k == 0 || (o.s > 0.0 && p.x > 0.035))
            && o.out < 0.14
            && dot(n, o.away) > 0.2
        {
            return k as i32;
        }
    }
    -1
}

fn calm_face(m: &mut Mesh) {
    m.cp = m.np.clone();
    m.cn = m.nn.clone();
    let n = m.np.len();
    let mut head = vec![0u8; n];
    let mut area = vec![0.0f32; n];
    let mut top = f32::NEG_INFINITY;
    let mut nose = v3(0.0, f32::MAX, 0.0);
    for i in 0..m.p.len() {
        if m.cat[i] == 2 {
            head[m.node[i] as usize] = 1;
            top = top.max(m.p[i].z);
            if m.p[i].y < nose.y {
                nose = m.p[i];
            }
        }
    }
    if top < 0.0 {
        return;
    }
    for t in &m.t {
        for &v in &t.v {
            area[m.node[v as usize] as usize] += t.area / 3.0;
        }
    }
    let covered = |p: V3, nv: V3| -> bool {
        let from = p + nv * 0.002;
        let mut seen = [0u64; 4];
        for step in 0..4usize {
            let q = from + nv * (0.01 * step as f32);
            let c = cell_key(ci(q.x), ci(q.y), ci(q.z));
            seen[step] = c;
            if step > 0 && c == seen[step - 1] {
                continue;
            }
            let Some(tris) = m.grid.get(&c) else { continue };
            for &k in tris {
                let t = &m.t[k as usize];
                let a = m.p[t.v[0] as usize];
                let e1 = m.p[t.v[1] as usize] - a;
                let e2 = m.p[t.v[2] as usize] - a;
                let h = cross(nv, e2);
                let d = dot(e1, h);
                if d.abs() < 1e-12 {
                    continue;
                }
                let s = from - a;
                let u = dot(s, h) / d;
                if !(0.0..=1.0).contains(&u) {
                    continue;
                }
                let r = cross(s, e1);
                let w = dot(nv, r) / d;
                if w < 0.0 || u + w > 1.0 {
                    continue;
                }
                let ahead = dot(e2, r) / d;
                if ahead > 0.0 && ahead < 0.03 {
                    return true;
                }
            }
        }
        false
    };

    #[derive(Clone, Copy, Default)]
    struct Bit {
        p: V3,
        n: V3,
        a: f32,
    }
    let mut crumbs: HashMap<u64, Bit> = HashMap::new();
    for i in 0..n {
        let p = m.np[i];
        if p.z < top - 0.40 || p.x.abs() > 0.2 || area[i] <= 0.0 || covered(p, m.nn[i]) {
            continue;
        }
        let key = cell_key((p.x / 0.005).floor() as i32, (p.y / 0.005).floor() as i32, (p.z / 0.005).floor() as i32);
        let b = crumbs.entry(key).or_default();
        b.p = b.p + p * area[i];
        b.n = b.n + m.nn[i] * area[i];
        b.a += area[i];
    }
    let mut bits: Vec<Bit> = crumbs
        .into_values()
        .map(|b| Bit { p: b.p * (1.0 / b.a), n: norm(b.n), a: b.a })
        .collect();
    bits.sort_by(|a, b| a.p.z.total_cmp(&b.p.z).then_with(|| a.p.x.total_cmp(&b.p.x)).then_with(|| a.p.y.total_cmp(&b.p.y)));
    const K_REACH: f32 = 0.022;
    for i in 0..n {
        if head[i] == 0 {
            continue;
        }
        let x = ((m.np[i].z - (nose.z - 0.085)) / 0.03).clamp(0.0, 1.0);
        let k = x * x * (3.0 - 2.0 * x);
        if k <= 0.0 {
            continue;
        }
        let mut p = m.np[i];
        let mut nv = m.nn[i];
        for turn in 0..3 {
            let mut mid = V3::default();
            let mut face = V3::default();
            let mut sum = 0.0f32;
            for b in &bits {
                let d = b.p - p;
                let l = dot(d, d) / (2.0 * K_REACH * K_REACH);
                if l > 6.0 {
                    continue;
                }
                let w = (-l).exp() * b.a * if turn != 0 { dot(b.n, nv).max(0.0) } else { 1.0 };
                mid = mid + b.p * w;
                face = face + b.n * w;
                sum += w;
            }
            if sum <= 0.0 || len(face) < 0.1 * sum {
                break;
            }
            nv = norm(face);
            p = p + nv * dot(mid * (1.0 / sum) - p, nv);
        }
        m.cp[i] = m.np[i] + (p - m.np[i]) * k;
        m.cn[i] = norm(m.nn[i] + (nv - m.nn[i]) * k);
    }
}

fn nearest(m: &Mesh, p: V3, n: V3, reach: f32) -> Hit {
    let mut h = Hit { tri: -1, p: V3::default(), n: V3::default() };
    let mut best = reach;
    let r = (reach / K_CELL).ceil() as i32;
    let cx = ci(p.x);
    let cy = ci(p.y);
    let cz = ci(p.z);
    for ring in 0..=r {
        if h.tri >= 0 && ((ring - 1) as f32) * K_CELL > best {
            break;
        }
        for x in -ring..=ring {
            for y in -ring..=ring {
                for z in -ring..=ring {
                    if x.abs().max(y.abs()).max(z.abs()) != ring {
                        continue;
                    }
                    let Some(tris) = m.grid.get(&cell_key(cx + x, cy + y, cz + z)) else { continue };
                    for &i in tris {
                        let t = &m.t[i as usize];
                        let a = m.p[t.v[0] as usize];
                        let b = m.p[t.v[1] as usize];
                        let c = m.p[t.v[2] as usize];
                        let w = closest(p, a, b, c);
                        let q = a * w.x + b * w.y + c * w.z;
                        let d = len(q - p);
                        if d >= best {
                            continue;
                        }
                        let nn = norm(m.n[t.v[0] as usize] * w.x + m.n[t.v[1] as usize] * w.y + m.n[t.v[2] as usize] * w.z);
                        if dot(nn, n) < 0.25 {
                            continue;
                        }
                        best = d;
                        h = Hit { tri: i as i32, p: q, n: nn };
                    }
                }
            }
        }
    }
    h
}

fn any_up(n: V3) -> V3 {
    let mut u = flat(v3(0.0, 0.0, 1.0), n);
    if len(u) < 0.2 {
        u = flat(v3(0.0, 1.0, 0.0), n);
    }
    norm(u)
}

fn upright(m: &Mesh, p: V3, n: V3) -> V3 {
    let x = ((p.x.abs() - m.pit.x + 0.07) / 0.12).clamp(0.0, 1.0);
    let k = x * x * (3.0 - 2.0 * x);
    let along = |limb: usize| -> V3 {
        if m.line[limb].c.is_empty() {
            if limb != 0 { v3(0.0, 0.0, -1.0) } else { mirrored(m.limb, p.x) }
        } else {
            mirrored(on_limb(&m.line[limb], mirrored(p, p.x)).along, p.x)
        }
    };
    let down = if k > 0.0 { 0.0 } else { ((-0.10 - p.z) / 0.08).clamp(0.0, 1.0) };
    if down > 0.0 {
        return flat(norm(v3(0.0, 0.0, 1.0) * (1.0 - down) - along(1) * down), n);
    }
    flat(if k > 0.0 { norm(v3(0.0, 0.0, 1.0) * (1.0 - k) - along(0) * k) } else { v3(0.0, 0.0, 1.0) }, n)
}

fn place(m: &Mesh, p: V3, n: V3, up: V3, reach: f32) -> Option<Spot> {
    let h = nearest(m, p, n, reach);
    if h.tri < 0 {
        return None;
    }
    let u = flat(up, h.n);
    Some(Spot { p: h.p, n: h.n, up: if len(u) > 0.05 { norm(u) } else { any_up(h.n) } })
}

fn turn(v: V3, axis: V3, rad: f32) -> V3 {
    let c = rad.cos();
    let s = rad.sin();
    v * c + cross(axis, v) * s + axis * (dot(axis, v) * (1.0 - c))
}

fn carry(v: V3, a: V3, b: V3) -> V3 {
    let ax = cross(a, b);
    let s = len(ax);
    if s < 1e-6 {
        flat(v, b)
    } else {
        flat(turn(v, ax * (1.0 / s), s.atan2(dot(a, b))), b)
    }
}

fn walk(m: &Mesh, s: &mut Spot, dir: &mut V3, mut dist: f32) -> f32 {
    let mut made = 0.0f32;
    while dist > 1e-6 {
        let st = dist.min(0.004);
        dist -= st;
        let d = flat(*dir, s.n);
        if len(d) < 1e-4 {
            break;
        }
        let h = nearest(m, s.p + norm(d) * st, s.n, 0.025);
        if h.tri < 0 || len(h.p - s.p) < st * 0.2 {
            break;
        }
        *dir = carry(*dir, s.n, h.n);
        s.up = norm(carry(s.up, s.n, h.n));
        s.p = h.p;
        s.n = h.n;
        made += st;
    }
    made
}

fn angle_to(s: &Spot, u: V3) -> f32 {
    -dot(cross(u, s.up), s.n).atan2(dot(u, s.up)) * RAD_TO_DEG
}

fn steady(s: &mut Spot, u: V3, degrees: &mut f32, made: f32) {
    let clear = ((len(u) - 0.25) / 0.35).clamp(0.0, 1.0);
    if clear <= 0.0 {
        return;
    }
    let off = ieee_remainder(angle_to(s, u) - *degrees, 360.0);
    let most = made * 60.0 * RAD_TO_DEG * clear;
    if off.abs() > 40.0 {
        *degrees = ieee_remainder(*degrees + off, 360.0);
        return;
    }
    s.up = norm(flat(turn(s.up, s.n, off.clamp(-most, most) / RAD_TO_DEG), s.n));
}

impl Mesh {
    fn where_of(&self, p: V3, n: V3, cat: u8) -> &'static str {
        let front = n.y < 0.0;
        let left = p.x > 0.0;
        if cat == 2 {
            return if p.z < self.top[2] - 0.235 {
                "Neck"
            } else if front && p.y < 0.0 {
                "Face"
            } else {
                "Head"
            };
        }
        if cat == 1 {
            return if p.z < -0.93 {
                if left { "Left foot" } else { "Right foot" }
            } else if p.z < -0.56 {
                if left { "Left calf" } else { "Right calf" }
            } else if p.z < -0.44 {
                if left { "Left knee" } else { "Right knee" }
            } else if p.z < -0.14 {
                if left { "Left thigh" } else { "Right thigh" }
            } else if left {
                "Left hip"
            } else {
                "Right hip"
            };
        }
        let out = if self.wide > 1e-9 { p.x.abs() / self.wide } else { 0.0 };
        let down = self.top[0] - p.z;
        if out > 0.86 {
            return if left { "Left hand" } else { "Right hand" };
        }
        if out > 0.61 {
            return if left { "Left forearm" } else { "Right forearm" };
        }
        if out > 0.38 {
            return if left { "Left upper arm" } else { "Right upper arm" };
        }
        if down < 0.07 {
            return "Neck";
        }
        if out > 0.29 && down < 0.25 {
            return if left { "Left shoulder" } else { "Right shoulder" };
        }
        if down > 0.56 {
            return if left { "Left hip" } else { "Right hip" };
        }
        if n.x.abs() > 0.8 {
            return if left { "Left side" } else { "Right side" };
        }
        if down < 0.31 {
            if front { "Chest" } else { "Back" }
        } else if front {
            "Stomach"
        } else {
            "Lower back"
        }
    }

    fn finish(&mut self) -> bool {
        let mut nodes = 0usize;
        for &w in &self.node {
            nodes = nodes.max(w as usize + 1);
        }
        if nodes > self.p.len() {
            return false;
        }
        self.np = vec![V3::default(); nodes];
        self.nn = vec![V3::default(); nodes];
        for i in 0..self.p.len() {
            let ni = self.node[i] as usize;
            self.np[ni] = self.p[i];
            self.nn[ni] = self.n[i];
        }
        {
            let mut at: HashMap<u32, Vec<u32>> = HashMap::new();
            self.same = vec![0u32; self.p.len()];
            for i in 0..self.p.len() {
                let set = K_TARGET[self.cat[i] as usize];
                let v = at.entry(self.node[i]).or_default();
                self.same[i] = i as u32;
                for &j in v.iter() {
                    let ju = j as usize;
                    if (self.uv[i][set].x - self.uv[ju][set].x).abs() + (self.uv[i][set].y - self.uv[ju][set].y).abs() < 1e-3 {
                        self.same[i] = j;
                        break;
                    }
                }
                if self.same[i] == i as u32 {
                    v.push(i as u32);
                }
            }
        }
        let mut edges: Vec<u64> = Vec::new();
        let mut link = |a: u32, b: u32| {
            if a != b {
                edges.push((u64::from(a) << 32) | u64::from(b));
                edges.push((u64::from(b) << 32) | u64::from(a));
            }
        };
        self.grid.clear();
        for i in 0..self.t.len() {
            let v0 = self.t[i].v[0] as usize;
            let v1 = self.t[i].v[1] as usize;
            let v2 = self.t[i].v[2] as usize;
            let a = self.p[v0];
            let b = self.p[v1];
            let c = self.p[v2];
            self.t[i].cat = self.cat[v0] as u8;
            self.t[i].area = len(cross(b - a, c - a)) * 0.5;
            let nv = [self.node[v0], self.node[v1], self.node[v2]];
            link(nv[0], nv[1]);
            link(nv[1], nv[2]);
            link(nv[2], nv[0]);
            let lo = v3(a.x.min(b.x).min(c.x), a.y.min(b.y).min(c.y), a.z.min(b.z).min(c.z));
            let hi = v3(a.x.max(b.x).max(c.x), a.y.max(b.y).max(c.y), a.z.max(b.z).max(c.z));
            for x in ci(lo.x)..=ci(hi.x) {
                for y in ci(lo.y)..=ci(hi.y) {
                    for z in ci(lo.z)..=ci(hi.z) {
                        self.grid.entry(cell_key(x, y, z)).or_default().push(i as u32);
                    }
                }
            }
        }
        let mut ncat = vec![0u32; nodes];
        for i in 0..self.p.len() {
            ncat[self.node[i] as usize] = self.cat[i];
        }
        self.ties.clear();
        for i in 0..nodes {
            if ncat[i] == 0 {
                continue;
            }
            let mut tie = Tie::default();
            let mut best = 0.012f32;
            let q = self.np[i];
            let cx = ci(q.x);
            let cy = ci(q.y);
            let cz = ci(q.z);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let Some(tris) = self.grid.get(&cell_key(cx + dx, cy + dy, cz + dz)) else { continue };
                        for &k in tris {
                            let t = &self.t[k as usize];
                            if t.cat != 0 || dot(self.n[t.v[0] as usize], self.nn[i]) < 0.6 {
                                continue;
                            }
                            let a = self.p[t.v[0] as usize];
                            let b = self.p[t.v[1] as usize];
                            let c = self.p[t.v[2] as usize];
                            let w = closest(q, a, b, c);
                            let off = a * w.x + b * w.y + c * w.z - q;
                            let d = len(off);
                            if d >= best {
                                continue;
                            }
                            best = d;
                            let nv = norm(
                                self.n[t.v[0] as usize] * w.x
                                    + self.n[t.v[1] as usize] * w.y
                                    + self.n[t.v[2] as usize] * w.z,
                            );
                            tie = Tie {
                                node: i as u32,
                                at: [self.node[t.v[0] as usize], self.node[t.v[1] as usize], self.node[t.v[2] as usize]],
                                w: [w.x, w.y, w.z],
                                over: len(flat(off, nv)) < 0.001,
                            };
                        }
                    }
                }
            }
            if best >= 0.012 {
                continue;
            }
            for k in tie.at {
                link(i as u32, k);
            }
            if tie.over {
                self.ties.push(tie);
            }
        }
        edges.sort_unstable();
        edges.dedup();
        self.adj_at = vec![0u32; nodes + 1];
        self.adj = vec![0u32; edges.len()];
        for (i, &e) in edges.iter().enumerate() {
            self.adj_at[((e >> 32) as usize) + 1] += 1;
            self.adj[i] = e as u32;
        }
        for i in 0..nodes {
            self.adj_at[i + 1] += self.adj_at[i];
        }
        part_hands(self);
        part_arms(self);
        find_limbs(self);
        calm_face(self);

        // Precompute bounds, regions, and part jump spots (`nosee_ink.cpp::where_of`, `regions_of`, `parts_of`)
        self.top = [f32::NEG_INFINITY; CATS];
        self.wide = 0.0;
        for i in 0..self.p.len() {
            let c = self.cat[i] as usize;
            self.top[c] = self.top[c].max(self.p[i].z);
            self.wide = self.wide.max(self.p[i].x.abs());
        }
        for v in &mut self.top {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        let mut vert_names: Vec<&'static str> = Vec::with_capacity(self.p.len());
        self.regions = vec![31u8; nodes];
        for i in 0..self.p.len() {
            let nm = self.where_of(self.p[i], self.n[i], self.cat[i] as u8);
            vert_names.push(nm);
            if let Some(idx) = PARTS.iter().position(|pt| pt.name == nm) {
                self.regions[self.node[i] as usize] = idx as u8;
            }
        }
        let mut spots = Vec::with_capacity(PART_COUNT);
        for part in &PARTS {
            let to = norm(part.dir);
            let mut mid = V3::default();
            let mut cnt = 0usize;
            for i in 0..self.p.len() {
                if dot(self.n[i], to) > 0.6 && vert_names[i] == part.name {
                    mid = mid + self.p[i];
                    cnt += 1;
                }
            }
            let mut sp = Spot::default();
            if cnt > 0 {
                mid = mid * (1.0 / cnt as f32);
                let mut best = 0usize;
                let mut least = f32::MAX;
                for i in 0..self.p.len() {
                    if dot(self.n[i], to) > 0.6 && vert_names[i] == part.name {
                        let d = len(self.p[i] - mid);
                        if d < least {
                            least = d;
                            best = i;
                        }
                    }
                }
                if let Some(t) = place(self, self.p[best], self.n[best], upright(self, self.p[best], self.n[best]), 0.05) {
                    sp = t;
                }
            }
            spots.push(sp);
        }
        self.parts_spots = spots;
        true
    }

    /// Parses a `NINK` v1 binary buffer into `[Jason, Lucia]` body skin meshes.
    pub fn load_pair(bytes: &[u8]) -> Option<[Mesh; 2]> {
        if bytes.len() < 8 || &bytes[0..4] != b"NINK" {
            return None;
        }
        let ver = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        if ver != 1 {
            return None;
        }
        let mut pos = 8usize;
        let rd_u32 = |pos: &mut usize| -> Option<u32> {
            let s = bytes.get(*pos..*pos + 4)?;
            *pos += 4;
            Some(u32::from_le_bytes(s.try_into().unwrap()))
        };
        let rd_f32 = |pos: &mut usize| -> Option<f32> {
            let s = bytes.get(*pos..*pos + 4)?;
            *pos += 4;
            Some(f32::from_le_bytes(s.try_into().unwrap()))
        };

        let mut pair = [Mesh::default(), Mesh::default()];
        for m in &mut pair {
            let nv = rd_u32(&mut pos)? as usize;
            let nt = rd_u32(&mut pos)? as usize;
            if nv == 0 || nv >= 300_000 || nt == 0 || nt >= 300_000 {
                return None;
            }
            let need = nv.checked_mul(80)?.checked_add(nt.checked_mul(12)?)?;
            if pos.checked_add(need)? > bytes.len() {
                return None;
            }
            m.p.reserve(nv);
            m.n.reserve(nv);
            m.cat.reserve(nv);
            m.node.reserve(nv);
            m.uv.reserve(nv);
            for _ in 0..nv {
                let p = v3(rd_f32(&mut pos)?, rd_f32(&mut pos)?, rd_f32(&mut pos)?);
                let n = norm(v3(rd_f32(&mut pos)?, rd_f32(&mut pos)?, rd_f32(&mut pos)?));
                let c = rd_u32(&mut pos)?;
                let w = rd_u32(&mut pos)?;
                if c as usize >= CATS || w as usize >= nv {
                    return None;
                }
                let mut uv = [V2::default(); K_SETS];
                for u in &mut uv {
                    u.x = rd_f32(&mut pos)?;
                    u.y = rd_f32(&mut pos)?;
                }
                m.p.push(p);
                m.n.push(n);
                m.cat.push(c);
                m.node.push(w);
                m.uv.push(uv);
            }
            m.t.reserve(nt);
            for _ in 0..nt {
                let a = rd_u32(&mut pos)?;
                let b = rd_u32(&mut pos)?;
                let c = rd_u32(&mut pos)?;
                if a as usize >= nv || b as usize >= nv || c as usize >= nv {
                    return None;
                }
                m.t.push(Tri { v: [a, b, c], cat: 0, area: 0.0 });
            }
            if !m.finish() {
                return None;
            }
        }
        Some(pair)
    }

    /// Default starting spot on the front chest (`yerlesim.h::start`).
    pub fn start_spot(&self) -> Option<Spot> {
        let mut lo = f32::MAX;
        let mut hi = f32::NEG_INFINITY;
        for i in 0..self.p.len() {
            if self.cat[i] == 0 && self.p[i].x.abs() < 0.12 {
                lo = lo.min(self.p[i].z);
                hi = hi.max(self.p[i].z);
            }
        }
        if hi <= lo || !hi.is_finite() || !lo.is_finite() {
            return None;
        }
        let mut front = 0.0f32;
        for i in 0..self.p.len() {
            if self.cat[i] == 0 && self.p[i].x.abs() > 0.45 {
                front += self.p[i].y;
            }
        }
        let front = if front < 0.0 { -1.0 } else { 1.0 };
        place(self, v3(0.0, front * 0.12, lo + (hi - lo) * 0.46), v3(0.0, front, 0.0), v3(0.0, 0.0, 1.0), 0.12)
    }

    pub fn parts_spots(&self) -> &[Spot] {
        &self.parts_spots
    }

    pub fn regions(&self) -> &[u8] {
        &self.regions
    }

    pub fn where_is(&self, s: &Spot) -> &'static str {
        let h = nearest(self, s.p, s.n, 0.05);
        let cat = if h.tri < 0 { 0 } else { self.t[h.tri as usize].cat };
        self.where_of(s.p, s.n, cat)
    }

    pub fn where_idx(&self, s: &Spot) -> usize {
        let name = self.where_is(s);
        PARTS.iter().position(|pt| pt.name == name).unwrap_or(0)
    }

    /// Walks `s` along the skin right/up tangent by `(dx_m, dy_m)` metres using `walk()` + `steady()`.
    pub fn walk_spot(&self, s: &mut Spot, dx_m: f32, dy_m: f32) -> f32 {
        let dist = dx_m.hypot(dy_m);
        if !dist.is_finite() || dist <= 1e-6 {
            return 0.0;
        }
        let u0 = upright(self, s.p, s.n);
        let up = if len(u0) > 0.05 { norm(u0) } else { any_up(s.n) };
        let right = norm(cross(up, s.n));
        let mut dir = norm(right * (dx_m / dist) + up * (dy_m / dist));
        let mut deg = self.angle_at(s);
        let made = walk(self, s, &mut dir, dist);
        if made > 0.0 {
            steady(s, upright(self, s.p, s.n), &mut deg, made);
        }
        made
    }

    /// Rotates `s.up` clockwise around `s.n` by `delta_deg` degrees.
    pub fn rotate_spot(&self, s: &mut Spot, delta_deg: f32) {
        if !delta_deg.is_finite() {
            return;
        }
        s.up = norm(flat(turn(s.up, s.n, -delta_deg / RAD_TO_DEG), s.n));
    }

    /// Degrees `s.up` is rotated clockwise from local upright (`yerlesim.h::angle_at`).
    pub fn angle_at(&self, s: &Spot) -> f32 {
        let mut u = upright(self, s.p, s.n);
        if len(u) < 0.05 {
            u = any_up(s.n);
        }
        -dot(cross(u, s.up), s.n).atan2(dot(u, s.up)) * RAD_TO_DEG
    }

    /// Sets `s.up` so `angle_at(s)` matches `target_deg`.
    pub fn set_angle(&self, s: &mut Spot, target_deg: f32) {
        if !target_deg.is_finite() {
            return;
        }
        let mut u = upright(self, s.p, s.n);
        if len(u) < 0.05 {
            u = any_up(s.n);
        } else {
            u = norm(u);
        }
        s.up = norm(flat(turn(u, s.n, -target_deg / RAD_TO_DEG), s.n));
    }
}

// ----------------------------------------------------------------------------------------------- Flat unroll & relax (yerlesim.h)

#[derive(Default)]
struct Flat {
    calm: bool,
    seat: [u32; 3],
    in_bary: V3,
    q: Vec<V2>,
    on: Vec<u8>,
    limb: bool,
}

#[derive(Clone, Copy)]
struct PaperSheet {
    limb: i32,
    side: f32,
    s: f32,
    u: f32,
    way: f32,
    co: f32,
    si: f32,
    need: f32,
    lift: f32,
    low: f32,
    begun: f32,
    all: bool,
}

impl Default for PaperSheet {
    fn default() -> Self {
        Self {
            limb: -1,
            side: 1.0,
            s: 0.0,
            u: 0.0,
            way: 1.0,
            co: 1.0,
            si: 0.0,
            need: 0.0,
            lift: 0.0,
            low: 0.0,
            begun: 0.0,
            all: false,
        }
    }
}

impl PaperSheet {
    fn risen(&self, at: f32) -> f32 {
        let t = ((self.low - at) / 0.14).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    fn round(&self, ring: f32) -> f32 {
        if self.all { self.need } else { ring.max(self.need) }
    }
}

fn sheet_at(m: &Mesh, at: &Spot, limb: usize) -> PaperSheet {
    let mut r = PaperSheet {
        limb: limb as i32,
        side: if limb < 2 && at.p.x < 0.0 { -1.0 } else { 1.0 },
        ..PaperSheet::default()
    };
    let l = &m.line[limb];
    let o = on_limb(l, mirrored(at.p, r.side));
    let (u_val, _) = round_at(l, o.s, o.angle);
    r.s = o.s;
    r.u = u_val;
    if limb == 0 {
        let inner = l.t[0];
        let e1 = norm(flat(v3(0.0, 1.0, 0.0), inner));
        let top = flat(v3(0.0, 0.0, 1.0), inner);
        let (top_u, _) = round_at(l, l.from * 0.5, dot(top, cross(inner, e1)).atan2(dot(top, e1)));
        let d = ieee_remainder(top_u - r.u, 1.0);
        r.lift = d * 0.7 * ((0.40 - d.abs()) / 0.12).clamp(0.0, 1.0);
        r.low = l.from + 0.05;
        r.begun = r.risen(r.s);
    }
    r.way = -r.side;
    let up = norm(flat(mirrored(o.along * -1.0, r.side), at.n));
    let right = cross(up, at.n);
    r.co = dot(at.up, up);
    r.si = dot(at.up, right);
    r
}

fn upright_on(r: &PaperSheet, n: &Roll) -> V2 {
    V2 {
        x: r.way * ieee_remainder(n.u - r.u - r.lift * (r.risen(n.s) - r.begun).max(0.0), 1.0),
        y: r.s - n.s,
    }
}

fn turned_by(r: &PaperSheet, x: f32, y: f32) -> V2 {
    V2 { x: x * r.co - y * r.si, y: x * r.si + y * r.co }
}

fn on_sheet(m: &Mesh, r: &PaperSheet, i: usize, cat: u8) -> bool {
    let n = &m.roll[0][i];
    let x = m.np[i].x * r.side;
    if i32::from(cat) != r.limb || x < 0.02 || n.out > 0.16 {
        return false;
    }
    r.limb != 0 || m.arm[i] != 0 || dot(mirrored(m.nn[i], r.side), n.away) > 0.0
}

fn on_paper(m: &Mesh, r: &PaperSheet, i: usize, to: &mut V2) -> f32 {
    if r.limb < 2 {
        let n = &m.roll[0][i];
        if !on_sheet(m, r, i, m.on[i]) || m.flank[i] < 0.0 {
            return 0.0;
        }
        let k = (limb_end(m, r.limb as usize, n.s, n.away, m.np[i].x * r.side) / 0.05).clamp(0.0, 1.0);
        let u = upright_on(r, n);
        let ring = r.round(n.ring);
        let was = *to;
        *to = turned_by(r, u.x * ring, u.y);
        if k < 1.0 {
            for t in [-1.0f32, 1.0f32] {
                let o = turned_by(r, (u.x + t) * ring, u.y);
                if (o.x - was.x).hypot(o.y - was.y) < (to.x - was.x).hypot(to.y - was.y) {
                    *to = o;
                }
            }
        }
        return k;
    }
    let n = &m.roll[1][i];
    if n.out > 0.3 || m.arm[i] != 0 {
        return 0.0;
    }
    let x = ((dot(m.nn[i], n.away) - 0.35) / 0.4).clamp(0.0, 1.0);
    let low = -0.13 - 0.2 * ((n.away.x.abs() - 0.3) / 0.4).clamp(0.0, 1.0);
    let y = ((m.np[i].z - low) / 0.05).clamp(0.0, 1.0);
    let z = ((m.pit.z + 0.10 - m.np[i].z) / 0.06).clamp(0.0, 1.0);
    let k = x * y * z;
    if k <= 0.0 {
        return 0.0;
    }
    let u = upright_on(r, n);
    *to = turned_by(r, u.x * n.ring, u.y);
    k
}

fn over_shoulder(m: &Mesh, i: usize, wrap: bool) -> f32 {
    let other = if wrap { -1.0 } else { (m.np[i].z - m.pit.z + 0.10) * 0.2 };
    0.01f32.min(m.flank[i]).min(((m.roll[0][i].away.z + 0.45) * 0.05).max(other))
}

#[inline]
fn point(m: &Mesh, f: &Flat, i: usize) -> V3 {
    if f.calm { m.cp[i] } else { m.np[i] }
}

#[inline]
fn facing(m: &Mesh, f: &Flat, i: usize) -> V3 {
    if f.calm { m.cn[i] } else { m.nn[i] }
}

fn calm(m: &Mesh, s: &Spot) -> Spot {
    let h = nearest(m, s.p, s.n, 0.05);
    if h.tri < 0 || m.t[h.tri as usize].cat != 2 {
        return *s;
    }
    let t = &m.t[h.tri as usize];
    let w = closest(s.p, m.p[t.v[0] as usize], m.p[t.v[1] as usize], m.p[t.v[2] as usize]);
    let a = m.node[t.v[0] as usize] as usize;
    let b = m.node[t.v[1] as usize] as usize;
    let c = m.node[t.v[2] as usize] as usize;
    let p = s.p + (m.cp[a] - m.np[a]) * w.x + (m.cp[b] - m.np[b]) * w.y + (m.cp[c] - m.np[c]) * w.z;
    let mut n = norm(m.cn[a] * w.x + m.cn[b] * w.y + m.cn[c] * w.z);
    if dot(m.cn[a], m.nn[a]) > 0.9999 && dot(m.cn[b], m.nn[b]) > 0.9999 && dot(m.cn[c], m.nn[c]) > 0.9999 {
        n = s.n;
    }
    let up = norm(carry(s.up, s.n, n));
    Spot { p, n, up }
}

fn armpit(m: &Mesh, a: usize, b: usize) -> bool {
    m.arm[a] != m.arm[b] && m.flank[a].min(m.flank[b]) < 0.0
}

fn unroll(m: &Mesh, o: &Spot, radius: f32, f: &mut Flat, paper: Option<&PaperSheet>) {
    let s = if f.calm { calm(m, o) } else { *o };
    let n = m.np.len();
    f.q = vec![V2::default(); n];
    f.on = vec![0; n];
    f.limb = false;
    let mut key = vec![f32::MAX; n];
    let mut way = vec![f32::MAX; n];
    let mut ex = vec![V3::default(); n];
    let mut seed = vec![0u8; n];
    let mut pq = BinaryHeap::new();
    let up = s.up;
    let right = norm(cross(up, s.n));
    let lay = |d: V3, x: V3, y: V3, nv: V3| -> V2 {
        let t = flat(d, nv);
        let l = len(t);
        if l < 1e-9 {
            V2::default()
        } else {
            let dl = len(d);
            V2 { x: dot(t, x) / l * dl, y: dot(t, y) / l * dl }
        }
    };
    for i in 0..n {
        let d = point(m, f, i) - s.p;
        if d.x.abs() > 0.02 || d.y.abs() > 0.02 || d.z.abs() > 0.02 || dot(facing(m, f, i), s.n) < 0.5 {
            continue;
        }
        let l = len(d);
        if l > 0.02 {
            continue;
        }
        f.q[i] = lay(d, right, up, s.n);
        ex[i] = norm(carry(right, s.n, facing(m, f, i)));
        key[i] = l;
        way[i] = l;
        seed[i] = 1;
        pq.push(MinItem(l, i as u32));
    }
    let h = nearest(m, o.p, o.n, 0.05);
    if h.tri >= 0 {
        let t = &m.t[h.tri as usize];
        f.in_bary = closest(o.p, m.p[t.v[0] as usize], m.p[t.v[1] as usize], m.p[t.v[2] as usize]);
        for k in 0..3 {
            let i = m.node[t.v[k] as usize];
            f.seat[k] = i;
            let iu = i as usize;
            if seed[iu] != 0 {
                continue;
            }
            let d = point(m, f, iu) - s.p;
            let l = len(d);
            f.q[iu] = lay(d, right, up, s.n);
            ex[iu] = norm(carry(right, s.n, facing(m, f, iu)));
            key[iu] = l;
            way[iu] = l;
            seed[iu] = 1;
            pq.push(MinItem(l, i));
        }
        f.limb = m.on[f.seat[0] as usize] == 0
            && s.p.x.abs() > m.pit.x - 0.02
            && m.flank[f.seat[0] as usize].min(m.flank[f.seat[1] as usize]).min(m.flank[f.seat[2] as usize]) > 0.0;
    }
    while let Some(MinItem(k, i_u32)) = pq.pop() {
        let i = i_u32 as usize;
        if f.on[i] != 0 || k > key[i] {
            continue;
        }
        if seed[i] == 0 {
            let mut wsum = 0.0f32;
            let mut q = V2::default();
            let mut x = V3::default();
            for a in m.adj_at[i]..m.adj_at[i + 1] {
                let j = m.adj[a as usize] as usize;
                if f.on[j] == 0 {
                    continue;
                }
                let d = point(m, f, i) - point(m, f, j);
                let dl = len(d);
                let w = 1.0 / (dl + 1e-3);
                let e = lay(d, ex[j], norm(cross(facing(m, f, j), ex[j])), facing(m, f, j));
                let c = V2 { x: f.q[j].x + e.x, y: f.q[j].y + e.y };
                if (c.x - f.q[i].x).hypot(c.y - f.q[i].y) > 0.004 + 0.4 * dl {
                    continue;
                }
                q.x += c.x * w;
                q.y += c.y * w;
                x = x + norm(carry(ex[j], facing(m, f, j), facing(m, f, i))) * w;
                wsum += w;
            }
            if wsum > 0.0 {
                f.q[i] = V2 { x: q.x / wsum, y: q.y / wsum };
                ex[i] = norm(flat(x, facing(m, f, i)));
            }
        }
        if let Some(paper) = paper {
            let mut to = f.q[i];
            let p = on_paper(m, paper, i, &mut to);
            let lim = if paper.limb < 2 { 0.08 } else { 0.25 };
            if p == 1.0 || (p > 0.0 && (to.x - f.q[i].x).hypot(to.y - f.q[i].y) < lim) {
                f.q[i] = V2 { x: f.q[i].x + (to.x - f.q[i].x) * p, y: f.q[i].y + (to.y - f.q[i].y) * p };
                let u_dir = if paper.limb < 2 {
                    mirrored(m.roll[0][i].along * -1.0, paper.side)
                } else {
                    v3(0.0, 0.0, 1.0)
                };
                let fn_i = facing(m, f, i);
                let u = norm(flat(u_dir, fn_i));
                let x = cross(u, fn_i) * paper.co - u * paper.si;
                ex[i] = norm(flat(ex[i] * (1.0 - p) + x * p, fn_i));
            }
        }
        f.on[i] = 1;
        if f.q[i].x.hypot(f.q[i].y) > radius
            || way[i] > radius * 1.8
            || (f.limb && m.flank[i] < 0.0)
            || paper.is_some_and(|p| p.limb == 0 && m.on[i] == 0 && m.arm[i] == 0 && over_shoulder(m, i, p.all) < 0.0)
        {
            continue;
        }
        for a in m.adj_at[i]..m.adj_at[i + 1] {
            let j = m.adj[a as usize] as usize;
            if f.on[j] != 0 || armpit(m, i, j) {
                continue;
            }
            let edge_v = point(m, f, j) - point(m, f, i);
            let e = lay(edge_v, ex[i], norm(cross(facing(m, f, i), ex[i])), facing(m, f, i));
            let q = V2 { x: f.q[i].x + e.x, y: f.q[i].y + e.y };
            let d = (q.x * q.x + q.y * q.y).sqrt() + (0.2 - dot(facing(m, f, j), s.n)).max(0.0);
            if d < key[j] {
                key[j] = d;
                way[j] = way[i] + len(edge_v);
                f.q[j] = q;
                pq.push(MinItem(d, j as u32));
            }
        }
    }
}

fn torn(m: &Mesh, f: &Flat, a: usize, b: usize) -> bool {
    let l = len(point(m, f, a) - point(m, f, b));
    let q = (f.q[a].x - f.q[b].x).hypot(f.q[a].y - f.q[b].y);
    q > l * 1.7 + 0.004
}

fn whole(m: &Mesh, f: &Flat, a: usize, b: usize, c: usize) -> bool {
    f.on[a] != 0 && f.on[b] != 0 && f.on[c] != 0 && !torn(m, f, a, b) && !torn(m, f, b, c) && !torn(m, f, c, a)
}

fn turned(m: &Mesh, f: &Flat, i: usize, x: V3, y: V3) -> V2 {
    let mut r = V2::default();
    for a in m.adj_at[i]..m.adj_at[i + 1] {
        let j = m.adj[a as usize] as usize;
        if f.on[j] == 0 || torn(m, f, i, j) {
            continue;
        }
        let d = point(m, f, j) - point(m, f, i);
        let e = V2 { x: dot(d, x), y: dot(d, y) };
        let g = V2 { x: f.q[j].x - f.q[i].x, y: f.q[j].y - f.q[i].y };
        r.x += e.x * g.x + e.y * g.y;
        r.y += e.x * g.y - e.y * g.x;
    }
    let l = r.x.hypot(r.y);
    if l > 1e-12 { V2 { x: r.x / l, y: r.y / l } } else { V2 { x: 1.0, y: 0.0 } }
}

#[derive(Clone, Copy, Default)]
struct Seam {
    n: usize,
    q: [[V2; 3]; 3],
    lead: [[f32; 3]; 3],
}

fn seam_of(m: &Mesh, f: &Flat, n: [usize; 3]) -> Option<Seam> {
    if f.on[n[0]] == 0 || f.on[n[1]] == 0 || f.on[n[2]] == 0 {
        return None;
    }
    let mut end = [0usize, 1, 2];
    for k in 0..3 {
        if !torn(m, f, n[k], n[(k + 1) % 3]) {
            let a = end[k];
            let b = end[(k + 1) % 3];
            for e in &mut end {
                if *e == b {
                    *e = a;
                }
            }
        }
    }
    let b = point(m, f, n[1]) - point(m, f, n[0]);
    let c = point(m, f, n[2]) - point(m, f, n[0]);
    let mut nn = cross(b, c);
    if len(nn) < 1e-10 || len(b) < 1e-6 {
        return None;
    }
    if dot(nn, facing(m, f, n[0])) < 0.0 {
        nn = nn * -1.0;
    }
    let x = norm(b);
    let y = norm(cross(nn, x));
    let at = [V2 { x: 0.0, y: 0.0 }, V2 { x: len(b), y: 0.0 }, V2 { x: dot(c, x), y: dot(c, y) }];
    let mut s = Seam::default();
    let mut who = [0usize; 3];
    for e in 0..3 {
        let mut inside = [0usize; 3];
        let mut k = 0usize;
        for (i, &ei) in end.iter().enumerate() {
            if ei == e {
                inside[k] = i;
                k += 1;
            }
        }
        if k == 0 {
            continue;
        }
        if k == 3 {
            return None;
        }
        let r = if k == 2 {
            let g = V2 { x: at[inside[1]].x - at[inside[0]].x, y: at[inside[1]].y - at[inside[0]].y };
            let h = V2 {
                x: f.q[n[inside[1]]].x - f.q[n[inside[0]]].x,
                y: f.q[n[inside[1]]].y - f.q[n[inside[0]]].y,
            };
            let rv = V2 { x: g.x * h.x + g.y * h.y, y: g.x * h.y - g.y * h.x };
            let l = rv.x.hypot(rv.y);
            if l > 1e-12 { V2 { x: rv.x / l, y: rv.y / l } } else { turned(m, f, n[inside[0]], x, y) }
        } else {
            turned(m, f, n[inside[0]], x, y)
        };
        for i in 0..3 {
            if end[i] == e {
                s.q[s.n][i] = f.q[n[i]];
                continue;
            }
            let mut from = inside[0];
            if k == 2
                && (at[i].x - at[inside[1]].x).hypot(at[i].y - at[inside[1]].y)
                    < (at[i].x - at[from].x).hypot(at[i].y - at[from].y)
            {
                from = inside[1];
            }
            let d = V2 { x: at[i].x - at[from].x, y: at[i].y - at[from].y };
            s.q[s.n][i] = V2 {
                x: f.q[n[from]].x + d.x * r.x - d.y * r.y,
                y: f.q[n[from]].y + d.x * r.y + d.y * r.x,
            };
        }
        who[s.n] = e;
        s.n += 1;
    }
    for i in 0..3 {
        let mut own = 0.0f32;
        for e in 0..s.n {
            s.lead[e][i] = -s.q[e][i].x.hypot(s.q[e][i].y);
        }
        for e in 0..s.n {
            if who[e] == end[i] {
                own = s.lead[e][i];
            }
        }
        for e in 0..s.n {
            if who[e] != end[i] {
                s.lead[e][i] = s.lead[e][i].min(own - 1e-4);
            }
        }
    }
    (s.n > 1).then_some(s)
}

fn relax(m: &Mesh, o: &Spot, f: &mut Flat, rounds: usize, paper: Option<&PaperSheet>) {
    let s = if f.calm { calm(m, o) } else { *o };
    struct TriLocal {
        n: [usize; 3],
        x: [V2; 3],
        c: [f32; 3],
    }
    let n = f.q.len();
    let mut fixed = vec![0u8; n];
    for i in 0..n {
        if f.on[i] != 0 && len(point(m, f, i) - s.p) < 0.015 && dot(facing(m, f, i), s.n) > 0.5 {
            fixed[i] = 1;
        }
    }
    let mut ts = Vec::new();
    for t in &m.t {
        let qn = [m.node[t.v[0] as usize] as usize, m.node[t.v[1] as usize] as usize, m.node[t.v[2] as usize] as usize];
        if t.area < 1e-9 || f.on[qn[0]] == 0 || f.on[qn[1]] == 0 || f.on[qn[2]] == 0 {
            continue;
        }
        if torn(m, f, qn[0], qn[1]) || torn(m, f, qn[1], qn[2]) || torn(m, f, qn[2], qn[0]) {
            continue;
        }
        let a = point(m, f, qn[0]);
        let b = point(m, f, qn[1]) - a;
        let c = point(m, f, qn[2]) - a;
        let nn = cross(b, c);
        let lb = len(b);
        let area2 = len(nn);
        if lb < 1e-6 || area2 < 1e-10 {
            continue;
        }
        let ex = b * (1.0 / lb);
        let mut x = [V2 { x: 0.0, y: 0.0 }, V2 { x: lb, y: 0.0 }, V2 { x: dot(c, ex), y: area2 / lb }];
        let out = facing(m, f, qn[0]);
        if dot(out, nn) < 0.0 {
            x[2].y = -x[2].y;
        }
        let see = (0.35 + 0.65 * dot(out, s.n)).clamp(0.05, 1.0);
        let mut cv = [0.0f32; 3];
        for k in 0..3 {
            let u = V2 { x: x[(k + 1) % 3].x - x[k].x, y: x[(k + 1) % 3].y - x[k].y };
            let v = V2 { x: x[(k + 2) % 3].x - x[k].x, y: x[(k + 2) % 3].y - x[k].y };
            cv[k] = ((u.x * v.x + u.y * v.y) / area2).clamp(0.05, 5.0) * see;
        }
        ts.push(TriLocal { n: qn, x, c: cv });
    }
    let place_of = |q: &[V2], t: &Tie| -> V2 {
        let mut res = V2::default();
        for k in 0..3 {
            res.x += q[t.at[k] as usize].x * t.w[k];
            res.y += q[t.at[k] as usize].y * t.w[k];
        }
        res
    };
    let mut tied = vec![0u8; m.ties.len()];
    for (i, t) in m.ties.iter().enumerate() {
        let tn = t.node as usize;
        let a0 = t.at[0] as usize;
        let a1 = t.at[1] as usize;
        let a2 = t.at[2] as usize;
        if f.on[tn] == 0
            || f.on[a0] == 0
            || f.on[a1] == 0
            || f.on[a2] == 0
            || torn(m, f, a0, a1)
            || torn(m, f, a1, a2)
            || torn(m, f, a2, a0)
        {
            continue;
        }
        let q = place_of(&f.q, t);
        if (q.x - f.q[tn].x).hypot(q.y - f.q[tn].y) < 0.08 {
            tied[i] = 1;
            f.q[tn] = q;
        }
    }
    struct Pull {
        node: usize,
        to: V2,
        k: f32,
    }
    let mut pulls = Vec::new();
    if let Some(paper) = paper {
        let lim = if paper.limb < 2 { 0.08 } else { 0.12 };
        for i in 0..n {
            if f.on[i] == 0 {
                continue;
            }
            let mut to = f.q[i];
            let k = on_paper(m, paper, i, &mut to);
            if k == 1.0 || (k > 0.0 && (to.x - f.q[i].x).hypot(to.y - f.q[i].y) < lim) {
                pulls.push(Pull { node: i, to, k });
            }
        }
    }
    let mut sum = vec![V2::default(); n];
    let mut w = vec![0.0f32; n];
    for _ in 0..rounds {
        sum.fill(V2::default());
        w.fill(0.0);
        for t in &ts {
            let mut co = 0.0f32;
            let mut si = 0.0f32;
            for k in 0..3 {
                let i = (k + 1) % 3;
                let j = (k + 2) % 3;
                let e = V2 { x: t.x[i].x - t.x[j].x, y: t.x[i].y - t.x[j].y };
                let g = V2 { x: f.q[t.n[i]].x - f.q[t.n[j]].x, y: f.q[t.n[i]].y - f.q[t.n[j]].y };
                co += t.c[k] * (e.x * g.x + e.y * g.y);
                si += t.c[k] * (e.x * g.y - e.y * g.x);
            }
            let l = (co * co + si * si).sqrt();
            if l < 1e-12 {
                continue;
            }
            co /= l;
            si /= l;
            for k in 0..3 {
                let i = t.n[(k + 1) % 3];
                let j = t.n[(k + 2) % 3];
                let a = t.x[(k + 1) % 3];
                let b = t.x[(k + 2) % 3];
                let e = V2 { x: (a.x - b.x) * co - (a.y - b.y) * si, y: (a.x - b.x) * si + (a.y - b.y) * co };
                let c = t.c[k];
                sum[i].x += c * (f.q[j].x + e.x);
                sum[i].y += c * (f.q[j].y + e.y);
                w[i] += c;
                sum[j].x += c * (f.q[i].x - e.x);
                sum[j].y += c * (f.q[i].y - e.y);
                w[j] += c;
            }
        }
        for (ti, t) in m.ties.iter().enumerate() {
            if tied[ti] == 0 {
                continue;
            }
            let q = place_of(&f.q, t);
            let tn = t.node as usize;
            let c = w[tn];
            if c > 0.0 {
                for k in 0..3 {
                    let i = t.at[k] as usize;
                    let ck = c * t.w[k];
                    sum[i].x += ck * (sum[tn].x / c - q.x + f.q[i].x);
                    sum[i].y += ck * (sum[tn].y / c - q.y + f.q[i].y);
                    w[i] += ck;
                }
            }
        }
        for i in 0..n {
            if w[i] > 0.0 && fixed[i] == 0 {
                f.q[i] = V2 {
                    x: f.q[i].x * 0.1 + sum[i].x / w[i] * 0.9,
                    y: f.q[i].y * 0.1 + sum[i].y / w[i] * 0.9,
                };
            }
        }
        if paper.is_some() {
            for p in &pulls {
                f.q[p.node] = V2 {
                    x: f.q[p.node].x + (p.to.x - f.q[p.node].x) * p.k,
                    y: f.q[p.node].y + (p.to.y - f.q[p.node].y) * p.k,
                };
            }
        }
        for (ti, t) in m.ties.iter().enumerate() {
            if tied[ti] != 0 {
                f.q[t.node as usize] = place_of(&f.q, t);
            }
        }
    }
}

fn side_of_hand(m: &Mesh, f: &Flat) -> f32 {
    let w = [f.in_bary.x, f.in_bary.y, f.in_bary.z];
    let mut face = 0.0f32;
    let mut hand = 0.0f32;
    for k in 0..3 {
        let s = f.seat[k] as usize;
        if s < m.face.len() {
            face += w[k] * m.face[s];
            hand += w[k] * m.hand[s];
        }
    }
    if hand > 0.04 {
        0.0
    } else if face < 0.0 {
        -1.0
    } else {
        1.0
    }
}

fn on_body(m: &Mesh, s: &Spot) -> bool {
    if m.line[2].c.is_empty() || s.p.x.abs() > m.pit.x + 0.02 || s.p.z < -0.10 || s.p.z > m.pit.z + 0.08 {
        return false;
    }
    let o = on_limb(&m.line[2], s.p);
    o.out < 0.25 && dot(s.n, o.away) > 0.5
}

fn lay_round(m: &Mesh, s: &Spot, w: f32, h: f32, paper: &PaperSheet, f: &mut Flat) {
    f.calm = false;
    unroll(m, s, (w * w + h * h).sqrt() * 0.5 + 0.08, f, Some(paper));
    relax(m, s, f, 40, Some(paper));
}

fn lay_flat(m: &Mesh, s: &Spot, w: f32, h: f32, f: &mut Flat) {
    let half = (w * w + h * h).sqrt() * 0.5;
    f.calm = true;
    if !on_body(m, s) {
        unroll(m, s, half + 0.05, f, None);
        relax(m, s, f, 40, None);
        return;
    }
    let paper = sheet_at(m, s, 2);
    unroll(m, s, half + 0.08, f, Some(&paper));
    relax(m, s, f, 40, Some(&paper));
}

// ----------------------------------------------------------------------------------------------- Rasterizer (tuval.h)

type Dye = [f32; 4];

/// Mipmapped black + optional premultiplied coloured ink mask (`tuval.h::Mask`).
#[derive(Clone)]
pub struct Mask {
    level: Vec<Vec<u8>>,
    dye: Vec<Vec<[u8; 4]>>,
    pub n: usize,
    pub left: f32,
    pub right: f32,
    pub lap: f32,
}

impl Mask {
    fn measure(&mut self) {
        let s = 64usize;
        if self.n < s {
            return;
        }
        let l = (self.n / s).trailing_zeros() as usize;
        let (mut a, mut b) = (s as i32, -1i32);
        for y in 0..s {
            for x in 0..s {
                let idx = y * s + x;
                if self.level[l][idx] > 20 || (!self.dye.is_empty() && self.dye[l][idx][3] > 20) {
                    a = a.min(x as i32);
                    b = b.max(x as i32);
                }
            }
        }
        if b - a <= (s as i32) / 4 {
            return;
        }
        self.left = a as f32 / s as f32;
        self.right = (b + 1) as f32 / s as f32;
        let mut frayed = Vec::new();
        for y in 0..s {
            let (mut c, mut d) = (s as i32, -1i32);
            for x in 0..s {
                let idx = y * s + x;
                if self.level[l][idx] > 20 || (!self.dye.is_empty() && self.dye[l][idx][3] > 20) {
                    c = c.min(x as i32);
                    d = d.max(x as i32);
                }
            }
            if d >= 0 {
                frayed.push((c - a) + (b - d));
            }
        }
        if frayed.is_empty() {
            return;
        }
        frayed.sort_unstable();
        let f80 = frayed[frayed.len() * 8 / 10] as f32;
        self.lap = (1.0 / (1.0 - f80 / (b + 1 - a) as f32)).clamp(1.03, 1.35);
    }

    /// Builds the mip chain from a `size x size` (power-of-two) black ink mask.
    pub fn build(top: Vec<u8>, size: usize) -> Option<Self> {
        if size < 1 || !size.is_power_of_two() || top.len() != size * size {
            return None;
        }
        let mut level = vec![top];
        let mut s = size / 2;
        while s > 0 {
            let a = level.last().unwrap();
            let mut b = vec![0u8; s * s];
            for y in 0..s {
                for x in 0..s {
                    let p = (y * 2) * (s * 2) + x * 2;
                    let sum = u16::from(a[p])
                        + u16::from(a[p + 1])
                        + u16::from(a[p + 2 * s])
                        + u16::from(a[p + 2 * s + 1])
                        + 2;
                    b[y * s + x] = (sum / 4) as u8;
                }
            }
            level.push(b);
            s /= 2;
        }
        let mut m = Self { level, dye: Vec::new(), n: size, left: 0.0, right: 1.0, lap: 1.03 };
        m.measure();
        Some(m)
    }

    /// Attaches a premultiplied coloured ink layer of the same `n x n` resolution.
    pub fn build_dye(&mut self, top: Vec<[u8; 4]>) -> bool {
        if self.n == 0 || top.len() != self.n * self.n {
            return false;
        }
        let mut dye = vec![top];
        let mut s = self.n / 2;
        while s > 0 {
            let a = dye.last().unwrap();
            let mut b = vec![[0u8; 4]; s * s];
            for y in 0..s {
                for x in 0..s {
                    let p = (y * 2) * (s * 2) + x * 2;
                    for c in 0..4 {
                        let sum = u16::from(a[p][c])
                            + u16::from(a[p + 1][c])
                            + u16::from(a[p + 2 * s][c])
                            + u16::from(a[p + 2 * s + 1][c])
                            + 2;
                        b[y * s + x][c] = (sum / 4) as u8;
                    }
                }
            }
            dye.push(b);
            s /= 2;
        }
        self.dye = dye;
        self.measure();
        true
    }

    pub fn has_dye(&self) -> bool {
        !self.dye.is_empty()
    }

    fn flat_dye(&self, l: usize, x: f32, y: f32, k: f32, out: &mut Dye) {
        let s = (self.n >> l) as i32;
        let fx = x * s as f32 - 0.5;
        let fy = y * s as f32 - 0.5;
        let bx = fx.floor();
        let by = fy.floor();
        let ix = bx as i32;
        let iy = by as i32;
        let ax = fx - bx;
        let ay = fy - by;
        let layer = &self.dye[l];
        for j in 0..2i32 {
            let yy = iy + j;
            if yy < 0 || yy >= s {
                continue;
            }
            let wy = if j != 0 { ay } else { 1.0 - ay };
            for i in 0..2i32 {
                let xx = ix + i;
                if xx < 0 || xx >= s {
                    continue;
                }
                let w = k * (if i != 0 { ax } else { 1.0 - ax }) * wy / 255.0;
                let t = layer[(yy as usize) * (s as usize) + xx as usize];
                for c in 0..4 {
                    out[c] += w * f32::from(t[c]);
                }
            }
        }
    }

    fn read_dye(&self, x: f32, y: f32, lod: f32, k: f32, out: &mut Dye) {
        let max_l = (self.dye.len() - 1) as f32;
        let lod = lod.clamp(0.0, max_l);
        let l = lod as usize;
        let f = lod - l as f32;
        self.flat_dye(l, x, y, k * (1.0 - f), out);
        if f > 0.0 {
            self.flat_dye(l + 1, x, y, k * f, out);
        }
    }

    fn flat_black(&self, l: usize, x: f32, y: f32) -> f32 {
        let s = (self.n >> l) as i32;
        let fx = x * s as f32 - 0.5;
        let fy = y * s as f32 - 0.5;
        let bx = fx.floor();
        let by = fy.floor();
        let ix = bx as i32;
        let iy = by as i32;
        let ax = fx - bx;
        let ay = fy - by;
        let t = &self.level[l];
        let at = |i: i32, j: i32| -> f32 {
            if i < 0 || j < 0 || i >= s || j >= s {
                0.0
            } else {
                f32::from(t[(j as usize) * (s as usize) + i as usize])
            }
        };
        (at(ix, iy) * (1.0 - ax) + at(ix + 1, iy) * ax) * (1.0 - ay)
            + (at(ix, iy + 1) * (1.0 - ax) + at(ix + 1, iy + 1) * ax) * ay
    }

    fn read_black(&self, x: f32, y: f32, lod: f32) -> f32 {
        let max_l = (self.level.len() - 1) as f32;
        let lod = lod.clamp(0.0, max_l);
        let l = lod as usize;
        let k = lod - l as f32;
        let a = self.flat_black(l, x, y);
        (if k > 0.0 { a + (self.flat_black(l + 1, x, y) - a) * k } else { a }) / 255.0
    }

    fn cover(&self, x: f32, y: f32, lod: f32) -> f32 {
        let mut d = [0.0f32; 4];
        if !self.dye.is_empty() {
            self.read_dye(x, y, lod, 1.0, &mut d);
        }
        (self.read_black(x, y, lod) + d[3]).min(1.0)
    }
}

/// Precomputed triangle -> UV texel list for one skin category (`tuval.h::Map`).
pub struct UvMap {
    at: Vec<u32>,
    px: Vec<u32>,
    pub n: usize,
}

impl UvMap {
    pub fn build(m: &Mesh, cat: usize, size: usize) -> Self {
        let set = K_TARGET[cat];
        let kn = size as i32;
        let mut own = vec![-1i32; size * size];
        for (i, t) in m.t.iter().enumerate() {
            if usize::from(t.cat) != cat {
                continue;
            }
            let mut p = [V2::default(); 3];
            for k in 0..3 {
                let u = m.uv[t.v[k] as usize][set];
                p[k] = V2 { x: u.x * size as f32 - 0.5, y: u.y * size as f32 - 0.5 };
            }
            let d = (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[1].y - p[0].y) * (p[2].x - p[0].x);
            if d.abs() < 1e-9 {
                continue;
            }
            let x0 = (p[0].x.min(p[1].x).min(p[2].x).ceil() as i32).max(0);
            let x1 = (p[0].x.max(p[1].x).max(p[2].x).floor() as i32).min(kn - 1);
            let y0 = (p[0].y.min(p[1].y).min(p[2].y).ceil() as i32).max(0);
            let y1 = (p[0].y.max(p[1].y).max(p[2].y).floor() as i32).min(kn - 1);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let xf = x as f32;
                    let yf = y as f32;
                    let b = ((xf - p[0].x) * (p[2].y - p[0].y) - (yf - p[0].y) * (p[2].x - p[0].x)) / d;
                    let c = ((p[1].x - p[0].x) * (yf - p[0].y) - (p[1].y - p[0].y) * (xf - p[0].x)) / d;
                    if b >= -1e-4 && c >= -1e-4 && b + c <= 1.0001 {
                        own[(y as usize) * size + x as usize] = i as i32;
                    }
                }
            }
        }
        for _ in 0..K_BLEED {
            let mut more = Vec::new();
            for y in 0..kn {
                for x in 0..kn {
                    let idx = (y as usize) * size + x as usize;
                    if own[idx] >= 0 {
                        continue;
                    }
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let a = x + dx;
                        let b = y + dy;
                        if a < 0 || b < 0 || a >= kn || b >= kn {
                            continue;
                        }
                        let o = own[(b as usize) * size + a as usize];
                        if o >= 0 {
                            more.push((idx, o));
                            break;
                        }
                    }
                }
            }
            for (p, i) in more {
                own[p] = i;
            }
        }
        let mut at = vec![0u32; m.t.len() + 1];
        for &i in &own {
            if i >= 0 {
                at[(i as usize) + 1] += 1;
            }
        }
        for i in 0..m.t.len() {
            at[i + 1] += at[i];
        }
        let mut px = vec![0u32; *at.last().unwrap_or(&0) as usize];
        let mut next = at[..m.t.len()].to_vec();
        for (p, &o) in own.iter().enumerate() {
            if o >= 0 {
                let ou = o as usize;
                px[next[ou] as usize] = p as u32;
                next[ou] += 1;
            }
        }
        Self { at, px, n: size }
    }
}

static SRGB_TO_LIN_LUT: LazyLock<[u8; 1025]> = LazyLock::new(|| {
    let mut t = [0u8; 1025];
    for (i, slot) in t.iter_mut().enumerate() {
        let x = i as f32 / 1024.0;
        let lin = if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
        *slot = (lin * 255.0 + 0.5) as u8;
    }
    t
});

/// Accumulated black and coloured tattoo ink for one skin UV sheet (`tuval.h::Sheet`).
#[derive(Clone, Default)]
pub struct Sheet {
    ink: Vec<f32>,
    dye: Vec<Dye>,
}

impl Sheet {
    pub fn any(&self) -> bool {
        !self.ink.is_empty() || !self.dye.is_empty()
    }

    pub fn clear(&mut self) {
        self.ink.clear();
        self.dye.clear();
    }

    fn add_black(&mut self, at: usize, s: f32, all: usize) {
        if self.ink.is_empty() {
            self.ink = vec![0.0; all];
        }
        let d = if self.dye.is_empty() { 0.0 } else { self.dye[at][3] };
        if d <= 0.0 {
            self.ink[at] += s * (1.0 - self.ink[at]);
            return;
        }
        let left = d * (1.0 - s);
        let skin = (1.0 - self.ink[at]) * (1.0 - d) * (1.0 - s);
        self.dye[at][3] = left;
        self.ink[at] = if left < 0.999 { (1.0 - skin / (1.0 - left)).clamp(0.0, 1.0) } else { 0.0 };
    }

    fn add_dye(&mut self, at: usize, c: Dye, all: usize) {
        if self.dye.is_empty() {
            self.dye = vec![[0.0; 4]; all];
        }
        let o = &mut self.dye[at];
        let a = c[3] + o[3] * (1.0 - c[3]);
        if a > 0.0 {
            for k in 0..3 {
                o[k] = (c[k] + o[k] * o[3] * (1.0 - c[3])) / a;
            }
        }
        o[3] = a;
    }

    /// Packs black ink as `K_INK_PIXEL | (alpha << 24)` (`tuval.h::colour`).
    pub fn pack_black(&self) -> Vec<u32> {
        if self.ink.is_empty() {
            return Vec::new();
        }
        self.ink
            .iter()
            .map(|&v| K_INK_PIXEL | (((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32) << 24))
            .collect()
    }

    /// Packs coloured ink as linear-light RGBA8 with mean-colour transparent rim (`tuval.h::colour_dye`).
    pub fn pack_dye(&self) -> Vec<u32> {
        if self.dye.is_empty() {
            return Vec::new();
        }
        let light = &*SRGB_TO_LIN_LUT;
        let pack = |d: Dye| -> u32 {
            let mut o = 0u32;
            for (k, &v) in d[..3].iter().enumerate() {
                let idx = (v.clamp(0.0, 1.0) * 1024.0) as usize;
                o |= u32::from(light[idx]) << (8 * k);
            }
            o
        };
        let mut sum = [0.0f64; 4];
        for d in &self.dye {
            if d[3] > 0.0 {
                for k in 0..3 {
                    sum[k] += f64::from(d[k]) * f64::from(d[3]);
                }
                sum[3] += f64::from(d[3]);
            }
        }
        let w = if sum[3] > 0.0 { sum[3] } else { 1.0 };
        let around = pack([(sum[0] / w) as f32, (sum[1] / w) as f32, (sum[2] / w) as f32, 0.0]);
        self.dye
            .iter()
            .map(|&d| {
                let rgb = if d[3] > 0.0 { pack(d) } else { around };
                rgb | (((d[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u32) << 24)
            })
            .collect()
    }
}

pub struct PaintLook<'a> {
    pub at: Spot,
    pub w: f32,
    pub h: f32,
    pub opacity: f32,
    pub flip: bool,
    pub wrap: bool,
    pub mask: &'a Mask,
    pub hide_mask: u32,
}

struct Whole {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Whole {
    fn at(&self, x: f32, y: f32) -> f32 {
        let fx = (x * self.w as f32 - 0.5).clamp(0.0, self.w as f32 - 1.001);
        let fy = (y * self.h as f32 - 0.5).clamp(0.0, self.h as f32 - 1.001);
        let ix = fx as usize;
        let iy = fy as usize;
        let ax = fx - ix as f32;
        let ay = fy - iy as f32;
        let p = iy * self.w + ix;
        let k = (self.v[p] * (1.0 - ax) + self.v[p + 1] * ax) * (1.0 - ay)
            + (self.v[p + self.w] * (1.0 - ax) + self.v[p + self.w + 1] * ax) * ay;
        ((k - 0.4) / 0.2).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy)]
struct Bit {
    tri: usize,
    end: usize,
    q: [V2; 3],
    e: [f32; 3],
    one: bool,
    cut: bool,
    seam: Seam,
}

fn hang_together(m: &Mesh, spot: &Spot, f: &Flat, w: f32, h: f32, half: V2, bits: &mut Vec<Bit>) -> Whole {
    const K_NEAR: f32 = 0.006;
    const K_CELL_OF: f32 = 0.008;
    let mut out = Whole { w: 0, h: 0, v: Vec::new() };
    let mut first = vec![u32::MAX; m.np.len()];
    let mut next = vec![u32::MAX; bits.len() * 3];
    let mut taken = vec![0u8; bits.len()];
    let mut way = vec![1e9f32; bits.len()];
    let off = |a: V2, b: V2| -> f32 { ((a.x - b.x) * w).hypot((a.y - b.y) * h) };
    let node_of = |bits: &[Bit], i: usize, k: usize| -> usize { m.node[m.t[bits[i].tri].v[k] as usize] as usize };
    let open = |bits: &[Bit], i: usize, k: usize| -> bool { !bits[i].cut || bits[i].e[k] > 0.0 };
    let mid = |bits: &[Bit], i: usize| -> V2 {
        V2 {
            x: (bits[i].q[0].x + bits[i].q[1].x + bits[i].q[2].x) / 3.0,
            y: (bits[i].q[0].y + bits[i].q[1].y + bits[i].q[2].y) / 3.0,
        }
    };
    let centre = |bits: &[Bit], i: usize| -> V3 {
        (point(m, f, node_of(bits, i, 0)) + point(m, f, node_of(bits, i, 1)) + point(m, f, node_of(bits, i, 2)))
            * (1.0 / 3.0)
    };
    let mut best = 9.0f32;
    let mut seat = u32::MAX;
    for i in 0..bits.len() {
        for k in 0..3 {
            let n = node_of(bits, i, k);
            if n == f.seat[0] as usize || n == f.seat[1] as usize || n == f.seat[2] as usize {
                let d = off(mid(bits, i), half);
                if d < best {
                    best = d;
                    seat = i as u32;
                }
            }
            if open(bits, i, k) {
                next[i * 3 + k] = first[n];
                first[n] = (i * 3 + k) as u32;
            }
        }
    }
    if seat == u32::MAX {
        return out;
    }
    let gw = (w / K_CELL_OF) as usize + 2;
    let gh = (h / K_CELL_OF) as usize + 2;
    #[derive(Clone, Copy, Default)]
    struct Lies {
        p: V3,
        any: bool,
    }
    let mut lies = vec![Lies::default(); gw * gh];
    let cells = |bits: &[Bit], i: usize, go: &mut dyn FnMut(usize, V3)| {
        let q = &bits[i].q;
        let x0 = q[0].x.min(q[1].x).min(q[2].x) * gw as f32;
        let x1 = q[0].x.max(q[1].x).max(q[2].x) * gw as f32;
        let y0 = q[0].y.min(q[1].y).min(q[2].y) * gh as f32;
        let y1 = q[0].y.max(q[1].y).max(q[2].y) * gh as f32;
        let d = (q[1].x - q[0].x) * (q[2].y - q[0].y) - (q[1].y - q[0].y) * (q[2].x - q[0].x);
        let mut any = false;
        if d.abs() > 1e-12 {
            let ys = ((y0 - 0.5).ceil() as i32).max(0);
            let ye = ((y1 - 0.5).floor() as i32).min(gh as i32 - 1);
            let xs = ((x0 - 0.5).ceil() as i32).max(0);
            let xe = ((x1 - 0.5).floor() as i32).min(gw as i32 - 1);
            let p0 = point(m, f, node_of(bits, i, 0));
            let p1 = point(m, f, node_of(bits, i, 1));
            let p2 = point(m, f, node_of(bits, i, 2));
            for y in ys..=ye {
                for x in xs..=xe {
                    let px = (x as f32 + 0.5) / gw as f32 - q[0].x;
                    let py = (y as f32 + 0.5) / gh as f32 - q[0].y;
                    let u = (px * (q[2].y - q[0].y) - py * (q[2].x - q[0].x)) / d;
                    let v = ((q[1].x - q[0].x) * py - (q[1].y - q[0].y) * px) / d;
                    if u < 0.0 || v < 0.0 || u + v > 1.0 {
                        continue;
                    }
                    any = true;
                    go((y as usize) * gw + x as usize, p0 * (1.0 - u - v) + p1 * u + p2 * v);
                }
            }
        }
        let c = mid(bits, i);
        if !any && c.x >= 0.0 && c.y >= 0.0 && c.x < 1.0 && c.y < 1.0 {
            let cx = ((c.x * gw as f32) as usize).min(gw - 1);
            let cy = ((c.y * gh as f32) as usize).min(gh - 1);
            go(cy * gw + cx, centre(bits, i));
        }
    };

    let mut pq = BinaryHeap::new();
    way[seat as usize] = 0.0;
    pq.push(MinItem(0.0, seat));
    while let Some(MinItem(d, i_u32)) = pq.pop() {
        let i = i_u32 as usize;
        if taken[i] != 0 {
            continue;
        }
        let at = centre(bits, i);
        let mut all = 0i32;
        let mut other = 0i32;
        cells(bits, i, &mut |c, p| {
            all += 1;
            if lies[c].any && len(lies[c].p - p) > 0.035 {
                other += 1;
            }
        });
        taken[i] = if other * 2 > all { 2 } else { 1 };
        if taken[i] == 2 {
            continue;
        }
        cells(bits, i, &mut |c, p| {
            if !lies[c].any {
                lies[c] = Lies { p, any: true };
            }
        });
        for k in 0..3 {
            let n = node_of(bits, i, k);
            if !open(bits, i, k) {
                continue;
            }
            let mut push_on = |j: usize, near_: f32| {
                let mut o = first[j];
                while o != u32::MAX {
                    let b = (o / 3) as usize;
                    if taken[b] == 0 && off(bits[i].q[k], bits[b].q[(o % 3) as usize]) < near_ {
                        let e = d + len(centre(bits, b) - at);
                        if e < way[b] {
                            way[b] = e;
                            pq.push(MinItem(e, b as u32));
                        }
                    }
                    o = next[o as usize];
                }
            };
            push_on(n, K_NEAR);
            for a in m.adj_at[n]..m.adj_at[n + 1] {
                let j = m.adj[a as usize] as usize;
                if m.on[j] != m.on[n] {
                    push_on(j, K_NEAR + 1.7 * len(m.np[n] - m.np[j]));
                }
            }
        }
    }
    let mut to = 0usize;
    for i in 0..bits.len() {
        if taken[i] == 1 {
            bits[to] = bits[i];
            to += 1;
        }
    }
    bits.truncate(to);

    out.w = gw;
    out.h = gh;
    out.v = vec![1.0; gw * gh];
    for y in 0..gh {
        for x in 0..gw {
            if !lies[y * gw + x].any {
                continue;
            }
            let dx = (x as f32 + 0.5) / gw as f32 - half.x;
            let dy = (y as f32 + 0.5) / gh as f32 - half.y;
            let steps = ((dx * w).hypot(dy * h) / K_CELL_OF) as i32 + 1;
            let mut last = spot.p;
            let mut since = 0i32;
            for k in 0..=steps {
                since += 1;
                let cx = (((half.x + dx * k as f32 / steps as f32) * gw as f32) as i32).clamp(0, gw as i32 - 1) as usize;
                let cy = (((half.y + dy * k as f32 / steps as f32) * gh as f32) as i32).clamp(0, gh as i32 - 1) as usize;
                let l = &lies[cy * gw + cx];
                if !l.any {
                    continue;
                }
                if len(l.p - last) > 0.02 + 0.018 * since.min(4) as f32 {
                    out.v[y * gw + x] = 0.0;
                    break;
                }
                last = l.p;
                since = 0;
            }
        }
    }
    for r in 0..4 {
        let was = out.v.clone();
        for y in 0..gh {
            for x in 0..gw {
                let c = y * gw + x;
                if r > 1 && lies[c].any {
                    continue;
                }
                let mut sum = 0.0f32;
                let mut all = 0.0f32;
                for j in -1..=1i32 {
                    let yy = (y as i32 + j).clamp(0, gh as i32 - 1) as usize;
                    for i in -1..=1i32 {
                        let xx = (x as i32 + i).clamp(0, gw as i32 - 1) as usize;
                        let o = yy * gw + xx;
                        let k = if lies[o].any { 1.0 } else { 1e-3 };
                        sum += was[o] * k;
                        all += k;
                    }
                }
                out.v[c] = sum / all;
            }
        }
    }

    let mut todo = Vec::new();
    first.fill(u32::MAX);
    taken.resize(bits.len(), 0);
    taken.fill(0);
    let mut near_ = 9.0f32;
    for i in 0..bits.len() {
        let mut shows = false;
        for k in 0..3 {
            if open(bits, i, k) && out.at(bits[i].q[k].x, bits[i].q[k].y) > 0.0 {
                let n = node_of(bits, i, k);
                next[i * 3 + k] = first[n];
                first[n] = (i * 3 + k) as u32;
                shows = true;
            }
        }
        let d = off(mid(bits, i), half);
        if shows && d < near_ {
            near_ = d;
            todo.clear();
            todo.push(i);
        }
    }
    if todo.is_empty() {
        return out;
    }
    taken[todo[0]] = 1;
    while let Some(i) = todo.pop() {
        for k in 0..3 {
            let n = node_of(bits, i, k);
            if !open(bits, i, k) || out.at(bits[i].q[k].x, bits[i].q[k].y) <= 0.0 {
                continue;
            }
            let mut visit = |j: usize, reach: f32| {
                let mut o = first[j];
                while o != u32::MAX {
                    let b = (o / 3) as usize;
                    if taken[b] == 0 && off(bits[i].q[k], bits[b].q[(o % 3) as usize]) < reach {
                        taken[b] = 1;
                        todo.push(b);
                    }
                    o = next[o as usize];
                }
            };
            visit(n, K_NEAR);
            for a in m.adj_at[n]..m.adj_at[n + 1] {
                let j = m.adj[a as usize] as usize;
                if m.on[j] != m.on[n] {
                    visit(j, K_NEAR + 1.7 * len(m.np[n] - m.np[j]));
                }
            }
        }
    }
    to = 0;
    for i in 0..bits.len() {
        if taken[i] != 0 {
            bits[to] = bits[i];
            to += 1;
        }
    }
    bits.truncate(to);
    out
}

/// Paints one tattoo onto `out` sheets (`tuval.h::paint`). Returns the share of the design that found no skin.
pub fn paint(
    m: &Mesh,
    maps: &[UvMap; CATS],
    look: &PaintLook<'_>,
    out: &mut [Sheet; CATS],
    mut touched: Option<&mut u32>,
) -> f32 {
    if m.t.is_empty() || look.mask.n == 0 || !look.w.is_finite() || look.w <= 0.0 || !look.h.is_finite() || look.h <= 0.0 {
        if let Some(t) = touched.as_deref_mut() {
            *t = 0;
        }
        return 1.0;
    }
    let mut f = Flat::default();
    let limb = limb_of(m, &look.at);
    let round = limb >= 0;
    let ink_w = (look.mask.right - look.mask.left) * look.w;
    let n = m.np.len();
    let mut edge = Vec::new();
    let mut all_round = Vec::new();
    let mut rolled = Vec::new();
    let mut inside = Vec::new();
    let mut paper = PaperSheet::default();
    let mut shift = 0.0f32;

    if round {
        paper = sheet_at(m, &look.at, limb as usize);
        if look.wrap {
            paper.co = if paper.co < -0.5 { -1.0 } else { 1.0 };
            paper.si = 0.0;
            shift = ((look.mask.left + look.mask.right) * 0.5 - 0.5) * look.w;
        }
        let co = paper.co.abs();
        let si = paper.si.abs();
        paper.need = (if co > 1e-3 { ink_w / co } else { 9.0 }).min(if si > 1e-3 { look.h / si } else { 9.0 }) / look.mask.lap;
        if look.wrap {
            paper.all = true;
        }
        lay_round(m, &look.at, look.w, look.h, &paper, &mut f);
        rolled = vec![V2::default(); n];
        inside = vec![0u8; n];
        edge = vec![0.01f32; n];
        all_round = vec![0.0f32; n];
        for i in 0..n {
            let x = m.np[i].x * paper.side;
            let mut to = V2::default();
            if on_paper(m, &paper, i, &mut to) == 1.0 {
                inside[i] = 1;
                rolled[i] = upright_on(&paper, &m.roll[0][i]);
                all_round[i] = paper.round(m.roll[0][i].ring);
            } else if limb != 0 {
                edge[i] = if m.np[i].z < -0.11 { x.clamp(-0.01, 0.01) } else { 0.01 };
            } else if m.arm[i] == 0 {
                edge[i] = if m.on[i] != 0 { 0.01 } else { over_shoulder(m, i, look.wrap) };
            }
        }
    } else {
        lay_flat(m, &look.at, look.w, look.h, &mut f);
    }
    let side = if round { 0.0 } else { side_of_hand(m, &f) };
    let torso = !round
        && side == 0.0
        && look.at.p.x.abs() < m.pit.x
        && m.arm[f.seat[0] as usize] == 0
        && m.arm[f.seat[1] as usize] == 0
        && m.arm[f.seat[2] as usize] == 0;
    if torso {
        edge = vec![0.01f32; n];
        for i in 0..n {
            let is_arm = m.arm[i] != 0
                || (m.np[i].x.abs() > m.pit.x
                    && m.np[i].z > m.pit.z - 0.12
                    && dot(mirrored(m.np[i], m.np[i].x) - m.pit, m.limb) > 0.0);
            if is_arm {
                edge[i] = ((m.roll[0][i].away.z + 0.1) * 0.05).min(0.01);
            }
        }
    }

    const K_RIM: f32 = 0.002;
    const G: usize = 64;
    let mut bits = Vec::new();
    let mut found = [0u8; G * G];
    let soft = ((K_SOFT / look.w.min(look.h) * look.mask.n as f32).max(1.0)).log2();

    for (i, t) in m.t.iter().enumerate() {
        let a = m.node[t.v[0] as usize] as usize;
        let b = m.node[t.v[1] as usize] as usize;
        let c = m.node[t.v[2] as usize] as usize;
        let turns = round && inside[a] != 0 && inside[b] != 0 && inside[c] != 0;
        let one = turns || whole(m, &f, a, b, c);
        if round && limb == 0 && !one && m.arm[a] == 0 && m.arm[b] == 0 && m.arm[c] == 0 {
            continue;
        }
        if torso && !one && (m.arm[a] != 0 || m.arm[b] != 0 || m.arm[c] != 0) {
            continue;
        }
        let seam = if one {
            Seam::default()
        } else if let Some(s) = seam_of(m, &f, [a, b, c]) {
            s
        } else {
            continue;
        };
        let ends = if turns { 7 } else if one { 1 } else { seam.n };
        for end in 0..ends {
            let mut q = [f.q[a], f.q[b], f.q[c]];
            if !one {
                q = seam.q[end];
            }
            let mut e = [side * m.face[a], side * m.face[b], side * m.face[c]];
            let chest = side == 0.0 && f.limb && m.flank[a].min(m.flank[b]).min(m.flank[c]) < K_RIM;
            if chest {
                e = [m.flank[a], m.flank[b], m.flank[c]];
            }
            if round || torso {
                e = [edge[a], edge[b], edge[c]];
            }
            let cut = (side != 0.0 || chest || round || torso) && e[0].min(e[1]).min(e[2]) < K_RIM;
            if cut && e[0].max(e[1]).max(e[2]) <= 0.0 {
                continue;
            }
            if turns {
                let ns = [a, b, c];
                for k in 0..3 {
                    q[k] = rolled[ns[k]];
                }
                for k in 1..3 {
                    q[k].x -= (q[k].x - q[0].x).round();
                }
                for k in 0..3 {
                    let v = turned_by(&paper, (q[k].x + (end as i32 - 3) as f32) * all_round[ns[k]], q[k].y);
                    q[k] = V2 { x: ((if look.flip { -v.x } else { v.x }) + shift) / look.w + 0.5, y: 0.5 - v.y / look.h };
                }
            } else {
                for v in &mut q {
                    *v = V2 { x: ((if look.flip { -v.x } else { v.x }) + shift) / look.w + 0.5, y: 0.5 - v.y / look.h };
                }
            }
            let x0 = q[0].x.min(q[1].x).min(q[2].x);
            let x1 = q[0].x.max(q[1].x).max(q[2].x);
            let y0 = q[0].y.min(q[1].y).min(q[2].y);
            let y1 = q[0].y.max(q[1].y).max(q[2].y);
            if x1 < -0.01 || x0 > 1.01 || y1 < -0.01 || y0 > 1.01 {
                continue;
            }
            bits.push(Bit { tri: i, end, q, e, one, cut, seam });
        }
    }

    let has_regions = !m.regions.is_empty();
    let hides = has_regions && look.hide_mask != 0;
    let mut shown = Vec::new();
    if hides {
        shown = vec![1.0f32; n];
        for i in 0..n {
            if ((look.hide_mask >> (m.regions[i] & 31)) & 1) != 0 {
                shown[i] = 0.0;
            }
        }
        for _ in 0..4 {
            let before = shown.clone();
            for i in 0..n {
                let mut sum = before[i];
                for k in m.adj_at[i]..m.adj_at[i + 1] {
                    sum += before[m.adj[k as usize] as usize];
                }
                shown[i] = sum / (1 + m.adj_at[i + 1] - m.adj_at[i]) as f32;
            }
        }
    }

    let mut inked = [0u32; 32];
    let piece = hang_together(m, &look.at, &f, look.w, look.h, V2 { x: 0.5 + shift / look.w, y: 0.5 }, &mut bits);
    let has_touch = touched.is_some();

    for bit in &bits {
        let i = bit.tri;
        let t = &m.t[i];
        let q = &bit.q;
        let e = &bit.e;
        let x0 = q[0].x.min(q[1].x).min(q[2].x);
        let x1 = q[0].x.max(q[1].x).max(q[2].x);
        let y0 = q[0].y.min(q[1].y).min(q[2].y);
        let y1 = q[0].y.max(q[1].y).max(q[2].y);
        let qd = (q[1].x - q[0].x) * (q[2].y - q[0].y) - (q[1].y - q[0].y) * (q[2].x - q[0].x);
        if qd.abs() > 1e-12 {
            let ys = ((y0 * G as f32 - 0.5) as i32).max(0);
            let ye = ((y1 * G as f32) as i32).min(G as i32 - 1);
            let xs = ((x0 * G as f32 - 0.5) as i32).max(0);
            let xe = ((x1 * G as f32) as i32).min(G as i32 - 1);
            for y in ys..=ye {
                for x in xs..=xe {
                    let px = (x as f32 + 0.5) / G as f32 - q[0].x;
                    let py = (y as f32 + 0.5) / G as f32 - q[0].y;
                    let u = (px * (q[2].y - q[0].y) - py * (q[2].x - q[0].x)) / qd;
                    let v = ((q[1].x - q[0].x) * py - (q[1].y - q[0].y) * px) / qd;
                    if u >= -0.01
                        && v >= -0.01
                        && u + v <= 1.01
                        && (!bit.cut || e[0] + u * (e[1] - e[0]) + v * (e[2] - e[0]) > 0.0)
                        && (piece.v.is_empty() || piece.at((x as f32 + 0.5) / G as f32, (y as f32 + 0.5) / G as f32) > 0.0)
                    {
                        found[(y as usize) * G + x as usize] = 1;
                    }
                }
            }
        }
        let cat = usize::from(t.cat);
        let mp = &maps[cat];
        if i + 1 >= mp.at.len() || mp.at[i] == mp.at[i + 1] {
            continue;
        }
        let kn = mp.n;
        let set = K_TARGET[cat];
        let mut p = [[0.0f64; 2]; 3];
        for k in 0..3 {
            let u = m.uv[t.v[k] as usize][set];
            p[k] = [f64::from(u.x) * kn as f64 - 0.5, f64::from(u.y) * kn as f64 - 0.5];
        }
        let d = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0]);
        if d.abs() < 1e-9 {
            continue;
        }
        let mut g = [[0.0f64; 2]; 2];
        for (k, row) in g.iter_mut().enumerate() {
            let e1 = f64::from(if k != 0 { q[1].y - q[0].y } else { q[1].x - q[0].x });
            let e2 = f64::from(if k != 0 { q[2].y - q[0].y } else { q[2].x - q[0].x });
            row[0] = (e1 * (p[2][1] - p[0][1]) - e2 * (p[1][1] - p[0][1])) / d;
            row[1] = (e2 * (p[1][0] - p[0][0]) - e1 * (p[2][0] - p[0][0])) / d;
        }
        let det_g = (g[0][0] * g[1][1] - g[0][1] * g[1][0]).abs().max(1e-12) as f32;
        let lod = (det_g.sqrt() * look.mask.n as f32).log2().max(soft);
        let en = [
            (f64::from(e[1] - e[0]) * (p[2][1] - p[0][1]) - f64::from(e[2] - e[0]) * (p[1][1] - p[0][1])) / d,
            (f64::from(e[2] - e[0]) * (p[1][0] - p[0][0]) - f64::from(e[1] - e[0]) * (p[2][0] - p[0][0])) / d,
        ];
        let gx = [g[0][0] as f32, g[0][1] as f32];
        let gy = [g[1][0] as f32, g[1][1] as f32];
        let mut lead = [[0.0f64; 3]; 3];
        let others = if bit.one { 0 } else { bit.seam.n };
        for o in 0..others {
            let l0 = f64::from(bit.seam.lead[o][0] - bit.seam.lead[bit.end][0]);
            let l1 = f64::from(bit.seam.lead[o][1] - bit.seam.lead[bit.end][1]) - l0;
            let l2 = f64::from(bit.seam.lead[o][2] - bit.seam.lead[bit.end][2]) - l0;
            lead[o][0] = l0;
            lead[o][1] = (l1 * (p[2][1] - p[0][1]) - l2 * (p[1][1] - p[0][1])) / d;
            lead[o][2] = (l2 * (p[1][0] - p[0][0]) - l1 * (p[2][0] - p[0][0])) / d;
        }
        let corner = [
            m.node[t.v[0] as usize] as usize,
            m.node[t.v[1] as usize] as usize,
            m.node[t.v[2] as usize] as usize,
        ];
        let region = if has_regions { (m.regions[corner[0]] & 31) as usize } else { 0 };
        let mut sg = [1.0f64, 0.0, 0.0];
        if hides {
            let s0 = f64::from(shown[corner[0]]);
            let s1 = f64::from(shown[corner[1]]) - s0;
            let s2 = f64::from(shown[corner[2]]) - s0;
            sg[0] = s0;
            sg[1] = (s1 * (p[2][1] - p[0][1]) - s2 * (p[1][1] - p[0][1])) / d;
            sg[2] = (s2 * (p[1][0] - p[0][0]) - s1 * (p[2][0] - p[0][0])) / d;
        }
        let to = &mut out[cat];
        let whole_sheet = kn * kn;
        for k in mp.at[i]..mp.at[i + 1] {
            let at = mp.px[k as usize] as usize;
            let dx = (at % kn) as f64 - p[0][0];
            let dy = (at / kn) as f64 - p[0][1];
            let mut mine = true;
            for (o, row) in lead[..others].iter().enumerate() {
                if o == bit.end {
                    continue;
                }
                let v = row[0] + row[1] * dx + row[2] * dy;
                if v > 0.0 || (v == 0.0 && o < bit.end) {
                    mine = false;
                    break;
                }
            }
            if !mine {
                continue;
            }
            let x = (f64::from(q[0].x) + g[0][0] * dx + g[0][1] * dy) as f32;
            let y = (f64::from(q[0].y) + g[1][0] * dx + g[1][1] * dy) as f32;
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                continue;
            }
            let edge_k = if bit.cut {
                (((f64::from(e[0]) + en[0] * dx + en[1] * dy) as f32) / K_RIM).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let in_k = edge_k * if piece.v.is_empty() { 1.0 } else { piece.at(x, y) };
            if in_k <= 0.0 {
                continue;
            }
            let seen = if hides {
                (((sg[0] + sg[1] * dx + sg[2] * dy - 0.5) as f32) * 10.0 + 0.5).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if seen <= 0.0 && !has_touch {
                continue;
            }
            let mut s = 0.0f32;
            let mut tint = [0.0f32; 4];
            let sub = 0.25 * look.opacity * in_k * seen;
            for (i4, j4) in [(-0.25f32, -0.25f32), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                let sx = x + gx[0] * i4 + gx[1] * j4;
                let sy = y + gy[0] * i4 + gy[1] * j4;
                s += look.mask.read_black(sx, sy, lod - 1.0);
                if !look.mask.dye.is_empty() {
                    look.mask.read_dye(sx, sy, lod - 1.0, sub, &mut tint);
                }
            }
            if has_touch && look.mask.cover(x, y, lod) * in_k > 0.3 {
                inked[region] += 1;
            }
            s *= sub;
            if s >= 0.004 {
                to.add_black(at, s, whole_sheet);
            }
            if tint[3] >= 0.004 {
                to.add_dye(at, tint, whole_sheet);
            }
        }
    }

    if let Some(touch_out) = touched {
        let sum: u64 = inked.iter().map(|&v| u64::from(v)).sum();
        let mut mask_bits = 0u32;
        for (k, &cnt) in inked.iter().enumerate() {
            if u64::from(cnt) * 400 > sum {
                mask_bits |= 1u32 << k;
            }
        }
        *touch_out = mask_bits;
    }

    let mut all = 0.0f32;
    let mut lost = 0.0f32;
    let lod = (look.mask.n as f32 / G as f32).log2();
    for y in 0..G {
        for x in 0..G {
            let s = look.mask.cover((x as f32 + 0.5) / G as f32, (y as f32 + 0.5) / G as f32, lod);
            all += s;
            if found[y * G + x] == 0 {
                lost += s;
            }
        }
    }
    if all > 0.0 { lost / all } else { 1.0 }
}

// ----------------------------------------------------------------------------------------------- Recolor (boya.h)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkKind {
    Dark,
    Light,
    Hue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkInfo {
    pub kind: InkKind,
    pub rgb: [u8; 3],
    pub share: f32,
    pub hue: f32,
    pub light: f32,
}

#[inline]
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn light_of(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

#[derive(Clone, Copy)]
struct Tone {
    hue: f32,
    strong: f32,
    light: f32,
}

fn tone_of(c: [f32; 3]) -> Tone {
    let v = c[0].max(c[1]).max(c[2]);
    let d = v - c[0].min(c[1]).min(c[2]);
    let mut hue = 0.0f32;
    if d > 1e-5 {
        hue = if v == c[0] {
            ((c[1] - c[2]) / d + 6.0) % 6.0
        } else if v == c[1] {
            (c[2] - c[0]) / d + 2.0
        } else {
            (c[0] - c[1]) / d + 4.0
        } / 6.0;
    }
    Tone { hue, strong: smoothstep(0.09, 0.24, d), light: light_of(c) }
}

#[inline]
fn hue_apart(a: f32, b: f32) -> f32 {
    ieee_remainder(a - b, 1.0).abs()
}

#[inline]
fn dark_weight(light: f32) -> f32 {
    1.0 - smoothstep(0.5, 0.7, light)
}

/// Discovers up to `MOST_INKS` dominant inks of a design, sorted by share descending (`boya.h::find`).
pub fn find_inks(m: &Mask) -> Vec<InkInfo> {
    let mut out = Vec::new();
    if m.level.is_empty() || m.n == 0 {
        return out;
    }
    let s = m.n.min(256);
    let l = (m.n / s).trailing_zeros() as usize;
    let black: f64 = m.level[l].iter().map(|&b| f64::from(b) / 255.0).sum();
    let mut all = black;

    #[derive(Default)]
    struct Sum {
        w: f64,
        c: [f64; 3],
        x: f64,
        y: f64,
    }
    impl Sum {
        fn add(&mut self, k: f64, p: [f32; 3]) {
            self.w += k;
            for i in 0..3 {
                self.c[i] += k * f64::from(p[i]);
            }
        }
    }
    let mut grey = [Sum::default(), Sum::default()];
    struct Px {
        w: f32,
        hue: f32,
        c: [f32; 3],
    }
    let mut px = Vec::new();
    let mut bin = [0.0f64; 36];

    if !m.dye.is_empty() {
        for &d in &m.dye[l] {
            if d[3] < 24 {
                continue;
            }
            let a = f32::from(d[3]) / 255.0;
            let c = [
                (f32::from(d[0]) / f32::from(d[3])).min(1.0),
                (f32::from(d[1]) / f32::from(d[3])).min(1.0),
                (f32::from(d[2]) / f32::from(d[3])).min(1.0),
            ];
            let t = tone_of(c);
            let k = dark_weight(t.light);
            all += f64::from(a);
            grey[0].add(f64::from(a * (1.0 - t.strong) * k), c);
            grey[1].add(f64::from(a * (1.0 - t.strong) * (1.0 - k)), c);
            if t.strong > 0.02 {
                let w = a * t.strong;
                let bi = ((t.hue * 35.999) as usize).min(35);
                bin[bi] += f64::from(w);
                px.push(Px { w, hue: t.hue, c });
            }
        }
    }
    if all < 1.0 {
        return out;
    }

    let put = |out: &mut Vec<InkInfo>, kind: InkKind, g: &Sum, w: f64, mut hue: f32| {
        if hue < 0.0 {
            hue += 1.0;
        }
        let denom = g.w.max(1e-9);
        let c = [(g.c[0] / denom) as f32, (g.c[1] / denom) as f32, (g.c[2] / denom) as f32];
        let rgb = [
            (c[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            (c[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            (c[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
        ];
        out.push(InkInfo { kind, rgb, share: (w / all) as f32, hue, light: light_of(c) });
    };

    for _ in 0..MOST_INKS {
        let mut most = 0.0f64;
        let mut at = 0usize;
        for i in 0..36 {
            let mut v = 0.0f64;
            for j in -2..=2i32 {
                let idx = ((i as i32 + j + 36) % 36) as usize;
                v += bin[idx] * f64::from(3 - j.abs());
            }
            if v > most {
                most = v;
                at = i;
            }
        }
        if most <= 0.0 {
            break;
        }
        let mid = (at as f32 + 0.5) / 36.0;
        let mut g = Sum::default();
        for p in &mut px {
            if p.w > 0.0 && hue_apart(p.hue, mid) < 0.085 {
                let pw = f64::from(p.w);
                g.add(pw, p.c);
                let ang = std::f64::consts::TAU * f64::from(p.hue);
                g.x += pw * ang.cos();
                g.y += pw * ang.sin();
                p.w = 0.0;
            }
        }
        for j in -3..=3i32 {
            bin[((at as i32 + j + 36) % 36) as usize] = 0.0;
        }
        if g.w >= 0.04 * all {
            put(&mut out, InkKind::Hue, &g, g.w, (g.y.atan2(g.x) / std::f64::consts::TAU) as f32);
        }
    }

    if black + grey[0].w >= 0.04 * all {
        grey[0].add(black, [0.055, 0.055, 0.055]);
        put(&mut out, InkKind::Dark, &grey[0], grey[0].w, 0.0);
    }
    if grey[1].w >= 0.12 * all || out.is_empty() {
        put(&mut out, InkKind::Light, &grey[1], grey[1].w, 0.0);
    }
    out.sort_by(|a, b| b.share.total_cmp(&a.share));
    out.truncate(MOST_INKS);
    out
}

pub fn tint_any(tint: &[u32; MOST_INKS]) -> bool {
    tint.iter().any(|&v| v != 0)
}

/// Recolours `m` according to `inks` and `tint` (`boya.h::make`).
pub fn recolor_mask(m: &Mask, inks: &[InkInfo], tint: &[u32; MOST_INKS]) -> Option<Mask> {
    if m.level.is_empty() || m.n == 0 {
        return None;
    }
    let n = m.level[0].len();
    let k = inks.len().min(MOST_INKS);
    let mut black = m.level[0].clone();
    let mut more = vec![0u8; n];
    let mut dye = if !m.dye.is_empty() { m.dye[0].clone() } else { vec![[0u8; 4]; n] };
    let alone = k == 1;
    let mut to = [[0.0f32; 3]; MOST_INKS];
    let mut dark_ink: Option<usize> = None;
    for i in 0..k {
        let t = tint[i];
        to[i] = [((t >> 16) & 255) as f32 / 255.0, ((t >> 8) & 255) as f32 / 255.0, (t & 255) as f32 / 255.0];
        if inks[i].kind == InkKind::Dark {
            dark_ink = Some(i);
        }
    }
    let mut by_hue = [[0.0f32; MOST_INKS]; 256];
    for (h, row) in by_hue.iter_mut().enumerate() {
        let mut sum = 0.0f32;
        for i in 0..k {
            if inks[i].kind == InkKind::Hue {
                let d = hue_apart(h as f32 / 255.0, inks[i].hue);
                let w = if d > 0.16 { 0.0 } else { (-d * d / (0.035 * 0.035)).exp() };
                row[i] = w;
                sum += w;
            }
        }
        if sum > 1e-20 {
            for v in row.iter_mut() {
                *v /= sum;
            }
        }
    }
    let shaded = |i: usize, light: f32| -> [f32; 3] {
        let a = &inks[i];
        let mut c = to[i];
        if light <= a.light {
            let floor = if a.kind == InkKind::Dark { 0.8 } else { 0.25 };
            let s = (light / a.light.max(0.02)).max(floor);
            for v in &mut c {
                *v *= s;
            }
        } else {
            let s = (light - a.light) / (1.0 - a.light).max(0.02);
            for v in &mut c {
                *v += (1.0 - *v) * s;
            }
        }
        c
    };

    if !m.dye.is_empty() {
        for p in 0..n {
            let d = &mut dye[p];
            let old_a = d[3];
            if old_a == 0 {
                continue;
            }
            let a_f = f32::from(old_a);
            let c = [
                (f32::from(d[0]) / a_f).min(1.0),
                (f32::from(d[1]) / a_f).min(1.0),
                (f32::from(d[2]) / a_f).min(1.0),
            ];
            let t = tone_of(c);
            let h_idx = ((t.hue * 255.0).clamp(0.0, 255.0)) as usize;
            let mut o = [0.0f32; 3];
            let mut left = 1.0f32;
            let mut gone = 0.0f32;
            let mut blacker = 0.0f32;
            for i in 0..k {
                if tint[i] == 0 {
                    continue;
                }
                let w = if alone {
                    1.0
                } else {
                    match inks[i].kind {
                        InkKind::Hue => t.strong * by_hue[h_idx][i],
                        InkKind::Dark => (1.0 - t.strong) * dark_weight(t.light),
                        InkKind::Light => (1.0 - t.strong) * (1.0 - dark_weight(t.light)),
                    }
                };
                if w <= 0.0 {
                    continue;
                }
                left -= w;
                if tint[i] == K_SET {
                    gone += w;
                    let denom = (1.0 - inks[i].light).max(0.02);
                    blacker += w * (1.0 - 0.95 * (t.light - inks[i].light) / denom).clamp(0.0, 1.0);
                    continue;
                }
                let q = shaded(i, t.light);
                for j in 0..3 {
                    o[j] += q[j] * w;
                }
            }
            left = left.max(0.0);
            for i in 0..3 {
                d[i] = ((o[i] + c[i] * left).clamp(0.0, 1.0) * a_f + 0.5) as u8;
            }
            more[p] = (blacker.clamp(0.0, 1.0) * a_f + 0.5) as u8;
            let a_rem = ((1.0 - gone).clamp(0.0, 1.0) * a_f + 0.5) as u8;
            d[3] = a_rem.max(d[0]).max(d[1]).max(d[2]);
        }
    }

    if let Some(di) = dark_ink {
        let t = tint[di];
        if t != 0 && t != K_SET {
            let c = to[di];
            for i in 0..n {
                if black[i] == 0 {
                    continue;
                }
                let d = &mut dye[i];
                let a = (f32::from(black[i]) / 255.0) * (1.0 - f32::from(d[3]) / 255.0);
                for j in 0..3 {
                    d[j] = (f32::from(d[j]) + c[j] * a * 255.0 + 0.5).min(255.0) as u8;
                }
                d[3] = (f32::from(d[3]) + a * 255.0 + 0.5).min(255.0) as u8;
                black[i] = 0;
            }
        }
    }
    for i in 0..n {
        if more[i] != 0 {
            let bi = u16::from(black[i]);
            let mi = u16::from(more[i]);
            black[i] = (bi + (255 - bi) * mi / 255) as u8;
        }
    }
    let mut out = Mask::build(black, m.n)?;
    if !out.build_dye(dye) {
        return None;
    }
    out.left = m.left;
    out.right = m.right;
    out.lap = m.lap;
    Some(out)
}

// ----------------------------------------------------------------------------------------------- Image converter (resim.h)

pub struct ConvertedTattoo {
    pub ink: Vec<u8>,
    pub dye: Vec<[u8; 4]>,
    pub thumb_rgba: Vec<u8>,
    pub thumb_w: u16,
    pub ratio: f32,
    pub dark_bg: bool,
}

fn percentile_f32(mut v: Vec<f32>, q: f64) -> f32 {
    if v.is_empty() {
        return 1.0;
    }
    let at = q * (v.len() - 1) as f64;
    let i = at as usize;
    v.select_nth_unstable_by(i, |a, b| a.total_cmp(b));
    let a = v[i];
    if i + 1 >= v.len() {
        return a;
    }
    let next_min = v[i + 1..].iter().copied().fold(f32::INFINITY, f32::min);
    a + (next_min - a) * (at - i as f64) as f32
}

fn clean_spots(all: &[f32], w: usize, h: usize) -> Vec<u8> {
    let mut keep = vec![1u8; all.len()];
    let r = (((w.max(h) as f64) * 0.02).round_ties_even() as isize).max(1);
    let mut a: Vec<u8> = all.iter().map(|&v| u8::from(v > 0.02)).collect();
    let mut b = vec![0u8; all.len()];
    for y in 0..h {
        let mut last = -1_000_000isize;
        for x in 0..(w as isize + r) {
            if x < w as isize && a[y * w + x as usize] != 0 {
                last = x;
            }
            if x >= r {
                b[y * w + (x - r) as usize] = u8::from(last >= x - 2 * r);
            }
        }
    }
    for x in 0..w {
        let mut last = -1_000_000isize;
        for y in 0..(h as isize + r) {
            if y < h as isize && b[y as usize * w + x] != 0 {
                last = y;
            }
            if y >= r {
                a[(y - r) as usize * w + x] = u8::from(last >= y - 2 * r);
            }
        }
    }
    let mut part = vec![0u32; all.len()];
    let mut ink = vec![0.0f64];
    let mut todo = Vec::new();
    for i in 0..all.len() {
        if a[i] == 0 || part[i] != 0 {
            continue;
        }
        let n = ink.len() as u32;
        ink.push(0.0);
        part[i] = n;
        todo.push(i);
        while let Some(p) = todo.pop() {
            ink[n as usize] += f64::from(all[p]);
            let x = p % w;
            let y = p / w;
            let mut push = |cond: bool, q: usize| {
                if cond && a[q] != 0 && part[q] == 0 {
                    part[q] = n;
                    todo.push(q);
                }
            };
            push(x > 0, p.wrapping_sub(1));
            push(x + 1 < w, p + 1);
            push(y > 0, p.wrapping_sub(w));
            push(y + 1 < h, p + w);
        }
    }
    if ink.len() < 3 {
        return keep;
    }
    let most = ink.iter().copied().fold(0.0f64, f64::max);
    for i in 0..all.len() {
        keep[i] = u8::from(part[i] == 0 || ink[part[i] as usize] >= 0.005 * most);
    }
    keep
}

fn lanczos_fit(input: &[f32], w: usize, h: usize, tw: usize, th: usize, planes: usize) -> Vec<f32> {
    let lanczos = |x: f64| -> f64 {
        let sinc = |t: f64| -> f64 {
            if t == 0.0 {
                1.0
            } else {
                let p = t * std::f64::consts::PI;
                p.sin() / p
            }
        };
        if x > -3.0 && x < 3.0 { sinc(x) * sinc(x / 3.0) } else { 0.0 }
    };
    let pass = |a: &[f32], n: usize, lines: usize, to: usize, across: bool| -> Vec<f32> {
        let mut o = vec![0.0f32; to * lines * planes];
        let scale = n as f64 / to as f64;
        let wide = scale.max(1.0);
        let reach = 3.0 * wide;
        let mut k = Vec::new();
        for i in 0..to {
            let c = (i as f64 + 0.5) * scale;
            let lo = ((c - reach + 0.5) as isize).max(0) as usize;
            let hi = ((c + reach + 0.5) as isize).clamp(0, n as isize) as usize;
            let mut sum = 0.0f64;
            k.clear();
            k.reserve(hi.saturating_sub(lo));
            for j in lo..hi {
                let wv = lanczos((j as f64 - c + 0.5) / wide);
                sum += wv;
                k.push(wv);
            }
            let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 0.0 };
            for (idx, j) in (lo..hi).enumerate() {
                let f = (k[idx] * inv) as f32;
                if across {
                    for l in 0..lines {
                        let sb = (l * n + j) * planes;
                        let db = (l * to + i) * planes;
                        for p in 0..planes {
                            o[db + p] += f * a[sb + p];
                        }
                    }
                } else {
                    let sb = j * lines * planes;
                    let db = i * lines * planes;
                    for x in 0..(lines * planes) {
                        o[db + x] += f * a[sb + x];
                    }
                }
            }
        }
        o
    };
    let mid = pass(input, w, h, tw, true);
    pass(&mid, h, tw, th, false)
}

/// Converts a straight-RGBA8 image to a 1024x1024 tattoo mask (+ optional coloured dye) and 168x168
/// UI thumbnail (`resim.h::make`). Returns `None` if the image is invalid or blank white.
pub fn convert_rgba_to_tattoo(w: u32, h: u32, rgba: &[u8]) -> Option<ConvertedTattoo> {
    const K_SIZE: usize = 1024;
    const K_EDGE: usize = 24;
    const K_INK_TONE: u8 = 14;
    const K_CELL_SIDE: usize = 168;
    const K_MOST: f64 = 2048.0;
    const K_WHITE: f32 = 0.06;
    const K_FULL: f32 = 0.64;
    const K_BRIGHT: f32 = 0.84;
    const K_COVER: f32 = 0.93;
    const K_COLOUR: f64 = 0.005;

    let mut w = w as usize;
    let mut h = h as usize;
    if w == 0 || h == 0 || rgba.len() < w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }

    // Premultiply straight RGBA and downscale if larger than 2048^2 pixels (matching resim.h::open).
    let mut prgba = vec![0.0f32; w * h * 4];
    for i in 0..(w * h) {
        let a = f32::from(rgba[i * 4 + 3]) / 255.0;
        prgba[i * 4] = (f32::from(rgba[i * 4]) / 255.0) * a;
        prgba[i * 4 + 1] = (f32::from(rgba[i * 4 + 1]) / 255.0) * a;
        prgba[i * 4 + 2] = (f32::from(rgba[i * 4 + 2]) / 255.0) * a;
        prgba[i * 4 + 3] = a;
    }
    if (w as f64) * (h as f64) > K_MOST * K_MOST {
        let k = K_MOST / ((w as f64) * (h as f64)).sqrt();
        let nw = ((w as f64 * k + 0.5) as usize).max(1);
        let nh = ((h as f64 * k + 0.5) as usize).max(1);
        prgba = lanczos_fit(&prgba, w, h, nw, nh, 4);
        w = nw;
        h = nh;
    }

    let n = w * h;
    let mut ink = vec![0.0f32; n];
    let mut grey = vec![0.0f32; n];
    let mut c = vec![0.0f32; n * 3];
    for i in 0..n {
        let r = prgba[i * 4].clamp(0.0, 1.0);
        let g = prgba[i * 4 + 1].clamp(0.0, 1.0);
        let b = prgba[i * 4 + 2].clamp(0.0, 1.0);
        let a = prgba[i * 4 + 3].clamp(0.0, 1.0);
        grey[i] = (r * 0.2126 + g * 0.7152 + b * 0.0722 + (1.0 - a)).min(1.0);
        c[i * 3] = (r + (1.0 - a)).min(1.0);
        c[i * 3 + 1] = (g + (1.0 - a)).min(1.0);
        c[i * 3 + 2] = (b + (1.0 - a)).min(1.0);
    }

    let mut paper = percentile_f32(grey.clone(), 0.98);
    let dark_bg = paper < 0.75;
    if dark_bg {
        paper = 1.0;
    }
    let mut all = 0.0f64;
    for i in 0..n {
        ink[i] = ((1.0 - (grey[i] / paper).clamp(0.0, 1.0) - K_WHITE) / (1.0 - K_WHITE)).clamp(0.0, 1.0);
        all += f64::from(ink[i]);
    }
    let mut sheet = [0.0f32; 3];
    for k in 0..3 {
        for i in 0..n {
            grey[i] = c[i * 3 + k];
        }
        sheet[k] = percentile_f32(grey.clone(), 0.98);
    }
    if sheet[0].min(sheet[1]).min(sheet[2]) >= 0.75 {
        for i in 0..(n * 3) {
            c[i] = (c[i] / sheet[i % 3]).min(1.0);
        }
    }

    let mut share = vec![0.0f32; n];
    let mut dye = vec![0.0f32; n * 4];
    let mut coloured = 0.0f64;
    for i in 0..n {
        let p = &c[i * 3..i * 3 + 3];
        let lo = p[0].min(p[1]).min(p[2]);
        let hi = p[0].max(p[1]).max(p[2]);
        let much = 1.0 - lo;
        let apart = hi - lo;
        share[i] = smoothstep(0.25, 0.5, apart / much.max(1e-3)) * smoothstep(0.04, 0.12, apart);
        let a = share[i] * ((much - K_WHITE) / (1.0 - K_WHITE)).clamp(0.0, 1.0);
        coloured += f64::from(a);
        if a <= 0.0 {
            continue;
        }
        let mut q = [0.0f32; 3];
        let mut top = 0.0f32;
        for k in 0..3 {
            q[k] = ((p[k] - (1.0 - much)) / much.max(1e-3)).clamp(0.0, 1.0);
            top = top.max(q[k]);
        }
        for k in 0..3 {
            let t = top * K_BRIGHT * (1.0 - (1.0 - q[k] / top.max(1e-3)) * K_FULL);
            dye[i * 4 + k] = t.clamp(0.0, 1.0) * a * K_COVER;
        }
        dye[i * 4 + 3] = a * K_COVER;
    }
    if coloured < K_COLOUR * all {
        dye.clear();
    } else {
        for i in 0..n {
            ink[i] *= 1.0 - share[i];
        }
    }

    let mut any = ink.clone();
    if !dye.is_empty() {
        for i in 0..n {
            any[i] = any[i].max(dye[i * 4 + 3]);
        }
    }
    let keep = clean_spots(&any, w, h);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
    for i in 0..n {
        if keep[i] == 0 {
            ink[i] = 0.0;
            if !dye.is_empty() {
                dye[i * 4..i * 4 + 4].fill(0.0);
            }
        } else if any[i] > 0.02 {
            let x = i % w;
            let y = i / w;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }

    let cw = x1 - x0;
    let ch = y1 - y0;
    let inner = K_SIZE - 2 * K_EDGE;
    let ratio = (cw as f32 / ch as f32).clamp(0.021, 49.0);
    let spread = |a: &[f32], planes: usize| -> Vec<f32> {
        let mut cut = Vec::with_capacity(cw * ch * planes);
        for y in y0..y1 {
            let start = (y * w + x0) * planes;
            let end = (y * w + x1) * planes;
            cut.extend_from_slice(&a[start..end]);
        }
        let fitted = lanczos_fit(&cut, cw, ch, inner, inner, planes);
        let mut o = vec![0.0f32; K_SIZE * K_SIZE * planes];
        for y in 0..inner {
            let dst = ((y + K_EDGE) * K_SIZE + K_EDGE) * planes;
            let src = y * inner * planes;
            for x in 0..(inner * planes) {
                o[dst + x] = fitted[src + x].clamp(0.0, 1.0);
            }
        }
        o
    };

    let ink_f = spread(&ink, 1);
    let dye_f = if dye.is_empty() { Vec::new() } else { spread(&dye, 4) };
    let m = K_SIZE * K_SIZE;
    let mut out_ink = vec![0u8; m];
    let mut out_dye = if dye_f.is_empty() { Vec::new() } else { vec![[0u8; 4]; m] };
    let mut both = vec![0.0f32; m * 4];
    for i in 0..m {
        out_ink[i] = (ink_f[i] * 255.0).round_ties_even() as u8;
        let a = if dye_f.is_empty() { 0.0 } else { dye_f[i * 4 + 3] };
        let under = ink_f[i] * (1.0 - a);
        if !dye_f.is_empty() {
            for k in 0..4 {
                out_dye[i][k] = (dye_f[i * 4 + k].min(a) * 255.0).round_ties_even() as u8;
            }
        }
        for k in 0..3 {
            let dc = if dye_f.is_empty() { 0.0 } else { dye_f[i * 4 + k].min(a) };
            both[i * 4 + k] = dc + under * f32::from(K_INK_TONE) / 255.0;
        }
        both[i * 4 + 3] = a + under;
    }

    let sw = if ratio >= 1.0 {
        K_CELL_SIDE
    } else {
        ((K_CELL_SIDE as f32 * ratio).round_ties_even() as usize).clamp(1, K_CELL_SIDE)
    };
    let sh = if ratio >= 1.0 {
        ((K_CELL_SIDE as f32 / ratio).round_ties_even() as usize).clamp(1, K_CELL_SIDE)
    } else {
        K_CELL_SIDE
    };
    let thumb_f = lanczos_fit(&both, K_SIZE, K_SIZE, sw, sh, 4);
    let mut thumb_rgba = vec![0u8; K_CELL_SIDE * K_CELL_SIDE * 4];
    for (i, b) in thumb_rgba.iter_mut().enumerate() {
        if i % 4 != 3 {
            *b = K_INK_TONE;
        }
    }
    let ox = (K_CELL_SIDE - sw) / 2;
    let oy = (K_CELL_SIDE - sh) / 2;
    for y in 0..sh {
        for x in 0..sw {
            let p = &thumb_f[(y * sw + x) * 4..];
            let a = p[3].clamp(0.0, 1.0);
            let q = &mut thumb_rgba[((y + oy) * K_CELL_SIDE + (x + ox)) * 4..];
            if a > 0.01 {
                for k in 0..3 {
                    q[k] = ((p[k] / a).clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
                }
            }
            q[3] = (a * 255.0).round_ties_even() as u8;
        }
    }

    Some(ConvertedTattoo {
        ink: out_ink,
        dye: out_dye,
        thumb_rgba,
        thumb_w: K_CELL_SIDE as u16,
        ratio,
        dark_bg,
    })
}

// ----------------------------------------------------------------------------------------------- Shared UI <-> Runtime State

#[derive(Clone, Debug)]
pub struct DesignEntry {
    pub id: String,
    pub title: String,
    pub group: String,
    pub ratio: f32,
    pub is_user: bool,
    pub tex_hash: u64,
    pub recipe: TattooRecipe,
    pub thumb_rgba: Option<Arc<Vec<u8>>>,
    pub thumb_side: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlacedTattoo {
    pub design_id: String,
    pub design_title: String,
    pub spot: Spot,
    pub size: f32,
    pub width_scale: f32,
    pub height_scale: f32,
    pub angle_deg: f32,
    pub opacity: f32,
    pub flip: bool,
    pub wrap: bool,
    pub hide_mask: u32,
    pub tint: [u32; MOST_INKS],
    pub part_idx: usize,
}

#[derive(Clone, Debug)]
pub struct EditingState {
    pub tattoo: PlacedTattoo,
    pub existing_idx: Option<usize>,
    pub inks: Vec<InkInfo>,
    pub touched_regions: u32,
    pub pending_move: [f32; 2],
    pub pending_part_jump: Option<usize>,
    pub pending_rotate_deg: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LeadTattoos {
    pub kept: Vec<PlacedTattoo>,
    pub worn: Vec<PlacedTattoo>,
    pub undo: Vec<Vec<PlacedTattoo>>,
}

#[derive(Debug)]
pub struct FreeformShared {
    pub enabled: bool,
    pub ready: bool,
    pub mesh_ready: bool,
    pub shops_enabled: bool,
    pub reason: String,
    pub user_dir: String,
    pub edit_lead: usize,
    pub designs: Vec<DesignEntry>,
    pub leads: [LeadTattoos; 2],
    pub editing: Option<EditingState>,
    pub rev: u64,
    pub wear_rev: u64,
    pub cam_focus_part: Option<usize>,
}

impl Default for FreeformShared {
    fn default() -> Self {
        Self {
            enabled: false,
            ready: false,
            mesh_ready: false,
            shops_enabled: false,
            reason: String::new(),
            user_dir: String::new(),
            edit_lead: JASON,
            designs: Vec::new(),
            leads: [LeadTattoos::default(), LeadTattoos::default()],
            editing: None,
            rev: 0,
            wear_rev: 0,
            cam_focus_part: None,
        }
    }
}

static SHARED: LazyLock<Mutex<FreeformShared>> = LazyLock::new(|| Mutex::new(FreeformShared::default()));

pub fn lock() -> MutexGuard<'static, FreeformShared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

fn push_undo(lead: &mut LeadTattoos) {
    if lead.undo.len() >= MAX_UNDO {
        lead.undo.remove(0);
    }
    lead.undo.push(lead.kept.clone());
}

pub fn ui_begin_design(design_id: &str) -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(d) = g.designs.iter().find(|d| d.id == design_id).cloned() else {
        return false;
    };
    let tattoo = PlacedTattoo {
        design_id: d.id,
        design_title: d.title,
        spot: Spot::default(),
        size: 0.16,
        width_scale: 1.0,
        height_scale: 1.0,
        angle_deg: 0.0,
        opacity: 0.95,
        flip: false,
        wrap: false,
        hide_mask: 0,
        tint: [0; MOST_INKS],
        part_idx: 0,
    };
    g.cam_focus_part = Some(0);
    g.editing = Some(EditingState {
        tattoo,
        existing_idx: None,
        inks: Vec::new(),
        touched_regions: 0,
        pending_move: [0.0, 0.0],
        pending_part_jump: Some(0),
        pending_rotate_deg: 0.0,
    });
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_edit_placed(idx: usize) -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    let Some(tattoo) = g.leads[lead].kept.get(idx).cloned() else {
        return false;
    };
    g.cam_focus_part = Some(tattoo.part_idx.min(PART_COUNT - 1));
    g.editing = Some(EditingState {
        tattoo,
        existing_idx: Some(idx),
        inks: Vec::new(),
        touched_regions: 0,
        pending_move: [0.0, 0.0],
        pending_part_jump: None,
        pending_rotate_deg: 0.0,
    });
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_delete_placed(idx: usize) -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    if idx >= g.leads[lead].kept.len() {
        return false;
    }
    push_undo(&mut g.leads[lead]);
    g.leads[lead].kept.remove(idx);
    if let Some(ed) = g.editing.as_mut() {
        match ed.existing_idx {
            Some(e) if e == idx => g.editing = None,
            Some(e) if e > idx => ed.existing_idx = Some(e - 1),
            _ => {}
        }
    }
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_clear_all() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    if g.leads[lead].kept.is_empty() && g.editing.is_none() {
        return false;
    }
    if !g.leads[lead].kept.is_empty() {
        push_undo(&mut g.leads[lead]);
        g.leads[lead].kept.clear();
    }
    g.editing = None;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_undo() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let lead = g.edit_lead.min(1);
    let Some(prev) = g.leads[lead].undo.pop() else {
        return false;
    };
    g.leads[lead].kept = prev;
    g.editing = None;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_nudge_move(dx_m: f32, dy_m: f32) -> bool {
    if !dx_m.is_finite() || !dy_m.is_finite() || (dx_m == 0.0 && dy_m == 0.0) {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.pending_move[0] += dx_m;
    ed.pending_move[1] += dy_m;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_jump_part(part_idx: usize) -> bool {
    if part_idx >= PART_COUNT {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.tattoo.part_idx = part_idx;
    ed.pending_part_jump = Some(part_idx);
    ed.pending_move = [0.0, 0.0];
    g.cam_focus_part = Some(part_idx);
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_set_size(size_m: f32) -> bool {
    if !size_m.is_finite() {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    let v = size_m.clamp(0.02, 0.70);
    if (ed.tattoo.size - v).abs() <= 1e-6 {
        return false;
    }
    ed.tattoo.size = v;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_set_width_scale(v: f32) -> bool {
    if !v.is_finite() {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    let c = v.clamp(0.5, 2.0);
    if (ed.tattoo.width_scale - c).abs() <= 1e-6 {
        return false;
    }
    ed.tattoo.width_scale = c;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_set_height_scale(v: f32) -> bool {
    if !v.is_finite() {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    let c = v.clamp(0.5, 2.0);
    if (ed.tattoo.height_scale - c).abs() <= 1e-6 {
        return false;
    }
    ed.tattoo.height_scale = c;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_rotate_by(delta_deg: f32) -> bool {
    if !delta_deg.is_finite() || delta_deg == 0.0 {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.pending_rotate_deg += delta_deg;
    ed.tattoo.angle_deg = ieee_remainder(ed.tattoo.angle_deg + delta_deg, 360.0);
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_set_opacity(v: f32) -> bool {
    if !v.is_finite() {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    let c = v.clamp(0.10, 1.0);
    if (ed.tattoo.opacity - c).abs() <= 1e-6 {
        return false;
    }
    ed.tattoo.opacity = c;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_toggle_flip() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.tattoo.flip = !ed.tattoo.flip;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_toggle_wrap() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.tattoo.wrap = !ed.tattoo.wrap;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_toggle_hide_region(part_idx: usize) -> bool {
    if part_idx >= PART_COUNT {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    ed.tattoo.hide_mask ^= 1u32 << part_idx;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_set_ink_tint(ink_idx: usize, tint_val: u32) -> bool {
    if ink_idx >= MOST_INKS {
        return false;
    }
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.as_mut() else { return false };
    let norm_val = if (tint_val & K_SET) != 0 { tint_val & 0x01FF_FFFF } else { 0 };
    if ed.tattoo.tint[ink_idx] == norm_val {
        return false;
    }
    ed.tattoo.tint[ink_idx] = norm_val;
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_commit_editing() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    let Some(ed) = g.editing.take() else { return false };
    let lead = g.edit_lead.min(1);
    push_undo(&mut g.leads[lead]);
    if let Some(idx) = ed.existing_idx {
        if idx < g.leads[lead].kept.len() {
            g.leads[lead].kept[idx] = ed.tattoo;
        } else {
            g.leads[lead].kept.push(ed.tattoo);
        }
    } else {
        g.leads[lead].kept.push(ed.tattoo);
    }
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn ui_cancel_editing() -> bool {
    let mut g = lock();
    if g.editing.take().is_none() {
        return false;
    }
    g.rev = g.rev.wrapping_add(1);
    true
}

pub fn commit_wear(lead: usize) -> bool {
    let mut g = lock();
    let l = lead.min(1);
    if let Some(ed) = g.editing.take() {
        let target = g.edit_lead.min(1);
        push_undo(&mut g.leads[target]);
        if let Some(idx) = ed.existing_idx {
            if idx < g.leads[target].kept.len() {
                g.leads[target].kept[idx] = ed.tattoo;
            } else {
                g.leads[target].kept.push(ed.tattoo);
            }
        } else {
            g.leads[target].kept.push(ed.tattoo);
        }
    }
    let changed = g.leads[l].worn != g.leads[l].kept;
    g.leads[l].worn = g.leads[l].kept.clone();
    if changed {
        g.wear_rev = g.wear_rev.wrapping_add(1);
        g.rev = g.rev.wrapping_add(1);
    }
    changed
}

pub fn revert_unworn_all() -> bool {
    let mut g = lock();
    let mut changed = g.editing.take().is_some();
    for lead in &mut g.leads {
        if lead.kept != lead.worn {
            lead.kept = lead.worn.clone();
            lead.undo.clear();
            changed = true;
        }
    }
    if changed {
        g.rev = g.rev.wrapping_add(1);
    }
    changed
}

pub fn has_unworn() -> bool {
    let g = lock();
    if !g.enabled {
        return false;
    }
    g.editing.is_some() || g.leads.iter().any(|l| l.kept != l.worn)
}

pub fn has_any_active(g: &FreeformShared) -> bool {
    g.editing.is_some() || g.leads.iter().any(|l| !l.kept.is_empty() || !l.worn.is_empty())
}

// ----------------------------------------------------------------------------------------------- Config & Persistence

/// `freeform_tattoos = on|off`, default `on`.
pub fn parse_config(cfg: &str) -> bool {
    let mut on = true;
    for line in cfg.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("freeform_tattoos")
        {
            on = !matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "no" | "false");
        }
    }
    on
}

/// `tattoo_shops = on|off`, default `on`.
pub fn parse_shops_config(cfg: &str) -> bool {
    let mut on = true;
    for line in cfg.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("tattoo_shops")
        {
            on = !matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "no" | "false");
        }
    }
    on
}

pub fn file_name(lead: usize) -> &'static str {
    if lead == JASON {
        "villain-wear-freeform-tattoos-jason.txt"
    } else {
        "villain-wear-freeform-tattoos-lucia.txt"
    }
}

fn encode_id(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b <= b' ' || b == b'%' || b == b'|' {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

fn decode_id(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn to_text(items: &[PlacedTattoo]) -> String {
    let mut out = String::from(
        "# Villain Wear Freeform Tattoos v1 (t id px py pz nx ny nz ux uy uz size wscale hscale ang opacity flip wrap hide t0 t1 t2 t3 part | title)\n",
    );
    for t in items {
        let id = encode_id(&t.design_id);
        let title: String = t.design_title.chars().filter(|&c| c != '\r' && c != '\n').collect();
        out.push_str(&format!(
            "t {} {:.5} {:.5} {:.5} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} {:.2} {:.3} {} {} {} {:x} {:x} {:x} {:x} {} | {}\n",
            id,
            t.spot.p.x, t.spot.p.y, t.spot.p.z,
            t.spot.n.x, t.spot.n.y, t.spot.n.z,
            t.spot.up.x, t.spot.up.y, t.spot.up.z,
            t.size,
            t.width_scale,
            t.height_scale,
            t.angle_deg,
            t.opacity,
            u8::from(t.flip),
            u8::from(t.wrap),
            t.hide_mask & ((1u32 << PART_COUNT) - 1),
            t.tint[0], t.tint[1], t.tint[2], t.tint[3],
            t.part_idx.min(PART_COUNT - 1),
            title,
        ));
    }
    out
}

pub fn from_text(text: &str) -> (Vec<PlacedTattoo>, usize) {
    let mut out = Vec::new();
    let mut refused = 0usize;
    let hide_all = (1u32 << PART_COUNT) - 1;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (body, title_part) = match trimmed.split_once('|') {
            Some((b, t)) => (b.trim(), Some(t.trim().to_string())),
            None => (trimmed, None),
        };
        let parts: Vec<&str> = body.split_whitespace().collect();
        if parts.len() != 24 || parts[0] != "t" {
            refused += 1;
            continue;
        }
        let parsed = (|| -> Option<PlacedTattoo> {
            let design_id = decode_id(parts[1])?;
            if design_id.is_empty() {
                return None;
            }
            let pf = |idx: usize| -> Option<f32> {
                let v: f32 = parts[idx].parse().ok()?;
                v.is_finite().then_some(v)
            };
            let spot = Spot {
                p: v3(pf(2)?, pf(3)?, pf(4)?),
                n: norm(v3(pf(5)?, pf(6)?, pf(7)?)),
                up: norm(v3(pf(8)?, pf(9)?, pf(10)?)),
            };
            let size = pf(11)?.clamp(0.02, 0.70);
            let width_scale = pf(12)?.clamp(0.5, 2.0);
            let height_scale = pf(13)?.clamp(0.5, 2.0);
            let angle_deg = ieee_remainder(pf(14)?, 360.0);
            let opacity = pf(15)?.clamp(0.10, 1.0);
            let flip = parts[16].parse::<u8>().ok()? != 0;
            let wrap = parts[17].parse::<u8>().ok()? != 0;
            let hide_mask = parts[18].parse::<u32>().ok()? & hide_all;
            let mut tint = [0u32; MOST_INKS];
            for (k, slot) in tint.iter_mut().enumerate() {
                let raw_t = u32::from_str_radix(parts[19 + k], 16).ok()?;
                *slot = if (raw_t & K_SET) != 0 { raw_t & 0x01FF_FFFF } else { 0 };
            }
            let part_idx = parts[23].parse::<usize>().ok()?.min(PART_COUNT - 1);
            let design_title = title_part.filter(|s| !s.is_empty()).unwrap_or_else(|| design_id.clone());
            Some(PlacedTattoo {
                design_id,
                design_title,
                spot,
                size,
                width_scale,
                height_scale,
                angle_deg,
                opacity,
                flip,
                wrap,
                hide_mask,
                tint,
                part_idx,
            })
        })();
        match parsed {
            Some(t) => out.push(t),
            None => refused += 1,
        }
    }
    (out, refused)
}

// ----------------------------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn make_flat_patch_nink() -> Vec<u8> {
        // Build a simple planar skin grid on y = -0.10 facing -Y (front chest) for both characters.
        let mut out = Vec::new();
        out.extend_from_slice(b"NINK");
        out.extend_from_slice(&1u32.to_le_bytes());
        let gx = 9usize;
        let gz = 9usize;
        let nv = (gx * gz) as u32;
        let nt = ((gx - 1) * (gz - 1) * 2) as u32;
        for _ in 0..2 {
            out.extend_from_slice(&nv.to_le_bytes());
            out.extend_from_slice(&nt.to_le_bytes());
            for iz in 0..gz {
                for ix in 0..gx {
                    let x = -0.12 + 0.03 * ix as f32;
                    let y = -0.10f32;
                    let z = 0.0 + 0.03 * iz as f32;
                    let u = 0.1 + 0.8 * (ix as f32 / (gx - 1) as f32);
                    let v = 0.1 + 0.8 * (1.0 - iz as f32 / (gz - 1) as f32);
                    for f in [x, y, z, 0.0, -1.0, 0.0] {
                        out.extend_from_slice(&f.to_le_bytes());
                    }
                    let idx = (iz * gx + ix) as u32;
                    out.extend_from_slice(&0u32.to_le_bytes()); // cat 0
                    out.extend_from_slice(&idx.to_le_bytes()); // weld node
                    for s in 0..K_SETS {
                        let (su, sv) = if s == K_TARGET[0] { (u, v) } else { (-99.0, -99.0) };
                        out.extend_from_slice(&su.to_le_bytes());
                        out.extend_from_slice(&sv.to_le_bytes());
                    }
                }
            }
            for iz in 0..(gz - 1) {
                for ix in 0..(gx - 1) {
                    let a = (iz * gx + ix) as u32;
                    let b = a + 1;
                    let c = a + gx as u32;
                    let d = c + 1;
                    for v in [a, b, d, a, d, c] {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        out
    }

    #[test]
    fn mask_build_mip_and_dye_work() {
        let mut top = vec![0u8; 64 * 64];
        for y in 16..48 {
            for x in 12..52 {
                top[y * 64 + x] = 255;
            }
        }
        let mut m = Mask::build(top, 64).expect("power-of-two mask");
        assert_eq!(m.n, 64);
        assert_eq!(m.level.len(), 7); // 64, 32, 16, 8, 4, 2, 1
        assert!((m.left - 12.0 / 64.0).abs() < 1e-4);
        assert!((m.right - 52.0 / 64.0).abs() < 1e-4);
        assert!(!m.has_dye());
        assert!(Mask::build(vec![0; 100], 10).is_none(), "non-power-of-two must fail");

        let dye = vec![[200, 40, 40, 200]; 64 * 64];
        assert!(m.build_dye(dye));
        assert!(m.has_dye());
        assert_eq!(m.dye.len(), 7);
    }

    #[test]
    fn boya_find_inks_and_recolor_mask() {
        let n = 64usize;
        let mut black = vec![0u8; n * n];
        let mut dye = vec![[0u8; 4]; n * n];
        // Left half: black ink; right half: bright red dye
        for y in 8..56 {
            for x in 8..32 {
                black[y * n + x] = 240;
            }
            for x in 32..56 {
                dye[y * n + x] = [230, 20, 20, 240];
            }
        }
        let mut mask = Mask::build(black, n).unwrap();
        assert!(mask.build_dye(dye));

        let inks = find_inks(&mask);
        assert_eq!(inks.len(), 2, "expected Dark + Hue inks, got {inks:?}");
        assert!(inks.iter().any(|i| i.kind == InkKind::Dark));
        assert!(inks.iter().any(|i| i.kind == InkKind::Hue));

        let mut tint = [0u32; MOST_INKS];
        assert!(!tint_any(&tint));
        let hue_idx = inks.iter().position(|i| i.kind == InkKind::Hue).unwrap();
        // Recolour red hue to vivid blue
        tint[hue_idx] = K_SET | 0x0000_20FF;
        assert!(tint_any(&tint));

        let recolored = recolor_mask(&mask, &inks, &tint).expect("recolor");
        assert!(recolored.has_dye());
        let sample = recolored.dye[0][32 * n + 44];
        assert!(sample[2] > sample[0] && sample[2] > 100, "red ink should now be blue: {sample:?}");
    }

    #[test]
    fn resim_converts_rgba_with_black_and_colour() {
        let (w, h) = (128u32, 64u32);
        // White background with a dark black bar and a red bar
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for y in 16..48 {
            for x in 16..56 {
                let p = (y * w + x) as usize * 4;
                rgba[p..p + 4].copy_from_slice(&[10, 10, 10, 255]);
            }
            for x in 72..112 {
                let p = (y * w + x) as usize * 4;
                rgba[p..p + 4].copy_from_slice(&[220, 20, 20, 255]);
            }
        }
        let conv = convert_rgba_to_tattoo(w, h, &rgba).expect("valid conversion");
        assert_eq!(conv.ink.len(), 1024 * 1024);
        assert_eq!(conv.dye.len(), 1024 * 1024);
        assert_eq!(conv.thumb_w, 168);
        assert_eq!(conv.thumb_rgba.len(), 168 * 168 * 4);
        assert!(!conv.dark_bg);
        assert!((conv.ratio - 3.0).abs() < 0.25, "expected ~3:1 cropped box ratio, got {}", conv.ratio);
        assert!(conv.ink.iter().any(|&v| v > 180));
        assert!(conv.dye.iter().any(|px| px[0] > 100 && px[3] > 100));

        // Pure white image must return None
        let white = vec![255u8; 32 * 32 * 4];
        assert!(convert_rgba_to_tattoo(32, 32, &white).is_none());
    }

    #[test]
    fn mesh_load_walk_rotate_and_paint_smoke() {
        let bin = make_flat_patch_nink();
        let pair = Mesh::load_pair(&bin).expect("synthetic NINK pair");
        let m = &pair[0];
        let mut s = Spot { p: v3(0.0, -0.10, 0.12), n: v3(0.0, -1.0, 0.0), up: v3(0.0, 0.0, 1.0) };
        assert_eq!(m.where_is(&s), "Chest");
        assert_eq!(m.where_idx(&s), 0);
        assert!(m.angle_at(&s).abs() < 1e-3);

        m.rotate_spot(&mut s, 45.0);
        assert!((m.angle_at(&s) - 45.0).abs() < 0.5, "got {}", m.angle_at(&s));
        m.set_angle(&mut s, -30.0);
        assert!((m.angle_at(&s) - (-30.0)).abs() < 0.5, "got {}", m.angle_at(&s));
        m.set_angle(&mut s, 0.0);

        let moved = m.walk_spot(&mut s, 0.03, 0.02);
        assert!(moved > 0.02, "walk_spot should advance along planar skin, moved={moved}");

        let maps = [UvMap::build(m, 0, 128), UvMap::build(m, 1, 16), UvMap::build(m, 2, 16)];
        let mask = Mask::build(vec![255u8; 64 * 64], 64).unwrap();
        let look = PaintLook {
            at: Spot { p: v3(0.0, -0.10, 0.12), n: v3(0.0, -1.0, 0.0), up: v3(0.0, 0.0, 1.0) },
            w: 0.10,
            h: 0.10,
            opacity: 0.95,
            flip: false,
            wrap: false,
            mask: &mask,
            hide_mask: 0,
        };
        let mut sheets = [Sheet::default(), Sheet::default(), Sheet::default()];
        let mut touched = 0u32;
        let lost = paint(m, &maps, &look, &mut sheets, Some(&mut touched));
        assert!(lost < 0.25, "most of tattoo should land on skin, lost={lost}");
        assert!(sheets[0].any());
        assert_ne!(touched & 1, 0, "Chest region bit 0 should be touched");
        let packed = sheets[0].pack_black();
        assert_eq!(packed.len(), 128 * 128);
        assert!(packed.iter().any(|&px| (px >> 24) > 200 && (px & 0x00FF_FFFF) == K_INK_PIXEL));
    }

    #[test]
    fn persistence_roundtrip_and_config_parsing() {
        let items = vec![
            PlacedTattoo {
                design_id: "g_0123456789abcdef".into(),
                design_title: "Vice Rose #1".into(),
                spot: Spot { p: v3(0.05, -0.12, 0.25), n: v3(0.0, -1.0, 0.0), up: v3(0.0, 0.0, 1.0) },
                size: 0.18,
                width_scale: 1.25,
                height_scale: 0.85,
                angle_deg: -42.5,
                opacity: 0.88,
                flip: true,
                wrap: false,
                hide_mask: 0b1010,
                tint: [K_SET | 0x00FF_1020, K_SET, 0, 0],
                part_idx: 4,
            },
            PlacedTattoo {
                design_id: "u_my design|1".into(),
                design_title: "Custom Dragon".into(),
                spot: Spot { p: v3(-0.20, 0.02, 0.10), n: v3(-1.0, 0.0, 0.0), up: v3(0.0, 0.0, 1.0) },
                size: 0.22,
                width_scale: 1.0,
                height_scale: 1.0,
                angle_deg: 15.0,
                opacity: 0.95,
                flip: false,
                wrap: true,
                hide_mask: 0,
                tint: [0; MOST_INKS],
                part_idx: 14,
            },
        ];
        let mut text = to_text(&items);
        text.push_str("garbage line\n");
        let (back, refused) = from_text(&text);
        assert_eq!(refused, 1);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].design_id, items[0].design_id);
        assert_eq!(back[0].design_title, items[0].design_title);
        assert!(back[0].flip);
        assert_eq!(back[0].hide_mask, 0b1010);
        assert_eq!(back[0].tint, items[0].tint);
        assert_eq!(back[0].part_idx, 4);
        assert!((back[0].width_scale - 1.25).abs() < 1e-3);
        assert!((back[0].angle_deg - (-42.5)).abs() < 1e-1);
        assert_eq!(back[1].design_id, "u_my design|1");
        assert!(back[1].wrap);

        assert!(parse_config(""));
        assert!(parse_config("freeform_tattoos = on"));
        assert!(!parse_config("freeform_tattoos = off # comment"));
        assert!(parse_shops_config(""));
        assert!(!parse_shops_config("tattoo_shops = false"));
        assert_eq!(file_name(JASON), "villain-wear-freeform-tattoos-jason.txt");
        assert_eq!(file_name(LUCIA), "villain-wear-freeform-tattoos-lucia.txt");
    }

    #[test]
    fn ui_state_edit_commit_undo_wear_and_revert() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut g = lock();
            *g = FreeformShared {
                enabled: true,
                ready: true,
                mesh_ready: true,
                shops_enabled: true,
                edit_lead: JASON,
                designs: vec![DesignEntry {
                    id: "d_star".into(),
                    title: "Star".into(),
                    group: "In-Game".into(),
                    ratio: 1.0,
                    is_user: false,
                    tex_hash: 0x1234,
                    recipe: TattooRecipe::default(),
                    thumb_rgba: None,
                    thumb_side: 0,
                }],
                ..FreeformShared::default()
            };
        }
        assert!(!has_unworn());
        assert!(ui_begin_design("d_star"));
        assert!(has_unworn());
        assert!(ui_nudge_move(0.01, -0.02));
        assert!(ui_jump_part(4));
        assert!(ui_set_size(0.24));
        assert!(ui_set_width_scale(1.5));
        assert!(ui_set_height_scale(0.75));
        assert!(ui_rotate_by(30.0));
        assert!(ui_set_opacity(0.8));
        assert!(ui_toggle_flip());
        assert!(ui_toggle_wrap());
        assert!(ui_toggle_hide_region(2));
        assert!(ui_set_ink_tint(0, K_SET | 0x0011_2233));
        assert!(ui_commit_editing());

        {
            let g = lock();
            assert!(g.editing.is_none());
            assert_eq!(g.leads[JASON].kept.len(), 1);
            assert!(g.leads[JASON].worn.is_empty());
            assert!(has_any_active(&g));
            let t = &g.leads[JASON].kept[0];
            assert_eq!(t.part_idx, 4);
            assert!((t.size - 0.24).abs() < 1e-5);
            assert!((t.width_scale - 1.5).abs() < 1e-5);
            assert!((t.height_scale - 0.75).abs() < 1e-5);
            assert!((t.angle_deg - 30.0).abs() < 1e-4);
            assert!(t.flip && t.wrap);
            assert_eq!(t.hide_mask, 1 << 2);
            assert_eq!(t.tint[0], K_SET | 0x0011_2233);
        }

        // Undo removes the committed tattoo
        assert!(ui_undo());
        assert!(lock().leads[JASON].kept.is_empty());

        // Re-add and commit wear
        assert!(ui_begin_design("d_star"));
        assert!(ui_commit_editing());
        assert!(commit_wear(JASON));
        assert!(!has_unworn());
        assert_eq!(lock().leads[JASON].worn.len(), 1);

        // Edit placed, cancel, then delete and revert_unworn_all
        assert!(ui_edit_placed(0));
        assert!(ui_set_size(0.30));
        assert!(ui_cancel_editing());
        assert!((lock().leads[JASON].kept[0].size - 0.16).abs() < 1e-5);

        assert!(ui_delete_placed(0));
        assert!(lock().leads[JASON].kept.is_empty());
        assert!(has_unworn());
        assert!(revert_unworn_all());
        assert_eq!(lock().leads[JASON].kept.len(), 1);
        assert!(!has_unworn());

        assert!(ui_clear_all());
        assert!(lock().leads[JASON].kept.is_empty());
        assert!(revert_unworn_all());
        assert_eq!(lock().leads[JASON].kept.len(), 1);

        // Clean up global state
        *lock() = FreeformShared::default();
    }
}
