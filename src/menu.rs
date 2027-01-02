use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BUTTONS: usize = 54;
const MAX_COMMAND_LEN: usize = 128;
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

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        if trimmed.starts_with('"') {
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('\\') => out.push('\\'),
                        Some('"') => out.push('"'),
                        Some(other) => {
                            out.push('\\');
                            out.push(other);
                        }
                        None => out.push('\\'),
                    }
                } else {
                    out.push(c);
                }
            }
            out
        } else {
            inner.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Vec::new();
    };
    let mut out = Vec::new();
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
        if in_double && ch == '\\' {
            cur.push(ch);
            escaped = true;
            continue;
        }
        match ch {
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(ch);
            }
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(ch);
            }
            ',' if !in_double && !in_single => {
                let item = strip_quotes(&cur);
                if !item.trim().is_empty() {
                    out.push(item);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let last = strip_quotes(&cur);
    if !last.trim().is_empty() {
        out.push(last);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    Command(String),
    OpenKits,
    OpenWarps,
    OpenHomes,
    OpenClaims,
    OpenBaltop,
    Close,
    None,
}

impl MenuAction {
    pub fn parse(raw: &str) -> Self {
        let trimmed = strip_quotes(raw).trim().to_string();
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "" | "none" => Self::None,
            "open_kits" | "kits" => Self::OpenKits,
            "open_warps" | "warps" => Self::OpenWarps,
            "open_homes" | "homes" => Self::OpenHomes,
            "open_claims" | "claims" => Self::OpenClaims,
            "open_baltop" | "baltop" => Self::OpenBaltop,
            "close" => Self::Close,
            _ => {
                let cmd_raw = trimmed
                    .strip_prefix("command:")
                    .or_else(|| trimmed.strip_prefix("player_command:"))
                    .unwrap_or(&trimmed);
                match clean_command(cmd_raw) {
                    Some(c) => Self::Command(c),
                    None => Self::None,
                }
            }
        }
    }
}

pub fn clean_command(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('/').trim();
    if trimmed.is_empty() || trimmed.len() > MAX_COMMAND_LEN {
        return None;
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(trimmed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuButton {
    pub id: String,
    pub slot: usize,
    pub icon: String,
    pub name: String,
    pub lore: Vec<String>,
    pub glint: bool,
    pub action: MenuAction,
    pub permission: String,
    pub requires_plugin: String,
    pub close_on_click: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuStyle {
    Dialog,
    Chest,
}

impl MenuStyle {
    pub fn parse(raw: &str) -> Self {
        match strip_quotes(raw).trim().to_ascii_lowercase().as_str() {
            "chest" | "gui" | "inventory" => Self::Chest,
            _ => Self::Dialog,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dialog => "dialog",
            Self::Chest => "chest",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MenuConfig {
    pub style: MenuStyle,
    pub columns: u32,
    pub button_width: u32,
    pub top_padding: u32,
    pub title: String,
    pub join_item_enabled: bool,
    pub join_item_slot: usize,
    pub join_item_material: String,
    pub join_item_name: String,
    pub join_item_lore: Vec<String>,
    pub buttons: Vec<MenuButton>,
}

impl Default for MenuConfig {
    fn default() -> Self {
        Self {
            style: MenuStyle::Dialog,
            columns: 2,
            button_width: 154,
            top_padding: 4,
            title: "&l<gradient:#FFFFFF:#B784F7>✦ Server Menu ✦</gradient>".to_string(),
            join_item_enabled: false,
            join_item_slot: 8,
            join_item_material: "minecraft:book".to_string(),
            join_item_name: "<gradient:#FFFFFF:#B784F7>Server Menu</gradient>".to_string(),
            join_item_lore: vec!["&7Right-click to open /menu".to_string()],
            buttons: default_buttons(),
        }
    }
}

pub fn default_buttons() -> Vec<MenuButton> {
    vec![
        MenuButton {
            id: "profile".into(),
            slot: 4,
            icon: "minecraft:nether_star".into(),
            name: "&l<gradient:#FFFFFF:#B784F7>{player}</gradient>".into(),
            lore: vec![
                "&7Rank &f{rank} &8• &a{balance} &8• &b{claim_blocks} Claims".into(),
            ],
            glint: true,
            action: MenuAction::None,
            permission: String::new(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "spawn".into(),
            slot: 11,
            icon: "minecraft:compass".into(),
            name: "&#B784F7✦ &fSpawn".into(),
            lore: vec!["&7Teleport to server spawn.".into(), "&#B784F7» &fClick to run /spawn".into()],
            glint: false,
            action: MenuAction::Command("spawn".into()),
            permission: "nxessentials:command.spawn".into(),
            requires_plugin: String::new(),
            close_on_click: true,
        },
        MenuButton {
            id: "hub".into(),
            slot: 13,
            icon: "minecraft:ender_eye".into(),
            name: "&#D4B5FC◆ &fHub".into(),
            lore: vec!["&7Return to the server hub.".into(), "&#B784F7» &fClick to run /hub".into()],
            glint: false,
            action: MenuAction::Command("hub".into()),
            permission: "nxessentials:command.hub".into(),
            requires_plugin: String::new(),
            close_on_click: true,
        },
        MenuButton {
            id: "rtp".into(),
            slot: 15,
            icon: "minecraft:ender_pearl".into(),
            name: "&#8EC5FC» &fRandom TP".into(),
            lore: vec!["&7Teleport to a random safe spot.".into(), "&#B784F7» &fClick to run /rtp".into()],
            glint: false,
            action: MenuAction::Command("rtp".into()),
            permission: "nxessentials:command.rtp".into(),
            requires_plugin: String::new(),
            close_on_click: true,
        },
        MenuButton {
            id: "homes".into(),
            slot: 20,
            icon: "minecraft:red_bed".into(),
            name: "&#86E0A3▲ &fHomes".into(),
            lore: vec!["&7View and teleport to saved homes.".into(), "&#B784F7» &fClick to open".into()],
            glint: false,
            action: MenuAction::OpenHomes,
            permission: "nxessentials:command.homes".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "warps".into(),
            slot: 22,
            icon: "minecraft:amethyst_shard".into(),
            name: "&#C084FC● &fWarps".into(),
            lore: vec!["&7Browse server warps.".into(), "&#B784F7» &fClick to open".into()],
            glint: false,
            action: MenuAction::OpenWarps,
            permission: "nxessentials:command.warps".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "kits".into(),
            slot: 24,
            icon: "minecraft:chest".into(),
            name: "&#FDE047★ &fKits".into(),
            lore: vec!["&7Claim available kits.".into(), "&#B784F7» &fClick to open".into()],
            glint: false,
            action: MenuAction::OpenKits,
            permission: "nxessentials:command.kit".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "skills".into(),
            slot: 29,
            icon: "minecraft:emerald".into(),
            name: "&#86E0A3⚔ &fSkills".into(),
            lore: vec!["&7Open your survival skill tree.".into(), "&#B784F7» &fClick to run /sk".into()],
            glint: false,
            action: MenuAction::Command("sk".into()),
            permission: "nxskills:command.menu".into(),
            requires_plugin: "nxskills:".into(),
            close_on_click: false,
        },
        MenuButton {
            id: "quests".into(),
            slot: 31,
            icon: "minecraft:writable_book".into(),
            name: "&#F7D070✎ &fQuests".into(),
            lore: vec!["&7View daily and weekly quests.".into(), "&#B784F7» &fClick to run /quest".into()],
            glint: false,
            action: MenuAction::Command("quest".into()),
            permission: "nxquests:command.menu".into(),
            requires_plugin: "nxquests:".into(),
            close_on_click: false,
        },
        MenuButton {
            id: "trade".into(),
            slot: 33,
            icon: "minecraft:gold_ingot".into(),
            name: "&#F6A96B⇄ &fTrade".into(),
            lore: vec!["&7Show player trading commands.".into(), "&#B784F7» &fClick to run /trade help".into()],
            glint: false,
            action: MenuAction::Command("trade help".into()),
            permission: "nxtrade:command.help".into(),
            requires_plugin: "nxtrade:".into(),
            close_on_click: true,
        },
        MenuButton {
            id: "claims".into(),
            slot: 38,
            icon: "minecraft:golden_shovel".into(),
            name: "&#7DD3FC⛨ &fClaims".into(),
            lore: vec!["&7Inspect your land claims.".into(), "&#B784F7» &fClick to open".into()],
            glint: false,
            action: MenuAction::OpenClaims,
            permission: "nxessentials:command.claim".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "baltop".into(),
            slot: 40,
            icon: "minecraft:sunflower".into(),
            name: "&#86E0A3$ &fTop Balances".into(),
            lore: vec!["&7View the richest players.".into(), "&#B784F7» &fClick to open".into()],
            glint: false,
            action: MenuAction::OpenBaltop,
            permission: "nxessentials:command.baltop".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
        MenuButton {
            id: "enderchest".into(),
            slot: 42,
            icon: "minecraft:ender_chest".into(),
            name: "&#C4B5FD■ &fEnder Chest".into(),
            lore: vec!["&7Open your ender chest anywhere.".into(), "&#B784F7» &fClick to run /ec".into()],
            glint: false,
            action: MenuAction::Command("ec".into()),
            permission: "nxessentials:command.enderchest".into(),
            requires_plugin: String::new(),
            close_on_click: false,
        },
    ]
}

fn escape_str(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn dedup_button_ids(buttons: &mut [MenuButton]) {
    let mut used = std::collections::HashSet::with_capacity(buttons.len());
    for btn in buttons.iter_mut() {
        let base = if btn.id.trim().is_empty() {
            "btn".to_string()
        } else {
            btn.id.trim().to_ascii_lowercase()
        };
        if used.insert(base.clone()) {
            btn.id = base;
            continue;
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{base}_{n}");
            if used.insert(cand.clone()) {
                btn.id = cand;
                break;
            }
            n += 1;
        }
    }
}

pub fn expand_menu_placeholders(
    raw: &str,
    player_name: &str,
    rank: &str,
    balance: &str,
    claim_blocks: u64,
) -> String {
    raw.replace("{player}", player_name)
        .replace("{rank}", rank)
        .replace("{balance}", balance)
        .replace("{claim_blocks}", &claim_blocks.to_string())
}

impl MenuConfig {
    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::new();
        let mut parsed_buttons: Vec<MenuButton> = Vec::new();
        let mut current_btn: Option<MenuButton> = None;

        for raw_line in text.lines() {
            let line = strip_inline_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                if let Some(btn) = current_btn.take()
                    && parsed_buttons.len() < MAX_BUTTONS
                {
                    parsed_buttons.push(btn);
                }
                let sec_clean = sec.trim().to_ascii_lowercase();
                if let Some(id) = sec_clean.strip_prefix("buttons.") {
                    let clean_id = id.trim();
                    if !clean_id.is_empty() {
                        current_btn = Some(MenuButton {
                            id: clean_id.to_string(),
                            slot: 0,
                            icon: "minecraft:paper".into(),
                            name: clean_id.to_string(),
                            lore: Vec::new(),
                            glint: false,
                            action: MenuAction::None,
                            permission: String::new(),
                            requires_plugin: String::new(),
                            close_on_click: true,
                        });
                    }
                }
                section = sec_clean;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if let Some(btn) = current_btn.as_mut() {
                match key.as_str() {
                    "slot" => {
                        if let Ok(s) = val.parse::<usize>() {
                            btn.slot = s.min(53);
                        }
                    }
                    "icon" => btn.icon = strip_quotes(val),
                    "name" => btn.name = strip_quotes(val),
                    "lore" => btn.lore = parse_string_array(val),
                    "glint" => {
                        if let Ok(b) = val.parse::<bool>() {
                            btn.glint = b;
                        }
                    }
                    "action" => btn.action = MenuAction::parse(val),
                    "permission" => btn.permission = strip_quotes(val).trim().to_ascii_lowercase(),
                    "requires_plugin" => {
                        let lower = strip_quotes(val).trim().to_ascii_lowercase();
                        btn.requires_plugin = if !lower.is_empty() && !lower.ends_with(':') {
                            format!("{lower}:")
                        } else {
                            lower
                        };
                    }
                    "close_on_click" => {
                        if let Ok(b) = val.parse::<bool>() {
                            btn.close_on_click = b;
                        }
                    }
                    _ => {}
                }
                continue;
            }

            match section.as_str() {
                "general" | "" => match key.as_str() {
                    "style" => cfg.style = MenuStyle::parse(val),
                    "columns" => {
                        if let Ok(c) = val.parse::<u32>() {
                            cfg.columns = c.clamp(1, 4);
                        }
                    }
                    "button_width" => {
                        if let Ok(w) = val.parse::<u32>() {
                            cfg.button_width = w.clamp(80, 310);
                        }
                    }
                    "top_padding" => {
                        if let Ok(p) = val.parse::<u32>() {
                            cfg.top_padding = p.min(12);
                        }
                    }
                    "title" => {
                        let t = strip_quotes(val);
                        if !t.trim().is_empty() {
                            cfg.title = t;
                        }
                    }
                    "join_item_enabled" => {
                        if let Ok(b) = val.parse::<bool>() {
                            cfg.join_item_enabled = b;
                        }
                    }
                    "join_item_slot" => {
                        if let Ok(s) = val.parse::<usize>() {
                            cfg.join_item_slot = s.min(8);
                        }
                    }
                    "join_item_material" => {
                        let m = strip_quotes(val).trim().to_ascii_lowercase();
                        if !m.is_empty() {
                            cfg.join_item_material = if m.contains(':') {
                                m
                            } else {
                                format!("minecraft:{m}")
                            };
                        }
                    }
                    "join_item_name" => {
                        let n = strip_quotes(val);
                        if !n.trim().is_empty() {
                            cfg.join_item_name = n;
                        }
                    }
                    "join_item_lore" => cfg.join_item_lore = parse_string_array(val),
                    _ => {}
                },
                _ => {}
            }
        }
        if let Some(btn) = current_btn.take()
            && parsed_buttons.len() < MAX_BUTTONS
        {
            parsed_buttons.push(btn);
        }
        if !parsed_buttons.is_empty() {
            dedup_button_ids(&mut parsed_buttons);
            cfg.buttons = parsed_buttons;
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "\
# NXEssentials /menu Configuration\n\
# style: \"dialog\" (native buttons like Pause Menu / Bedrock SimpleForm) or \"chest\" (54-slot GUI)\n\
# Placeholders in name/lore: {{player}}, {{rank}}, {{balance}}, {{claim_blocks}}\n\
# Actions: \"open_kits\", \"open_warps\", \"open_homes\", \"open_claims\", \"open_baltop\",\n\
#          \"command:<cmd>\", \"close\", or \"none\"\n\
# Reload with /nxe reload\n\
\n\
[general]\n\
style = \"{}\"\n\
columns = {}\n\
button_width = {}\n\
top_padding = {}\n\
title = \"{}\"\n\
join_item_enabled = {}\n\
join_item_slot = {}\n\
join_item_material = \"{}\"\n\
join_item_name = \"{}\"\n\
join_item_lore = [{}]\n",
            self.style.as_str(),
            self.columns,
            self.button_width,
            self.top_padding,
            escape_str(&self.title),
            self.join_item_enabled,
            self.join_item_slot,
            escape_str(&self.join_item_material),
            escape_str(&self.join_item_name),
            self.join_item_lore
                .iter()
                .map(|l| format!("\"{}\"", escape_str(l)))
                .collect::<Vec<_>>()
                .join(", "),
        );
        for b in &self.buttons {
            let action_str = match &b.action {
                MenuAction::Command(c) => format!("command:{c}"),
                MenuAction::OpenKits => "open_kits".into(),
                MenuAction::OpenWarps => "open_warps".into(),
                MenuAction::OpenHomes => "open_homes".into(),
                MenuAction::OpenClaims => "open_claims".into(),
                MenuAction::OpenBaltop => "open_baltop".into(),
                MenuAction::Close => "close".into(),
                MenuAction::None => "none".into(),
            };
            let lore_str = b
                .lore
                .iter()
                .map(|l| format!("\"{}\"", escape_str(l)))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "\n[buttons.{}]\n\
                 slot = {}\n\
                 icon = \"{}\"\n\
                 name = \"{}\"\n\
                 lore = [{}]\n\
                 glint = {}\n\
                 action = \"{}\"\n\
                 permission = \"{}\"\n\
                 requires_plugin = \"{}\"\n\
                 close_on_click = {}\n",
                b.id,
                b.slot,
                escape_str(&b.icon),
                escape_str(&b.name),
                lore_str,
                b.glint,
                escape_str(&action_str),
                escape_str(&b.permission),
                escape_str(&b.requires_plugin),
                b.close_on_click,
            ));
        }
        out
    }
}

pub fn load_or_create_menu(data_dir: &Path) -> Result<MenuConfig, String> {
    let path = data_dir.join("menu.toml");
    if path.exists() {
        let content = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read menu.toml: {err}"))?;
        Ok(MenuConfig::parse(&content))
    } else {
        let cfg = MenuConfig::default();
        atomic_write(&path, &cfg.to_toml())?;
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_menu_roundtrips_and_slots_stay_in_bounds() {
        let cfg = MenuConfig::default();
        let raw = cfg.to_toml();
        let parsed = MenuConfig::parse(&raw);
        assert_eq!(parsed.style, MenuStyle::Dialog);
        assert_eq!(parsed.columns, 2);
        assert_eq!(parsed.button_width, 154);
        assert_eq!(parsed.top_padding, 4);
        assert_eq!(parsed.buttons.len(), cfg.buttons.len());
        assert!(!parsed.join_item_enabled);
        for b in &parsed.buttons {
            assert!(b.slot < 54);
            assert_ne!(b.slot, 49, "slot 49 is reserved for close button");
        }
    }

    #[test]
    fn sanitizes_commands_and_normalizes_plugin_prefix() {
        assert_eq!(MenuAction::parse("command:/spawn"), MenuAction::Command("spawn".into()));
        assert_eq!(MenuAction::parse("command:say bad\nevil"), MenuAction::None);
        let custom = r#"
[general]
join_item_enabled = true
join_item_slot = 99
join_item_material = "compass"

[buttons.skills]
slot = 22
icon = "minecraft:emerald"
name = "&aSkills"
action = "command:/sk"
requires_plugin = "nxskills"
"#;
        let parsed = MenuConfig::parse(custom);
        assert!(parsed.join_item_enabled);
        assert_eq!(parsed.join_item_slot, 8);
        assert_eq!(parsed.join_item_material, "minecraft:compass");
        assert_eq!(parsed.buttons[0].requires_plugin, "nxskills:");

        let dup = r#"
[buttons.go]
slot = 10
action = "command:spawn"

[buttons.go]
slot = 12
action = "command:hub"
"#;
        let parsed_dup = MenuConfig::parse(dup);
        assert_eq!(parsed_dup.buttons.len(), 2);
        assert_ne!(parsed_dup.buttons[0].id, parsed_dup.buttons[1].id);
        assert_eq!(parsed_dup.buttons[0].id, "go");
        assert_eq!(parsed_dup.buttons[1].id, "go_2");
    }

    fn read_u16(bytes: &[u8], pos: &mut usize) -> u16 {
        let out = u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]);
        *pos += 2;
        out
    }

    fn read_i32(bytes: &[u8], pos: &mut usize) -> i32 {
        let out = i32::from_be_bytes([
            bytes[*pos],
            bytes[*pos + 1],
            bytes[*pos + 2],
            bytes[*pos + 3],
        ]);
        *pos += 4;
        out
    }

    fn read_str<'a>(bytes: &'a [u8], pos: &mut usize) -> &'a str {
        let len = read_u16(bytes, pos) as usize;
        let s = std::str::from_utf8(&bytes[*pos..*pos + len]).expect("valid utf8");
        *pos += len;
        s
    }

    fn skip_tag_payload(tag_id: u8, bytes: &[u8], pos: &mut usize) -> Vec<String> {
        let mut keys = Vec::new();
        match tag_id {
            0x01 => *pos += 1,
            0x03 => *pos += 4,
            0x08 => {
                let _ = read_str(bytes, pos);
            }
            0x09 => {
                let elem = bytes[*pos];
                *pos += 1;
                let count = read_i32(bytes, pos).max(0) as usize;
                for _ in 0..count {
                    keys.extend(skip_tag_payload(elem, bytes, pos));
                }
            }
            0x0A => loop {
                let child = bytes[*pos];
                *pos += 1;
                if child == 0x00 {
                    break;
                }
                let name = read_str(bytes, pos);
                keys.push(name.to_string());
                let _ = skip_tag_payload(child, bytes, pos);
            },
            other => panic!("unexpected tag {other}"),
        }
        keys
    }

    #[test]
    fn encodes_valid_nameless_multi_action_dialog_packet() {
        let item = DialogBodyItem {
            id: "minecraft:nether_star".into(),
            glint: true,
        };
        let div = build_dialog_divider(312);
        let payload = build_multi_action_dialog_payload(
            &[DialogSpan {
                text: "Server Menu".into(),
                color_hex: "#ffffff".into(),
                bold: true,
                italic: false,
                strikethrough: false,
            }],
            4,
            Some(&item),
            &[DialogSpan {
                text: "BlueZek".into(),
                color_hex: "#b784f7".into(),
                bold: true,
                italic: false,
                strikethrough: false,
            }],
            &div,
            &[
                DialogButton {
                    id: "spawn".into(),
                    label: vec![DialogSpan::plain("Spawn", "#ffffff")],
                    tooltip: vec![
                        DialogSpan::plain("Teleport to spawn", "#aaaaaa"),
                        DialogSpan::plain("\n", ""),
                        DialogSpan::plain("Click to run /spawn", "#b784f7"),
                    ],
                },
                DialogButton {
                    id: "My Button!".into(),
                    label: vec![DialogSpan::plain("Hub", "#ffffff")],
                    tooltip: Vec::new(),
                },
            ],
            "✖ Close",
            "Click or press Esc.",
            2,
            154,
        );

        assert_eq!(payload[0], 0x00, "IdOr::Value prefix");
        assert_eq!(payload[1], 0x0A, "nameless root TAG_Compound");
        let mut pos = 2usize;
        let root_keys = skip_tag_payload(0x0A, &payload, &mut pos);
        assert_eq!(pos, payload.len(), "no trailing bytes");
        for expected in [
            "type",
            "title",
            "can_close_with_escape",
            "pause",
            "after_action",
            "columns",
            "body",
            "actions",
            "exit_action",
        ] {
            assert!(root_keys.iter().any(|k| k == expected), "missing {expected}");
        }
        assert_eq!(dialog_action_id("My Button!"), "nxessentials:menu/my_button_");
        let w = estimate_mc_text_width(&[DialogSpan::plain("Rank default • $0 • 3 Claims", "#fff")]);
        assert!((120..=180).contains(&w), "unexpected width {w}");
    }
}

pub const SHOW_DIALOG_PLAY_PACKET_ID: i32 = 144;
pub const MENU_DIALOG_ACTION_PREFIX: &str = "nxessentials:menu/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogSpan {
    pub text: String,
    pub color_hex: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
}

impl DialogSpan {
    pub fn plain(text: impl Into<String>, color_hex: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color_hex: color_hex.into(),
            bold: false,
            italic: false,
            strikethrough: false,
        }
    }
}

pub fn estimate_mc_text_width(spans: &[DialogSpan]) -> u32 {
    let mut max_w = 0u32;
    let mut cur_w = 0u32;
    for span in spans {
        let bold_extra = u32::from(span.bold);
        for ch in span.text.chars() {
            if ch == '\n' {
                max_w = max_w.max(cur_w);
                cur_w = 0;
                continue;
            }
            let w = match ch {
                'i' | 'l' | '!' | ':' | ';' | ',' | '.' | '|' | '\'' => 2,
                'I' | '`' | '[' | ']' | ' ' => 4,
                'f' | 'k' | 't' | '(' | ')' | '{' | '}' | '*' | '"' | '•' | '·' => 5,
                '✦' | '◆' | '●' | '▲' | '★' | '⚔' | '✎' | '⇄' | '⛨' | '✖' | '»' | '■' | '◈' => 8,
                c if c.is_ascii() => 6,
                _ => 7,
            };
            cur_w = cur_w.saturating_add(w + bold_extra);
        }
    }
    max_w.max(cur_w)
}

pub fn build_dialog_divider(full_width: u32) -> Vec<DialogSpan> {
    let side_spaces = ((full_width.saturating_sub(28)) / 2 / 4).clamp(10, 38) as usize;
    let bar = " ".repeat(side_spaces);
    vec![
        DialogSpan {
            text: bar.clone(),
            color_hex: "#5a4f6b".to_string(),
            bold: false,
            italic: false,
            strikethrough: true,
        },
        DialogSpan::plain(" ✦ ", "#b784f7"),
        DialogSpan {
            text: bar,
            color_hex: "#5a4f6b".to_string(),
            bold: false,
            italic: false,
            strikethrough: true,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogBodyItem {
    pub id: String,
    pub glint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogButton {
    pub id: String,
    pub label: Vec<DialogSpan>,
    pub tooltip: Vec<DialogSpan>,
}

pub fn sanitize_dialog_action_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase()
            || lower.is_ascii_digit()
            || matches!(lower, '_' | '-' | '.')
        {
            out.push(lower);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "btn".to_string()
    } else {
        out
    }
}

pub fn dialog_action_id(button_id: &str) -> String {
    format!("{MENU_DIALOG_ACTION_PREFIX}{}", sanitize_dialog_action_id(button_id))
}

struct NbtWriter {
    buf: Vec<u8>,
}

impl NbtWriter {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(512),
        }
    }

    fn write_var_int(&mut self, value: i32) {
        let mut v = value as u32;
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            self.buf.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn write_raw_string(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let len = bytes.len().min(u16::MAX as usize);
        let mut end = len;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        self.buf.extend_from_slice(&(end as u16).to_be_bytes());
        self.buf.extend_from_slice(&bytes[..end]);
    }

    fn write_tag_header(&mut self, tag_id: u8, name: &str) {
        self.buf.push(tag_id);
        self.write_raw_string(name);
    }

    fn begin_nameless_root_compound(&mut self) {
        self.buf.push(0x0A);
    }

    fn begin_compound(&mut self, name: &str) {
        self.write_tag_header(0x0A, name);
    }

    fn end_compound(&mut self) {
        self.buf.push(0x00);
    }

    fn write_byte(&mut self, name: &str, value: i8) {
        self.write_tag_header(0x01, name);
        self.buf.push(value as u8);
    }

    fn write_int(&mut self, name: &str, value: i32) {
        self.write_tag_header(0x03, name);
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    fn write_string(&mut self, name: &str, value: &str) {
        self.write_tag_header(0x08, name);
        self.write_raw_string(value);
    }

    fn write_compound_list_header(&mut self, name: &str, count: usize) {
        self.write_tag_header(0x09, name);
        self.buf.push(0x0A);
        self.buf.extend_from_slice(&(count as i32).to_be_bytes());
    }

    fn write_span_fields(&mut self, span: &DialogSpan) {
        self.write_string("text", &span.text);
        if !span.color_hex.is_empty() {
            self.write_string("color", &span.color_hex);
        }
        self.write_byte("bold", if span.bold { 1 } else { 0 });
        self.write_byte("italic", if span.italic { 1 } else { 0 });
        if span.strikethrough {
            self.write_byte("strikethrough", 1);
        }
    }

    fn write_text_component(&mut self, name: &str, spans: &[DialogSpan]) {
        self.begin_compound(name);
        match spans {
            [] => {
                self.write_string("text", "");
                self.write_byte("italic", 0);
            }
            [single] => {
                self.write_span_fields(single);
            }
            many => {
                self.write_string("text", "");
                self.write_byte("italic", 0);
                self.write_compound_list_header("extra", many.len());
                for span in many {
                    self.write_span_fields(span);
                    self.end_compound();
                }
            }
        }
        self.end_compound();
    }
}

pub fn build_multi_action_dialog_payload(
    title: &[DialogSpan],
    top_padding: u32,
    body_item: Option<&DialogBodyItem>,
    body: &[DialogSpan],
    divider: &[DialogSpan],
    buttons: &[DialogButton],
    exit_label: &str,
    exit_tooltip: &str,
    columns: u32,
    button_width: u32,
) -> Vec<u8> {
    let cols = columns.clamp(1, 4);
    let btn_w = button_width.clamp(80, 310);
    let pad_lines = top_padding.min(12) as usize;
    let full_w = cols
        .saturating_mul(btn_w)
        .saturating_add(cols.saturating_sub(1).saturating_mul(4))
        .clamp(100, 312);

    let mut w = NbtWriter::new();
    // IdOr::Value prefix for CPlayShowDialog
    w.write_var_int(0);
    w.begin_nameless_root_compound();

    w.write_string("type", "minecraft:multi_action");
    w.write_text_component("title", title);
    w.write_byte("can_close_with_escape", 1);
    w.write_byte("pause", 0);
    w.write_string("after_action", "close");
    w.write_int("columns", cols as i32);

    let has_body_content = body_item.is_some() || !body.is_empty();
    let body_count = usize::from(pad_lines > 0)
        + usize::from(has_body_content)
        + usize::from(!divider.is_empty());
    if body_count > 0 {
        w.write_compound_list_header("body", body_count);
        if pad_lines > 0 {
            let spacer = vec![" "; pad_lines].join("\n");
            w.write_string("type", "minecraft:plain_message");
            w.write_text_component("contents", &[DialogSpan::plain(spacer, "")]);
            w.write_int("width", full_w as i32);
            w.end_compound();
        }
        if let Some(item) = body_item {
            let item_id = if item.id.contains(':') {
                item.id.clone()
            } else {
                format!("minecraft:{}", item.id)
            };
            w.write_string("type", "minecraft:item");
            w.begin_compound("item");
            w.write_string("id", &item_id);
            w.write_int("count", 1);
            if item.glint {
                w.begin_compound("components");
                w.write_byte("minecraft:enchantment_glint_override", 1);
                w.end_compound();
            }
            w.end_compound();
            if !body.is_empty() {
                let max_desc_w = full_w.saturating_sub(24).max(80);
                let tight_w = estimate_mc_text_width(body)
                    .saturating_add(16)
                    .clamp(64, max_desc_w);
                w.begin_compound("description");
                w.write_text_component("contents", body);
                w.write_int("width", tight_w as i32);
                w.end_compound();
            }
            w.write_byte("show_decorations", 0);
            w.write_byte("show_tooltip", 0);
            w.write_int("width", 16);
            w.write_int("height", 16);
            w.end_compound();
        } else if !body.is_empty() {
            w.write_string("type", "minecraft:plain_message");
            w.write_text_component("contents", body);
            w.write_int("width", full_w as i32);
            w.end_compound();
        }
        if !divider.is_empty() {
            w.write_string("type", "minecraft:plain_message");
            w.write_text_component("contents", divider);
            w.write_int("width", full_w as i32);
            w.end_compound();
        }
    }

    w.write_compound_list_header("actions", buttons.len());
    for btn in buttons {
        w.write_text_component("label", &btn.label);
        if !btn.tooltip.is_empty() {
            w.write_text_component("tooltip", &btn.tooltip);
        }
        w.write_int("width", btn_w as i32);
        w.begin_compound("action");
        w.write_string("type", "minecraft:custom");
        w.write_string("id", &dialog_action_id(&btn.id));
        w.end_compound();
        w.end_compound();
    }

    w.begin_compound("exit_action");
    w.write_text_component("label", &[DialogSpan::plain(exit_label, "#f27d8f")]);
    if !exit_tooltip.is_empty() {
        w.write_text_component("tooltip", &[DialogSpan::plain(exit_tooltip, "#9c94a8")]);
    }
    w.write_int("width", full_w as i32);
    w.end_compound();

    w.end_compound();
    w.buf
}
