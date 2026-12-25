use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_TPA_PER_SENDER: usize = 5;
const MAX_TPA_PER_TARGET: usize = 10;
const MAX_WORLD_COORD: f64 = 30_000_000.0;
const MIN_WORLD_Y: f64 = -2048.0;
const MAX_WORLD_Y: f64 = 2048.0;

fn valid_coords(x: f64, y: f64, z: f64) -> bool {
    x.is_finite()
        && y.is_finite()
        && z.is_finite()
        && x.abs() <= MAX_WORLD_COORD
        && z.abs() <= MAX_WORLD_COORD
        && (MIN_WORLD_Y..=MAX_WORLD_Y).contains(&y)
}

fn norm_yaw(yaw: f32) -> f32 {
    if !yaw.is_finite() {
        0.0
    } else if yaw.abs() <= 360.0 {
        yaw
    } else {
        ((yaw + 180.0).rem_euclid(360.0)) - 180.0
    }
}

fn norm_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() {
        pitch.clamp(-90.0, 90.0)
    } else {
        0.0
    }
}

fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub world: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeenRecord {
    pub username_lower: String,
    pub exact_name: String,
    pub uuid_hex: String,
    pub last_seen: u64,
    pub world: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub nick: String,
}

pub fn sanitize_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

pub fn normalize_username(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

pub fn normalize_key(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("empty");
    }
    if trimmed.len() > 24 {
        return Err("too_long");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err("invalid_chars");
    }
    Ok(trimmed)
}

pub fn clean_nick(raw: &str, max_visible_len: usize) -> Option<String> {
    let cleaned = sanitize_field(raw.trim());
    if cleaned.is_empty() || cleaned.len() > max_visible_len.saturating_mul(8).saturating_add(32) {
        return None;
    }
    if cleaned.chars().any(|c| c == '§' || is_bidi_or_control(c)) {
        return None;
    }
    let mut chars = cleaned.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&'
            && let Some(&next) = chars.peek()
            && next.eq_ignore_ascii_case(&'k')
        {
            return None;
        }
    }
    let visible = visible_nick_len(&cleaned);
    if visible == 0 || visible > max_visible_len {
        return None;
    }
    Some(cleaned)
}

pub fn visible_nick_len(raw: &str) -> usize {
    let mut count = 0usize;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&'
            && let Some(&next) = chars.peek()
            && is_format_code(next)
        {
            chars.next();
            continue;
        }
        count += 1;
    }
    count
}

pub fn is_format_code(ch: char) -> bool {
    matches!(
        ch.to_ascii_lowercase(),
        '0'..='9' | 'a'..='f' | 'l' | 'o' | 'r'
    )
}

pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if rem > 0 && days == 0 {
        parts.push(format!("{rem}s"));
    }
    parts.join(" ")
}

fn atomic_write(data_dir: &Path, filename: &str, body: &str) -> Result<(), String> {
    if !data_dir.as_os_str().is_empty()
        && !data_dir.exists()
        && let Err(err) = fs::create_dir_all(data_dir)
    {
        return Err(format!("failed to create data folder: {err}"));
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let target = data_dir.join(filename);
    let tmp = data_dir.join(format!(".{filename}.{nanos}.{seq}.tmp"));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {err}", tmp.display()));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to replace {}: {err}", target.display()));
    }
    Ok(())
}

pub type HomesMap = HashMap<String, HashMap<String, Location>>;

pub fn serialize_homes(homes: &HomesMap) -> String {
    let mut owners: Vec<&String> = homes.keys().collect();
    owners.sort_unstable();
    let mut out = String::new();
    for owner in owners {
        let mut names: Vec<&String> = homes[owner].keys().collect();
        names.sort_unstable();
        for name in names {
            let loc = &homes[owner][name];
            if !loc.x.is_finite()
                || !loc.y.is_finite()
                || !loc.z.is_finite()
                || !loc.yaw.is_finite()
                || !loc.pitch.is_finite()
            {
                continue;
            }
            out.push_str(&format!(
                "{}\t{}\t{}\t{:.4}\t{:.4}\t{:.4}\t{:.2}\t{:.2}\n",
                sanitize_field(owner),
                sanitize_field(name),
                sanitize_field(&loc.world),
                loc.x,
                loc.y,
                loc.z,
                norm_yaw(loc.yaw),
                norm_pitch(loc.pitch),
            ));
        }
    }
    out
}

