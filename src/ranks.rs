use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankDef {
    pub name: String,
    pub prefix: String,
    pub priority: i32,
    pub max_homes: Option<usize>,
    pub claim_blocks: Option<u64>,
    pub warmup_secs: Option<u64>,
    pub rtp_cooldown_secs: Option<u64>,
    pub home_cooldown_secs: Option<u64>,
    pub spawn_cooldown_secs: Option<u64>,
    pub warp_cooldown_secs: Option<u64>,
    pub back_cooldown_secs: Option<u64>,
    pub tpa_cooldown_secs: Option<u64>,
    pub heal_cooldown_secs: Option<u64>,
    pub feed_cooldown_secs: Option<u64>,
    pub permissions: Vec<String>,
    pub deny: Vec<String>,
}

impl RankDef {
    pub fn empty(name: &str) -> Self {
        Self {
            name: name.to_string(),
            prefix: String::new(),
            priority: 0,
            max_homes: None,
            claim_blocks: None,
            warmup_secs: None,
            rtp_cooldown_secs: None,
            home_cooldown_secs: None,
            spawn_cooldown_secs: None,
            warp_cooldown_secs: None,
            back_cooldown_secs: None,
            tpa_cooldown_secs: None,
            heal_cooldown_secs: None,
            feed_cooldown_secs: None,
            permissions: Vec::new(),
            deny: Vec::new(),
        }
    }

    pub fn check_permission(&self, node: &str) -> Option<bool> {
        let trimmed = node.trim();
        let target: Cow<'_, str> = if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(trimmed.to_ascii_lowercase())
        } else {
            Cow::Borrowed(trimmed)
        };
        if self.deny.iter().any(|p| wildcard_matches(p, &target)) {
            return Some(false);
        }
        if self.permissions.iter().any(|p| wildcard_matches(p, &target)) {
            return Some(true);
        }
        None
    }

    pub fn cooldown_override(&self, bucket: &str) -> Option<u64> {
        match bucket {
            "rtp" => self.rtp_cooldown_secs,
            "home" => self.home_cooldown_secs,
            "spawn" => self.spawn_cooldown_secs,
            "warp" => self.warp_cooldown_secs,
            "back" => self.back_cooldown_secs,
            "tpa" => self.tpa_cooldown_secs,
            "heal" => self.heal_cooldown_secs,
            "feed" => self.feed_cooldown_secs,
            _ => None,
        }
    }

    pub fn add_allow_perm(&mut self, raw: &str) -> Result<String, &'static str> {
        let node = normalize_perm_node(raw)?;
        self.deny.retain(|p| p != &node);
        if !self.permissions.contains(&node) {
            self.permissions.push(node.clone());
            self.permissions.sort_unstable();
        }
        Ok(node)
    }

    pub fn add_deny_perm(&mut self, raw: &str) -> Result<String, &'static str> {
        let node = normalize_perm_node(raw)?;
        self.permissions.retain(|p| p != &node);
        if !self.deny.contains(&node) {
            self.deny.push(node.clone());
            self.deny.sort_unstable();
        }
        Ok(node)
    }

    pub fn remove_perm(&mut self, raw: &str) -> Result<(String, bool), &'static str> {
        let node = normalize_perm_node(raw)?;
        let before = self.permissions.len() + self.deny.len();
        self.permissions.retain(|p| p != &node);
        self.deny.retain(|p| p != &node);
        let after = self.permissions.len() + self.deny.len();
        Ok((node, after < before))
    }

    pub fn set_option(&mut self, option: &str, raw_val: &str) -> Result<Option<u64>, &'static str> {
        let opt = option.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        let clear = matches!(
            val.to_ascii_lowercase().as_str(),
            "default" | "reset" | "none" | "-"
        );
        let parse_u64 = |min: u64, max: u64| -> Result<Option<u64>, &'static str> {
            if clear {
                return Ok(None);
            }
            let n = val.parse::<u64>().map_err(|_| "invalid_number")?;
            Ok(Some(n.clamp(min, max)))
        };

        match opt.as_str() {
            "max_homes" | "homes" => {
                let parsed = parse_u64(1, 200)?;
                self.max_homes = parsed.map(|n| n as usize);
                Ok(parsed)
            }
            "claim_blocks" | "claims" => {
                let parsed = parse_u64(0, 10_000_000)?;
                self.claim_blocks = parsed;
                Ok(parsed)
            }
            "warmup" | "warmup_secs" => {
                let parsed = parse_u64(0, 30)?;
                self.warmup_secs = parsed;
                Ok(parsed)
            }
            "rtp_cooldown" | "rtp_cooldown_secs" | "rtp_cd" => {
                let parsed = parse_u64(0, 86_400)?;
                self.rtp_cooldown_secs = parsed;
                Ok(parsed)
            }
            "home_cooldown" | "home_cooldown_secs" | "home_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.home_cooldown_secs = parsed;
                Ok(parsed)
            }
            "spawn_cooldown" | "spawn_cooldown_secs" | "spawn_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.spawn_cooldown_secs = parsed;
                Ok(parsed)
            }
            "warp_cooldown" | "warp_cooldown_secs" | "warp_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.warp_cooldown_secs = parsed;
                Ok(parsed)
            }
            "back_cooldown" | "back_cooldown_secs" | "back_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.back_cooldown_secs = parsed;
                Ok(parsed)
            }
            "tpa_cooldown" | "tpa_cooldown_secs" | "tpa_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.tpa_cooldown_secs = parsed;
                Ok(parsed)
            }
            "heal_cooldown" | "heal_cooldown_secs" | "heal_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.heal_cooldown_secs = parsed;
                Ok(parsed)
            }
            "feed_cooldown" | "feed_cooldown_secs" | "feed_cd" => {
                let parsed = parse_u64(0, 3600)?;
                self.feed_cooldown_secs = parsed;
                Ok(parsed)
            }
            _ => Err("unknown_option"),
        }
    }
}

