use std::f64::consts::TAU;

pub const DEFAULT_PRIMARY_RGB: u32 = 0xB784F7;
pub const DEFAULT_ACCENT_RGB: u32 = 0xFFFFFF;
pub const DEFAULT_MID_RGB: u32 = 0xD4B5FC;

#[derive(Debug, Clone)]
pub struct RtpRng {
    state: u64,
}

impl RtpRng {
    pub fn new(seed: u64) -> Self {
        let s = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self { state: s }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn next_f64(&mut self) -> f64 {
        const INV: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * INV
    }
}

pub fn sample_rtp_xz(
    rng: &mut RtpRng,
    center_x: f64,
    center_z: f64,
    min_radius: i32,
    max_radius: i32,
    border: Option<(f64, f64, f64)>,
) -> Option<(i32, i32)> {
    let min_r = (min_radius.max(0)) as f64;
    let mut max_r = (max_radius.max(min_radius + 16)) as f64;
    let mut cx = center_x;
    let mut cz = center_z;

    if let Some((bx, bz, diameter)) = border {
        let half = (diameter * 0.5 - 16.0).max(0.0);
        if half <= 8.0 {
            return None;
        }
        let dx = (cx - bx).abs();
        let dz = (cz - bz).abs();
        let avail = (half - dx.max(dz)).max(0.0);
        if avail < min_r {
            cx = bx;
            cz = bz;
            max_r = max_r.min(half);
        } else {
            max_r = max_r.min(avail);
        }
        if max_r < min_r {
            let r = half * rng.next_f64().sqrt();
            let angle = rng.next_f64() * TAU;
            return Some((
                (bx + angle.cos() * r).round() as i32,
                (bz + angle.sin() * r).round() as i32,
            ));
        }
    }

    let r_sq = min_r * min_r + rng.next_f64() * (max_r * max_r - min_r * min_r);
    let r = r_sq.sqrt();
    let angle = rng.next_f64() * TAU;
    let x = (cx + angle.cos() * r).round() as i32;
    let z = (cz + angle.sin() * r).round() as i32;
    Some((x, z))
}

fn bare_block_name(name: &str) -> &str {
    name.trim()
        .strip_prefix("minecraft:")
        .unwrap_or(name.trim())
}

pub fn is_hazard_block(block_name: &str) -> bool {
    let lower = block_name.trim().to_ascii_lowercase();
    matches!(
        bare_block_name(&lower),
        "lava"
            | "flowing_lava"
            | "water"
            | "flowing_water"
            | "magma_block"
            | "cactus"
            | "fire"
            | "soul_fire"
            | "campfire"
            | "soul_campfire"
            | "sweet_berry_bush"
            | "powder_snow"
            | "wither_rose"
            | "cobweb"
            | "pointed_dripstone"
            | "bubble_column"
            | "end_portal"
            | "nether_portal"
            | "end_gateway"
            | "lava_cauldron"
            | "big_dripleaf"
            | "scaffolding"
    )
}

pub fn is_leaf_block(block_name: &str) -> bool {
    let lower = block_name.trim().to_ascii_lowercase();
    let bare = bare_block_name(&lower);
    bare.ends_with("_leaves")
        || matches!(bare, "azalea" | "flowering_azalea" | "mangrove_roots" | "muddy_mangrove_roots")
}

pub fn is_within_rtp_band(
    chunk_x: i32,
    chunk_z: i32,
    center_x: f64,
    center_z: f64,
    min_radius: i32,
    max_radius: i32,
) -> bool {
    let wx = (chunk_x as f64) * 16.0 + 8.0;
    let wz = (chunk_z as f64) * 16.0 + 8.0;
    let dx = wx - center_x;
    let dz = wz - center_z;
    if !dx.is_finite() || !dz.is_finite() {
        return false;
    }
    let min_r = (min_radius.max(0)) as f64;
    let max_r = (max_radius.max(min_radius.max(0))) as f64;
    let dist_sq = dx * dx + dz * dz;
    dist_sq >= min_r * min_r && dist_sq <= max_r * max_r
}

pub fn is_flat_heights(center_y: i32, neighbor_ys: &[i32], max_delta: i32) -> bool {
    let limit = max_delta.max(0);
    neighbor_ys.iter().all(|&ny| (ny - center_y).abs() <= limit)
}

pub fn is_safe_rtp_spot(
    ground_solid: bool,
    ground_liquid: bool,
    ground_name: &str,
    feet_solid: bool,
    feet_liquid: bool,
    feet_name: &str,
    head_solid: bool,
    head_liquid: bool,
    head_name: &str,
) -> bool {
    if !ground_solid || ground_liquid || is_hazard_block(ground_name) {
        return false;
    }
    if feet_solid || feet_liquid || is_hazard_block(feet_name) {
        return false;
    }
    if head_solid || head_liquid || is_hazard_block(head_name) {
        return false;
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircleLayer {
    OuterRing,
    RuneNode,
    Hexagram,
    InnerRing,
    RisingRing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CirclePoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub layer: CircleLayer,
}

pub fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

pub fn dust_packet_bytes(rgb: u32, scale: f32) -> [u8; 8] {
    let mut buf = [0u8; 8];
    let packed = (rgb & 0x00FF_FFFF) as i32;
    let clamped_scale = if scale.is_finite() {
        scale.clamp(0.01, 4.0)
    } else {
        1.0
    };
    buf[..4].copy_from_slice(&packed.to_be_bytes());
    buf[4..].copy_from_slice(&clamped_scale.to_be_bytes());
    buf
}

pub fn blend_rgb(a: u32, b: u32, t: f64) -> u32 {
    let k = t.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u32 {
        let va = ((a >> shift) & 0xFF) as f64;
        let vb = ((b >> shift) & 0xFF) as f64;
        (va + (vb - va) * k).round().clamp(0.0, 255.0) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn ease_out_cubic(t: f64) -> f64 {
    let c = t.clamp(0.0, 1.0);
    let inv = 1.0 - c;
    1.0 - inv * inv * inv
}

fn push_ring(
    out: &mut Vec<CirclePoint>,
    center: (f64, f64, f64),
    radius: f64,
    y_offset: f64,
    count: usize,
    angle_offset: f64,
    layer: CircleLayer,
) {
    let (cx, cy, cz) = center;
    let y = cy + y_offset;
    for i in 0..count {
        let theta = angle_offset + TAU * (i as f64 / count as f64);
        out.push(CirclePoint {
            x: cx + theta.cos() * radius,
            y,
            z: cz + theta.sin() * radius,
            layer,
        });
    }
}

fn push_triangle(
    out: &mut Vec<CirclePoint>,
    center: (f64, f64, f64),
    radius: f64,
    y_offset: f64,
    angle_offset: f64,
    edge_steps: usize,
) {
    let (cx, cy, cz) = center;
    let y = cy + y_offset;
    let mut verts = [(0.0f64, 0.0f64); 3];
    for (i, v) in verts.iter_mut().enumerate() {
        let theta = angle_offset + TAU * (i as f64 / 3.0);
        *v = (cx + theta.cos() * radius, cz + theta.sin() * radius);
    }
    for i in 0..3 {
        let (ax, az) = verts[i];
        let (bx, bz) = verts[(i + 1) % 3];
        for s in 0..edge_steps {
            let f = s as f64 / edge_steps as f64;
            out.push(CirclePoint {
                x: ax + (bx - ax) * f,
                y,
                z: az + (bz - az) * f,
                layer: CircleLayer::Hexagram,
            });
        }
    }
}

pub fn build_circle_frame(
    center: (f64, f64, f64),
    base_radius: f64,
    progress: f64,
    spin_rad: f64,
) -> Vec<CirclePoint> {
    let p = progress.clamp(0.0, 1.0);
    let r = base_radius.clamp(1.2, 4.0);
    let scale = if p < 0.25 {
        0.30 + 0.70 * ease_out_cubic(p / 0.25)
    } else if p > 0.90 {
        1.0 - 0.14 * ((p - 0.90) / 0.10)
    } else {
        1.0
    };

    let outer_r = r * scale;
    let hex_r = outer_r * 0.86;
    let inner_r = outer_r * 0.44;
    let base_y = 0.08;

    let mut pts = Vec::with_capacity(96);
    push_ring(&mut pts, center, outer_r, base_y, 28, spin_rad, CircleLayer::OuterRing);
    push_ring(
        &mut pts,
        center,
        outer_r,
        base_y + 0.16,
        8,
        spin_rad + TAU / 16.0,
        CircleLayer::RuneNode,
    );

    // Counter-rotating hexagram (two interlocking triangles) gives the anime spell circle look.
    let hex_angle = -spin_rad * 1.55;
    push_triangle(&mut pts, center, hex_r, base_y + 0.03, hex_angle, 5);
    push_triangle(&mut pts, center, hex_r, base_y + 0.03, hex_angle + TAU / 6.0, 5);

    push_ring(
        &mut pts,
        center,
        inner_r,
        base_y + 0.05,
        14,
        spin_rad * 2.1,
        CircleLayer::InnerRing,
    );

    if p >= 0.28 {
        let lift = (p - 0.28) / 0.72;
        let rising_y = base_y + 0.1 + lift * 2.1;
        let rising_r = r * (0.85 - 0.25 * lift);
        push_ring(
            &mut pts,
            center,
            rising_r,
            rising_y,
            14,
            -spin_rad * 2.4,
            CircleLayer::RisingRing,
        );
    }

    pts
}

pub fn build_burst_ring(center: (f64, f64, f64), radius: f64) -> Vec<CirclePoint> {
    let mut pts = Vec::with_capacity(32);
    push_ring(&mut pts, center, radius.clamp(1.0, 4.0), 0.12, 24, 0.0, CircleLayer::OuterRing);
    push_ring(&mut pts, center, radius.clamp(1.0, 4.0) * 0.55, 0.25, 12, TAU / 24.0, CircleLayer::RuneNode);
    pts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtp_sampling_and_safety() {
        let mut rng = RtpRng::new(42);
        for _ in 0..50 {
            let (x, z) = sample_rtp_xz(&mut rng, 0.0, 0.0, 200, 1000, Some((0.0, 0.0, 1200.0)))
                .expect("point within border");
            let d = ((x as f64).powi(2) + (z as f64).powi(2)).sqrt();
            assert!((199.0..=586.0).contains(&d), "dist={d}");
        }
        assert!(is_hazard_block("MINECRAFT:NETHER_PORTAL"));
        assert!(is_hazard_block("lava_cauldron"));
        assert!(is_safe_rtp_spot(
            true,
            false,
            "minecraft:grass_block",
            false,
            false,
            "minecraft:air",
            false,
            false,
            "minecraft:short_grass",
        ));
        assert!(!is_safe_rtp_spot(
            true,
            false,
            "minecraft:magma_block",
            false,
            false,
            "minecraft:air",
            false,
            false,
            "minecraft:air",
        ));
        assert!(!is_safe_rtp_spot(
            true,
            false,
            "minecraft:stone",
            false,
            true,
            "minecraft:water",
            false,
            false,
            "minecraft:air",
        ));
        assert!(is_leaf_block("minecraft:oak_leaves"));
        assert!(!is_leaf_block("minecraft:grass_block"));
        assert!(is_flat_heights(64, &[64, 65, 63, 64], 1));
        assert!(!is_flat_heights(64, &[64, 66, 64], 1));
        assert!(is_flat_heights(64, &[64, 64, 64], 0));
        assert!(is_within_rtp_band(20, 0, 0.0, 0.0, 200, 500));
        assert!(!is_within_rtp_band(2, 0, 0.0, 0.0, 200, 500));
        assert!(!is_within_rtp_band(40, 0, 0.0, 0.0, 200, 500));
    }

    #[test]
    fn hex_and_dust_packet_encode_1_21_2_format() {
        assert_eq!(parse_hex_rgb("#b784f7"), Some(0xB784F7));
        assert_eq!(parse_hex_rgb("FFFFFF"), Some(0xFFFFFF));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(parse_hex_rgb("zzzzzz"), None);

        let bytes = dust_packet_bytes(0xB784F7, 1.25);
        assert_eq!(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]), 0xB784F7);
        assert!((f32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) - 1.25).abs() < 0.001);
        assert_eq!(blend_rgb(0x000000, 0xFFFFFF, 0.5), 0x808080);
    }

    #[test]
    fn circle_expands_rotates_and_adds_rising_ring() {
        let early = build_circle_frame((0.0, 64.0, 0.0), 2.2, 0.0, 0.0);
        let mid = build_circle_frame((0.0, 64.0, 0.0), 2.2, 0.6, 1.0);
        assert!(early.iter().any(|p| p.layer == CircleLayer::Hexagram));
        assert!(!early.iter().any(|p| p.layer == CircleLayer::RisingRing));
        assert!(mid.iter().any(|p| p.layer == CircleLayer::RisingRing));

        let early_r = early
            .iter()
            .find(|p| p.layer == CircleLayer::OuterRing)
            .map(|p| (p.x * p.x + p.z * p.z).sqrt())
            .unwrap();
        let mid_r = mid
            .iter()
            .find(|p| p.layer == CircleLayer::OuterRing)
            .map(|p| (p.x * p.x + p.z * p.z).sqrt())
            .unwrap();
        assert!(mid_r > early_r * 2.0);
        assert!((mid_r - 2.2).abs() < 0.001);

        let burst = build_burst_ring((10.0, 70.0, -5.0), 2.2);
        assert_eq!(burst.len(), 36);
    }
}