pub fn parse_homes(text: &str) -> HomesMap {
    let mut out: HomesMap = HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() != 8 {
            continue;
        }
        let Ok(x) = cols[3].parse::<f64>() else { continue };
        let Ok(y) = cols[4].parse::<f64>() else { continue };
        let Ok(z) = cols[5].parse::<f64>() else { continue };
        let yaw = cols[6].parse::<f32>().unwrap_or(0.0);
        let pitch = cols[7].parse::<f32>().unwrap_or(0.0);
        if !valid_coords(x, y, z) {
            continue;
        }
        let owner = cols[0].to_ascii_lowercase();
        let Ok(home_name) = normalize_key(cols[1]) else { continue };
        out.entry(owner).or_default().insert(
            home_name,
            Location {
                world: cols[2].to_string(),
                x,
                y,
                z,
                yaw: norm_yaw(yaw),
                pitch: norm_pitch(pitch),
            },
        );
    }
    out
}

pub fn load_homes(data_dir: &Path) -> HomesMap {
    fs::read_to_string(data_dir.join("homes.tsv"))
        .map(|s| parse_homes(&s))
        .unwrap_or_default()
}

pub fn save_homes(data_dir: &Path, homes: &HomesMap) -> Result<(), String> {
    atomic_write(data_dir, "homes.tsv", &serialize_homes(homes))
}

pub type WarpsMap = HashMap<String, Location>;

pub fn serialize_warps(warps: &WarpsMap) -> String {
    let mut names: Vec<&String> = warps.keys().collect();
    names.sort_unstable();
    let mut out = String::new();
    for name in names {
        let loc = &warps[name];
        if !loc.x.is_finite()
            || !loc.y.is_finite()
            || !loc.z.is_finite()
            || !loc.yaw.is_finite()
            || !loc.pitch.is_finite()
        {
            continue;
        }
        out.push_str(&format!(
            "{}\t{}\t{:.4}\t{:.4}\t{:.4}\t{:.2}\t{:.2}\n",
            sanitize_field(name),
            sanitize_field(&loc.world),
            loc.x,
            loc.y,
            loc.z,
            norm_yaw(loc.yaw),
            norm_pitch(loc.pitch),
        ));
    }
    out
}

pub fn parse_warps(text: &str) -> WarpsMap {
    let mut out = WarpsMap::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() != 7 {
            continue;
        }
        let Ok(name) = normalize_key(cols[0]) else { continue };
        let Ok(x) = cols[2].parse::<f64>() else { continue };
        let Ok(y) = cols[3].parse::<f64>() else { continue };
        let Ok(z) = cols[4].parse::<f64>() else { continue };
        let yaw = cols[5].parse::<f32>().unwrap_or(0.0);
        let pitch = cols[6].parse::<f32>().unwrap_or(0.0);
        if !valid_coords(x, y, z) {
            continue;
        }
        out.insert(
            name,
            Location {
                world: cols[1].to_string(),
                x,
                y,
                z,
                yaw: norm_yaw(yaw),
                pitch: norm_pitch(pitch),
            },
        );
    }
    out
}

pub fn load_warps(data_dir: &Path) -> WarpsMap {
    fs::read_to_string(data_dir.join("warps.tsv"))
        .map(|s| parse_warps(&s))
        .unwrap_or_default()
}

pub fn save_warps(data_dir: &Path, warps: &WarpsMap) -> Result<(), String> {
    atomic_write(data_dir, "warps.tsv", &serialize_warps(warps))
}

pub fn serialize_spawn(loc: &Location) -> String {
    let x = if loc.x.is_finite() { loc.x } else { 0.0 };
    let y = if loc.y.is_finite() { loc.y } else { 64.0 };
    let z = if loc.z.is_finite() { loc.z } else { 0.0 };
    format!(
        "{}\t{:.4}\t{:.4}\t{:.4}\t{:.2}\t{:.2}\n",
        sanitize_field(&loc.world),
        x,
        y,
        z,
        norm_yaw(loc.yaw),
        norm_pitch(loc.pitch),
    )
}

