use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONFIG_VERSION: u32 = 13;
pub const PERM_NAMESPACE: &str = "nxessentials";
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write(target: &Path, body: &str) -> Result<(), String> {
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
        .unwrap_or("file");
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermRule {
    Allow,
    Deny,
    Op(u8),
}

impl PermRule {
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = strip_quotes(raw).trim().to_ascii_lowercase();
        match lower.as_str() {
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => {
                let lvl = lower.strip_prefix("op:")?.trim().parse::<u8>().ok()?;
                if lvl <= 4 {
                    Some(Self::Op(lvl))
                } else {
                    None
                }
            }
        }
    }

    pub const fn as_toml(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Op(0) => "op:0",
            Self::Op(1) => "op:1",
            Self::Op(2) => "op:2",
            Self::Op(3) => "op:3",
            Self::Op(_) => "op:4",
        }
    }

    // Denies and rules stricter than the parent are excluded so parent grants never override them.
    pub const fn covered_by(self, parent: Self) -> bool {
        match (parent, self) {
            (_, Self::Deny) | (Self::Deny, _) => false,
            (Self::Allow, Self::Allow) => true,
            (Self::Allow, Self::Op(_)) => false,
            (Self::Op(_), Self::Allow) => true,
            (Self::Op(parent_lvl), Self::Op(child_lvl)) => parent_lvl >= child_lvl,
        }
    }
}

pub struct PermSpec {
    pub key: &'static str,
    pub default: PermRule,
    pub description: &'static str,
}