pub const RANK_OPTIONS_HINT: &str =
    "max_homes, claim_blocks, warmup, rtp_cooldown, home_cooldown, spawn_cooldown, warp_cooldown, back_cooldown, tpa_cooldown, heal_cooldown, feed_cooldown";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankStore {
    pub default_rank: String,
    pub prefix_separator: String,
    pub ranks: BTreeMap<String, RankDef>,
    pub assignments: HashMap<String, String>,
}

impl Default for RankStore {
    fn default() -> Self {
        let mut ranks = BTreeMap::new();
        ranks.insert("default".to_string(), RankDef::empty("default"));
        Self {
            default_rank: "default".to_string(),
            prefix_separator: " ".to_string(),
            ranks,
            assignments: HashMap::new(),
        }
    }
}

const RANKS_HEADER: &str = r#"#  _   ___  ______             _
# | \ | \ \/ /  _ \ __ _ _ __ | | _____
# |  \| |\  /| |_) / _` | '_ \| |/ / __|
# | |\  |/  \|  _ < (_| | | | |   <\__ \
# |_| \_/_/\_\_| \_\__,_|_| |_|_|\_\___/
#
# Rank prefixes, permission allow/deny rules, and per-rank overrides
# Edit this file and run /nxe reload, or manage ranks in-game with /rank
"#;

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