pub fn parse_spawn(text: &str) -> Option<Location> {
    let line = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() != 6 {
        return None;
    }
    let x = cols[1].parse::<f64>().ok()?;
    let y = cols[2].parse::<f64>().ok()?;
    let z = cols[3].parse::<f64>().ok()?;
    let yaw = cols[4].parse::<f32>().unwrap_or(0.0);
    let pitch = cols[5].parse::<f32>().unwrap_or(0.0);
    if !valid_coords(x, y, z) {
        return None;
    }
    Some(Location {
        world: cols[0].to_string(),
        x,
        y,
        z,
        yaw: norm_yaw(yaw),
        pitch: norm_pitch(pitch),
    })
}

pub fn load_spawn(data_dir: &Path) -> Option<Location> {
    fs::read_to_string(data_dir.join("spawn.tsv"))
        .ok()
        .and_then(|s| parse_spawn(&s))
}

pub fn save_spawn(data_dir: &Path, loc: &Location) -> Result<(), String> {
    atomic_write(data_dir, "spawn.tsv", &serialize_spawn(loc))
}

pub fn load_hub(data_dir: &Path) -> Option<Location> {
    fs::read_to_string(data_dir.join("hub.tsv"))
        .ok()
        .and_then(|s| parse_spawn(&s))
}

pub fn save_hub(data_dir: &Path, loc: &Location) -> Result<(), String> {
    atomic_write(data_dir, "hub.tsv", &serialize_spawn(loc))
}

pub type SeenMap = HashMap<String, SeenRecord>;

pub fn serialize_seen(map: &SeenMap) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_unstable();
    let mut out = String::new();
    for k in keys {
        let r = &map[k];
        let x = if r.x.is_finite() { r.x } else { 0.0 };
        let y = if r.y.is_finite() { r.y } else { 0.0 };
        let z = if r.z.is_finite() { r.z } else { 0.0 };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{:.1}\t{}\n",
            sanitize_field(&r.username_lower),
            sanitize_field(&r.exact_name),
            sanitize_field(&r.uuid_hex),
            r.last_seen,
            sanitize_field(&r.world),
            x,
            y,
            z,
            sanitize_field(&r.nick),
        ));
    }
    out
}

pub fn parse_seen(text: &str) -> SeenMap {
    let mut out = SeenMap::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() != 9 {
            continue;
        }
        let username_lower = normalize_username(cols[0]);
        if username_lower.is_empty() {
            continue;
        }
        let x = cols[5].parse::<f64>().unwrap_or(0.0);
        let y = cols[6].parse::<f64>().unwrap_or(0.0);
        let z = cols[7].parse::<f64>().unwrap_or(0.0);
        out.insert(
            username_lower.clone(),
            SeenRecord {
                username_lower,
                exact_name: cols[1].to_string(),
                uuid_hex: cols[2].to_string(),
                last_seen: cols[3].parse::<u64>().unwrap_or(0),
                world: cols[4].to_string(),
                x: if valid_coords(x, y, z) { x } else { 0.0 },
                y: if valid_coords(x, y, z) { y } else { 0.0 },
                z: if valid_coords(x, y, z) { z } else { 0.0 },
                nick: cols[8].to_string(),
            },
        );
    }
    out
}

pub fn load_seen(data_dir: &Path) -> SeenMap {
    fs::read_to_string(data_dir.join("seen.tsv"))
        .map(|s| parse_seen(&s))
        .unwrap_or_default()
}

pub fn save_seen(data_dir: &Path, map: &SeenMap) -> Result<(), String> {
    atomic_write(data_dir, "seen.tsv", &serialize_seen(map))
}

#[derive(Debug, Default)]
pub struct Cooldowns {
    entries: HashMap<(String, String), u64>,
}

impl Cooldowns {
    pub fn remaining(&self, uuid_hex: &str, bucket: &str, now: u64) -> u64 {
        self.entries
            .get(&(uuid_hex.to_string(), bucket.to_string()))
            .copied()
            .unwrap_or(0)
            .saturating_sub(now)
    }