pub const PERM_SPECS: &[PermSpec] = &[
    PermSpec { key: "help", default: PermRule::Op(2), description: "Use /nxessentials help and version" },
    PermSpec { key: "sethome", default: PermRule::Allow, description: "Use /sethome" },
    PermSpec { key: "home", default: PermRule::Allow, description: "Use /home" },
    PermSpec { key: "delhome", default: PermRule::Allow, description: "Use /delhome" },
    PermSpec { key: "homes", default: PermRule::Allow, description: "Use /homes" },
    PermSpec { key: "homes.vip", default: PermRule::Op(2), description: "Use expanded vip_max_homes limit" },
    PermSpec { key: "spawn", default: PermRule::Allow, description: "Use /spawn" },
    PermSpec { key: "setspawn", default: PermRule::Op(2), description: "Use /setspawn and /spawn set" },
    PermSpec { key: "hub", default: PermRule::Allow, description: "Use /hub and /lobby" },
    PermSpec { key: "sethub", default: PermRule::Op(2), description: "Use /sethub and /hub set" },
    PermSpec { key: "menu", default: PermRule::Allow, description: "Use /menu server navigation GUI" },
    PermSpec { key: "warp", default: PermRule::Allow, description: "Use /warp" },
    PermSpec { key: "warps", default: PermRule::Allow, description: "Use /warps" },
    PermSpec { key: "setwarp", default: PermRule::Op(2), description: "Use /setwarp and /warpset" },
    PermSpec { key: "delwarp", default: PermRule::Op(2), description: "Use /delwarp" },
    PermSpec { key: "rtp", default: PermRule::Allow, description: "Use /rtp" },
    PermSpec { key: "back", default: PermRule::Allow, description: "Use /back" },
    PermSpec { key: "tpa", default: PermRule::Allow, description: "Use /tpa" },
    PermSpec { key: "tpahere", default: PermRule::Allow, description: "Use /tpahere" },
    PermSpec { key: "tpaccept", default: PermRule::Allow, description: "Use /tpaccept" },
    PermSpec { key: "tpdeny", default: PermRule::Allow, description: "Use /tpdeny" },
    PermSpec { key: "tpcancel", default: PermRule::Allow, description: "Use /tpcancel" },
    PermSpec { key: "pm", default: PermRule::Allow, description: "Use /pm" },
    PermSpec { key: "reply", default: PermRule::Allow, description: "Use /r and /reply" },
    PermSpec { key: "afk", default: PermRule::Allow, description: "Use /afk" },
    PermSpec { key: "ping", default: PermRule::Allow, description: "Use /ping" },
    PermSpec { key: "ping.others", default: PermRule::Allow, description: "Check another player's ping" },
    PermSpec { key: "seen", default: PermRule::Allow, description: "Use /seen" },
    PermSpec { key: "near", default: PermRule::Allow, description: "Use /near" },
    PermSpec { key: "rules", default: PermRule::Allow, description: "Use /rules" },
    PermSpec { key: "discord", default: PermRule::Allow, description: "Use /discord" },
    PermSpec { key: "store", default: PermRule::Allow, description: "Use /store" },
    PermSpec { key: "info", default: PermRule::Allow, description: "Use /info and /serverinfo" },
    PermSpec { key: "enderchest", default: PermRule::Allow, description: "Use /enderchest and /ec" },
    PermSpec { key: "trash", default: PermRule::Allow, description: "Use /trash and /disposal" },
    PermSpec { key: "hat", default: PermRule::Allow, description: "Use /hat" },
    PermSpec { key: "heal", default: PermRule::Op(2), description: "Use /heal" },
    PermSpec { key: "heal.others", default: PermRule::Op(2), description: "Use /heal <player>" },
    PermSpec { key: "feed", default: PermRule::Op(2), description: "Use /feed" },
    PermSpec { key: "feed.others", default: PermRule::Op(2), description: "Use /feed <player>" },
    PermSpec { key: "fly", default: PermRule::Op(2), description: "Use /fly" },
    PermSpec { key: "fly.others", default: PermRule::Op(2), description: "Use /fly <player>" },
    PermSpec { key: "god", default: PermRule::Op(2), description: "Use /god" },
    PermSpec { key: "god.others", default: PermRule::Op(2), description: "Use /god <player>" },
    PermSpec { key: "speed", default: PermRule::Op(2), description: "Use /speed" },
    PermSpec { key: "repair", default: PermRule::Op(2), description: "Use /repair" },
    PermSpec { key: "nick", default: PermRule::Op(2), description: "Use /nick" },
    PermSpec { key: "gamemode.survival", default: PermRule::Op(2), description: "Use /gms" },
    PermSpec { key: "gamemode.creative", default: PermRule::Op(2), description: "Use /gmc" },
    PermSpec { key: "gamemode.adventure", default: PermRule::Op(2), description: "Use /gma" },
    PermSpec { key: "gamemode.spectator", default: PermRule::Op(2), description: "Use /gmsp" },
    PermSpec { key: "gamemode.others", default: PermRule::Op(2), description: "Change another player's gamemode" },
    PermSpec { key: "bypass", default: PermRule::Op(2), description: "Bypass teleport warmups and command cooldowns" },
    PermSpec { key: "balance", default: PermRule::Allow, description: "Use /balance" },
    PermSpec { key: "balance.others", default: PermRule::Allow, description: "Check another player's balance" },
    PermSpec { key: "pay", default: PermRule::Allow, description: "Send money with /pay" },
    PermSpec { key: "baltop", default: PermRule::Allow, description: "View richest players with /baltop" },
    PermSpec { key: "eco", default: PermRule::Op(2), description: "Manage player balances with /eco and /balance add|give|take|remove|set|reset" },
    PermSpec { key: "claim", default: PermRule::Allow, description: "Claim land with golden shovel and manage /claim" },
    PermSpec { key: "claim.blocks.others", default: PermRule::Op(2), description: "View another player's claim blocks" },
    PermSpec { key: "claim.admin", default: PermRule::Op(2), description: "Manage claim blocks, delete claims, and bypass protection" },
    PermSpec { key: "kit", default: PermRule::Allow, description: "Use /kit and /kits to claim configured kits" },
    PermSpec { key: "kit.admin", default: PermRule::Op(2), description: "Give or reset kits for other players" },
    PermSpec { key: "rank", default: PermRule::Op(2), description: "Manage ranks, prefixes, permissions, and per-rank limits" },
    PermSpec { key: "reload", default: PermRule::Op(2), description: "Use /nxessentials reload" },
    PermSpec { key: "admin", default: PermRule::Op(2), description: "Parent node for non-denied nodes at or below this level" },
];

pub fn perm_node(key: &str) -> String {
    if key == "admin"
        || key == "bypass"
        || key == "homes.vip"
        || key.starts_with("warp.")
        || key.starts_with("command.")
    {
        format!("{PERM_NAMESPACE}:{key}")
    } else {
        format!("{PERM_NAMESPACE}:command.{key}")
    }
}

