use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_TRUSTED_PER_CLAIM: usize = 64;
const MAX_INDEXED_CHUNKS: usize = 4096;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn is_uuid_hex(raw: &str) -> bool {
    raw.len() == 32 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_uuid_hex(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if is_uuid_hex(&trimmed) {
        trimmed
    } else {
        String::new()
    }
}

fn sanitize_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

pub fn canonical_world_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "world" {
        "minecraft:overworld".to_string()
    } else {
        lower
    }
}

fn worlds_match(a: &str, b: &str) -> bool {
    let ta = a.trim();
    let tb = b.trim();
    if ta.eq_ignore_ascii_case(tb) {
        return true;
    }
    (ta.eq_ignore_ascii_case("world") && tb.eq_ignore_ascii_case("minecraft:overworld"))
        || (ta.eq_ignore_ascii_case("minecraft:overworld") && tb.eq_ignore_ascii_case("world"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub id: u64,
    pub owner_uuid: String,
    pub owner_name: String,
    pub world: String,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub trusted: Vec<String>,
    pub created_at: u64,
}

impl Claim {
    pub fn checked_area(&self) -> Option<u64> {
        let w = (self.max_x as i64 - self.min_x as i64).unsigned_abs().checked_add(1)?;
        let h = (self.max_z as i64 - self.min_z as i64).unsigned_abs().checked_add(1)?;
        w.checked_mul(h)
    }

    pub fn area(&self) -> u64 {
        self.checked_area().unwrap_or(u64::MAX)
    }

    pub fn contains(&self, world: &str, x: i32, z: i32) -> bool {
        worlds_match(&self.world, world)
            && x >= self.min_x
            && x <= self.max_x
            && z >= self.min_z
            && z <= self.max_z
    }

    pub fn overlaps(&self, world: &str, x1: i32, x2: i32, z1: i32, z2: i32) -> bool {
        let s_min_x = self.min_x.min(self.max_x);
        let s_max_x = self.min_x.max(self.max_x);
        let s_min_z = self.min_z.min(self.max_z);
        let s_max_z = self.min_z.max(self.max_z);
        let min_x = x1.min(x2);
        let max_x = x1.max(x2);
        let min_z = z1.min(z2);
        let max_z = z1.max(z2);
        worlds_match(&self.world, world)
            && s_min_x <= max_x
            && s_max_x >= min_x
            && s_min_z <= max_z
            && s_max_z >= min_z
    }

    pub fn is_owner(&self, uuid_hex: &str, username: &str) -> bool {
        let own_uid = self.owner_uuid.trim();
        let req_uid = uuid_hex.trim();
        if !own_uid.is_empty() && !req_uid.is_empty() {
            return own_uid.eq_ignore_ascii_case(req_uid);
        }
        let own_name = self.owner_name.trim();
        let req_name = username.trim();
        !own_name.is_empty() && !req_name.is_empty() && own_name.eq_ignore_ascii_case(req_name)
    }

    pub fn is_trusted(&self, uuid_hex: &str, username: &str) -> bool {
        if self.is_owner(uuid_hex, username) {
            return true;
        }
        let lower = username.trim().to_ascii_lowercase();
        self.trusted.iter().any(|t| t == &lower)
    }

    pub fn add_trust(&mut self, username: &str) -> bool {
        let cleaned = sanitize_field(username);
        let lower = cleaned.trim().to_ascii_lowercase();
        if lower.is_empty()
            || lower.len() > 32
            || lower.contains(',')
            || self.trusted.len() >= MAX_TRUSTED_PER_CLAIM
            || self.trusted.contains(&lower)
        {
            return false;
        }
        self.trusted.push(lower);
        self.trusted.sort_unstable();
        true
    }

    pub fn remove_trust(&mut self, username: &str) -> bool {
        let lower = username.trim().to_ascii_lowercase();
        let before = self.trusted.len();
        self.trusted.retain(|t| t != &lower);
        self.trusted.len() < before
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    TooSmall { min: u64 },
    TooLarge,
    TooManyClaims { max: usize },
    Overlaps { owner: String },
    NotEnoughBlocks { needed: u64, remaining: u64 },
}

#[derive(Debug, Clone)]
pub struct ClaimStore {
    pub claims: Vec<Claim>,
    pub bonus_blocks: HashMap<String, u64>,
    pub next_id: u64,
    chunk_index: HashMap<(String, i32, i32), Vec<usize>>,
    large_claims: Vec<usize>,
}

impl Default for ClaimStore {
    fn default() -> Self {
        Self {
            claims: Vec::new(),
            bonus_blocks: HashMap::new(),
            next_id: 1,
            chunk_index: HashMap::new(),
            large_claims: Vec::new(),
        }
    }
}

impl ClaimStore {
    fn index_claim(&mut self, idx: usize) {
        let c = &self.claims[idx];
        let min_cx = c.min_x.div_euclid(16);
        let max_cx = c.max_x.div_euclid(16);
        let min_cz = c.min_z.div_euclid(16);
        let max_cz = c.max_z.div_euclid(16);
        let span_x = (max_cx as i64 - min_cx as i64).unsigned_abs().saturating_add(1);
        let span_z = (max_cz as i64 - min_cz as i64).unsigned_abs().saturating_add(1);
        if span_x.saturating_mul(span_z) > MAX_INDEXED_CHUNKS as u64 {
            self.large_claims.push(idx);
            return;
        }
        let wkey = canonical_world_key(&c.world);
        for cx in min_cx..=max_cx {
            for cz in min_cz..=max_cz {
                self.chunk_index
                    .entry((wkey.clone(), cx, cz))
                    .or_default()
                    .push(idx);
            }
        }
    }

    pub fn rebuild_index(&mut self) {
        self.chunk_index.clear();
        self.large_claims.clear();
        for idx in 0..self.claims.len() {
            self.index_claim(idx);
        }
    }

    fn claim_index_at(&self, world: &str, x: i32, z: i32) -> Option<usize> {
        let key = (canonical_world_key(world), x.div_euclid(16), z.div_euclid(16));
        if let Some(bucket) = self.chunk_index.get(&key) {
            for &idx in bucket {
                if self.claims[idx].contains(world, x, z) {
                    return Some(idx);
                }
            }
        }
        for &idx in &self.large_claims {
            if self.claims[idx].contains(world, x, z) {
                return Some(idx);
            }
        }
        None
    }

    pub fn claim_at(&self, world: &str, x: i32, z: i32) -> Option<&Claim> {
        self.claim_index_at(world, x, z).map(|idx| &self.claims[idx])
    }

    pub fn claim_at_mut(&mut self, world: &str, x: i32, z: i32) -> Option<&mut Claim> {
        let idx = self.claim_index_at(world, x, z)?;
        self.claims.get_mut(idx)
    }

    pub fn claims_of(&self, uuid_hex: &str, username: &str) -> Vec<&Claim> {
        self.claims
            .iter()
            .filter(|c| c.is_owner(uuid_hex, username))
            .collect()
    }

    pub fn claim_stats(&self, uuid_hex: &str, username: &str, base_allowance: u64) -> (usize, u64, u64) {
        let mut count = 0usize;
        let mut used = 0u64;
        for c in &self.claims {
            if c.is_owner(uuid_hex, username) {
                count += 1;
                used = used.saturating_add(c.area());
            }
        }
        let total = self.total_budget(uuid_hex, username, base_allowance);
        (count, used, total.saturating_sub(used))
    }

    pub fn used_blocks(&self, uuid_hex: &str, username: &str) -> u64 {
        self.claim_stats(uuid_hex, username, 0).1
    }

    pub fn migrate_bonus(&mut self, uuid_hex: &str, username: &str) -> bool {
        let uid = normalize_uuid_hex(uuid_hex);
        let lower = username.trim().to_ascii_lowercase();
        if uid.is_empty() || lower.is_empty() || lower == uid {
            return false;
        }
        if self.bonus_blocks.contains_key(&uid) {
            return false;
        }
        if let Some(amount) = self.bonus_blocks.remove(&lower) {
            if amount > 0 {
                self.bonus_blocks.insert(uid, amount);
            }
            return true;
        }
        false
    }

    pub fn bonus_of(&self, uuid_hex: &str, username: &str) -> u64 {
        let uid = normalize_uuid_hex(uuid_hex);
        if !uid.is_empty()
            && let Some(val) = self.bonus_blocks.get(&uid)
        {
            return *val;
        }
        let lower = username.trim().to_ascii_lowercase();
        self.bonus_blocks.get(&lower).copied().unwrap_or(0)
    }

    pub fn set_bonus(&mut self, uuid_hex: &str, username: &str, amount: u64, cap: u64) -> u64 {
        let uid = normalize_uuid_hex(uuid_hex);
        let lower = sanitize_field(username).trim().to_ascii_lowercase();
        let clamped = amount.min(cap);
        let key = if !uid.is_empty() {
            if !lower.is_empty() && lower != uid {
                self.bonus_blocks.remove(&lower);
            }
            uid
        } else {
            lower
        };
        if key.is_empty() {
            return 0;
        }
        if clamped == 0 {
            self.bonus_blocks.remove(&key);
        } else {
            self.bonus_blocks.insert(key, clamped);
        }
        clamped
    }

    pub fn add_bonus(&mut self, uuid_hex: &str, username: &str, delta: u64, cap: u64) -> u64 {
        let next = self.bonus_of(uuid_hex, username).saturating_add(delta);
        self.set_bonus(uuid_hex, username, next, cap)
    }

    pub fn take_bonus(&mut self, uuid_hex: &str, username: &str, delta: u64) -> u64 {
        let next = self.bonus_of(uuid_hex, username).saturating_sub(delta);
        self.set_bonus(uuid_hex, username, next, u64::MAX)
    }

    pub fn total_budget(&self, uuid_hex: &str, username: &str, base_allowance: u64) -> u64 {
        base_allowance.saturating_add(self.bonus_of(uuid_hex, username))
    }

    pub fn remaining_blocks(&self, uuid_hex: &str, username: &str, base_allowance: u64) -> u64 {
        let total = self.total_budget(uuid_hex, username, base_allowance);
        total.saturating_sub(self.used_blocks(uuid_hex, username))
    }

    pub fn overlaps_any(
        &self,
        world: &str,
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
    ) -> Option<&Claim> {
        self.claims
            .iter()
            .find(|c| c.overlaps(world, min_x, max_x, min_z, max_z))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_claim(
        &mut self,
        owner_uuid: &str,
        owner_name: &str,
        world: &str,
        x1: i32,
        z1: i32,
        x2: i32,
        z2: i32,
        min_size: u64,
        base_allowance: u64,
        max_claims_per_player: usize,
        now_secs: u64,
    ) -> Result<Claim, ClaimError> {
        let min_x = x1.min(x2);
        let max_x = x1.max(x2);
        let min_z = z1.min(z2);
        let max_z = z1.max(z2);
        let width = (max_x as i64 - min_x as i64).unsigned_abs().checked_add(1).ok_or(ClaimError::TooLarge)?;
        let length = (max_z as i64 - min_z as i64).unsigned_abs().checked_add(1).ok_or(ClaimError::TooLarge)?;
        if width < min_size || length < min_size {
            return Err(ClaimError::TooSmall { min: min_size });
        }
        let needed = width.checked_mul(length).ok_or(ClaimError::TooLarge)?;
        let (owned_count, _, remaining) = self.claim_stats(owner_uuid, owner_name, base_allowance);
        if owned_count >= max_claims_per_player {
            return Err(ClaimError::TooManyClaims {
                max: max_claims_per_player,
            });
        }
        if needed > remaining {
            return Err(ClaimError::NotEnoughBlocks { needed, remaining });
        }
        if let Some(hit) = self.overlaps_any(world, min_x, max_x, min_z, max_z) {
            return Err(ClaimError::Overlaps {
                owner: hit.owner_name.clone(),
            });
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let claim = Claim {
            id,
            owner_uuid: owner_uuid.trim().to_ascii_lowercase(),
            owner_name: sanitize_field(owner_name),
            world: sanitize_field(world).trim().to_ascii_lowercase(),
            min_x,
            max_x,
            min_z,
            max_z,
            trusted: Vec::new(),
            created_at: now_secs,
        };
        let idx = self.claims.len();
        self.claims.push(claim.clone());
        self.index_claim(idx);
        Ok(claim)
    }

    pub fn remove_claim(&mut self, id: u64) -> Option<Claim> {
        let pos = self.claims.iter().position(|c| c.id == id)?;
        let removed = self.claims.remove(pos);
        self.rebuild_index();
        Some(removed)
    }

    pub fn abandon_all(&mut self, uuid_hex: &str, username: &str) -> (usize, u64) {
        let mut count = 0usize;
        let mut freed = 0u64;
        self.claims.retain(|c| {
            if c.is_owner(uuid_hex, username) {
                count += 1;
                freed = freed.saturating_add(c.area());
                false
            } else {
                true
            }
        });
        if count > 0 {
            self.rebuild_index();
        }
        (count, freed)
    }

    pub fn serialize_claims(&self) -> String {
        let mut out = String::new();
        for c in &self.claims {
            let trusted_csv = c.trusted.join(",");
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                c.id,
                sanitize_field(&c.owner_uuid),
                sanitize_field(&c.owner_name),
                sanitize_field(&c.world),
                c.min_x,
                c.max_x,
                c.min_z,
                c.max_z,
                sanitize_field(&trusted_csv),
                c.created_at
            ));
        }
        out
    }

    pub fn parse_claims(&mut self, text: &str) {
        self.claims.clear();
        let mut max_id = 0u64;
        for raw in text.lines() {
            let line = raw.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 10 {
                continue;
            }
            let (Ok(id), Ok(min_x), Ok(max_x), Ok(min_z), Ok(max_z), Ok(created_at)) = (
                cols[0].trim().parse::<u64>(),
                cols[4].trim().parse::<i32>(),
                cols[5].trim().parse::<i32>(),
                cols[6].trim().parse::<i32>(),
                cols[7].trim().parse::<i32>(),
                cols[9].trim().parse::<u64>(),
            ) else {
                continue;
            };
            let mut trusted: Vec<String> = cols[8]
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            trusted.sort_unstable();
            trusted.dedup();
            max_id = max_id.max(id);
            self.claims.push(Claim {
                id,
                owner_uuid: cols[1].trim().to_ascii_lowercase(),
                owner_name: cols[2].trim().to_string(),
                world: cols[3].trim().to_ascii_lowercase(),
                min_x: min_x.min(max_x),
                max_x: min_x.max(max_x),
                min_z: min_z.min(max_z),
                max_z: min_z.max(max_z),
                trusted,
                created_at,
            });
        }
        self.next_id = max_id.saturating_add(1).max(1);
        self.rebuild_index();
    }

    pub fn serialize_bonus(&self) -> String {
        let mut keys: Vec<&String> = self.bonus_blocks.keys().collect();
        keys.sort_unstable();
        let mut out = String::new();
        for user in keys {
            out.push_str(&format!("{}\t{}\n", sanitize_field(user), self.bonus_blocks[user]));
        }
        out
    }

    pub fn parse_bonus(&mut self, text: &str) {
        self.bonus_blocks.clear();
        for raw in text.lines() {
            let line = raw.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((user, val)) = line.split_once('\t') else {
                continue;
            };
            let key = user.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            if let Ok(amount) = val.trim().parse::<u64>()
                && amount > 0
            {
                self.bonus_blocks.insert(key, amount);
            }
        }
    }
}

pub fn normalize_item_id(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        String::new()
    } else if lower.contains(':') {
        lower
    } else {
        format!("minecraft:{lower}")
    }
}

pub fn is_protected_interact_block(block: &str) -> bool {
    let id = block.trim().to_ascii_lowercase();
    let short = id.strip_prefix("minecraft:").unwrap_or(&id);
    if short.ends_with("_door")
        || short.ends_with("_trapdoor")
        || short.ends_with("_fence_gate")
        || short.ends_with("_button")
        || short.ends_with("_bed")
        || short.ends_with("_shulker_box")
        || short.ends_with("_sign")
        || short.ends_with("_hanging_sign")
        || short.ends_with("_candle")
        || short.ends_with("_candle_cake")
        || short.starts_with("potted_")
    {
        return true;
    }
    matches!(
        short,
        "chest"
            | "trapped_chest"
            | "barrel"
            | "hopper"
            | "dropper"
            | "dispenser"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "beacon"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "lever"
            | "repeater"
            | "comparator"
            | "note_block"
            | "jukebox"
            | "lectern"
            | "shulker_box"
            | "crafter"
            | "decorated_pot"
            | "respawn_anchor"
            | "tnt"
            | "redstone_wire"
            | "daylight_detector"
            | "chiseled_bookshelf"
            | "flower_pot"
            | "cake"
            | "composter"
            | "cauldron"
            | "lava_cauldron"
            | "water_cauldron"
            | "powder_snow_cauldron"
            | "beehive"
            | "bee_nest"
            | "sweet_berry_bush"
            | "bell"
            | "campfire"
            | "soul_campfire"
            | "dragon_egg"
            | "farmland"
    )
}

fn write_atomic(target: &Path, body: &str) -> Result<(), String> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return Err(format!("failed to create data folder: {err}"));
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("claims.tsv");
    let tmp = target.with_file_name(format!(".{name}.{nanos}.{seq}.tmp"));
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
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to replace {}: {err}", target.display()));
    }
    Ok(())
}

