use std::fs;
use std::path::Path;

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

impl Lang {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Id => "id",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match strip_quotes(raw).to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Self::En),
            "id" | "indonesian" => Some(Self::Id),
            _ => None,
        }
    }
}

pub const fn tr<'a>(lang: Lang, en: &'a str, id: &'a str) -> &'a str {
    match lang {
        Lang::En => en,
        Lang::Id => id,
    }
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        unescape_toml_string(&trimmed[1..trimmed.len() - 1])
    } else {
        trimmed.to_string()
    }
}

fn unescape_toml_string(raw: &str) -> String {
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

fn escape_toml_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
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

#[derive(Debug, Clone)]
pub struct EssentialsConfig {
    pub config_version: u32,
    pub lang: Lang,
    pub prefix: String,
    pub sounds_enabled: bool,
    pub warmup_secs: u64,
    pub cancel_on_move: bool,
    pub cancel_on_damage: bool,
    pub home_cooldown_secs: u64,
    pub spawn_cooldown_secs: u64,
    pub warp_cooldown_secs: u64,
    pub back_cooldown_secs: u64,
    pub tpa_cooldown_secs: u64,
    pub tpa_expire_secs: u64,
    pub default_max_homes: usize,
    pub vip_max_homes: usize,
    pub rtp_enabled: bool,
    pub rtp_min_radius: i32,
    pub rtp_max_radius: i32,
    pub rtp_max_attempts: u32,
    pub rtp_cooldown_secs: u64,
    pub rtp_world: String,
    pub rtp_avoid_oceans: bool,
    pub rtp_avoid_rivers: bool,
    pub rtp_respect_world_border: bool,
    pub rtp_center_spawn: bool,
    pub afk_enabled: bool,
    pub afk_auto_secs: u64,
    pub afk_broadcast: bool,
    pub allow_nick_colors: bool,
    pub max_nick_len: usize,
    pub rules: Vec<String>,
    pub heal_cooldown_secs: u64,
    pub feed_cooldown_secs: u64,
    pub near_default_radius: u32,
    pub near_max_radius: u32,
    pub spawn_on_first_join: bool,
    pub spawn_on_respawn_without_bed: bool,
}

impl Default for EssentialsConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            lang: Lang::En,
            prefix: "[Ess]".into(),
            sounds_enabled: true,
            warmup_secs: 3,
            cancel_on_move: true,
            cancel_on_damage: true,
            home_cooldown_secs: 3,
            spawn_cooldown_secs: 3,
            warp_cooldown_secs: 3,
            back_cooldown_secs: 5,
            tpa_cooldown_secs: 5,
            tpa_expire_secs: 60,
            default_max_homes: 3,
            vip_max_homes: 10,
            rtp_enabled: true,
            rtp_min_radius: 200,
            rtp_max_radius: 2500,
            rtp_max_attempts: 24,
            rtp_cooldown_secs: 60,
            rtp_world: "world".into(),
            rtp_avoid_oceans: true,
            rtp_avoid_rivers: true,
            rtp_respect_world_border: true,
            rtp_center_spawn: true,
            afk_enabled: true,
            afk_auto_secs: 300,
            afk_broadcast: true,
            allow_nick_colors: true,
            max_nick_len: 24,
            rules: vec![
                "1. Be respectful to all players.".into(),
                "2. No griefing, stealing, or uninvited PvP.".into(),
                "3. No x-ray, hacks, or dupe exploits.".into(),
                "4. Keep chat friendly and avoid spam.".into(),
            ],
            heal_cooldown_secs: 0,
            feed_cooldown_secs: 0,
            near_default_radius: 100,
            near_max_radius: 500,
            spawn_on_first_join: false,
            spawn_on_respawn_without_bed: false,
        }
    }
}