pub fn default_permissions() -> HashMap<String, PermRule> {
    PERM_SPECS
        .iter()
        .map(|spec| (spec.key.to_string(), spec.default))
        .collect()
}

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
    pub tp_animation_enabled: bool,
    pub tp_animation_rtp: bool,
    pub tp_animation_tpa: bool,
    pub tp_animation_color: String,
    pub tp_animation_accent_color: String,
    pub tp_animation_radius: f64,
    pub tp_animation_bypass_secs: u64,
    pub home_cooldown_secs: u64,
    pub spawn_cooldown_secs: u64,
    pub hub_cooldown_secs: u64,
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
    pub rtp_flat_radius: i32,
    pub rtp_flat_max_delta: i32,
    pub rtp_prefer_loaded_chunks: bool,
    pub rtp_loaded_chunks_only: bool,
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
    pub economy_enabled: bool,
    pub currency_symbol: String,
    pub currency_name: String,
    pub starting_balance: i64,
    pub min_pay: i64,
    pub max_balance: i64,
    pub claims_enabled: bool,
    pub default_claim_blocks: u64,
    pub max_claims_per_player: usize,
    pub min_claim_size: u64,
    pub claim_item: String,
    pub inspect_item: String,
    pub protect_explosions: bool,
    pub pvp_in_claims: bool,
    pub max_bonus_blocks: u64,
    pub marker_corner_block: String,
    pub marker_edge_block: String,
    pub marker_duration_secs: u64,
    pub gui_enabled: bool,
    pub kits_gui: bool,
    pub warps_gui: bool,
    pub homes_gui: bool,
    pub claims_gui: bool,
    pub baltop_gui: bool,
    pub gui_border_item: String,
    pub gui_accent_item: String,
    pub kits_gui_title: String,
    pub warps_gui_title: String,
    pub homes_gui_title: String,
    pub claims_gui_title: String,
    pub baltop_gui_title: String,
    pub server_name: String,
    pub server_ip: String,
    pub server_version: String,
    pub discord_url: String,
    pub store_url: String,
    pub info_lines: Vec<String>,
    pub permissions: HashMap<String, PermRule>,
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
            tp_animation_enabled: true,
            tp_animation_rtp: true,
            tp_animation_tpa: true,
            tp_animation_color: "#B784F7".into(),
            tp_animation_accent_color: "#FFFFFF".into(),
            tp_animation_radius: 2.2,
            tp_animation_bypass_secs: 3,
            home_cooldown_secs: 3,
            spawn_cooldown_secs: 3,
            hub_cooldown_secs: 3,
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
            rtp_flat_radius: 3,
            rtp_flat_max_delta: 1,
            rtp_prefer_loaded_chunks: true,
            rtp_loaded_chunks_only: false,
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
            economy_enabled: true,
            currency_symbol: "$".into(),
            currency_name: "Coins".into(),
            starting_balance: 0,
            min_pay: 1,
            max_balance: 1_000_000_000_000,
            claims_enabled: true,
            default_claim_blocks: 1000,
            max_claims_per_player: 10,
            min_claim_size: 3,
            claim_item: "minecraft:golden_shovel".into(),
            inspect_item: "minecraft:stick".into(),
            protect_explosions: true,
            pvp_in_claims: true,
            max_bonus_blocks: 1_000_000,
            marker_corner_block: "minecraft:glowstone".into(),
            marker_edge_block: "minecraft:gold_block".into(),
            marker_duration_secs: 15,
            gui_enabled: true,
            kits_gui: true,
            warps_gui: true,
            homes_gui: true,
            claims_gui: true,
            baltop_gui: true,
            gui_border_item: "minecraft:purple_stained_glass_pane".into(),
            gui_accent_item: "minecraft:magenta_stained_glass_pane".into(),
            kits_gui_title: "<gradient:#FFFFFF:#B784F7>Kits</gradient>".into(),
            warps_gui_title: "<gradient:#FFFFFF:#B784F7>Warps</gradient>".into(),
            homes_gui_title: "<gradient:#FFFFFF:#B784F7>Homes</gradient>".into(),
            claims_gui_title: "<gradient:#FFFFFF:#B784F7>Claims</gradient>".into(),
            baltop_gui_title: "<gradient:#FFFFFF:#B784F7>Top Balances</gradient>".into(),
            server_name: "My Server".into(),
            server_ip: "play.example.com".into(),
            server_version: "Java 26.4.1 | Bedrock 1.26.70".into(),
            discord_url: String::new(),
            store_url: String::new(),
            info_lines: vec![
                "Survival SMP with Land Claims, Economy, Quests, Skills, and Trading.".into(),
            ],
            permissions: default_permissions(),
        }
    }
}