pub fn load_claim_store(data_dir: &Path) -> ClaimStore {
    let mut store = ClaimStore::default();
    if let Ok(text) = fs::read_to_string(data_dir.join("claims.tsv")) {
        store.parse_claims(&text);
    }
    if let Ok(text) = fs::read_to_string(data_dir.join("claim_blocks.tsv")) {
        store.parse_bonus(&text);
    }
    store
}

pub fn save_claims_body(data_dir: &Path, body: &str) -> Result<(), String> {
    write_atomic(&data_dir.join("claims.tsv"), body)
}

pub fn save_claim_blocks_body(data_dir: &Path, body: &str) -> Result<(), String> {
    write_atomic(&data_dir.join("claim_blocks.tsv"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_overlap_budget_and_roundtrip() {
        let mut store = ClaimStore::default();
        let c1 = store
            .create_claim("uuid1", "Alex", "minecraft:overworld", 10, 10, 19, 19, 3, 1000, 10, 100)
            .expect("first claim");
        assert_eq!(c1.area(), 100);
        assert_eq!(store.remaining_blocks("uuid1", "Alex", 1000), 900);

        // Edge-touching neighbor must be allowed; shared border must overlap.
        assert!(
            store
                .create_claim("uuid2", "Steve", "minecraft:overworld", 20, 10, 29, 19, 3, 1000, 10, 101)
                .is_ok()
        );
        assert_eq!(
            store.create_claim("uuid2", "Steve", "minecraft:overworld", 19, 10, 25, 15, 3, 1000, 10, 102),
            Err(ClaimError::Overlaps { owner: "Alex".into() })
        );
        assert_eq!(
            store.create_claim("uuid1", "Alex", "minecraft:overworld", 0, 0, 1, 5, 3, 1000, 10, 103),
            Err(ClaimError::TooSmall { min: 3 })
        );
        assert_eq!(
            store.create_claim("uuid1", "Alex", "minecraft:overworld", 100, 100, 140, 140, 3, 1000, 10, 104),
            Err(ClaimError::NotEnoughBlocks { needed: 1681, remaining: 900 })
        );

        store.add_bonus("uuid1", "Alex", 1000, 100_000);
        assert_eq!(store.remaining_blocks("uuid1", "Alex", 1000), 1900);
        assert!(store.claim_at_mut("minecraft:overworld", 15, 15).unwrap().add_trust("Bob"));
        assert!(store.claim_at("minecraft:overworld", 15, 15).unwrap().is_trusted("x", "bob"));

        let mut reloaded = ClaimStore::default();
        reloaded.parse_claims(&store.serialize_claims());
        reloaded.parse_bonus(&store.serialize_bonus());
        assert_eq!(reloaded.claims.len(), 2);
        assert_eq!(reloaded.next_id, 3);
        assert_eq!(reloaded.bonus_of("uuid1", "alex"), 1000);
        assert!(reloaded.claim_at("minecraft:overworld", 15, 15).unwrap().is_trusted("x", "Bob"));

        let (removed, freed) = reloaded.abandon_all("uuid1", "Alex");
        assert_eq!((removed, freed), (1, 100));
        assert_eq!(reloaded.remaining_blocks("uuid1", "Alex", 1000), 2000);

        let uid = "26d7e723e3fa32bc8443fa158ebad012";
        let other = "eeaf5b3db09e3d7ba29dd7b432b6dbf0";
        reloaded.parse_bonus("bluezek\t500\n");
        assert!(reloaded.migrate_bonus(uid, "BlueZek"));
        assert!(!reloaded.bonus_blocks.contains_key("bluezek"));
        assert_eq!(reloaded.bonus_of(uid, "RenamedZek"), 500);
        assert_eq!(reloaded.bonus_of(other, "BlueZek"), 0);
    }

    #[test]
    fn interact_block_matching() {
        assert!(is_protected_interact_block("minecraft:chest"));
        assert!(is_protected_interact_block("minecraft:oak_door"));
        assert!(is_protected_interact_block("minecraft:oak_fence_gate"));
        assert!(is_protected_interact_block("minecraft:light_blue_shulker_box"));
        assert!(!is_protected_interact_block("minecraft:grass_block"));
        assert!(!is_protected_interact_block("minecraft:crafting_table"));
        assert!(is_protected_interact_block("minecraft:oak_sign"));
        assert!(is_protected_interact_block("minecraft:oak_hanging_sign"));
        assert!(is_protected_interact_block("minecraft:respawn_anchor"));
        assert!(is_protected_interact_block("minecraft:farmland"));
        assert!(is_protected_interact_block("minecraft:red_candle"));
        assert!(is_protected_interact_block("minecraft:sweet_berry_bush"));
        assert_eq!(normalize_item_id("golden_shovel"), "minecraft:golden_shovel");
    }

    #[test]
    fn uuid_strict_world_alias_trust_and_overflow() {
        let mut store = ClaimStore::default();
        let mut c = store
            .create_claim("u1", "Alex", "world", 0, 0, 9, 9, 3, 1000, 10, 1)
            .unwrap();
        assert!(c.is_owner("u1", "NewName"));
        assert!(!c.is_owner("u2", "Alex"));
        assert!(c.is_owner("", "Alex"));
        assert!(c.contains("minecraft:overworld", 5, 5));
        assert!(c.overlaps("minecraft:overworld", 9, 5, 9, 5));
        assert!(!c.add_trust("bob,evil"));
        for i in 0..MAX_TRUSTED_PER_CLAIM {
            assert!(c.add_trust(&format!("p{i}")));
        }
        assert!(!c.add_trust("overflow"));
        assert!(store.claim_at("minecraft:overworld", 5, 5).is_some());
        assert_eq!(
            store.create_claim("u2", "Bob", "world", i32::MIN, i32::MIN, i32::MAX, i32::MAX, 3, u64::MAX, 10, 2),
            Err(ClaimError::TooLarge)
        );
        let mut bad = ClaimStore::default();
        bad.parse_claims("1\tu1\tAlex\tworld\t0\t9\t0\t9\t\t10\textra\n");
        assert!(bad.claims.is_empty());
    }
}