impl EssentialsConfig {
    pub fn to_toml(&self) -> String {
        let rules = self
            .rules
            .iter()
            .map(|r| format!("\"{}\"", escape_toml_string(r)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "# NXEssentials configuration by JustSEMI (requires NXCore)\n\
             # Run /nxessentials admin reload after editing this file.\n\
             \n\
             [general]\n\
             config_version = {}\n\
             # Language: \"en\" (English, default) or \"id\" (Indonesian)\n\
             lang = \"{}\"\n\
             prefix = \"{}\"\n\
             sounds_enabled = {}\n\
             \n\
             [teleport]\n\
             # Seconds players must stand still before teleporting (0 = instant)\n\
             warmup_secs = {}\n\
             cancel_on_move = {}\n\
             cancel_on_damage = {}\n\
             home_cooldown_secs = {}\n\
             spawn_cooldown_secs = {}\n\
             warp_cooldown_secs = {}\n\
             back_cooldown_secs = {}\n\
             tpa_cooldown_secs = {}\n\
             tpa_expire_secs = {}\n\
             default_max_homes = {}\n\
             vip_max_homes = {}\n\
             \n\
             [rtp]\n\
             enabled = {}\n\
             min_radius = {}\n\
             max_radius = {}\n\
             max_attempts = {}\n\
             cooldown_secs = {}\n\
             # World name used when running /rtp\n\
             world = \"{}\"\n\
             avoid_oceans = {}\n\
             avoid_rivers = {}\n\
             respect_world_border = {}\n\
             # true = sample around world spawn, false = around (0, 0)\n\
             center_spawn = {}\n\
             \n\
             [afk]\n\
             enabled = {}\n\
             # Seconds of inactivity before automatic AFK (0 = manual /afk only)\n\
             auto_afk_secs = {}\n\
             broadcast = {}\n\
             \n\
             [chat]\n\
             allow_nick_colors = {}\n\
             max_nick_len = {}\n\
             rules = [{}]\n\
             \n\
             [utilities]\n\
             heal_cooldown_secs = {}\n\
             feed_cooldown_secs = {}\n\
             near_default_radius = {}\n\
             near_max_radius = {}\n\
             spawn_on_first_join = {}\n\
             spawn_on_respawn_without_bed = {}\n",
            self.config_version,
            self.lang.as_str(),
            escape_toml_string(&self.prefix),
            self.sounds_enabled,
            self.warmup_secs,
            self.cancel_on_move,
            self.cancel_on_damage,
            self.home_cooldown_secs,
            self.spawn_cooldown_secs,
            self.warp_cooldown_secs,
            self.back_cooldown_secs,
            self.tpa_cooldown_secs,
            self.tpa_expire_secs,
            self.default_max_homes,
            self.vip_max_homes,
            self.rtp_enabled,
            self.rtp_min_radius,
            self.rtp_max_radius,
            self.rtp_max_attempts,
            self.rtp_cooldown_secs,
            escape_toml_string(&self.rtp_world),
            self.rtp_avoid_oceans,
            self.rtp_avoid_rivers,
            self.rtp_respect_world_border,
            self.rtp_center_spawn,
            self.afk_enabled,
            self.afk_auto_secs,
            self.afk_broadcast,
            self.allow_nick_colors,
            self.max_nick_len,
            rules,
            self.heal_cooldown_secs,
            self.feed_cooldown_secs,
            self.near_default_radius,
            self.near_max_radius,
            self.spawn_on_first_join,
            self.spawn_on_respawn_without_bed,
        )
    }

    pub fn parse_into(&mut self, text: &str) {
        let mut section = String::new();
        for raw_line in text.lines() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = raw_val.trim();
            match (section.as_str(), key) {
                ("general", "config_version") => {
                    if let Ok(v) = val.parse::<u32>() {
                        self.config_version = v;
                    }
                }
                ("general", "lang") => {
                    if let Some(l) = Lang::parse(val) {
                        self.lang = l;
                    }
                }
                ("general", "prefix") => {
                    self.prefix = strip_quotes(val);
                }
                ("general", "sounds_enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.sounds_enabled = v;
                    }
                }
                ("teleport", "warmup_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.warmup_secs = v.min(30);
                    }
                }
                ("teleport", "cancel_on_move") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.cancel_on_move = v;
                    }
                }
                ("teleport", "cancel_on_damage") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.cancel_on_damage = v;
                    }
                }
                ("teleport", "home_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.home_cooldown_secs = v.min(3600);
                    }
                }
                ("teleport", "spawn_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.spawn_cooldown_secs = v.min(3600);
                    }
                }
                ("teleport", "warp_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.warp_cooldown_secs = v.min(3600);
                    }
                }
                ("teleport", "back_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.back_cooldown_secs = v.min(3600);
                    }
                }
                ("teleport", "tpa_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.tpa_cooldown_secs = v.min(3600);
                    }
                }
                ("teleport", "tpa_expire_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.tpa_expire_secs = v.clamp(10, 600);
                    }
                }
                ("teleport", "default_max_homes") => {
                    if let Ok(v) = val.parse::<usize>() {
                        self.default_max_homes = v.clamp(1, 100);
                    }
                }
                ("teleport", "vip_max_homes") => {
                    if let Ok(v) = val.parse::<usize>() {
                        self.vip_max_homes = v.clamp(1, 200);
                    }
                }
                ("rtp", "enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_enabled = v;
                    }
                }
                ("rtp", "min_radius") => {
                    if let Ok(v) = val.parse::<i32>() {
                        self.rtp_min_radius = v.clamp(0, 100_000);
                    }
                }
                ("rtp", "max_radius") => {
                    if let Ok(v) = val.parse::<i32>() {
                        self.rtp_max_radius = v.clamp(16, 200_000);
                    }
                }
                ("rtp", "max_attempts") => {
                    if let Ok(v) = val.parse::<u32>() {
                        self.rtp_max_attempts = v.clamp(1, 100);
                    }
                }
                ("rtp", "cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.rtp_cooldown_secs = v.min(86_400);
                    }
                }
                ("rtp", "world") => {
                    let w = strip_quotes(val);
                    if !w.is_empty() {
                        self.rtp_world = w;
                    }
                }
                ("rtp", "avoid_oceans") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_avoid_oceans = v;
                    }
                }
                ("rtp", "avoid_rivers") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_avoid_rivers = v;
                    }
                }
                ("rtp", "respect_world_border") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_respect_world_border = v;
                    }
                }
                ("rtp", "center_spawn") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_center_spawn = v;
                    }
                }
                ("afk", "enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.afk_enabled = v;
                    }
                }
                ("afk", "auto_afk_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.afk_auto_secs = v.min(86_400);
                    }
                }
                ("afk", "broadcast") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.afk_broadcast = v;
                    }
                }
                ("chat", "allow_nick_colors") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.allow_nick_colors = v;
                    }
                }
                ("chat", "max_nick_len") => {
                    if let Ok(v) = val.parse::<usize>() {
                        self.max_nick_len = v.clamp(3, 48);
                    }
                }
                ("chat", "rules") => {
                    let parsed = parse_string_array(val);
                    if !parsed.is_empty() {
                        self.rules = parsed;
                    }
                }
                ("utilities", "heal_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.heal_cooldown_secs = v.min(3600);
                    }
                }
                ("utilities", "feed_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.feed_cooldown_secs = v.min(3600);
                    }
                }
                ("utilities", "near_default_radius") => {
                    if let Ok(v) = val.parse::<u32>() {
                        self.near_default_radius = v.clamp(10, 1000);
                    }
                }
                ("utilities", "near_max_radius") => {
                    if let Ok(v) = val.parse::<u32>() {
                        self.near_max_radius = v.clamp(10, 2000);
                    }
                }
                ("utilities", "spawn_on_first_join") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.spawn_on_first_join = v;
                    }
                }
                ("utilities", "spawn_on_respawn_without_bed") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.spawn_on_respawn_without_bed = v;
                    }
                }
                _ => {}
            }
        }
        if self.rtp_max_radius < self.rtp_min_radius.saturating_add(16) {
            self.rtp_max_radius = self.rtp_min_radius.saturating_add(16);
        }
        if self.vip_max_homes < self.default_max_homes {
            self.vip_max_homes = self.default_max_homes;
        }
        if self.near_max_radius < self.near_default_radius {
            self.near_max_radius = self.near_default_radius;
        }
    }
}