const CONFIG_HEADER: &str = r#"#  _   ___  _______                     _   _       _
# | \ | \ \/ / ____|___ ___  ___ _ __  | |_(_) __ _| |___
# |  \| |\  /|  _| / __/ __|/ _ \ '_ \ | __| |/ _` | / __|
# | |\  |/  \| |___\__ \__ \  __/ | | || |_| | (_| | \__ \
# |_| \_/_/\_\_____|___/___/\___|_| |_| \__|_|\__,_|_|___/
#
# Essential SMP commands, per-command permissions, and ranks (requires NXCore)
# Author: JustSEMI
# Reload: /nxe reload (changes in [permissions] apply after restart)
"#;

impl EssentialsConfig {
    pub fn perm_rule(&self, key: &str) -> PermRule {
        if let Some(rule) = self.permissions.get(key) {
            return *rule;
        }
        PERM_SPECS
            .iter()
            .find(|spec| spec.key == key)
            .map(|spec| spec.default)
            .unwrap_or(PermRule::Deny)
    }

    pub fn admin_children(&self) -> Vec<&'static str> {
        let admin_rule = self.perm_rule("admin");
        PERM_SPECS
            .iter()
            .filter(|spec| spec.key != "admin" && self.perm_rule(spec.key).covered_by(admin_rule))
            .map(|spec| spec.key)
            .collect()
    }

    pub fn permissions_changed(&self, previous: &HashMap<String, PermRule>) -> bool {
        PERM_SPECS.iter().any(|spec| {
            let old = previous.get(spec.key).copied().unwrap_or(spec.default);
            self.perm_rule(spec.key) != old
        })
    }

    pub fn to_toml(&self) -> String {
        let rules = self
            .rules
            .iter()
            .map(|r| format!("\"{}\"", escape_toml_string(r)))
            .collect::<Vec<_>>()
            .join(", ");
        let info_lines = self
            .info_lines
            .iter()
            .map(|r| format!("\"{}\"", escape_toml_string(r)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut perm_lines = String::new();
        for spec in PERM_SPECS {
            perm_lines.push_str(&format!(
                "\"{}\" = \"{}\"\n",
                spec.key,
                self.perm_rule(spec.key).as_toml()
            ));
        }
        format!(
            "{CONFIG_HEADER}\n\
             [general]\n\
             config_version = {}\n\
             # Output language: \"en\" or \"id\" (default: \"en\")\n\
             lang = \"{}\"\n\
             # Prefix shown before chat messages (supports &, &#RRGGBB, <gradient:#A:#B>, <rainbow>)\n\
             prefix = \"{}\"\n\
             # Play UI confirmation and warning sounds\n\
             sounds_enabled = {}\n\
             \n\
             [teleport]\n\
             # Seconds players must stand still before teleporting (0 = instant, max 30)\n\
             warmup_secs = {}\n\
             cancel_on_move = {}\n\
             cancel_on_damage = {}\n\
             # Spell-circle cast animation shown under the player during warmup\n\
             tp_animation_enabled = {}\n\
             tp_animation_rtp = {}\n\
             tp_animation_tpa = {}\n\
             tp_animation_color = \"{}\"\n\
             tp_animation_accent_color = \"{}\"\n\
             tp_animation_radius = {}\n\
             # Seconds of cast animation for bypass/OP players (0 = instant)\n\
             tp_animation_bypass_secs = {}\n\
             # Cooldowns in seconds (0 disables)\n\
             home_cooldown_secs = {}\n\
             spawn_cooldown_secs = {}\n\
             hub_cooldown_secs = {}\n\
             warp_cooldown_secs = {}\n\
             back_cooldown_secs = {}\n\
             tpa_cooldown_secs = {}\n\
             # Seconds before pending TPA requests expire (10-600)\n\
             tpa_expire_secs = {}\n\
             # Default home limits (can be overridden per rank in ranks.toml)\n\
             default_max_homes = {}\n\
             vip_max_homes = {}\n\
             \n\
             [rtp]\n\
             enabled = {}\n\
             min_radius = {}\n\
             max_radius = {}\n\
             max_attempts = {}\n\
             cooldown_secs = {}\n\
             # Target world name for /rtp\n\
             world = \"{}\"\n\
             avoid_oceans = {}\n\
             avoid_rivers = {}\n\
             respect_world_border = {}\n\
             # true samples around world spawn; false samples around (0, 0)\n\
             center_spawn = {}\n\
             # Require flat surrounding ground around /rtp destination (0 disables flat check)\n\
             flat_radius = {}\n\
             flat_max_delta = {}\n\
             # Prefer chunks already loaded in server RAM before loading/generating new chunks\n\
             prefer_loaded_chunks = {}\n\
             # If true, /rtp never loads or generates unloaded chunks (may stay closer on solo servers)\n\
             loaded_chunks_only = {}\n\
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
             spawn_on_respawn_without_bed = {}\n\
             \n\
             [economy]\n\
             enabled = {}\n\
             # Prefix symbol shown before amounts (e.g. \"$\", \"Rp \", or \"\")\n\
             currency_symbol = \"{}\"\n\
             currency_name = \"{}\"\n\
             starting_balance = {}\n\
             min_pay = {}\n\
             max_balance = {}\n\
             \n\
             [claims]\n\
             enabled = {}\n\
             # Default claim block allowance per player (can be overridden per rank in ranks.toml)\n\
             default_claim_blocks = {}\n\
             max_claims_per_player = {}\n\
             min_claim_size = {}\n\
             claim_item = \"{}\"\n\
             inspect_item = \"{}\"\n\
             protect_explosions = {}\n\
             pvp_in_claims = {}\n\
             max_bonus_blocks = {}\n\
             # Temporary client-side marker blocks when selecting or inspecting claims\n\
             marker_corner_block = \"{}\"\n\
             marker_edge_block = \"{}\"\n\
             marker_duration_secs = {}\n\
             \n\
             [gui]\n\
             enabled = {}\n\
             kits = {}\n\
             warps = {}\n\
             homes = {}\n\
             claims = {}\n\
             baltop = {}\n\
             # Glass pane items used for menu borders\n\
             border_item = \"{}\"\n\
             accent_item = \"{}\"\n\
             # Titles support &, &#RRGGBB, <gradient:#A:#B>, and <rainbow>\n\
             kits_title = \"{}\"\n\
             warps_title = \"{}\"\n\
             homes_title = \"{}\"\n\
             claims_title = \"{}\"\n\
             baltop_title = \"{}\"\n\
             \n\
             [links]\n\
             # Shown in /info, /discord, and /store (leave URL empty to mark unconfigured)\n\
             server_name = \"{}\"\n\
             server_ip = \"{}\"\n\
             server_version = \"{}\"\n\
             discord_url = \"{}\"\n\
             store_url = \"{}\"\n\
             info_lines = [{}]\n\
             \n\
             [permissions]\n\
             # Default access per nxessentials:<node>: \"allow\", \"deny\", or \"op:0\"..\"op:4\"\n\
             # Changes in this section apply after restarting the server\n\
             {}",
            self.config_version,
            self.lang.as_str(),
            escape_toml_string(&self.prefix),
            self.sounds_enabled,
            self.warmup_secs,
            self.cancel_on_move,
            self.cancel_on_damage,
            self.tp_animation_enabled,
            self.tp_animation_rtp,
            self.tp_animation_tpa,
            escape_toml_string(&self.tp_animation_color),
            escape_toml_string(&self.tp_animation_accent_color),
            self.tp_animation_radius,
            self.tp_animation_bypass_secs,
            self.home_cooldown_secs,
            self.spawn_cooldown_secs,
            self.hub_cooldown_secs,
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
            self.rtp_flat_radius,
            self.rtp_flat_max_delta,
            self.rtp_prefer_loaded_chunks,
            self.rtp_loaded_chunks_only,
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
            self.economy_enabled,
            escape_toml_string(&self.currency_symbol),
            escape_toml_string(&self.currency_name),
            self.starting_balance,
            self.min_pay,
            self.max_balance,
            self.claims_enabled,
            self.default_claim_blocks,
            self.max_claims_per_player,
            self.min_claim_size,
            escape_toml_string(&self.claim_item),
            escape_toml_string(&self.inspect_item),
            self.protect_explosions,
            self.pvp_in_claims,
            self.max_bonus_blocks,
            escape_toml_string(&self.marker_corner_block),
            escape_toml_string(&self.marker_edge_block),
            self.marker_duration_secs,
            self.gui_enabled,
            self.kits_gui,
            self.warps_gui,
            self.homes_gui,
            self.claims_gui,
            self.baltop_gui,
            escape_toml_string(&self.gui_border_item),
            escape_toml_string(&self.gui_accent_item),
            escape_toml_string(&self.kits_gui_title),
            escape_toml_string(&self.warps_gui_title),
            escape_toml_string(&self.homes_gui_title),
            escape_toml_string(&self.claims_gui_title),
            escape_toml_string(&self.baltop_gui_title),
            escape_toml_string(&self.server_name),
            escape_toml_string(&self.server_ip),
            escape_toml_string(&self.server_version),
            escape_toml_string(&self.discord_url),
            escape_toml_string(&self.store_url),
            info_lines,
            perm_lines,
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
                ("teleport", "tp_animation_enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.tp_animation_enabled = v;
                    }
                }
                ("teleport", "tp_animation_rtp") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.tp_animation_rtp = v;
                    }
                }
                ("teleport", "tp_animation_tpa") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.tp_animation_tpa = v;
                    }
                }
                ("teleport", "tp_animation_color") => {
                    let s = strip_quotes(val);
                    let hex = s.trim().trim_start_matches('#');
                    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        self.tp_animation_color = format!("#{}", hex.to_ascii_uppercase());
                    }
                }
                ("teleport", "tp_animation_accent_color") => {
                    let s = strip_quotes(val);
                    let hex = s.trim().trim_start_matches('#');
                    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        self.tp_animation_accent_color = format!("#{}", hex.to_ascii_uppercase());
                    }
                }
                ("teleport", "tp_animation_radius") => {
                    if let Ok(v) = val.parse::<f64>()
                        && v.is_finite()
                    {
                        self.tp_animation_radius = v.clamp(1.2, 4.0);
                    }
                }
                ("teleport", "tp_animation_bypass_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.tp_animation_bypass_secs = v.min(10);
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
                ("teleport", "hub_cooldown_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.hub_cooldown_secs = v.min(3600);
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
                ("rtp", "flat_radius") => {
                    if let Ok(v) = val.parse::<i32>() {
                        self.rtp_flat_radius = v.clamp(0, 8);
                    }
                }
                ("rtp", "flat_max_delta") => {
                    if let Ok(v) = val.parse::<i32>() {
                        self.rtp_flat_max_delta = v.clamp(0, 4);
                    }
                }
                ("rtp", "prefer_loaded_chunks") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_prefer_loaded_chunks = v;
                    }
                }
                ("rtp", "loaded_chunks_only") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.rtp_loaded_chunks_only = v;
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
                ("economy", "enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.economy_enabled = v;
                    }
                }
                ("economy", "currency_symbol") => {
                    self.currency_symbol = strip_quotes(val);
                }
                ("economy", "currency_name") => {
                    let n = strip_quotes(val);
                    if !n.trim().is_empty() {
                        self.currency_name = n;
                    }
                }
                ("economy", "starting_balance") => {
                    if let Ok(v) = val.parse::<i64>() {
                        self.starting_balance = v.max(0);
                    }
                }
                ("economy", "min_pay") => {
                    if let Ok(v) = val.parse::<i64>() {
                        self.min_pay = v.max(1);
                    }
                }
                ("economy", "max_balance") => {
                    if let Ok(v) = val.parse::<i64>() {
                        self.max_balance = v.max(1);
                    }
                }
                ("claims", "enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.claims_enabled = v;
                    }
                }
                ("claims", "default_claim_blocks") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.default_claim_blocks = v.min(10_000_000);
                    }
                }
                ("claims", "max_claims_per_player") => {
                    if let Ok(v) = val.parse::<usize>() {
                        self.max_claims_per_player = v.clamp(1, 500);
                    }
                }
                ("claims", "min_claim_size") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.min_claim_size = v.clamp(1, 64);
                    }
                }
                ("claims", "claim_item") => {
                    let item = strip_quotes(val);
                    if !item.trim().is_empty() {
                        self.claim_item = item;
                    }
                }
                ("claims", "inspect_item") => {
                    let item = strip_quotes(val);
                    if !item.trim().is_empty() {
                        self.inspect_item = item;
                    }
                }
                ("claims", "protect_explosions") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.protect_explosions = v;
                    }
                }
                ("claims", "pvp_in_claims") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.pvp_in_claims = v;
                    }
                }
                ("claims", "max_bonus_blocks") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.max_bonus_blocks = v.clamp(100, 100_000_000);
                    }
                }
                ("claims", "marker_corner_block") => {
                    let b = strip_quotes(val);
                    if !b.trim().is_empty() {
                        self.marker_corner_block = b;
                    }
                }
                ("claims", "marker_edge_block") => {
                    let b = strip_quotes(val);
                    if !b.trim().is_empty() {
                        self.marker_edge_block = b;
                    }
                }
                ("claims", "marker_duration_secs") => {
                    if let Ok(v) = val.parse::<u64>() {
                        self.marker_duration_secs = v.clamp(0, 120);
                    }
                }
                ("gui", "enabled") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.gui_enabled = v;
                    }
                }
                ("gui", "kits") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.kits_gui = v;
                    }
                }
                ("gui", "warps") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.warps_gui = v;
                    }
                }
                ("gui", "homes") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.homes_gui = v;
                    }
                }
                ("gui", "claims") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.claims_gui = v;
                    }
                }
                ("gui", "baltop") => {
                    if let Ok(v) = val.parse::<bool>() {
                        self.baltop_gui = v;
                    }
                }
                ("gui", "border_item") => {
                    let item = strip_quotes(val);
                    if !item.trim().is_empty() {
                        self.gui_border_item = item;
                    }
                }
                ("gui", "accent_item") => {
                    let item = strip_quotes(val);
                    if !item.trim().is_empty() {
                        self.gui_accent_item = item;
                    }
                }
                ("gui", "kits_title") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.kits_gui_title = t;
                    }
                }
                ("gui", "warps_title") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.warps_gui_title = t;
                    }
                }
                ("gui", "homes_title") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.homes_gui_title = t;
                    }
                }
                ("gui", "claims_title") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.claims_gui_title = t;
                    }
                }
                ("gui", "baltop_title") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.baltop_gui_title = t;
                    }
                }
                ("links", "server_name") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.server_name = t;
                    }
                }
                ("links", "server_ip") => {
                    let t = strip_quotes(val);
                    if !t.trim().is_empty() {
                        self.server_ip = t;
                    }
                }
                ("links", "server_version") => {
                    self.server_version = strip_quotes(val);
                }
                ("links", "discord_url") => {
                    self.discord_url = strip_quotes(val).trim().to_string();
                }
                ("links", "store_url") => {
                    self.store_url = strip_quotes(val).trim().to_string();
                }
                ("links", "info_lines") => {
                    let parsed = parse_string_array(val);
                    if !parsed.is_empty() {
                        self.info_lines = parsed;
                    }
                }
                ("permissions", _) => {
                    let perm_key = strip_quotes(key);
                    if PERM_SPECS.iter().any(|spec| spec.key == perm_key)
                        && let Some(rule) = PermRule::parse(val)
                    {
                        self.permissions.insert(perm_key, rule);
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
        self.max_balance = self.max_balance.max(1);
        self.starting_balance = self.starting_balance.clamp(0, self.max_balance);
        self.min_pay = self.min_pay.clamp(1, self.max_balance);
        self.max_bonus_blocks = self.max_bonus_blocks.clamp(100, 100_000_000);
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
        // Default missing config_version to 0 so older files migrate cleanly.
        cfg.config_version = 0;
        cfg.parse_into(&content);
        if cfg.config_version < CONFIG_VERSION {
            let backup = data_dir.join("config.toml.bak");
            atomic_write(&backup, &content)?;
            cfg.config_version = CONFIG_VERSION;
            atomic_write(&path, &cfg.to_toml())?;
        }
    } else {
        atomic_write(&path, &cfg.to_toml())?;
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

    #[test]
    fn permissions_parse_roundtrip_and_admin_children() {
        let mut cfg = EssentialsConfig::default();
        cfg.parse_into(
            "[permissions]\n\
             \"fly\" = \"allow\"\n\
             \"heal\" = \"op:3\"\n\
             \"repair\" = \"deny\"\n\
             \"gamemode.creative\" = \"op:4\"\n\
             \"homes.vip\" = \"allow\"\n\
             \"admin\" = \"op:2\"\n",
        );
        assert_eq!(cfg.perm_rule("fly"), PermRule::Allow);
        assert_eq!(cfg.perm_rule("heal"), PermRule::Op(3));
        assert_eq!(cfg.perm_rule("repair"), PermRule::Deny);
        assert_eq!(cfg.perm_rule("gamemode.creative"), PermRule::Op(4));
        assert_eq!(cfg.perm_rule("homes.vip"), PermRule::Allow);
        let children = cfg.admin_children();
        assert!(children.contains(&"fly"));
        assert!(children.contains(&"setspawn"));
        assert!(!children.contains(&"heal"));
        assert!(!children.contains(&"repair"));
        assert!(!children.contains(&"gamemode.creative"));
        assert!(!children.contains(&"admin"));

        let mut reparsed = EssentialsConfig::default();
        reparsed.parse_into(&cfg.to_toml());
        assert_eq!(reparsed.perm_rule("fly"), PermRule::Allow);
        assert_eq!(reparsed.perm_rule("heal"), PermRule::Op(3));
        assert_eq!(reparsed.perm_rule("repair"), PermRule::Deny);
        assert!(!reparsed.permissions_changed(&cfg.permissions));
    }

    #[test]
    fn clamps_economy_bonus_and_migrates_missing_version() {
        let mut cfg = EssentialsConfig::default();
        cfg.config_version = 0;
        cfg.parse_into(
            "[economy]\n\
             max_balance = 500\n\
             starting_balance = 9999\n\
             min_pay = 1000\n\
             [claims]\n\
             max_bonus_blocks = 999999999999\n",
        );
        assert_eq!(cfg.config_version, 0);
        assert_eq!(cfg.starting_balance, 500);
        assert_eq!(cfg.min_pay, 500);
        assert_eq!(cfg.max_bonus_blocks, 100_000_000);
        assert_eq!(cfg.perm_rule("hub"), PermRule::Allow);
        assert_eq!(cfg.perm_rule("sethub"), PermRule::Op(2));
    }

    #[test]
    fn tp_animation_config_roundtrip_and_clamps() {
        let mut cfg = EssentialsConfig::default();
        assert!(cfg.tp_animation_enabled);
        assert!(cfg.tp_animation_rtp);
        assert!(cfg.tp_animation_tpa);
        assert_eq!(cfg.tp_animation_color, "#B784F7");
        assert_eq!(cfg.tp_animation_accent_color, "#FFFFFF");
        assert_eq!(cfg.tp_animation_radius, 2.2);
        assert_eq!(cfg.tp_animation_bypass_secs, 3);
        cfg.parse_into(
            "[teleport]\n\
             tp_animation_enabled = true\n\
             tp_animation_rtp = true\n\
             tp_animation_tpa = false\n\
             tp_animation_color = \"#55ffff\"\n\
             tp_animation_accent_color = \"bad\"\n\
             tp_animation_radius = 9.0\n\
             tp_animation_bypass_secs = 25\n",
        );
        assert!(!cfg.tp_animation_tpa);
        assert_eq!(cfg.tp_animation_color, "#55FFFF");
        assert_eq!(cfg.tp_animation_accent_color, "#FFFFFF");
        assert_eq!(cfg.tp_animation_radius, 4.0);
        assert_eq!(cfg.tp_animation_bypass_secs, 10);

        let mut reparsed = EssentialsConfig::default();
        reparsed.parse_into(&cfg.to_toml());
        assert_eq!(reparsed.tp_animation_color, "#55FFFF");
        assert_eq!(reparsed.tp_animation_radius, 4.0);
        assert_eq!(reparsed.tp_animation_bypass_secs, 10);
        assert!(!reparsed.tp_animation_tpa);
        assert_eq!(cfg.rtp_flat_radius, 3);
        assert_eq!(cfg.rtp_flat_max_delta, 1);
        assert!(cfg.rtp_prefer_loaded_chunks);
        assert!(!cfg.rtp_loaded_chunks_only);
        cfg.parse_into("[rtp]\nprefer_loaded_chunks = false\nloaded_chunks_only = true\n");
        let mut rtp_reparsed = EssentialsConfig::default();
        rtp_reparsed.parse_into(&cfg.to_toml());
        assert!(!rtp_reparsed.rtp_prefer_loaded_chunks);
        assert!(rtp_reparsed.rtp_loaded_chunks_only);
    }
}
