use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn sanitize_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

fn unescape_toml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push(' '),
                Some('r') => {}
                Some('t') => out.push(' '),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && trimmed.starts_with('"')
        && trimmed.ends_with('"')
    {
        unescape_toml(&trimmed[1..trimmed.len() - 1])
    } else if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn escape_toml(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', " ")
        .replace('\t', " ")
}

fn validate_perm_node(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 80 || trimmed.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err("invalid_perm");
    }
    Ok(trimmed)
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if inner.trim().is_empty() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(ch);
            }
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(ch);
            }
            ',' if !in_double && !in_single => {
                let s = strip_quotes(&cur);
                if !s.trim().is_empty() {
                    items.push(s);
                }
                cur.clear();
            }
            other => cur.push(other),
        }
    }
    let tail = strip_quotes(&cur);
    if !tail.trim().is_empty() {
        items.push(tail);
    }
    items
}

pub fn normalize_kit_name(raw: &str) -> Result<String, &'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err("empty_name");
    }
    if lower.len() > 32
        || !lower
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("invalid_name");
    }
    Ok(lower)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitItem {
    pub item: String,
    pub count: u8,
    pub name: Option<String>,
}

impl KitItem {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Support "item", "item:count", "minecraft:item", "minecraft:item:count",
        // and optional "|Custom Name" suffix at the end.
        let (spec, custom_name) = match trimmed.split_once('|') {
            Some((left, right)) => {
                let nm = right.trim();
                (left.trim(), (!nm.is_empty()).then(|| nm.to_string()))
            }
            None => (trimmed, None),
        };
        let segs: Vec<&str> = spec.split(':').collect();
        let parse_count = |raw_cnt: &str| -> Option<u8> {
            let n = raw_cnt.trim().parse::<u16>().ok()?;
            if (1..=64).contains(&n) { Some(n as u8) } else { None }
        };
        let (item_id, count) = match segs.as_slice() {
            [id] => (format!("minecraft:{}", id.trim().to_ascii_lowercase()), 1u8),
            [a, b] => {
                if let Ok(n) = b.trim().parse::<u16>() {
                    if !(1..=64).contains(&n) {
                        return None;
                    }
                    (format!("minecraft:{}", a.trim().to_ascii_lowercase()), n as u8)
                } else {
                    (
                        format!("{}:{}", a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase()),
                        1u8,
                    )
                }
            }
            [ns, id, cnt] => {
                let n = parse_count(cnt)?;
                (
                    format!("{}:{}", ns.trim().to_ascii_lowercase(), id.trim().to_ascii_lowercase()),
                    n,
                )
            }
            _ => return None,
        };
        if item_id.ends_with(':')
            || item_id.starts_with(':')
            || item_id.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return None;
        }
        Some(Self {
            item: item_id,
            count,
            name: custom_name,
        })
    }

    pub fn format_spec(&self) -> String {
        match &self.name {
            Some(nm) if !nm.trim().is_empty() => format!("{}:{}|{}", self.item, self.count, nm.trim()),
            _ => format!("{}:{}", self.item, self.count),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitDef {
    pub name: String,
    pub cooldown_secs: u64,
    pub once: bool,
    pub permission: String,
    pub icon: String,
    pub description: String,
    pub items: Vec<KitItem>,
}

impl KitDef {
    pub fn empty(name: &str) -> Self {
        Self {
            name: name.to_string(),
            cooldown_secs: 0,
            once: false,
            permission: String::new(),
            icon: String::new(),
            description: String::new(),
            items: Vec::new(),
        }
    }

    pub fn effective_icon(&self) -> &str {
        if !self.icon.trim().is_empty() {
            self.icon.trim()
        } else if let Some(first) = self.items.first() {
            first.item.as_str()
        } else {
            "minecraft:chest"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KitStore {
    pub kits: BTreeMap<String, KitDef>,
    pub cooldowns: HashMap<(String, String), u64>,
    pub in_flight: HashSet<(String, String)>,
}

impl Default for KitStore {
    fn default() -> Self {
        let mut kits = BTreeMap::new();
        kits.insert(
            "landclaims".to_string(),
            KitDef {
                name: "landclaims".to_string(),
                cooldown_secs: 86_400,
                once: false,
                permission: String::new(),
                icon: "minecraft:golden_shovel".to_string(),
                description: "Tools for golden shovel land claiming".to_string(),
                items: vec![
                    KitItem {
                        item: "minecraft:golden_shovel".to_string(),
                        count: 1,
                        name: None,
                    },
                    KitItem {
                        item: "minecraft:stick".to_string(),
                        count: 1,
                        name: None,
                    },
                ],
            },
        );
        Self {
            kits,
            cooldowns: HashMap::new(),
            in_flight: HashSet::new(),
        }
    }
}

const KITS_HEADER: &str = r#"#  _   ___  ___  ___ _ _
# | \ | \ \/ / |/ (_) | |___
# |  \| |\  /| ' /| | | / __|
# | |\  |/  \| . \| | |_\__ \
# |_| \_/_/\_\_|\_\_|_(_)___/
#
# Configurable item kits for /kit and /kits
# Item format: "minecraft:<item>:<count>" or "minecraft:<item>:<count>|Custom Name"
# Reload: /nxe reload
"#;

impl KitStore {
    pub fn remaining_cooldown(
        &self,
        uuid_hex: &str,
        kit_name: &str,
        now_secs: u64,
        kit: &KitDef,
    ) -> Option<u64> {
        let key = (
            uuid_hex.trim().to_ascii_lowercase(),
            kit_name.trim().to_ascii_lowercase(),
        );
        let last = self.cooldowns.get(&key).copied()?;
        if kit.once {
            return Some(u64::MAX);
        }
        if kit.cooldown_secs == 0 {
            return None;
        }
        let expires = last.saturating_add(kit.cooldown_secs);
        if now_secs < expires {
            Some(expires - now_secs)
        } else {
            None
        }
    }

    pub fn record_claim(&mut self, uuid_hex: &str, kit_name: &str, now_secs: u64) {
        self.cooldowns.insert(
            (
                uuid_hex.trim().to_ascii_lowercase(),
                kit_name.trim().to_ascii_lowercase(),
            ),
            now_secs,
        );
    }

    pub fn rollback_claim(&mut self, uuid_hex: &str, kit_name: &str, prev: Option<u64>) {
        let key = (
            uuid_hex.trim().to_ascii_lowercase(),
            kit_name.trim().to_ascii_lowercase(),
        );
        self.in_flight.remove(&key);
        match prev {
            Some(ts) => {
                self.cooldowns.insert(key, ts);
            }
            None => {
                self.cooldowns.remove(&key);
            }
        }
    }

    pub fn prune_expired(&mut self, now_secs: u64) -> usize {
        let kits = &self.kits;
        let before = self.cooldowns.len();
        self.cooldowns.retain(|(_, kit_name), &mut last| {
            let Some(def) = kits.get(kit_name) else {
                return true;
            };
            if def.once {
                return true;
            }
            def.cooldown_secs > 0 && now_secs < last.saturating_add(def.cooldown_secs)
        });
        before - self.cooldowns.len()
    }

    pub fn reset_claim(&mut self, uuid_hex: &str, kit_name: &str) -> bool {
        let key = (
            uuid_hex.trim().to_ascii_lowercase(),
            kit_name.trim().to_ascii_lowercase(),
        );
        self.in_flight.remove(&key);
        self.cooldowns.remove(&key).is_some()
    }

    pub fn to_toml(&self) -> String {
        let mut out = format!("{KITS_HEADER}\n");
        for def in self.kits.values() {
            let items_toml: Vec<String> = def
                .items
                .iter()
                .map(|it| format!("\"{}\"", escape_toml(&it.format_spec())))
                .collect();
            out.push_str(&format!(
                "[kits.{}]\n\
                 # Cooldown in seconds (0 = no cooldown, 86400 = 24 hours)\n\
                 cooldown_secs = {}\n\
                 # If true, each player can only claim this kit once\n\
                 once = {}\n\
                 # Optional extra permission node (empty = open to anyone with nxessentials:command.kit)\n\
                 permission = \"{}\"\n\
                 # Optional GUI icon and short lore line (omit icon to use the first item)\n\
                 icon = \"{}\"\n\
                 description = \"{}\"\n\
                 items = [{}]\n\n",
                def.name,
                def.cooldown_secs,
                def.once,
                escape_toml(&def.permission),
                escape_toml(&def.icon),
                escape_toml(&def.description),
                items_toml.join(", "),
            ));
        }
        out
    }

    #[cfg(test)]
    pub fn parse_kits_toml(&mut self, text: &str) {
        let _ = self.parse_kits_toml_checked(text);
    }

    pub fn parse_kits_toml_checked(&mut self, text: &str) -> Result<Vec<String>, String> {
        let mut parsed: BTreeMap<String, KitDef> = BTreeMap::new();
        let mut warnings = Vec::new();
        let mut current_kit: Option<String> = None;
        let mut had_meaningful_line = false;

        for (line_no, raw_line) in text.lines().enumerate() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            had_meaningful_line = true;
            if line.starts_with('[') && line.ends_with(']') {
                let section = line[1..line.len() - 1].trim();
                current_kit = None;
                if let Some(raw_name) = section.strip_prefix("kits.") {
                    match normalize_kit_name(raw_name) {
                        Ok(name) => {
                            parsed
                                .entry(name.clone())
                                .or_insert_with(|| KitDef::empty(&name));
                            current_kit = Some(name);
                        }
                        Err(_) => {
                            return Err(format!("invalid kit name '{raw_name}' on line {}", line_no + 1));
                        }
                    }
                }
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                return Err(format!("malformed line {} in kits.toml", line_no + 1));
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            if let Some(ref name) = current_kit {
                let def = parsed
                    .entry(name.clone())
                    .or_insert_with(|| KitDef::empty(name));
                match key {
                    "cooldown_secs" => {
                        let v = val.parse::<u64>().map_err(|_| {
                            format!("invalid cooldown_secs '{val}' for kit '{name}'")
                        })?;
                        def.cooldown_secs = v.min(365 * 86_400);
                    }
                    "once" => {
                        let v = val.parse::<bool>().map_err(|_| {
                            format!("invalid once value '{val}' for kit '{name}'")
                        })?;
                        def.once = v;
                    }
                    "permission" => {
                        let raw_perm = sanitize_field(&strip_quotes(val));
                        let valid = validate_perm_node(&raw_perm).map_err(|_| {
                            format!("invalid permission '{raw_perm}' for kit '{name}'")
                        })?;
                        def.permission = valid;
                    }
                    "icon" => {
                        def.icon = sanitize_field(&strip_quotes(val)).trim().to_ascii_lowercase();
                    }
                    "description" => {
                        def.description = sanitize_field(&strip_quotes(val)).trim().to_string();
                    }
                    "items" => {
                        let arr = parse_string_array(val);
                        let mut items = Vec::with_capacity(arr.len());
                        for s in arr {
                            match KitItem::parse(&s) {
                                Some(it) => items.push(it),
                                None => warnings.push(format!("skipped invalid item '{s}' in kit '{name}'")),
                            }
                        }
                        def.items = items;
                    }
                    _ => {}
                }
            }
        }
        if had_meaningful_line && parsed.is_empty() {
            return Err("kits.toml contains no valid [kits.<name>] sections".to_string());
        }
        self.kits = parsed;
        Ok(warnings)
    }

    pub fn serialize_cooldowns(&self) -> String {
        let mut entries: Vec<(&(String, String), &u64)> = self.cooldowns.iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let mut out = String::new();
        for ((uid, kit), ts) in entries {
            out.push_str(&format!(
                "{}\t{}\t{}\n",
                sanitize_field(uid),
                sanitize_field(kit),
                ts
            ));
        }
        out
    }

    pub fn parse_cooldowns(&mut self, text: &str) {
        self.cooldowns.clear();
        for raw in text.lines() {
            let line = raw.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 3 {
                continue;
            }
            let uid = cols[0].trim().to_ascii_lowercase();
            let Ok(kit) = normalize_kit_name(cols[1]) else {
                continue;
            };
            if uid.is_empty() {
                continue;
            }
            if let Ok(ts) = cols[2].trim().parse::<u64>() {
                self.cooldowns.insert((uid, kit), ts);
            }
        }
    }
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
        .unwrap_or("kits");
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

pub fn load_or_create_kits(data_dir: &Path) -> Result<KitStore, String> {
    let mut store = KitStore::default();
    let kits_path = data_dir.join("kits.toml");
    if kits_path.exists() {
        let content = fs::read_to_string(&kits_path)
            .map_err(|err| format!("failed to read kits.toml: {err}"))?;
        store.parse_kits_toml_checked(&content)?;
    } else {
        write_atomic(&kits_path, &store.to_toml())?;
    }
    if let Ok(cd_text) = fs::read_to_string(data_dir.join("kit_cooldowns.tsv")) {
        store.parse_cooldowns(&cd_text);
    }
    Ok(store)
}

pub fn save_kit_cooldowns(data_dir: &Path, store: &KitStore) -> Result<(), String> {
    write_atomic(&data_dir.join("kit_cooldowns.tsv"), &store.serialize_cooldowns())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_parse_and_default_landclaims_roundtrip() {
        assert_eq!(
            KitItem::parse("minecraft:golden_shovel:1"),
            Some(KitItem {
                item: "minecraft:golden_shovel".into(),
                count: 1,
                name: None,
            })
        );
        assert_eq!(
            KitItem::parse("bread:16|&eStarter Bread"),
            Some(KitItem {
                item: "minecraft:bread".into(),
                count: 16,
                name: Some("&eStarter Bread".into()),
            })
        );

        let store = KitStore::default();
        assert!(store.kits.contains_key("landclaims"));
        assert_eq!(store.kits["landclaims"].items.len(), 2);

        let mut reloaded = KitStore::default();
        reloaded.parse_kits_toml(&store.to_toml());
        assert_eq!(reloaded.kits, store.kits);
    }

    #[test]
    fn cooldowns_once_and_tsv_roundtrip() {
        let mut store = KitStore::default();
        let once_kit = KitDef {
            name: "starter".into(),
            cooldown_secs: 0,
            once: true,
            permission: "nxessentials:kit.starter".into(),
            icon: "minecraft:stone_pickaxe".into(),
            description: "Starter kit".into(),
            items: vec![KitItem::parse("minecraft:stone_pickaxe:1").unwrap()],
        };
        let lc = store.kits["landclaims"].clone();
        store.record_claim("u1", "landclaims", 1000);
        store.record_claim("u1", "starter", 1000);

        assert_eq!(store.remaining_cooldown("u1", "landclaims", 1600, &lc), Some(85_800));
        assert_eq!(store.remaining_cooldown("u1", "landclaims", 87_400, &lc), None);
        assert_eq!(store.remaining_cooldown("u1", "starter", 999_999, &once_kit), Some(u64::MAX));

        let mut reloaded = KitStore::default();
        reloaded.parse_cooldowns(&store.serialize_cooldowns());
        assert_eq!(reloaded.cooldowns, store.cooldowns);
        assert!(reloaded.reset_claim("u1", "landclaims"));
        assert_eq!(reloaded.remaining_cooldown("u1", "landclaims", 1600, &lc), None);
    }

    #[test]
    fn rejects_invalid_counts_negative_cooldowns_and_preserves_kits() {
        assert_eq!(KitItem::parse("stone:0"), None);
        assert_eq!(KitItem::parse("stone:65"), None);
        assert_eq!(KitItem::parse("minecraft:stone:0"), None);
        assert_eq!(KitItem::parse("minecraft:stone:99"), None);

        let mut store = KitStore::default();
        let before = store.kits.clone();
        assert!(store.parse_kits_toml_checked("[kits.bad]\ncooldown_secs = -5\n").is_err());
        assert_eq!(store.kits, before);
        assert!(store.parse_kits_toml_checked("broken line\n").is_err());
        assert_eq!(store.kits, before);
        assert!(store.parse_kits_toml_checked("[kits.bad]\npermission = \"bad perm\"\n").is_err());
        assert_eq!(store.kits, before);

        store.kits.get_mut("landclaims").unwrap().description = "Quote \"hi\" \\ test".into();
        let mut round = KitStore::default();
        round.parse_kits_toml_checked(&store.to_toml()).unwrap();
        assert_eq!(round.kits["landclaims"].description, "Quote \"hi\" \\ test");

        round.record_claim("u1", "landclaims", 100);
        assert_eq!(round.prune_expired(86_501), 1);
        assert!(round.cooldowns.is_empty());
        round.record_claim("u1", "landclaims", 500);
        round.rollback_claim("u1", "landclaims", Some(100));
        assert_eq!(round.cooldowns[&("u1".into(), "landclaims".into())], 100);
    }
}