impl RankStore {
    pub fn assigned_rank_name(&self, uuid_hex: &str, username: &str) -> Option<&str> {
        let uid = normalize_uuid_hex(uuid_hex);
        if !uid.is_empty()
            && let Some(r) = self
                .assignments
                .get(&uid)
                .filter(|r| self.ranks.contains_key(r.as_str()))
        {
            return Some(r.as_str());
        }
        let lower = username.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            return self
                .assignments
                .get(&lower)
                .filter(|r| self.ranks.contains_key(r.as_str()))
                .map(String::as_str);
        }
        None
    }

    pub fn resolve_player(&self, uuid_hex: &str, username: &str) -> Option<&RankDef> {
        if let Some(rank_name) = self.assigned_rank_name(uuid_hex, username)
            && let Some(def) = self.ranks.get(rank_name)
        {
            return Some(def);
        }
        self.ranks.get(&self.default_rank)
    }

    pub fn player_priority(&self, uuid_hex: &str, username: &str) -> i32 {
        self.resolve_player(uuid_hex, username)
            .map(|r| r.priority)
            .unwrap_or(0)
    }

    pub fn migrate_assignment(&mut self, uuid_hex: &str, username: &str) -> bool {
        let uid = normalize_uuid_hex(uuid_hex);
        let lower = username.trim().to_ascii_lowercase();
        if uid.is_empty() || lower.is_empty() || lower == uid {
            return false;
        }
        if self.assignments.contains_key(&uid) {
            return false;
        }
        if let Some(rank) = self.assignments.remove(&lower) {
            self.assignments.insert(uid, rank);
            return true;
        }
        false
    }

    pub fn set_assignment(&mut self, uuid_hex: &str, username: &str, rank_name: String) {
        let uid = normalize_uuid_hex(uuid_hex);
        let lower = username.trim().to_ascii_lowercase();
        if !uid.is_empty() {
            if !lower.is_empty() && lower != uid {
                self.assignments.remove(&lower);
            }
            self.assignments.insert(uid, rank_name);
        } else if !lower.is_empty() {
            self.assignments.insert(lower, rank_name);
        }
    }

    pub fn clear_assignment(&mut self, uuid_hex: &str, username: &str) -> bool {
        let uid = normalize_uuid_hex(uuid_hex);
        let lower = username.trim().to_ascii_lowercase();
        let mut removed = false;
        if !uid.is_empty() {
            removed |= self.assignments.remove(&uid).is_some();
        }
        if !lower.is_empty() && lower != uid {
            removed |= self.assignments.remove(&lower).is_some();
        }
        removed
    }

    pub fn sorted_ranks(&self) -> Vec<&RankDef> {
        let mut list: Vec<&RankDef> = self.ranks.values().collect();
        list.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.name.cmp(&b.name)));
        list
    }

    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "{RANKS_HEADER}\n\
             [general]\n\
             # Rank applied to players without an explicit assignment in player_ranks.tsv\n\
             default_rank = \"{}\"\n\
             # Text placed between rank prefix and player name or nickname\n\
             prefix_separator = \"{}\"\n",
            escape_toml_string(&self.default_rank),
            escape_toml_string(&self.prefix_separator),
        );

        for def in self.sorted_ranks() {
            out.push_str(&format!(
                "\n[ranks.{}]\nprefix = \"{}\"\npriority = {}\n",
                def.name,
                escape_toml_string(&def.prefix),
                def.priority,
            ));
            if let Some(v) = def.max_homes {
                out.push_str(&format!("max_homes = {v}\n"));
            }
            if let Some(v) = def.claim_blocks {
                out.push_str(&format!("claim_blocks = {v}\n"));
            }
            if let Some(v) = def.warmup_secs {
                out.push_str(&format!("warmup_secs = {v}\n"));
            }
            if let Some(v) = def.rtp_cooldown_secs {
                out.push_str(&format!("rtp_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.home_cooldown_secs {
                out.push_str(&format!("home_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.spawn_cooldown_secs {
                out.push_str(&format!("spawn_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.warp_cooldown_secs {
                out.push_str(&format!("warp_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.back_cooldown_secs {
                out.push_str(&format!("back_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.tpa_cooldown_secs {
                out.push_str(&format!("tpa_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.heal_cooldown_secs {
                out.push_str(&format!("heal_cooldown_secs = {v}\n"));
            }
            if let Some(v) = def.feed_cooldown_secs {
                out.push_str(&format!("feed_cooldown_secs = {v}\n"));
            }
            out.push_str(&format!("permissions = [{}]\n", format_string_array(&def.permissions)));
            out.push_str(&format!("deny = [{}]\n", format_string_array(&def.deny)));
        }

        if self.ranks.len() == 1 && self.ranks.contains_key("default") {
            out.push_str(
                "\n# Optional per-rank fields (omit to inherit config.toml):\n\
                 # max_homes, warmup_secs, rtp_cooldown_secs, home_cooldown_secs,\n\
                 # spawn_cooldown_secs, warp_cooldown_secs, back_cooldown_secs,\n\
                 # tpa_cooldown_secs, heal_cooldown_secs, feed_cooldown_secs\n",
            );
        }
        out
    }

    #[cfg(test)]
    pub fn parse_ranks_toml(&mut self, text: &str) {
        let _ = self.parse_ranks_toml_checked(text);
    }

    pub fn parse_ranks_toml_checked(&mut self, text: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut parsed_ranks: BTreeMap<String, RankDef> = BTreeMap::new();
        let mut default_rank = self.default_rank.clone();
        let mut prefix_separator = self.prefix_separator.clone();
        let mut in_general = false;
        let mut current_rank: Option<String> = None;

        for raw_line in text.lines() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let section = line[1..line.len() - 1].trim();
                in_general = section.eq_ignore_ascii_case("general");
                current_rank = None;
                if let Some(rank_raw) = section.strip_prefix("ranks.")
                    && let Ok(name) = normalize_rank_name(rank_raw)
                {
                    parsed_ranks
                        .entry(name.clone())
                        .or_insert_with(|| RankDef::empty(&name));
                    current_rank = Some(name);
                }
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim();

            if in_general {
                match key {
                    "default_rank" => {
                        if let Ok(name) = normalize_rank_name(&strip_quotes(val)) {
                            default_rank = name;
                        } else {
                            warnings.push("Invalid default_rank in ranks.toml.".to_string());
                        }
                    }
                    "prefix_separator" => {
                        prefix_separator = sanitize_field(&strip_quotes(val));
                    }
                    _ => {}
                }
                continue;
            }

            if let Some(ref name) = current_rank {
                let def = parsed_ranks
                    .entry(name.clone())
                    .or_insert_with(|| RankDef::empty(name));
                match key {
                    "prefix" => def.prefix = sanitize_field(&strip_quotes(val)),
                    "priority" => {
                        if let Ok(p) = val.parse::<i32>() {
                            def.priority = p.clamp(-1000, 10_000);
                        }
                    }
                    "permissions" => {
                        def.permissions = parse_string_array(val)
                            .into_iter()
                            .filter_map(|p| normalize_perm_node(&p).ok())
                            .collect();
                        def.permissions.sort_unstable();
                        def.permissions.dedup();
                    }
                    "deny" => {
                        def.deny = parse_string_array(val)
                            .into_iter()
                            .filter_map(|p| normalize_perm_node(&p).ok())
                            .collect();
                        def.deny.sort_unstable();
                        def.deny.dedup();
                    }
                    _ => {
                        let _ = def.set_option(key, &strip_quotes(val));
                    }
                }
            }
        }

        if parsed_ranks.is_empty() {
            parsed_ranks.insert("default".to_string(), RankDef::empty("default"));
            default_rank = "default".to_string();
        } else if !parsed_ranks.contains_key(&default_rank) {
            let missing = default_rank.clone();
            let fallback = if !parsed_ranks.contains_key("default") {
                parsed_ranks.insert("default".to_string(), RankDef::empty("default"));
                "default".to_string()
            } else if parsed_ranks["default"].permissions.is_empty() {
                "default".to_string()
            } else {
                // Avoid promoting a rank with granted permissions when default_rank is typoed.
                let mut name = "_default".to_string();
                let mut i = 1u32;
                while parsed_ranks.contains_key(&name) {
                    name = format!("_default_{i}");
                    i += 1;
                }
                parsed_ranks.insert(name.clone(), RankDef::empty(&name));
                name
            };
            warnings.push(format!(
                "default_rank '{missing}' not found in ranks.toml; using blank rank '{fallback}'."
            ));
            default_rank = fallback;
        }

        self.default_rank = default_rank;
        self.prefix_separator = prefix_separator;
        self.ranks = parsed_ranks;
        warnings
    }

    pub fn serialize_assignments(&self) -> String {
        let mut keys: Vec<&String> = self.assignments.keys().collect();
        keys.sort_unstable();
        let mut out = String::new();
        for user in keys {
            let rank = &self.assignments[user];
            out.push_str(&format!("{}\t{}\n", sanitize_field(user), sanitize_field(rank)));
        }
        out
    }

    pub fn parse_assignments(&mut self, text: &str) {
        self.assignments.clear();
        for line in text.lines() {
            let trimmed = line.trim_end_matches('\r');
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((user, rank)) = trimmed.split_once('\t') else {
                continue;
            };
            let lower_user = user.trim().to_ascii_lowercase();
            if lower_user.is_empty() {
                continue;
            }
            if let Ok(rank_name) = normalize_rank_name(rank) {
                self.assignments.insert(lower_user, rank_name);
            }
        }
    }
}

pub fn normalize_rank_name(raw: &str) -> Result<String, &'static str> {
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

pub fn normalize_perm_node(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("empty");
    }
    if trimmed.len() > 80 {
        return Err("too_long");
    }
    if trimmed.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err("invalid_chars");
    }
    Ok(trimmed)
}

pub fn wildcard_matches(pattern: &str, node: &str) -> bool {
    let p_trim = pattern.trim();
    let n_trim = node.trim();
    if p_trim == "*" {
        return true;
    }
    if p_trim.eq_ignore_ascii_case(n_trim) {
        return true;
    }
    if let Some(prefix) = p_trim.strip_suffix('*') {
        if !(prefix.ends_with('.') || prefix.ends_with(':')) {
            return false;
        }
        return n_trim.len() >= prefix.len()
            && n_trim.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes());
    }
    false
}

pub fn clean_prefix(raw: &str) -> String {
    sanitize_field(raw.trim())
}

fn sanitize_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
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
    } else {
        trimmed.to_string()
    }
}

fn escape_toml_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn format_string_array(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("\"{}\"", escape_toml_string(s)))
        .collect::<Vec<_>>()
        .join(", ")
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

fn parse_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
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
            '\\' if in_double => {
                cur.push(ch);
                escaped = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(ch);
            }
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(ch);
            }
            ',' if !in_double && !in_single => {
                let val = strip_quotes(&cur);
                if !val.trim().is_empty() {
                    items.push(val);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let tail = strip_quotes(&cur);
    if !tail.trim().is_empty() {
        items.push(tail);
    }
    items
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

#[cfg(test)]
pub fn load_or_create_ranks(data_dir: &Path) -> Result<RankStore, String> {
    Ok(load_or_create_ranks_with_warnings(data_dir)?.0)
}

pub fn load_or_create_ranks_with_warnings(data_dir: &Path) -> Result<(RankStore, Vec<String>), String> {
    if !data_dir.as_os_str().is_empty()
        && !data_dir.exists()
        && let Err(err) = fs::create_dir_all(data_dir)
    {
        return Err(format!("failed to create data folder: {err}"));
    }
    let mut store = RankStore::default();
    let mut warnings = Vec::new();
    let ranks_path = data_dir.join("ranks.toml");
    if ranks_path.exists() {
        let content = fs::read_to_string(&ranks_path)
            .map_err(|err| format!("failed to read ranks.toml: {err}"))?;
        warnings = store.parse_ranks_toml_checked(&content);
    } else {
        atomic_write(data_dir, "ranks.toml", &store.to_toml())?;
    }
    let users_path = data_dir.join("player_ranks.tsv");
    if users_path.exists()
        && let Ok(content) = fs::read_to_string(&users_path)
    {
        store.parse_assignments(&content);
    }
    Ok((store, warnings))
}

pub fn save_ranks(data_dir: &Path, store: &RankStore) -> Result<(), String> {
    atomic_write(data_dir, "ranks.toml", &store.to_toml())
}

pub fn save_assignments(data_dir: &Path, store: &RankStore) -> Result<(), String> {
    atomic_write(data_dir, "player_ranks.tsv", &store.serialize_assignments())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_toml_and_assignments_roundtrip() {
        let mut store = RankStore::default();
        let mut vip = RankDef::empty("vip");
        vip.prefix = "&#F2C94C[VIP]".into();
        vip.priority = 10;
        vip.set_option("max_homes", "8").unwrap();
        vip.set_option("rtp_cooldown", "15").unwrap();
        vip.set_option("warmup", "1").unwrap();
        vip.add_allow_perm("nxessentials:fly").unwrap();
        vip.add_allow_perm("nxskills:*").unwrap();
        vip.add_deny_perm("nxessentials:god").unwrap();
        store.ranks.insert("vip".into(), vip);
        store.assignments.insert("bluezek".into(), "vip".into());

        let mut reparsed = RankStore::default();
        reparsed.parse_ranks_toml(&store.to_toml());
        reparsed.parse_assignments(&store.serialize_assignments());

        assert_eq!(reparsed.default_rank, "default");
        assert_eq!(reparsed.prefix_separator, " ");
        let got = reparsed.resolve_player("", "BlueZek").expect("vip rank");
        assert_eq!(got.name, "vip");
        assert_eq!(got.prefix, "&#F2C94C[VIP]");
        assert_eq!(got.priority, 10);
        assert_eq!(got.max_homes, Some(8));
        assert_eq!(got.cooldown_override("rtp"), Some(15));
        assert_eq!(got.warmup_secs, Some(1));
        assert_eq!(got.check_permission("nxessentials:fly"), Some(true));
        assert_eq!(got.check_permission("nxskills:mining"), Some(true));
        assert_eq!(got.check_permission("nxessentials:god"), Some(false));
        assert_eq!(got.check_permission("nxessentials:heal"), None);
    }

    #[test]
    fn deny_overrides_wildcard_allow_and_reset_clears_option() {
        let mut rank = RankDef::empty("mod");
        rank.add_allow_perm("nxessentials:*").unwrap();
        rank.add_deny_perm("nxessentials:reload").unwrap();
        assert_eq!(rank.check_permission("nxessentials:fly"), Some(true));
        assert_eq!(rank.check_permission("nxessentials:reload"), Some(false));

        let (_, removed) = rank.remove_perm("nxessentials:reload").unwrap();
        assert!(removed);
        assert_eq!(rank.check_permission("nxessentials:reload"), Some(true));

        rank.set_option("rtp_cooldown", "30").unwrap();
        assert_eq!(rank.rtp_cooldown_secs, Some(30));
        rank.set_option("rtp_cooldown", "default").unwrap();
        assert_eq!(rank.rtp_cooldown_secs, None);
    }

    #[test]
    fn missing_assigned_rank_falls_back_to_default() {
        let mut store = RankStore::default();
        store.assignments.insert("alice".into(), "deleted_rank".into());
        assert_eq!(store.assigned_rank_name("", "alice"), None);
        assert_eq!(store.resolve_player("", "alice").map(|r| r.name.as_str()), Some("default"));
    }

    #[test]
    fn typoed_default_rank_never_promotes_admin_and_wildcard_boundaries() {
        let mut store = RankStore::default();
        let warnings = store.parse_ranks_toml_checked(
            "[general]\n\
             default_rank = \"typo\"\n\
             [ranks.admin]\n\
             priority = 100\n\
             permissions = [\"*\"]\n",
        );
        assert!(!warnings.is_empty());
        assert_eq!(store.default_rank, "default");
        assert!(store.ranks["default"].permissions.is_empty());
        assert_eq!(store.resolve_player("", "newbie").unwrap().check_permission("nxessentials:fly"), None);

        assert!(wildcard_matches("*", "anything"));
        assert!(wildcard_matches("nxessentials:*", "NXESSENTIALS:FLY"));
        assert!(wildcard_matches("nxessentials:kit.*", "nxessentials:kit.starter"));
        assert!(!wildcard_matches("nxessentials:kit*", "nxessentials:kit.admin"));
        assert!(!wildcard_matches("kit*", "kit.admin"));
    }

    #[test]
    fn assignment_uuid_migration_set_and_clear() {
        let uid = "26d7e723e3fa32bc8443fa158ebad012";
        let other = "eeaf5b3db09e3d7ba29dd7b432b6dbf0";
        let mut store = RankStore::default();
        store.ranks.insert("vip".into(), RankDef::empty("vip"));
        store.parse_assignments("bluezek\tvip\n");
        assert!(store.migrate_assignment(uid, "BlueZek"));
        assert!(!store.assignments.contains_key("bluezek"));
        assert_eq!(store.assigned_rank_name(uid, "RenamedZek"), Some("vip"));
        assert_eq!(store.assigned_rank_name(other, "BlueZek"), None);

        let mut reparsed = RankStore::default();
        reparsed.ranks.insert("vip".into(), RankDef::empty("vip"));
        reparsed.parse_assignments(&store.serialize_assignments());
        assert_eq!(reparsed.assigned_rank_name(uid, "RenamedZek"), Some("vip"));
        assert!(reparsed.clear_assignment(uid, "RenamedZek"));
        assert_eq!(reparsed.assigned_rank_name(uid, "RenamedZek"), None);
    }
}