    pub fn set(&mut self, uuid_hex: &str, bucket: &str, secs: u64, now: u64) {
        if secs == 0 {
            return;
        }
        self.entries
            .insert((uuid_hex.to_string(), bucket.to_string()), now.saturating_add(secs));
    }

    pub fn prune(&mut self, now: u64) {
        self.entries.retain(|_, until| *until > now);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TpaKind {
    ToTarget,
    TargetHere,
}

#[derive(Debug, Clone)]
pub struct TpaRequest {
    pub from_uuid_hex: String,
    pub from_name: String,
    pub to_uuid_hex: String,
    pub kind: TpaKind,
    pub expires_at: u64,
}

#[derive(Debug, Default)]
pub struct TpaQueue {
    requests: Vec<TpaRequest>,
}

impl TpaQueue {
    pub fn prune(&mut self, now: u64) {
        self.requests.retain(|r| r.expires_at > now);
    }

    pub fn push(&mut self, req: TpaRequest, now: u64) -> Result<(), &'static str> {
        self.prune(now);
        if let Some(existing) = self
            .requests
            .iter()
            .position(|r| r.from_uuid_hex == req.from_uuid_hex && r.to_uuid_hex == req.to_uuid_hex)
        {
            if self.requests[existing].kind != req.kind {
                return Err("different_kind");
            }
            self.requests[existing] = req;
            return Ok(());
        }
        let sender_count = self
            .requests
            .iter()
            .filter(|r| r.from_uuid_hex == req.from_uuid_hex)
            .count();
        if sender_count >= MAX_TPA_PER_SENDER {
            return Err("sender_cap");
        }
        let target_count = self
            .requests
            .iter()
            .filter(|r| r.to_uuid_hex == req.to_uuid_hex)
            .count();
        if target_count >= MAX_TPA_PER_TARGET {
            return Err("target_cap");
        }
        self.requests.push(req);
        Ok(())
    }

    pub fn take_for_target(
        &mut self,
        to_uuid_hex: &str,
        from_name_filter: Option<&str>,
        now: u64,
    ) -> Option<TpaRequest> {
        self.prune(now);
        let idx = self.requests.iter().rposition(|r| {
            r.to_uuid_hex == to_uuid_hex
                && from_name_filter
                    .is_none_or(|f| r.from_name.eq_ignore_ascii_case(f.trim()))
        })?;
        Some(self.requests.remove(idx))
    }

    pub fn cancel_from_sender(&mut self, from_uuid_hex: &str) -> usize {
        let before = self.requests.len();
        self.requests.retain(|r| r.from_uuid_hex != from_uuid_hex);
        before - self.requests.len()
    }

    pub fn clear_player(&mut self, uuid_hex: &str) {
        self.requests
            .retain(|r| r.from_uuid_hex != uuid_hex && r.to_uuid_hex != uuid_hex);
    }

    pub fn incoming_senders(&mut self, to_uuid_hex: &str, now: u64) -> Vec<String> {
        self.prune(now);
        self.requests
            .iter()
            .filter(|r| r.to_uuid_hex == to_uuid_hex)
            .map(|r| r.from_name.clone())
            .collect()
    }
}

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
            let angle = rng.next_f64() * std::f64::consts::TAU;
            return Some((
                (bx + angle.cos() * r).round() as i32,
                (bz + angle.sin() * r).round() as i32,
            ));
        }
    }

    let r_sq = min_r * min_r + rng.next_f64() * (max_r * max_r - min_r * min_r);
    let r = r_sq.sqrt();
    let angle = rng.next_f64() * std::f64::consts::TAU;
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