pub fn load_or_create_config(data_dir: &Path) -> Result<EssentialsConfig, String> {
    if !data_dir.as_os_str().is_empty()
        && !data_dir.exists()
        && let Err(err) = fs::create_dir_all(data_dir)
    {
        return Err(format!("failed to create data folder: {err}"));
    }
    let path = data_dir.join("config.toml");
    let mut cfg = EssentialsConfig::default();
    if path.exists() {
        let content = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read config.toml: {err}"))?;
        cfg.parse_into(&content);
    } else {
        fs::write(&path, cfg.to_toml())
            .map_err(|err| format!("failed to write config.toml: {err}"))?;
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn essentials_config_roundtrip_and_clamps() {
        let mut cfg = EssentialsConfig::default();
        cfg.parse_into(
            "[general]\n\
             lang = \"id\"\n\
             [teleport]\n\
             warmup_secs = 99\n\
             default_max_homes = 5\n\
             vip_max_homes = 2\n\
             [rtp]\n\
             min_radius = 1000\n\
             max_radius = 500\n\
             world = \"world_smp\"\n\
             [chat]\n\
             rules = [\"1. Be kind, no drama.\", \"2. Quote \\\"test\\\" ok.\"]\n",
        );
        assert_eq!(cfg.lang, Lang::Id);
        assert_eq!(cfg.warmup_secs, 30);
        assert_eq!(cfg.default_max_homes, 5);
        assert_eq!(cfg.vip_max_homes, 5);
        assert_eq!(cfg.rtp_min_radius, 1000);
        assert_eq!(cfg.rtp_max_radius, 1016);
        assert_eq!(cfg.rtp_world, "world_smp");
        assert_eq!(
            cfg.rules,
            vec!["1. Be kind, no drama.", "2. Quote \"test\" ok."]
        );

        let mut reparsed = EssentialsConfig::default();
        reparsed.parse_into(&cfg.to_toml());
        assert_eq!(reparsed.lang, Lang::Id);
        assert_eq!(reparsed.warmup_secs, 30);
        assert_eq!(reparsed.rtp_world, "world_smp");
        assert_eq!(reparsed.rules, cfg.rules);
    }
}