pub fn moved_beyond(start: (f64, f64, f64), now: (f64, f64, f64), threshold: f64) -> bool {
    let dx = now.0 - start.0;
    let dy = now.1 - start.1;
    let dz = now.2 - start.2;
    if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
        return true;
    }
    dx * dx + dy * dy + dz * dz > threshold * threshold
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homes_warps_spawn_and_seen_roundtrip() {
        let mut homes = HomesMap::new();
        homes.entry("abc".into()).or_default().insert(
            "base".into(),
            Location {
                world: "world".into(),
                x: 10.5,
                y: 64.0,
                z: -22.25,
                yaw: 90.0,
                pitch: -5.5,
            },
        );
        let parsed_homes = parse_homes(&serialize_homes(&homes));
        assert_eq!(parsed_homes, homes);

        let mut warps = WarpsMap::new();
        warps.insert(
            "market".into(),
            Location {
                world: "world".into(),
                x: 0.0,
                y: 70.0,
                z: 0.0,
                yaw: 180.0,
                pitch: 0.0,
            },
        );
        assert_eq!(parse_warps(&serialize_warps(&warps)), warps);

        let spawn = Location {
            world: "world".into(),
            x: 1.5,
            y: 65.0,
            z: 2.5,
            yaw: 0.0,
            pitch: 0.0,
        };
        assert_eq!(parse_spawn(&serialize_spawn(&spawn)), Some(spawn));

        let mut seen = SeenMap::new();
        seen.insert(
            "bluezek".into(),
            SeenRecord {
                username_lower: "bluezek".into(),
                exact_name: "BlueZek".into(),
                uuid_hex: "0011".into(),
                last_seen: 12345,
                world: "world".into(),
                x: 5.0,
                y: 64.0,
                z: -3.0,
                nick: "&eBlue".into(),
            },
        );
        assert_eq!(parse_seen(&serialize_seen(&seen)), seen);
    }

    #[test]
    fn names_nicks_durations_and_tpa() {
        assert_eq!(normalize_key("My_Home-1"), Ok("my_home-1".into()));
        assert!(normalize_key("bad name").is_err());
        assert!(normalize_key("").is_err());
        assert_eq!(visible_nick_len("&e&lBlue"), 4);
        assert_eq!(clean_nick("&aSemi", 8), Some("&aSemi".into()));
        assert_eq!(clean_nick("&a&l", 8), None);
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(125), "2m 5s");
        assert_eq!(format_duration(3661), "1h 1m 1s");

        let mut tpa = TpaQueue::default();
        tpa.push(
            TpaRequest {
                from_uuid_hex: "a".into(),
                from_name: "Alice".into(),
                to_uuid_hex: "b".into(),
                kind: TpaKind::ToTarget,
                expires_at: 100,
            },
            50,
        )
        .unwrap();
        assert_eq!(
            tpa.push(
                TpaRequest {
                    from_uuid_hex: "a".into(),
                    from_name: "Alice".into(),
                    to_uuid_hex: "b".into(),
                    kind: TpaKind::TargetHere,
                    expires_at: 150,
                },
                60,
            ),
            Err("different_kind")
        );
        assert!(tpa.take_for_target("b", Some("alice"), 101).is_none());
        tpa.push(
            TpaRequest {
                from_uuid_hex: "a".into(),
                from_name: "Alice".into(),
                to_uuid_hex: "b".into(),
                kind: TpaKind::TargetHere,
                expires_at: 200,
            },
            110,
        )
        .unwrap();
        let got = tpa.take_for_target("b", None, 120).expect("active request");
        assert_eq!(got.kind, TpaKind::TargetHere);
        assert_eq!(clean_nick("§aBad", 8), None);
        assert_eq!(clean_nick("&kBad", 8), None);
        assert_eq!(clean_nick("\u{202E}Spoof", 8), None);
        assert!(is_hazard_block("MINECRAFT:NETHER_PORTAL"));
        assert!(is_hazard_block("lava_cauldron"));
        assert!(moved_beyond((0.0, 0.0, 0.0), (f64::NAN, 0.0, 0.0), 0.25));
    }

    #[test]
    fn rtp_sampling_and_safety() {
        let mut rng = RtpRng::new(42);
        for _ in 0..50 {
            let (x, z) = sample_rtp_xz(&mut rng, 0.0, 0.0, 200, 1000, Some((0.0, 0.0, 1200.0)))
                .expect("point within border");
            let d = ((x as f64).powi(2) + (z as f64).powi(2)).sqrt();
            assert!((199.0..=586.0).contains(&d), "dist={d}");
        }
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
        assert!(moved_beyond((0.0, 64.0, 0.0), (0.4, 64.0, 0.0), 0.25));
        assert!(!moved_beyond((0.0, 64.0, 0.0), (0.1, 64.0, 0.1), 0.25));
    }
}
