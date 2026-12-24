mod config;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::{
    Context, EventHandler, EventPriority, EventRef, Plugin, PluginMetadata, Result, Screen, Server,
    TextComponent,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, ConsumedArgs,
        StringType,
    },
    command_wit::Number,
    commands::CommandHandler,
    common::{BlockPos, GameMode, RgbColor},
    events::{
        EntityDamageEvent, PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDeathEvent,
        PlayerJoinEvent, PlayerLeaveEvent, PlayerMoveEvent, PlayerRespawnEvent,
    },
    gui::Gui,
    host::{
        biomes::Biome,
        sounds::{Sound, SoundCategory},
        world::{World, WorldSpawnLocation},
    },
    permission::{Permission, PermissionDefault, PermissionLevel},
    player::Player,
    register_plugin, scheduler,
    uuid::Uuid,
};
use tracing::{info, warn};

use crate::config::{EssentialsConfig, Lang, load_or_create_config, tr};
use crate::store::{
    Cooldowns, HomesMap, Location, RtpRng, SeenMap, SeenRecord, TpaKind, TpaQueue, TpaRequest,
    WarpsMap, clean_nick, format_duration, is_format_code, is_safe_rtp_spot, load_homes, load_seen,
    load_spawn, load_warps, moved_beyond, normalize_key, normalize_username, sample_rtp_xz,
    save_homes, save_seen, save_spawn, save_warps,
};

type UuidKey = (u64, u64);

const PLUGIN_AUTHOR: &str = "JustSEMI";
const PLUGIN_VERSION: &str = env!("CARGO_PKG_VERSION");

const PERM_USE: &str = "nxessentials:use";
const PERM_VIP_HOMES: &str = "nxessentials:homes.vip";
const PERM_BYPASS: &str = "nxessentials:bypass";
const PERM_UTILITY: &str = "nxessentials:utility";
const PERM_ADMIN: &str = "nxessentials:admin";

const COLOR_CREAM: RgbColor = RgbColor { r: 0xD9, g: 0xD2, b: 0xC5 };
const COLOR_ACCENT: RgbColor = RgbColor { r: 0xF2, g: 0xC9, b: 0x4C };
const COLOR_DONE: RgbColor = RgbColor { r: 0x7A, g: 0xC2, b: 0x6F };
const COLOR_MUTED: RgbColor = RgbColor { r: 0xA6, g: 0x9E, b: 0x92 };
const COLOR_WARN: RgbColor = RgbColor { r: 0xE0, g: 0x6C, b: 0x5A };
const COLOR_INFO: RgbColor = RgbColor { r: 0x73, g: 0xB9, b: 0xD9 };
const COLOR_DIVIDER: RgbColor = RgbColor { r: 0x5E, g: 0x58, b: 0x50 };
const TITLE_CHARCOAL: RgbColor = RgbColor { r: 0x35, g: 0x31, b: 0x2C };

const MOVE_CANCEL_THRESHOLD: f64 = 0.25;
const AFK_MOVE_THRESHOLD: f64 = 0.15;

#[derive(Clone)]
enum PendingTarget {
    Fixed {
        loc: Location,
        label: String,
        bucket: &'static str,
        cooldown_secs: u64,
    },
    Rtp,
    Tpa {
        target_uuid: Uuid,
        target_name: String,
        requester_hex: String,
    },
}

#[derive(Clone)]
struct PendingTeleport {
    uuid: Uuid,
    origin_pos: (f64, f64, f64),
    origin_world: String,
    total_secs: u64,
    fire_at: u64,
    last_shown_rem: u64,
    target: PendingTarget,
    bypass_cd: bool,
}

struct RuntimeState {
    homes: HomesMap,
    warps: WarpsMap,
    spawn: Option<Location>,
    seen: SeenMap,
    last_back: HashMap<UuidKey, Location>,
    cooldowns: Cooldowns,
    tpa: TpaQueue,
    pending_tps: HashMap<UuidKey, PendingTeleport>,
    rtp_in_flight: HashSet<UuidKey>,
    last_activity: HashMap<UuidKey, u64>,
    afk_players: HashSet<UuidKey>,
    last_reply: HashMap<UuidKey, Uuid>,
    entity_to_uuid: HashMap<i32, UuidKey>,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            homes: HashMap::new(),
            warps: HashMap::new(),
            spawn: None,
            seen: HashMap::new(),
            last_back: HashMap::new(),
            cooldowns: Cooldowns::default(),
            tpa: TpaQueue::default(),
            pending_tps: HashMap::new(),
            rtp_in_flight: HashSet::new(),
            last_activity: HashMap::new(),
            afk_players: HashSet::new(),
            last_reply: HashMap::new(),
            entity_to_uuid: HashMap::new(),
        }
    }
}

static CONFIG: LazyLock<Mutex<EssentialsConfig>> =
    LazyLock::new(|| Mutex::new(EssentialsConfig::default()));
static DATA_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
static STATE: LazyLock<Mutex<RuntimeState>> = LazyLock::new(|| Mutex::new(RuntimeState::new()));
static TICK_TASK_ID: LazyLock<Mutex<Option<u32>>> = LazyLock::new(|| Mutex::new(None));

fn current_config() -> EssentialsConfig {
    CONFIG.lock().map(|c| c.clone()).unwrap_or_default()
}

fn current_data_dir() -> Option<PathBuf> {
    DATA_DIR.lock().ok()?.clone()
}

fn uuid_key(id: Uuid) -> UuidKey {
    (id.high, id.low)
}

fn uuid_hex(id: Uuid) -> String {
    format!("{:016x}{:016x}", id.high, id.low)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0xCAFE_BABE)
}

fn rgb_text(text: &str, color: RgbColor) -> TextComponent {
    TextComponent::text(text).color_rgb(color).italic(false)
}

fn bold_text(text: &str, color: RgbColor) -> TextComponent {
    TextComponent::text(text).color_rgb(color).bold(true).italic(false)
}

fn prefix_badge() -> TextComponent {
    let prefix = current_config().prefix;
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        TextComponent::text("").italic(false)
    } else {
        bold_text(&format!("{trimmed} "), COLOR_ACCENT)
    }
}

fn nx_badge(symbol: &str, sym_color: RgbColor) -> TextComponent {
    prefix_badge()
        .add_child(bold_text(symbol, sym_color))
        .add_child(rgb_text(" ", COLOR_MUTED))
}

fn nx_ok(body: TextComponent) -> TextComponent {
    nx_badge("✔", COLOR_DONE).add_child(body)
}

fn nx_err(body: TextComponent) -> TextComponent {
    nx_badge("✖", COLOR_WARN).add_child(body)
}

fn nx_info(body: TextComponent) -> TextComponent {
    nx_badge("»", COLOR_ACCENT).add_child(body)
}

fn nx_tp(body: TextComponent) -> TextComponent {
    nx_badge("✦", COLOR_INFO).add_child(body)
}

fn nx_divider() -> TextComponent {
    rgb_text("────────────────────────────", COLOR_DIVIDER)
}

fn nx_header(title: &str) -> TextComponent {
    prefix_badge()
        .add_child(rgb_text("» ", COLOR_MUTED))
        .add_child(bold_text(title, COLOR_CREAM))
}

fn send_ok(player: &Player, body: TextComponent) {
    player.send_system_message(nx_ok(body), false);
}

fn send_err(player: &Player, body: TextComponent) {
    player.send_system_message(nx_err(body), false);
}

fn send_info(player: &Player, body: TextComponent) {
    player.send_system_message(nx_info(body), false);
}

fn send_tp(player: &Player, body: TextComponent) {
    player.send_system_message(nx_tp(body), false);
}

fn send_bar(player: &Player, symbol: &str, sym_color: RgbColor, text: &str, text_color: RgbColor) {
    player.show_actionbar(
        bold_text(symbol, sym_color)
            .add_child(rgb_text(" ", COLOR_MUTED))
            .add_child(rgb_text(text, text_color)),
    );
}

fn send_tp_title(player: &Player, title: &str, subtitle: &str, title_color: RgbColor) {
    player.send_title_animation(4, 28, 12);
    player.show_title(bold_text(title, title_color));
    player.show_subtitle(rgb_text(subtitle, COLOR_CREAM));
}

fn warmup_bar(rem: u64, total: u64, lang: Lang) -> TextComponent {
    let clamped_total = total.max(1).min(8) as usize;
    let filled = if total <= 8 {
        rem.min(total) as usize
    } else {
        ((rem.saturating_mul(clamped_total as u64)) / total.max(1)).clamp(1, clamped_total as u64) as usize
    };
    let mut comp = bold_text("✦ ", COLOR_INFO)
        .add_child(rgb_text(tr(lang, "Teleporting in ", "Teleport dalam "), COLOR_CREAM))
        .add_child(bold_text(&format!("{rem}s "), COLOR_ACCENT));
    for i in 0..clamped_total {
        if i < filled {
            comp = comp.add_child(rgb_text("▪", COLOR_ACCENT));
        } else {
            comp = comp.add_child(rgb_text("▫", COLOR_DIVIDER));
        }
    }
    comp
}

fn play_sound(player: &Player, sound: Sound, vol: f32, pitch: f32) {
    if current_config().sounds_enabled {
        player.play_sound(sound, SoundCategory::Ui, vol, pitch);
    }
}

fn err_cmd(msg: &str) -> CommandError {
    CommandError::CommandFailed(nx_err(rgb_text(msg, COLOR_WARN)))
}

fn target_is_same(sender: &CommandSender, target: &Player) -> bool {
    sender
        .as_player()
        .is_some_and(|p| uuid_key(p.get_id()) == uuid_key(target.get_id()))
}

fn notify_staff_action(sender: &CommandSender, target: &Player, target_msg: TextComponent, sender_msg: TextComponent) {
    send_ok(target, target_msg);
    if !target_is_same(sender, target) {
        sender.send_message(nx_ok(sender_msg));
    }
}

fn format_coords_tag(loc: &Location) -> TextComponent {
    rgb_text("(", COLOR_MUTED)
        .add_child(rgb_text(&format!("{:.0}", loc.x.floor()), COLOR_INFO))
        .add_child(rgb_text(", ", COLOR_MUTED))
        .add_child(rgb_text(&format!("{:.0}", loc.y.floor()), COLOR_INFO))
        .add_child(rgb_text(", ", COLOR_MUTED))
        .add_child(rgb_text(&format!("{:.0}", loc.z.floor()), COLOR_INFO))
        .add_child(rgb_text(")", COLOR_MUTED))
}

fn legacy_color(ch: char) -> Option<RgbColor> {
    let hex = match ch.to_ascii_lowercase() {
        '0' => (0x00, 0x00, 0x00),
        '1' => (0x00, 0x00, 0xAA),
        '2' => (0x00, 0xAA, 0x00),
        '3' => (0x00, 0xAA, 0xAA),
        '4' => (0xAA, 0x00, 0x00),
        '5' => (0xAA, 0x00, 0xAA),
        '6' => (0xFF, 0xAA, 0x00),
        '7' => (0xAA, 0xAA, 0xAA),
        '8' => (0x55, 0x55, 0x55),
        '9' => (0x55, 0x55, 0xFF),
        'a' => (0x55, 0xFF, 0x55),
        'b' => (0x55, 0xFF, 0xFF),
        'c' => (0xFF, 0x55, 0x55),
        'd' => (0xFF, 0x55, 0xFF),
        'e' => (0xFF, 0xFF, 0x55),
        'f' => (0xFF, 0xFF, 0xFF),
        _ => return None,
    };
    Some(RgbColor {
        r: hex.0,
        g: hex.1,
        b: hex.2,
    })
}

fn parse_nick_component(raw: &str, allow_colors: bool) -> TextComponent {
    if !allow_colors {
        return rgb_text(raw, COLOR_CREAM);
    }
    let mut segments: Vec<(String, RgbColor, bool, bool)> = Vec::new();
    let mut color = COLOR_CREAM;
    let mut bold = false;
    let mut italic = false;
    let mut buf = String::new();
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '&'
            && let Some(&next) = chars.peek()
            && is_format_code(next)
        {
            if !buf.is_empty() {
                segments.push((std::mem::take(&mut buf), color, bold, italic));
            }
            chars.next();
            match next.to_ascii_lowercase() {
                'l' => bold = true,
                'o' => italic = true,
                'r' => {
                    color = COLOR_CREAM;
                    bold = false;
                    italic = false;
                }
                c => {
                    if let Some(new_color) = legacy_color(c) {
                        color = new_color;
                        bold = false;
                        italic = false;
                    }
                }
            }
            continue;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        segments.push((buf, color, bold, italic));
    }

    let mut root = TextComponent::text("").italic(false);
    for (text, seg_color, seg_bold, seg_italic) in segments {
        let mut seg = TextComponent::text(&text).color_rgb(seg_color).italic(seg_italic);
        if seg_bold {
            seg = seg.bold(true);
        }
        root = root.add_child(seg);
    }
    root
}

fn apply_nick(player: &Player, nick: &str, cfg: &EssentialsConfig) {
    if nick.is_empty() {
        player.clear_display_name();
        player.set_tab_list_name(None);
    } else {
        player.set_display_name(parse_nick_component(nick, cfg.allow_nick_colors));
        player.set_tab_list_name(Some(parse_nick_component(nick, cfg.allow_nick_colors)));
    }
}

fn player_location(player: &Player) -> Location {
    let (x, y, z) = player.get_position();
    Location {
        world: player.get_world().get_name(),
        x,
        y,
        z,
        yaw: player.get_yaw(),
        pitch: player.get_pitch(),
    }
}

fn find_online_player(server_ref: &Server, name: &str) -> Option<Player> {
    let target = name.trim();
    server_ref
        .get_all_players()
        .into_iter()
        .find(|p| p.get_name().eq_ignore_ascii_case(target))
}

fn resolve_world(server_ref: &Server, name: &str) -> Option<World> {
    if let Some(w) = server_ref.get_world_by_name(name) {
        return Some(w);
    }
    if name.eq_ignore_ascii_case("world")
        && let Some(w) = server_ref.get_world_by_name("minecraft:overworld")
    {
        return Some(w);
    }
    let lower = name.to_ascii_lowercase();
    server_ref
        .get_all_worlds()
        .into_iter()
        .find(|w| w.get_name().to_ascii_lowercase() == lower || w.get_dimension().to_ascii_lowercase() == lower)
}

fn resolve_spawn_location(server_ref: &Server, fallback_world: &World) -> Option<Location> {
    if let Ok(st) = STATE.lock()
        && let Some(loc) = st.spawn.clone()
    {
        return Some(loc);
    }
    let overworld = resolve_world(server_ref, "world").unwrap_or_else(|| {
        server_ref
            .get_all_worlds()
            .into_iter()
            .next()
            .unwrap_or_else(|| fallback_world.get_name().pipe_or_clone(server_ref, fallback_world))
    });
    let sp = overworld.get_spawn_location();
    Some(Location {
        world: overworld.get_name(),
        x: sp.pos.x as f64 + 0.5,
        y: sp.pos.y as f64,
        z: sp.pos.z as f64 + 0.5,
        yaw: sp.yaw,
        pitch: sp.pitch,
    })
}

trait WorldFallback {
    fn pipe_or_clone(&self, server_ref: &Server, fallback: &World) -> World;
}

impl WorldFallback for String {
    fn pipe_or_clone(&self, server_ref: &Server, fallback: &World) -> World {
        server_ref
            .get_world_by_name(self)
            .unwrap_or_else(|| {
                server_ref
                    .get_all_worlds()
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| {
                        server_ref
                            .get_world_by_name(&fallback.get_dimension())
                            .expect("world exists")
                    })
            })
    }
}

fn persist_homes() {
    let Some(dir) = current_data_dir() else { return };
    let snapshot = STATE.lock().ok().map(|st| st.homes.clone());
    if let Some(homes) = snapshot
        && let Err(err) = save_homes(&dir, &homes)
    {
        warn!("NXEssentials failed to save homes.tsv: {err}");
    }
}

fn persist_warps() {
    let Some(dir) = current_data_dir() else { return };
    let snapshot = STATE.lock().ok().map(|st| st.warps.clone());
    if let Some(warps) = snapshot
        && let Err(err) = save_warps(&dir, &warps)
    {
        warn!("NXEssentials failed to save warps.tsv: {err}");
    }
}

fn persist_spawn() {
    let Some(dir) = current_data_dir() else { return };
    let snapshot = STATE.lock().ok().and_then(|st| st.spawn.clone());
    if let Some(loc) = snapshot
        && let Err(err) = save_spawn(&dir, &loc)
    {
        warn!("NXEssentials failed to save spawn.tsv: {err}");
    }
}

fn persist_seen() {
    let Some(dir) = current_data_dir() else { return };
    let snapshot = STATE.lock().ok().map(|st| st.seen.clone());
    if let Some(seen) = snapshot
        && let Err(err) = save_seen(&dir, &seen)
    {
        warn!("NXEssentials failed to save seen.tsv: {err}");
    }
}

fn update_seen_record(player: &Player, preserve_nick: bool, new_nick: Option<String>) {
    let name = player.get_name();
    let lower = normalize_username(&name);
    let loc = player_location(player);
    let now = now_unix_secs();
    let uid_hex = uuid_hex(player.get_id());
    if let Ok(mut st) = STATE.lock() {
        let nick = if let Some(n) = new_nick {
            n
        } else if preserve_nick {
            st.seen
                .get(&lower)
                .map(|r| r.nick.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        st.seen.insert(
            lower.clone(),
            SeenRecord {
                username_lower: lower,
                exact_name: name,
                uuid_hex: uid_hex,
                last_seen: now,
                world: loc.world,
                x: loc.x,
                y: loc.y,
                z: loc.z,
                nick,
            },
        );
    }
}

async fn has_bypass(player: &Player) -> bool {
    player.has_permission(PERM_BYPASS.to_string()).await
        || player.has_permission(PERM_ADMIN.to_string()).await
}

fn check_cooldown(player: &Player, bucket: &str, cfg: &EssentialsConfig, bypass: bool) -> bool {
    if bypass {
        return true;
    }
    let now = now_unix_secs();
    let rem = STATE
        .lock()
        .ok()
        .map(|st| st.cooldowns.remaining(&uuid_hex(player.get_id()), bucket, now))
        .unwrap_or(0);
    if rem > 0 {
        play_sound(player, Sound::BlockNoteBlockBass, 0.5, 0.8);
        let dur = format_duration(rem);
        send_err(
            player,
            rgb_text(tr(cfg.lang, "Cooldown active, wait ", "Cooldown aktif, tunggu "), COLOR_CREAM)
                .add_child(bold_text(&dur, COLOR_WARN)),
        );
        send_bar(
            player,
            "✖",
            COLOR_WARN,
            &format!("{} {dur}", tr(cfg.lang, "Cooldown:", "Cooldown:")),
            COLOR_CREAM,
        );
        return false;
    }
    true
}

fn set_cooldown_for_hex(owner_hex: &str, bucket: &str, secs: u64, bypass: bool) {
    if bypass || secs == 0 {
        return;
    }
    let now = now_unix_secs();
    if let Ok(mut st) = STATE.lock() {
        st.cooldowns.set(owner_hex, bucket, secs, now);
    }
}

fn is_avoided_biome(biome: Biome, avoid_oceans: bool, avoid_rivers: bool) -> bool {
    let ocean = matches!(
        biome,
        Biome::Ocean
            | Biome::DeepOcean
            | Biome::ColdOcean
            | Biome::DeepColdOcean
            | Biome::FrozenOcean
            | Biome::DeepFrozenOcean
            | Biome::LukewarmOcean
            | Biome::DeepLukewarmOcean
            | Biome::WarmOcean
    );
    let river = matches!(biome, Biome::River | Biome::FrozenRiver);
    (avoid_oceans && ocean) || (avoid_rivers && river)
}

async fn find_safe_rtp_location(
    server_ref: &Server,
    player: &Player,
    cfg: &EssentialsConfig,
) -> std::result::Result<Location, String> {
    let Some(world) = resolve_world(server_ref, &cfg.rtp_world) else {
        return Err(tr(
            cfg.lang,
            "Configured RTP world was not found.",
            "World tujuan RTP tidak ditemukan.",
        )
        .to_string());
    };

    let (center_x, center_z) = if cfg.rtp_center_spawn {
        let sp = world.get_spawn_location();
        (sp.pos.x as f64, sp.pos.z as f64)
    } else {
        (0.0, 0.0)
    };
    let border = if cfg.rtp_respect_world_border {
        let wb = world.get_border();
        Some((wb.get_center_x(), wb.get_center_z(), wb.get_diameter()))
    } else {
        None
    };

    let is_nether = world.get_dimension().to_ascii_lowercase().contains("nether");
    let min_y = world.get_min_y();
    let max_y = world.get_max_y();
    let world_name = world.get_name();
    let id = player.get_id();
    let mut rng = RtpRng::new(now_unix_nanos() ^ id.high ^ id.low.rotate_left(17));

    for _ in 0..cfg.rtp_max_attempts {
        let Some((x, z)) = sample_rtp_xz(
            &mut rng,
            center_x,
            center_z,
            cfg.rtp_min_radius,
            cfg.rtp_max_radius,
            border,
        ) else {
            return Err(tr(
                cfg.lang,
                "World border is too small for RTP.",
                "World border terlalu kecil untuk RTP.",
            )
            .to_string());
        };

        let chunk_x = x.div_euclid(16);
        let chunk_z = z.div_euclid(16);
        if world.load_chunk(chunk_x, chunk_z, true).await.is_none() {
            continue;
        }

        if !is_nether && (cfg.rtp_avoid_oceans || cfg.rtp_avoid_rivers) {
            let biome = world.get_biome(BlockPos {
                x,
                y: world.get_sea_level().clamp(min_y, max_y - 1),
                z,
            });
            if is_avoided_biome(biome, cfg.rtp_avoid_oceans, cfg.rtp_avoid_rivers) {
                continue;
            }
        }

        let candidates: Vec<i32> = if is_nether {
            (32..=120).rev().collect()
        } else {
            let top = world
                .get_motion_blocking_height(x, z)
                .max(world.get_top_block_y(x, z));
            let hi = (top + 2).min(max_y - 2);
            let lo = (top - 4).max(min_y + 1);
            if hi < lo {
                continue;
            }
            (lo..=hi).rev().collect()
        };

        for y in candidates {
            let ground = world.get_block_state(BlockPos { x, y: y - 1, z });
            let feet = world.get_block_state(BlockPos { x, y, z });
            let head = world.get_block_state(BlockPos { x, y: y + 1, z });
            if is_safe_rtp_spot(
                ground.is_solid,
                ground.is_liquid,
                &ground.block_name,
                feet.is_solid,
                feet.is_liquid,
                &feet.block_name,
                head.is_solid,
                head.is_liquid,
                &head.block_name,
            ) {
                return Ok(Location {
                    world: world_name,
                    x: x as f64 + 0.5,
                    y: y as f64,
                    z: z as f64 + 0.5,
                    yaw: player.get_yaw(),
                    pitch: 0.0,
                });
            }
        }
    }

    Err(tr(
        cfg.lang,
        "Could not find a safe random location. Please try again.",
        "Belum menemukan lokasi aman. Silakan coba lagi.",
    )
    .to_string())
}

async fn execute_teleport(
    server_ref: &Server,
    player: &Player,
    loc: &Location,
    cfg: &EssentialsConfig,
) -> bool {
    let Some(world) = resolve_world(server_ref, &loc.world) else {
        send_err(
            player,
            rgb_text(
                tr(cfg.lang, "Target world is not loaded: ", "World tujuan tidak aktif: "),
                COLOR_CREAM,
            )
            .add_child(bold_text(&loc.world, COLOR_WARN)),
        );
        return false;
    };
    let prev = player_location(player);
    if let Ok(mut st) = STATE.lock() {
        st.last_back.insert(uuid_key(player.get_id()), prev);
    }
    player.as_entity().set_fall_distance(0.0);
    player.set_velocity((0.0, 0.0, 0.0));
    player
        .teleport((loc.x, loc.y, loc.z), Some(loc.yaw), Some(loc.pitch), world)
        .await;
    player.as_entity().set_fall_distance(0.0);
    play_sound(player, Sound::EntityEndermanTeleport, 0.65, 1.05);
    true
}

async fn execute_pending_target(server_ref: &Server, req: PendingTeleport, cfg: &EssentialsConfig) {
    let Some(player) = server_ref.get_player_by_uuid(req.uuid) else {
        return;
    };
    let owner_hex = uuid_hex(req.uuid);
    match req.target {
        PendingTarget::Fixed {
            loc,
            label,
            bucket,
            cooldown_secs,
        } => {
            if execute_teleport(server_ref, &player, &loc, cfg).await {
                set_cooldown_for_hex(&owner_hex, bucket, cooldown_secs, req.bypass_cd);
                send_tp(
                    &player,
                    rgb_text(tr(cfg.lang, "Teleported to ", "Berhasil teleport ke "), COLOR_CREAM)
                        .add_child(bold_text(&label, COLOR_DONE))
                        .add_child(rgb_text(" ", COLOR_MUTED))
                        .add_child(format_coords_tag(&loc)),
                );
                send_tp_title(
                    &player,
                    &label.to_ascii_uppercase(),
                    tr(cfg.lang, "Arrived safely", "Tiba dengan aman"),
                    COLOR_DONE,
                );
            }
        }
        PendingTarget::Rtp => {
            let key = uuid_key(req.uuid);
            let already = STATE
                .lock()
                .ok()
                .is_some_and(|mut st| !st.rtp_in_flight.insert(key));
            if already {
                send_info(
                    &player,
                    rgb_text(
                        tr(
                            cfg.lang,
                            "Already searching for a safe location...",
                            "Sedang mencari lokasi aman...",
                        ),
                        COLOR_MUTED,
                    ),
                );
                return;
            }
            send_bar(
                &player,
                "✦",
                COLOR_INFO,
                tr(
                    cfg.lang,
                    "Scanning terrain for a safe spot...",
                    "Memindai lokasi aman...",
                ),
                COLOR_CREAM,
            );
            let res = find_safe_rtp_location(server_ref, &player, cfg).await;
            if let Ok(mut st) = STATE.lock() {
                st.rtp_in_flight.remove(&key);
            }
            match res {
                Ok(loc) => {
                    if execute_teleport(server_ref, &player, &loc, cfg).await {
                        set_cooldown_for_hex(&owner_hex, "rtp", cfg.rtp_cooldown_secs, req.bypass_cd);
                        send_tp(
                            &player,
                            rgb_text(tr(cfg.lang, "Randomly teleported to ", "Berhasil RTP ke "), COLOR_CREAM)
                                .add_child(format_coords_tag(&loc))
                                .add_child(rgb_text(" • ", COLOR_MUTED))
                                .add_child(rgb_text(&loc.world, COLOR_ACCENT)),
                        );
                        let sub = format!(
                            "X {:.0}  Y {:.0}  Z {:.0}",
                            loc.x.floor(),
                            loc.y.floor(),
                            loc.z.floor()
                        );
                        send_tp_title(&player, "WILD RTP", &sub, COLOR_INFO);
                    }
                }
                Err(msg) => {
                    play_sound(&player, Sound::BlockNoteBlockBass, 0.5, 0.8);
                    send_err(&player, rgb_text(&msg, COLOR_WARN));
                    send_bar(&player, "✖", COLOR_WARN, tr(cfg.lang, "No safe spot found", "Lokasi aman tidak ditemukan"), COLOR_CREAM);
                }
            }
        }
        PendingTarget::Tpa {
            target_uuid,
            target_name,
            requester_hex,
        } => {
            let Some(dest_player) = server_ref.get_player_by_uuid(target_uuid) else {
                send_err(
                    &player,
                    bold_text(&target_name, COLOR_ACCENT)
                        .add_child(rgb_text(tr(cfg.lang, " is no longer online.", " sudah offline."), COLOR_WARN)),
                );
                return;
            };
            let loc = player_location(&dest_player);
            if execute_teleport(server_ref, &player, &loc, cfg).await {
                set_cooldown_for_hex(&requester_hex, "tpa", cfg.tpa_cooldown_secs, req.bypass_cd);
                send_tp(
                    &player,
                    rgb_text(tr(cfg.lang, "Teleported to ", "Berhasil teleport ke "), COLOR_CREAM)
                        .add_child(bold_text(&target_name, COLOR_DONE)),
                );
                send_tp_title(
                    &player,
                    &target_name,
                    tr(cfg.lang, "Teleport complete", "Teleport selesai"),
                    COLOR_DONE,
                );
                send_tp(
                    &dest_player,
                    bold_text(&player.get_name(), COLOR_ACCENT)
                        .add_child(rgb_text(tr(cfg.lang, " arrived at your location.", " telah tiba di lokasimu."), COLOR_CREAM)),
                );
            }
        }
    }
}

async fn queue_or_run_teleport(
    server_ref: &Server,
    player: &Player,
    target: PendingTarget,
    cfg: &EssentialsConfig,
    bypass: bool,
) {
    let key = uuid_key(player.get_id());
    if let Ok(mut st) = STATE.lock() {
        st.entity_to_uuid
            .insert(player.as_entity().get_id() as i32, key);
    }
    let req = PendingTeleport {
        uuid: player.get_id(),
        origin_pos: player.get_position(),
        origin_world: player.get_world().get_name(),
        total_secs: cfg.warmup_secs,
        fire_at: now_unix_secs() + cfg.warmup_secs,
        last_shown_rem: cfg.warmup_secs + 1,
        target,
        bypass_cd: bypass,
    };
    if bypass || cfg.warmup_secs == 0 {
        execute_pending_target(server_ref, req, cfg).await;
        return;
    }
    if let Ok(mut st) = STATE.lock() {
        st.pending_tps.insert(key, req);
    }
    send_tp(
        player,
        rgb_text(tr(cfg.lang, "Teleporting in ", "Teleport dalam "), COLOR_CREAM)
            .add_child(bold_text(&format!("{}s", cfg.warmup_secs), COLOR_ACCENT))
            .add_child(rgb_text(" • ", COLOR_MUTED))
            .add_child(rgb_text(tr(cfg.lang, "Stand still!", "Jangan bergerak!"), COLOR_MUTED)),
    );
    player.show_actionbar(warmup_bar(cfg.warmup_secs, cfg.warmup_secs, cfg.lang));
    play_sound(player, Sound::UiButtonClick, 0.45, 1.2);
}

fn mark_active(player: &Player, server_ref: &Server, announce_clear: bool) {
    let key = uuid_key(player.get_id());
    let now = now_unix_secs();
    let cfg = current_config();
    let was_afk = if let Ok(mut st) = STATE.lock() {
        st.last_activity.insert(key, now);
        st.entity_to_uuid
            .insert(player.as_entity().get_id() as i32, key);
        st.afk_players.remove(&key)
    } else {
        false
    };
    if was_afk && announce_clear {
        broadcast_afk_state(server_ref, player, false, &cfg);
    }
}

fn broadcast_afk_state(server_ref: &Server, player: &Player, is_afk: bool, cfg: &EssentialsConfig) {
    let name = player.get_name();
    let msg_builder = || {
        if is_afk {
            nx_badge("•", COLOR_MUTED)
                .add_child(bold_text(&name, COLOR_ACCENT))
                .add_child(rgb_text(tr(cfg.lang, " is now AFK.", " sekarang sedang AFK."), COLOR_MUTED))
        } else {
            nx_badge("•", COLOR_DONE)
                .add_child(bold_text(&name, COLOR_ACCENT))
                .add_child(rgb_text(tr(cfg.lang, " is no longer AFK.", " tidak lagi AFK."), COLOR_CREAM))
        }
    };
    if is_afk {
        send_bar(player, "•", COLOR_MUTED, tr(cfg.lang, "You are now AFK", "Kamu sedang AFK"), COLOR_MUTED);
    } else {
        send_bar(player, "✔", COLOR_DONE, tr(cfg.lang, "Welcome back!", "Selamat datang kembali!"), COLOR_CREAM);
    }
    if cfg.afk_broadcast {
        for p in server_ref.get_all_players() {
            p.send_system_message(msg_builder(), false);
        }
    } else {
        player.send_system_message(msg_builder(), false);
    }
}

fn start_tick_task() {
    let task_id = scheduler::schedule_repeating_task(20, 20, |server_ref| async move {
        let cfg = current_config();
        let now = now_unix_secs();
        let mut ready: Vec<PendingTeleport> = Vec::new();
        let mut reminders: Vec<(Uuid, u64, u64)> = Vec::new();
        let mut auto_afk: Vec<UuidKey> = Vec::new();

        if let Ok(mut st) = STATE.lock() {
            st.cooldowns.prune(now);
            st.tpa.prune(now);

            let keys: Vec<UuidKey> = st.pending_tps.keys().copied().collect();
            for key in keys {
                let mut remove = false;
                if let Some(req) = st.pending_tps.get_mut(&key) {
                    if now >= req.fire_at {
                        remove = true;
                    } else {
                        let rem = req.fire_at.saturating_sub(now);
                        if rem != req.last_shown_rem {
                            req.last_shown_rem = rem;
                            reminders.push((req.uuid, rem, req.total_secs));
                        }
                    }
                }
                if remove
                    && let Some(req) = st.pending_tps.remove(&key)
                {
                    ready.push(req);
                }
            }

            if cfg.afk_enabled && cfg.afk_auto_secs > 0 {
                for (&key, &last) in &st.last_activity {
                    if now.saturating_sub(last) >= cfg.afk_auto_secs && !st.afk_players.contains(&key)
                    {
                        auto_afk.push(key);
                    }
                }
                for key in &auto_afk {
                    st.afk_players.insert(*key);
                }
            }
        }

        for (uid, rem, total) in reminders {
            if let Some(p) = server_ref.get_player_by_uuid(uid) {
                p.show_actionbar(warmup_bar(rem, total, cfg.lang));
                play_sound(&p, Sound::UiButtonClick, 0.25, 1.0 + (total.saturating_sub(rem) as f32) * 0.08);
            }
        }
        for req in ready {
            execute_pending_target(&server_ref, req, &cfg).await;
        }
        if !auto_afk.is_empty() {
            let online = server_ref.get_all_players();
            for p in online {
                if auto_afk.contains(&uuid_key(p.get_id())) {
                    broadcast_afk_state(&server_ref, &p, true, &cfg);
                }
            }
        }
    });
    if let Ok(mut slot) = TICK_TASK_ID.lock() {
        *slot = Some(task_id);
    }
}

fn require_player(sender: &CommandSender, lang: Lang) -> std::result::Result<Player, CommandError> {
    sender.as_player().ok_or_else(|| {
        err_cmd(tr(
            lang,
            "This command can only be used in-game.",
            "Perintah ini hanya bisa dipakai di dalam game.",
        ))
    })
}

fn get_string_arg(args: &ConsumedArgs, key: &str) -> Option<String> {
    match args.get_value(key) {
        Arg::Simple(s) | Arg::Msg(s) => Some(s),
        _ => None,
    }
}

fn get_int_arg(args: &ConsumedArgs, key: &str) -> Option<i32> {
    match args.get_value(key) {
        Arg::Num(Ok(Number::Int32(n))) => Some(n),
        Arg::Num(Ok(Number::Int64(n))) => i32::try_from(n).ok(),
        _ => None,
    }
}

async fn do_sethome(player: &Player, raw_name: &str) -> std::result::Result<i32, CommandError> {
    let cfg = current_config();
    let home_name = normalize_key(raw_name).map_err(|_| {
        err_cmd(tr(
            cfg.lang,
            "Home name must be 1-24 letters, numbers, '_' or '-'.",
            "Nama home harus 1-24 huruf, angka, '_' atau '-'.",
        ))
    })?;
    let max_homes = if player.has_permission(PERM_VIP_HOMES.to_string()).await
        || player.has_permission(PERM_ADMIN.to_string()).await
    {
        cfg.vip_max_homes
    } else {
        cfg.default_max_homes
    };
    let owner = uuid_hex(player.get_id());
    let loc = player_location(player);

    let result = STATE.lock().ok().map(|mut st| {
        let map = st.homes.entry(owner).or_default();
        if !map.contains_key(&home_name) && map.len() >= max_homes {
            return Err(max_homes);
        }
        map.insert(home_name.clone(), loc.clone());
        Ok(())
    });

    match result {
        Some(Ok(())) => {
            persist_homes();
            play_sound(player, Sound::EntityExperienceOrbPickup, 0.55, 1.2);
            send_ok(
                player,
                rgb_text(tr(cfg.lang, "Saved home ", "Home tersimpan: "), COLOR_CREAM)
                    .add_child(bold_text(&home_name, COLOR_ACCENT))
                    .add_child(rgb_text(" ", COLOR_MUTED))
                    .add_child(format_coords_tag(&loc)),
            );
            send_bar(
                player,
                "✔",
                COLOR_DONE,
                &format!("{} {home_name}", tr(cfg.lang, "Home saved:", "Home disimpan:")),
                COLOR_CREAM,
            );
            Ok(1)
        }
        Some(Err(limit)) => {
            play_sound(player, Sound::BlockNoteBlockBass, 0.5, 0.8);
            send_err(
                player,
                rgb_text(
                    tr(
                        cfg.lang,
                        "Home limit reached ",
                        "Batas maksimal home tercapai ",
                    ),
                    COLOR_CREAM,
                )
                .add_child(bold_text(&format!("({limit}/{limit})"), COLOR_WARN)),
            );
            Ok(0)
        }
        None => Ok(0),
    }
}

async fn do_home(server_ref: &Server, player: &Player, raw_name: &str) -> std::result::Result<i32, CommandError> {
    let cfg = current_config();
    let owner = uuid_hex(player.get_id());
    let requested = normalize_key(raw_name).unwrap_or_else(|_| "home".into());
    let loc = STATE.lock().ok().and_then(|st| {
        st.homes.get(&owner)?.get(&requested).cloned()
    });
    let Some(loc) = loc else {
        send_err(
            player,
            rgb_text(tr(cfg.lang, "Home not found: ", "Home tidak ditemukan: "), COLOR_CREAM)
                .add_child(bold_text(&requested, COLOR_WARN))
                .add_child(rgb_text(" • ", COLOR_MUTED))
                .add_child(rgb_text(tr(cfg.lang, "Try /homes", "Cek /homes"), COLOR_ACCENT)),
        );
        return Ok(0);
    };
    let bypass = has_bypass(player).await;
    if !check_cooldown(player, "home", &cfg, bypass) {
        return Ok(0);
    }
    queue_or_run_teleport(
        server_ref,
        player,
        PendingTarget::Fixed {
            loc,
            label: format!("home {requested}"),
            bucket: "home",
            cooldown_secs: cfg.home_cooldown_secs,
        },
        &cfg,
        bypass,
    )
    .await;
    Ok(1)
}

struct SetHomeCmd(bool);
impl CommandHandler for SetHomeCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let name = if self.0 {
            get_string_arg(&args, "name").unwrap_or_else(|| "home".into())
        } else {
            "home".into()
        };
        do_sethome(&player, &name).await
    }
}

struct HomeCmd(bool);
impl CommandHandler for HomeCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let name = if self.0 {
            get_string_arg(&args, "name").unwrap_or_else(|| "home".into())
        } else {
            "home".into()
        };
        do_home(&server_ref, &player, &name).await
    }
}

struct DelHomeCmd;
impl CommandHandler for DelHomeCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let name = get_string_arg(&args, "name").unwrap_or_else(|| "home".into());
        let key = normalize_key(&name).unwrap_or(name);
        let owner = uuid_hex(player.get_id());
        let removed = STATE
            .lock()
            .ok()
            .and_then(|mut st| st.homes.get_mut(&owner)?.remove(&key))
            .is_some();
        if removed {
            persist_homes();
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Deleted home ", "Home dihapus: "), COLOR_CREAM)
                    .add_child(bold_text(&key, COLOR_ACCENT)),
            );
            Ok(1)
        } else {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "Home not found: ", "Home tidak ditemukan: "), COLOR_CREAM)
                    .add_child(bold_text(&key, COLOR_WARN)),
            );
            Ok(0)
        }
    }
}

struct HomesCmd;
impl CommandHandler for HomesCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let owner = uuid_hex(player.get_id());
        let max_homes = if player.has_permission(PERM_VIP_HOMES.to_string()).await
            || player.has_permission(PERM_ADMIN.to_string()).await
        {
            cfg.vip_max_homes
        } else {
            cfg.default_max_homes
        };
        let mut names: Vec<String> = STATE
            .lock()
            .ok()
            .and_then(|st| st.homes.get(&owner).map(|m| m.keys().cloned().collect()))
            .unwrap_or_default();
        names.sort_unstable();
        if names.is_empty() {
            send_info(
                &player,
                rgb_text(
                    tr(
                        cfg.lang,
                        "No homes saved yet. Use ",
                        "Belum ada home. Gunakan ",
                    ),
                    COLOR_MUTED,
                )
                .add_child(rgb_text("/sethome [name]", COLOR_ACCENT)),
            );
        } else {
            let mut list = nx_header(&format!(
                "{} ({}/{max_homes})",
                tr(cfg.lang, "Homes", "Daftar Home"),
                names.len()
            ))
            .add_child(rgb_text("  ", COLOR_MUTED));
            for (idx, h) in names.iter().enumerate() {
                if idx > 0 {
                    list = list.add_child(rgb_text(" • ", COLOR_DIVIDER));
                }
                list = list.add_child(rgb_text(h, COLOR_ACCENT));
            }
            player.send_system_message(list, false);
        }
        Ok(1)
    }
}

struct SpawnCmd;
impl CommandHandler for SpawnCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "spawn", &cfg, bypass) {
            return Ok(0);
        }
        let Some(loc) = resolve_spawn_location(&server_ref, &player.get_world()) else {
            return Err(err_cmd(tr(
                cfg.lang,
                "Spawn location is unavailable.",
                "Lokasi spawn belum tersedia.",
            )));
        };
        queue_or_run_teleport(
            &server_ref,
            &player,
            PendingTarget::Fixed {
                loc,
                label: "spawn".into(),
                bucket: "spawn",
                cooldown_secs: cfg.spawn_cooldown_secs,
            },
            &cfg,
            bypass,
        )
        .await;
        Ok(1)
    }
}

struct SetSpawnCmd;
impl CommandHandler for SetSpawnCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let loc = player_location(&player);
        let world = player.get_world();
        world.set_spawn_location(WorldSpawnLocation {
            pos: BlockPos {
                x: loc.x.floor() as i32,
                y: loc.y.floor() as i32,
                z: loc.z.floor() as i32,
            },
            yaw: loc.yaw,
            pitch: loc.pitch,
        });
        if let Ok(mut st) = STATE.lock() {
            st.spawn = Some(loc.clone());
        }
        persist_spawn();
        play_sound(&player, Sound::EntityExperienceOrbPickup, 0.6, 1.15);
        send_ok(
            &player,
            rgb_text(tr(cfg.lang, "Spawn updated in ", "Spawn diatur di "), COLOR_CREAM)
                .add_child(bold_text(&loc.world, COLOR_ACCENT))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&loc)),
        );
        Ok(1)
    }
}

struct SetWarpCmd;
impl CommandHandler for SetWarpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let raw = get_string_arg(&args, "name").unwrap_or_default();
        let warp_name = normalize_key(&raw).map_err(|_| {
            err_cmd(tr(
                cfg.lang,
                "Warp name must be 1-24 letters, numbers, '_' or '-'.",
                "Nama warp harus 1-24 huruf, angka, '_' atau '-'.",
            ))
        })?;
        let loc = player_location(&player);
        if let Ok(mut st) = STATE.lock() {
            st.warps.insert(warp_name.clone(), loc.clone());
        }
        persist_warps();
        play_sound(&player, Sound::EntityExperienceOrbPickup, 0.6, 1.2);
        send_ok(
            &player,
            rgb_text(tr(cfg.lang, "Saved warp ", "Warp tersimpan: "), COLOR_CREAM)
                .add_child(bold_text(&warp_name, COLOR_ACCENT))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&loc)),
        );
        Ok(1)
    }
}

struct DelWarpCmd;
impl CommandHandler for DelWarpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !sender.is_console() && !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw = get_string_arg(&args, "name").unwrap_or_default();
        let warp_name = normalize_key(&raw).unwrap_or(raw);
        let removed = STATE
            .lock()
            .ok()
            .and_then(|mut st| st.warps.remove(&warp_name))
            .is_some();
        if removed {
            persist_warps();
            sender.send_message(nx_ok(
                rgb_text(tr(cfg.lang, "Deleted warp ", "Warp dihapus: "), COLOR_CREAM)
                    .add_child(bold_text(&warp_name, COLOR_ACCENT)),
            ));
            Ok(1)
        } else {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Warp not found: ", "Warp tidak ditemukan: "), COLOR_CREAM)
                    .add_child(bold_text(&warp_name, COLOR_WARN)),
            ));
            Ok(0)
        }
    }
}

struct WarpCmd;
impl CommandHandler for WarpCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let raw = get_string_arg(&args, "name").unwrap_or_default();
        let warp_name = normalize_key(&raw).unwrap_or(raw);
        let loc = STATE.lock().ok().and_then(|st| st.warps.get(&warp_name).cloned());
        let Some(loc) = loc else {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "Warp not found: ", "Warp tidak ditemukan: "), COLOR_CREAM)
                    .add_child(bold_text(&warp_name, COLOR_WARN))
                    .add_child(rgb_text(" • ", COLOR_MUTED))
                    .add_child(rgb_text(tr(cfg.lang, "Try /warps", "Cek /warps"), COLOR_ACCENT)),
            );
            return Ok(0);
        };
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "warp", &cfg, bypass) {
            return Ok(0);
        }
        queue_or_run_teleport(
            &server_ref,
            &player,
            PendingTarget::Fixed {
                loc,
                label: format!("warp {warp_name}"),
                bucket: "warp",
                cooldown_secs: cfg.warp_cooldown_secs,
            },
            &cfg,
            bypass,
        )
        .await;
        Ok(1)
    }
}

struct WarpsCmd;
impl CommandHandler for WarpsCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let mut names: Vec<String> = STATE
            .lock()
            .ok()
            .map(|st| st.warps.keys().cloned().collect())
            .unwrap_or_default();
        names.sort_unstable();
        if names.is_empty() {
            sender.send_message(nx_info(rgb_text(
                tr(cfg.lang, "No server warps have been set yet.", "Belum ada warp yang dibuat."),
                COLOR_MUTED,
            )));
        } else {
            let mut list = nx_header(&format!(
                "{} ({})",
                tr(cfg.lang, "Warps", "Daftar Warp"),
                names.len()
            ))
            .add_child(rgb_text("  ", COLOR_MUTED));
            for (idx, w) in names.iter().enumerate() {
                if idx > 0 {
                    list = list.add_child(rgb_text(" • ", COLOR_DIVIDER));
                }
                list = list.add_child(rgb_text(w, COLOR_ACCENT));
            }
            sender.send_message(list);
        }
        Ok(1)
    }
}

struct RtpCmd;
impl CommandHandler for RtpCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        if !cfg.rtp_enabled {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "RTP is currently disabled.", "RTP sedang dinonaktifkan."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "rtp", &cfg, bypass) {
            return Ok(0);
        }
        queue_or_run_teleport(&server_ref, &player, PendingTarget::Rtp, &cfg, bypass).await;
        Ok(1)
    }
}

struct BackCmd;
impl CommandHandler for BackCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let key = uuid_key(player.get_id());
        let saved = STATE.lock().ok().and_then(|st| st.last_back.get(&key).cloned());
        let loc = saved.or_else(|| {
            let (dim, pos) = player.get_last_death_location()?;
            Some(Location {
                world: dim,
                x: pos.x as f64 + 0.5,
                y: pos.y as f64,
                z: pos.z as f64 + 0.5,
                yaw: player.get_yaw(),
                pitch: player.get_pitch(),
            })
        });
        let Some(loc) = loc else {
            send_info(
                &player,
                rgb_text(
                    tr(
                        cfg.lang,
                        "No previous location saved yet.",
                        "Belum ada lokasi sebelumnya yang tersimpan.",
                    ),
                    COLOR_MUTED,
                ),
            );
            return Ok(0);
        };
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "back", &cfg, bypass) {
            return Ok(0);
        }
        queue_or_run_teleport(
            &server_ref,
            &player,
            PendingTarget::Fixed {
                loc,
                label: tr(cfg.lang, "previous location", "lokasi sebelumnya").to_string(),
                bucket: "back",
                cooldown_secs: cfg.back_cooldown_secs,
            },
            &cfg,
            bypass,
        )
        .await;
        Ok(1)
    }
}

async fn send_tpa_request(server_ref: &Server, sender: &CommandSender, target_name: &str, kind: TpaKind) -> std::result::Result<i32, CommandError> {
    let cfg = current_config();
    let player = require_player(sender, cfg.lang)?;
    let Some(target) = find_online_player(server_ref, target_name) else {
        send_err(
            &player,
            rgb_text(tr(cfg.lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                .add_child(bold_text(target_name, COLOR_WARN)),
        );
        return Ok(0);
    };
    if uuid_key(target.get_id()) == uuid_key(player.get_id()) {
        send_err(
            &player,
            rgb_text(
                tr(cfg.lang, "You cannot send a request to yourself.", "Tidak bisa mengirim request ke diri sendiri."),
                COLOR_WARN,
            ),
        );
        return Ok(0);
    }
    let bypass = has_bypass(&player).await;
    if !check_cooldown(&player, "tpa", &cfg, bypass) {
        return Ok(0);
    }
    let from_name = player.get_name();
    let to_name = target.get_name();
    if let Ok(mut st) = STATE.lock() {
        st.tpa.push(TpaRequest {
            from_uuid_hex: uuid_hex(player.get_id()),
            from_name: from_name.clone(),
            to_uuid_hex: uuid_hex(target.get_id()),
            kind,
            expires_at: now_unix_secs() + cfg.tpa_expire_secs,
        });
    }
    play_sound(&player, Sound::UiButtonClick, 0.45, 1.25);
    play_sound(&target, Sound::BlockNoteBlockPling, 0.55, 1.3);
    let sent_action = match kind {
        TpaKind::ToTarget => tr(cfg.lang, "Teleport request sent to ", "Request teleport dikirim ke "),
        TpaKind::TargetHere => tr(cfg.lang, "Summon request sent to ", "Request TP ke kamu dikirim ke "),
    };
    send_tp(
        &player,
        rgb_text(sent_action, COLOR_CREAM)
            .add_child(bold_text(&to_name, COLOR_ACCENT))
            .add_child(rgb_text(&format!(" ({}s)", cfg.tpa_expire_secs), COLOR_MUTED)),
    );
    let recv_action = match kind {
        TpaKind::ToTarget => tr(cfg.lang, " wants to teleport to you", " ingin teleport ke kamu"),
        TpaKind::TargetHere => tr(cfg.lang, " wants you to teleport to them", " memintamu teleport ke lokasinya"),
    };
    target.send_system_message(nx_divider(), false);
    send_tp(
        &target,
        bold_text(&from_name, COLOR_ACCENT).add_child(rgb_text(recv_action, COLOR_CREAM)),
    );
    target.send_system_message(
        rgb_text("     ", COLOR_MUTED)
            .add_child(bold_text("[✔ /tpaccept]", COLOR_DONE))
            .add_child(rgb_text("   ", COLOR_MUTED))
            .add_child(bold_text("[✖ /tpdeny]", COLOR_WARN))
            .add_child(rgb_text(&format!("  ({}s)", cfg.tpa_expire_secs), COLOR_MUTED)),
        false,
    );
    target.send_system_message(nx_divider(), false);
    send_bar(
        &target,
        "✦",
        COLOR_INFO,
        &format!(
            "{from_name} • {}",
            tr(cfg.lang, "TPA Request (/tpaccept)", "Request TPA (/tpaccept)")
        ),
        COLOR_CREAM,
    );
    Ok(1)
}

struct TpaCmd;
impl CommandHandler for TpaCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let target = get_string_arg(&args, "player").unwrap_or_default();
        send_tpa_request(&server_ref, &sender, &target, TpaKind::ToTarget).await
    }
}

struct TpaHereCmd;
impl CommandHandler for TpaHereCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let target = get_string_arg(&args, "player").unwrap_or_default();
        send_tpa_request(&server_ref, &sender, &target, TpaKind::TargetHere).await
    }
}

struct TpAcceptCmd(bool);
impl CommandHandler for TpAcceptCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let target = require_player(&sender, cfg.lang)?;
        let filter = if self.0 {
            get_string_arg(&args, "player")
        } else {
            None
        };
        let now = now_unix_secs();
        let req = STATE.lock().ok().and_then(|mut st| {
            st.tpa
                .take_for_target(&uuid_hex(target.get_id()), filter.as_deref(), now)
        });
        let Some(req) = req else {
            send_info(
                &target,
                rgb_text(
                    tr(cfg.lang, "No pending teleport requests found.", "Tidak ada request teleport aktif."),
                    COLOR_MUTED,
                ),
            );
            return Ok(0);
        };
        let Some(requester) = find_online_player(&server_ref, &req.from_name) else {
            send_err(
                &target,
                bold_text(&req.from_name, COLOR_ACCENT)
                    .add_child(rgb_text(tr(cfg.lang, " is no longer online.", " sudah offline."), COLOR_WARN)),
            );
            return Ok(0);
        };
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.45, 1.25);
        play_sound(&requester, Sound::EntityExperienceOrbPickup, 0.5, 1.35);
        send_ok(
            &target,
            rgb_text(tr(cfg.lang, "Accepted request from ", "Menerima request dari "), COLOR_CREAM)
                .add_child(bold_text(&req.from_name, COLOR_ACCENT)),
        );
        send_ok(
            &requester,
            bold_text(&target.get_name(), COLOR_ACCENT)
                .add_child(rgb_text(tr(cfg.lang, " accepted your teleport request.", " menerima request teleport kamu."), COLOR_CREAM)),
        );
        let req_bypass = has_bypass(&requester).await;
        match req.kind {
            TpaKind::ToTarget => {
                queue_or_run_teleport(
                    &server_ref,
                    &requester,
                    PendingTarget::Tpa {
                        target_uuid: target.get_id(),
                        target_name: target.get_name(),
                        requester_hex: req.from_uuid_hex,
                    },
                    &cfg,
                    req_bypass,
                )
                .await;
            }
            TpaKind::TargetHere => {
                let target_bypass = has_bypass(&target).await;
                queue_or_run_teleport(
                    &server_ref,
                    &target,
                    PendingTarget::Tpa {
                        target_uuid: requester.get_id(),
                        target_name: requester.get_name(),
                        requester_hex: req.from_uuid_hex,
                    },
                    &cfg,
                    target_bypass,
                )
                .await;
            }
        }
        Ok(1)
    }
}

struct TpDenyCmd(bool);
impl CommandHandler for TpDenyCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let target = require_player(&sender, cfg.lang)?;
        let filter = if self.0 {
            get_string_arg(&args, "player")
        } else {
            None
        };
        let now = now_unix_secs();
        let req = STATE.lock().ok().and_then(|mut st| {
            st.tpa
                .take_for_target(&uuid_hex(target.get_id()), filter.as_deref(), now)
        });
        let Some(req) = req else {
            send_info(
                &target,
                rgb_text(
                    tr(cfg.lang, "No pending teleport requests found.", "Tidak ada request teleport aktif."),
                    COLOR_MUTED,
                ),
            );
            return Ok(0);
        };
        play_sound(&target, Sound::BlockNoteBlockBass, 0.4, 0.9);
        send_info(
            &target,
            rgb_text(tr(cfg.lang, "Denied request from ", "Menolak request dari "), COLOR_MUTED)
                .add_child(bold_text(&req.from_name, COLOR_CREAM)),
        );
        if let Some(requester) = find_online_player(&server_ref, &req.from_name) {
            play_sound(&requester, Sound::BlockNoteBlockBass, 0.45, 0.85);
            send_err(
                &requester,
                bold_text(&target.get_name(), COLOR_ACCENT)
                    .add_child(rgb_text(tr(cfg.lang, " denied your teleport request.", " menolak request teleport kamu."), COLOR_CREAM)),
            );
        }
        Ok(1)
    }
}

struct TpCancelCmd;
impl CommandHandler for TpCancelCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let count = STATE
            .lock()
            .ok()
            .map(|mut st| st.tpa.cancel_from_sender(&uuid_hex(player.get_id())))
            .unwrap_or(0);
        if count > 0 {
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Cancelled pending requests: ", "Request teleport dibatalkan: "), COLOR_CREAM)
                    .add_child(bold_text(&count.to_string(), COLOR_ACCENT)),
            );
        } else {
            send_info(
                &player,
                rgb_text(
                    tr(cfg.lang, "No outgoing teleport requests to cancel.", "Tidak ada request keluar untuk dibatalkan."),
                    COLOR_MUTED,
                ),
            );
        }
        Ok(1)
    }
}

fn send_pm(sender: &Player, target: &Player, message: &str) {
    let s_name = sender.get_name();
    let t_name = target.get_name();
    if let Ok(mut st) = STATE.lock() {
        st.last_reply.insert(uuid_key(sender.get_id()), target.get_id());
        st.last_reply.insert(uuid_key(target.get_id()), sender.get_id());
    }
    let out_msg = bold_text("[PM] ", COLOR_ACCENT)
        .add_child(rgb_text("You", COLOR_MUTED))
        .add_child(rgb_text(" → ", COLOR_DIVIDER))
        .add_child(bold_text(&t_name, COLOR_ACCENT))
        .add_child(rgb_text(" » ", COLOR_MUTED))
        .add_child(rgb_text(message, COLOR_CREAM));
    let in_msg = bold_text("[PM] ", COLOR_INFO)
        .add_child(bold_text(&s_name, COLOR_ACCENT))
        .add_child(rgb_text(" → ", COLOR_DIVIDER))
        .add_child(rgb_text("You", COLOR_MUTED))
        .add_child(rgb_text(" » ", COLOR_MUTED))
        .add_child(rgb_text(message, COLOR_CREAM));
    sender.send_system_message(out_msg, false);
    target.send_system_message(in_msg, false);
    send_bar(target, "✦", COLOR_INFO, &format!("PM • {s_name}"), COLOR_CREAM);
    play_sound(target, Sound::EntityExperienceOrbPickup, 0.35, 1.5);
}

struct PmCmd;
impl CommandHandler for PmCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let target_name = get_string_arg(&args, "player").unwrap_or_default();
        let msg = get_string_arg(&args, "message").unwrap_or_default();
        if msg.trim().is_empty() {
            return Ok(0);
        }
        let Some(target) = find_online_player(&server_ref, &target_name) else {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                    .add_child(bold_text(&target_name, COLOR_WARN)),
            );
            return Ok(0);
        };
        send_pm(&player, &target, &msg);
        Ok(1)
    }
}

struct ReplyCmd;
impl CommandHandler for ReplyCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let msg = get_string_arg(&args, "message").unwrap_or_default();
        if msg.trim().is_empty() {
            return Ok(0);
        }
        let partner = STATE
            .lock()
            .ok()
            .and_then(|st| st.last_reply.get(&uuid_key(player.get_id())).copied());
        let Some(partner_id) = partner else {
            send_info(
                &player,
                rgb_text(tr(cfg.lang, "No one to reply to yet.", "Belum ada pesan untuk dibalas."), COLOR_MUTED),
            );
            return Ok(0);
        };
        let Some(target) = server_ref.get_player_by_uuid(partner_id) else {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "That player is no longer online.", "Player tersebut sudah offline."), COLOR_WARN),
            );
            return Ok(0);
        };
        send_pm(&player, &target, &msg);
        Ok(1)
    }
}

struct AfkCmd;
impl CommandHandler for AfkCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        if !cfg.afk_enabled {
            send_info(
                &player,
                rgb_text(tr(cfg.lang, "AFK mode is disabled.", "Fitur AFK sedang nonaktif."), COLOR_MUTED),
            );
            return Ok(0);
        }
        let key = uuid_key(player.get_id());
        let now_afk = if let Ok(mut st) = STATE.lock() {
            if st.afk_players.remove(&key) {
                st.last_activity.insert(key, now_unix_secs());
                false
            } else {
                st.afk_players.insert(key);
                true
            }
        } else {
            return Ok(0);
        };
        broadcast_afk_state(&server_ref, &player, now_afk, &cfg);
        Ok(1)
    }
}

struct PingCmd(bool);
impl CommandHandler for PingCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let target = if self.0 {
            let name = get_string_arg(&args, "player").unwrap_or_default();
            let Some(p) = find_online_player(&server_ref, &name) else {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                        .add_child(bold_text(&name, COLOR_WARN)),
                ));
                return Ok(0);
            };
            p
        } else {
            require_player(&sender, cfg.lang)?
        };
        let ping = target.get_ping();
        let (color, quality) = if ping < 80 {
            (COLOR_DONE, tr(cfg.lang, "Good", "Lancar"))
        } else if ping < 180 {
            (COLOR_ACCENT, tr(cfg.lang, "Fair", "Sedang"))
        } else {
            (COLOR_WARN, tr(cfg.lang, "High", "Tinggi"))
        };
        sender.send_message(nx_info(
            bold_text(&target.get_name(), COLOR_ACCENT)
                .add_child(rgb_text(" • Ping: ", COLOR_CREAM))
                .add_child(bold_text(&format!("{ping}ms"), color))
                .add_child(rgb_text(&format!(" ({quality})"), COLOR_MUTED)),
        ));
        Ok(1)
    }
}

struct SeenCmd;
impl CommandHandler for SeenCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let name = get_string_arg(&args, "player").unwrap_or_default();
        if let Some(p) = find_online_player(&server_ref, &name) {
            let afk = STATE
                .lock()
                .ok()
                .is_some_and(|st| st.afk_players.contains(&uuid_key(p.get_id())));
            let (status, st_color) = if afk {
                (tr(cfg.lang, "Online (AFK)", "Online (AFK)"), COLOR_ACCENT)
            } else {
                (tr(cfg.lang, "Online now", "Sedang online"), COLOR_DONE)
            };
            sender.send_message(nx_info(
                bold_text(&p.get_name(), COLOR_ACCENT)
                    .add_child(rgb_text(" • ", COLOR_MUTED))
                    .add_child(bold_text(status, st_color)),
            ));
            return Ok(1);
        }
        let lower = normalize_username(&name);
        let rec = STATE.lock().ok().and_then(|st| st.seen.get(&lower).cloned());
        let Some(rec) = rec else {
            sender.send_message(nx_info(
                rgb_text(tr(cfg.lang, "No record found for ", "Belum ada data untuk "), COLOR_MUTED)
                    .add_child(bold_text(&name, COLOR_CREAM)),
            ));
            return Ok(0);
        };
        let ago = format_duration(now_unix_secs().saturating_sub(rec.last_seen));
        let last_loc = Location {
            world: rec.world.clone(),
            x: rec.x,
            y: rec.y,
            z: rec.z,
            yaw: 0.0,
            pitch: 0.0,
        };
        sender.send_message(nx_info(
            bold_text(&rec.exact_name, COLOR_ACCENT)
                .add_child(rgb_text(tr(cfg.lang, " • Last seen ", " • Terakhir online "), COLOR_CREAM))
                .add_child(bold_text(&ago, COLOR_INFO))
                .add_child(rgb_text(tr(cfg.lang, " ago • ", " lalu • "), COLOR_MUTED))
                .add_child(rgb_text(&rec.world, COLOR_MUTED))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&last_loc)),
        ));
        Ok(1)
    }
}

struct NearCmd(bool);
impl CommandHandler for NearCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let radius = if self.0 {
            get_int_arg(&args, "radius")
                .map(|n| (n.max(10) as u32).min(cfg.near_max_radius))
                .unwrap_or(cfg.near_default_radius)
        } else {
            cfg.near_default_radius
        };
        let (px, py, pz) = player.get_position();
        let my_world = player.get_world().get_name();
        let my_key = uuid_key(player.get_id());
        let r_sq = (radius as f64) * (radius as f64);
        let mut found: Vec<(f64, String)> = server_ref
            .get_all_players()
            .into_iter()
            .filter(|p| uuid_key(p.get_id()) != my_key && p.get_world().get_name() == my_world)
            .filter_map(|p| {
                let (x, y, z) = p.get_position();
                let d_sq = (x - px).powi(2) + (y - py).powi(2) + (z - pz).powi(2);
                if d_sq <= r_sq {
                    Some((d_sq.sqrt(), p.get_name()))
                } else {
                    None
                }
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        if found.is_empty() {
            send_info(
                &player,
                rgb_text(
                    &format!(
                        "{} {radius}m.",
                        tr(cfg.lang, "No players within ", "Tidak ada player dalam radius ")
                    ),
                    COLOR_MUTED,
                ),
            );
        } else {
            let mut list = nx_header(&format!(
                "{} ({radius}m)",
                tr(cfg.lang, "Nearby", "Di Sekitar")
            ))
            .add_child(rgb_text("  ", COLOR_MUTED));
            for (idx, (d, n)) in found.iter().enumerate() {
                if idx > 0 {
                    list = list.add_child(rgb_text(" • ", COLOR_DIVIDER));
                }
                list = list
                    .add_child(rgb_text(n, COLOR_ACCENT))
                    .add_child(rgb_text(&format!(" ({:.0}m)", d), COLOR_INFO));
            }
            player.send_system_message(list, false);
        }
        Ok(1)
    }
}

struct RulesCmd;
impl CommandHandler for RulesCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        sender.send_message(nx_divider());
        sender.send_message(nx_header(tr(cfg.lang, "Server Rules", "Aturan Server")));
        for line in &cfg.rules {
            sender.send_message(
                rgb_text("  ◆ ", COLOR_ACCENT).add_child(rgb_text(line, COLOR_CREAM)),
            );
        }
        sender.send_message(nx_divider());
        Ok(1)
    }
}

struct EnderChestCmd;
impl CommandHandler for EnderChestCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        player.open_ender_chest().await;
        play_sound(&player, Sound::BlockBarrelOpen, 0.5, 1.1);
        send_bar(&player, "✦", COLOR_INFO, tr(cfg.lang, "Ender Chest opened", "Ender Chest dibuka"), COLOR_CREAM);
        Ok(1)
    }
}

struct TrashCmd;
impl CommandHandler for TrashCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let title = TextComponent::text(tr(cfg.lang, "Trash (Discards on Close)", "Tempat Sampah"))
            .color_rgb(TITLE_CHARCOAL)
            .bold(true);
        let gui = Gui::new(Screen::Generic9x3, title);
        gui.set_allow_grab_items(true).await;
        gui.set_allow_put_items(true).await;
        player.open_gui(gui).await;
        send_bar(&player, "•", COLOR_MUTED, tr(cfg.lang, "Items inside will be discarded on close", "Item di dalam akan terhapus saat ditutup"), COLOR_CREAM);
        Ok(1)
    }
}

struct HatCmd;
impl CommandHandler for HatCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let inv = player.get_inventory();
        let Some(hand_item) = inv.get_main_hand() else {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "Hold an item in your main hand first.", "Pegang item di tangan utama terlebih dahulu."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        };
        let old_helmet = inv.get_helmet();
        inv.set_helmet(Some(hand_item)).await;
        inv.set_main_hand(old_helmet).await;
        inv.sync();
        play_sound(&player, Sound::ItemArmorEquipGeneric, 0.6, 1.1);
        send_ok(&player, rgb_text(tr(cfg.lang, "Enjoy your new hat!", "Item berhasil dipasang jadi topi!"), COLOR_CREAM));
        Ok(1)
    }
}

async fn check_utility_perm(sender: &CommandSender) -> bool {
    sender.is_console()
        || sender.has_permission(PERM_UTILITY.to_string()).await
        || sender.has_permission(PERM_ADMIN.to_string()).await
}

async fn resolve_target_or_self(
    sender: &CommandSender,
    server_ref: &Server,
    args: &ConsumedArgs,
    has_player_arg: bool,
    lang: Lang,
) -> std::result::Result<Player, CommandError> {
    if has_player_arg {
        let name = get_string_arg(args, "player").unwrap_or_default();
        if !sender.is_console() && !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        return find_online_player(server_ref, &name).ok_or_else(|| {
            CommandError::CommandFailed(nx_err(
                rgb_text(tr(lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                    .add_child(bold_text(&name, COLOR_WARN)),
            ))
        });
    }
    require_player(sender, lang)
}

struct HealCmd(bool);
impl CommandHandler for HealCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, cfg.lang).await?;
        let bypass = sender.is_console() || sender.has_permission(PERM_ADMIN.to_string()).await;
        if !check_cooldown(&target, "heal", &cfg, bypass) {
            return Ok(0);
        }
        let max_hp = target.get_max_health();
        target.set_health(max_hp);
        target.set_food_level(20).await;
        target.set_saturation(20.0);
        target.set_exhaustion(0.0);
        target.clear_effects();
        target.as_entity().set_fire_ticks(0);
        set_cooldown_for_hex(&uuid_hex(target.get_id()), "heal", cfg.heal_cooldown_secs, bypass);
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.55, 1.3);
        notify_staff_action(
            &sender,
            &target,
            rgb_text(tr(cfg.lang, "Health, hunger, and effects restored.", "HP, lapar, dan efek negatif dipulihkan."), COLOR_CREAM),
            rgb_text(tr(cfg.lang, "Healed ", "Memulihkan "), COLOR_CREAM).add_child(bold_text(&target.get_name(), COLOR_ACCENT)),
        );
        Ok(1)
    }
}

struct FeedCmd(bool);
impl CommandHandler for FeedCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, cfg.lang).await?;
        let bypass = sender.is_console() || sender.has_permission(PERM_ADMIN.to_string()).await;
        if !check_cooldown(&target, "feed", &cfg, bypass) {
            return Ok(0);
        }
        target.set_food_level(20).await;
        target.set_saturation(20.0);
        target.set_exhaustion(0.0);
        set_cooldown_for_hex(&uuid_hex(target.get_id()), "feed", cfg.feed_cooldown_secs, bypass);
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.5, 1.2);
        notify_staff_action(
            &sender,
            &target,
            rgb_text(tr(cfg.lang, "Your hunger has been restored.", "Lapar sudah terisi penuh."), COLOR_CREAM),
            rgb_text(tr(cfg.lang, "Fed ", "Mengisi lapar "), COLOR_CREAM).add_child(bold_text(&target.get_name(), COLOR_ACCENT)),
        );
        Ok(1)
    }
}

struct FlyCmd(bool);
impl CommandHandler for FlyCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, cfg.lang).await?;
        let abilities = target.get_abilities();
        let new_allow = !abilities.allow_flying;
        target.set_allow_flight(new_allow);
        if !new_allow {
            target.set_flying(false);
        }
        let (state_lbl, st_color) = if new_allow {
            (tr(cfg.lang, "ENABLED", "AKTIF"), COLOR_DONE)
        } else {
            (tr(cfg.lang, "DISABLED", "NONAKTIF"), COLOR_WARN)
        };
        let target_msg = rgb_text(tr(cfg.lang, "Flight mode: ", "Mode terbang: "), COLOR_CREAM)
            .add_child(bold_text(state_lbl, st_color));
        let sender_msg = rgb_text(tr(cfg.lang, "Flight for ", "Mode terbang "), COLOR_CREAM)
            .add_child(bold_text(&target.get_name(), COLOR_ACCENT))
            .add_child(rgb_text(": ", COLOR_MUTED))
            .add_child(bold_text(state_lbl, st_color));
        notify_staff_action(&sender, &target, target_msg, sender_msg);
        send_bar(&target, "✦", st_color, &format!("Flight: {state_lbl}"), COLOR_CREAM);
        Ok(1)
    }
}

struct GodCmd(bool);
impl CommandHandler for GodCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, cfg.lang).await?;
        let next = !target.as_entity().is_invulnerable();
        target.set_invulnerable(next);
        let (state_lbl, st_color) = if next {
            (tr(cfg.lang, "ENABLED", "AKTIF"), COLOR_DONE)
        } else {
            (tr(cfg.lang, "DISABLED", "NONAKTIF"), COLOR_WARN)
        };
        let target_msg = rgb_text(tr(cfg.lang, "God mode: ", "God mode: "), COLOR_CREAM)
            .add_child(bold_text(state_lbl, st_color));
        let sender_msg = rgb_text("God mode ", COLOR_CREAM)
            .add_child(bold_text(&target.get_name(), COLOR_ACCENT))
            .add_child(rgb_text(": ", COLOR_MUTED))
            .add_child(bold_text(state_lbl, st_color));
        notify_staff_action(&sender, &target, target_msg, sender_msg);
        send_bar(&target, "✦", st_color, &format!("God mode: {state_lbl}"), COLOR_CREAM);
        Ok(1)
    }
}

struct SpeedCmd;
impl CommandHandler for SpeedCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let level = get_int_arg(&args, "value").unwrap_or(1).clamp(1, 10);
        let is_flying = player.is_flying();
        if is_flying {
            let speed = if level == 1 { 0.05 } else { (level as f32) * 0.05 };
            player.set_fly_speed(speed.clamp(0.05, 0.5));
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Fly speed set to ", "Kecepatan terbang diatur ke "), COLOR_CREAM)
                    .add_child(bold_text(&level.to_string(), COLOR_ACCENT)),
            );
        } else {
            let speed = if level == 1 { 0.1 } else { 0.1 + ((level - 1) as f32) * 0.05 };
            player.set_walk_speed(speed.clamp(0.1, 0.55));
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Walk speed set to ", "Kecepatan jalan diatur ke "), COLOR_CREAM)
                    .add_child(bold_text(&level.to_string(), COLOR_ACCENT)),
            );
        }
        Ok(1)
    }
}

struct RepairCmd;
impl CommandHandler for RepairCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let inv = player.get_inventory();
        let Some(item) = inv.get_main_hand() else {
            send_err(&player, rgb_text(tr(cfg.lang, "Hold an item first.", "Pegang item terlebih dahulu."), COLOR_WARN));
            return Ok(0);
        };
        if !item.is_damageable().await || item.get_damage().await <= 0 {
            send_info(&player, rgb_text(tr(cfg.lang, "This item does not need repair.", "Item ini tidak perlu diperbaiki."), COLOR_MUTED));
            return Ok(0);
        }
        item.set_damage(0).await;
        inv.set_main_hand(Some(item)).await;
        inv.sync();
        play_sound(&player, Sound::BlockAnvilUse, 0.5, 1.2);
        send_ok(&player, rgb_text(tr(cfg.lang, "Held item fully repaired!", "Item di tangan berhasil diperbaiki!"), COLOR_CREAM));
        Ok(1)
    }
}

struct NickCmd;
impl CommandHandler for NickCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let raw = get_string_arg(&args, "nick").unwrap_or_default();
        if raw.trim().eq_ignore_ascii_case("reset") || raw.trim().eq_ignore_ascii_case("off") {
            apply_nick(&player, "", &cfg);
            update_seen_record(&player, false, Some(String::new()));
            persist_seen();
            send_ok(&player, rgb_text(tr(cfg.lang, "Nickname reset to default.", "Nickname direset ke bawaan."), COLOR_CREAM));
            return Ok(1);
        }
        let Some(cleaned) = clean_nick(&raw, cfg.max_nick_len) else {
            send_err(
                &player,
                rgb_text(
                    &format!(
                        "{} (1-{} chars).",
                        tr(cfg.lang, "Invalid nickname length", "Panjang nickname tidak valid"),
                        cfg.max_nick_len
                    ),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        };
        apply_nick(&player, &cleaned, &cfg);
        update_seen_record(&player, false, Some(cleaned.clone()));
        persist_seen();
        send_ok(
            &player,
            rgb_text(tr(cfg.lang, "Nickname updated: ", "Nickname diubah: "), COLOR_CREAM)
                .add_child(parse_nick_component(&cleaned, cfg.allow_nick_colors)),
        );
        Ok(1)
    }
}

struct GamemodeShortcutCmd(GameMode, bool);
impl CommandHandler for GamemodeShortcutCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !check_utility_perm(&sender).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.1, cfg.lang).await?;
        let _ = target.set_gamemode(self.0).await;
        let label = match self.0 {
            GameMode::Survival => "Survival",
            GameMode::Creative => "Creative",
            GameMode::Adventure => "Adventure",
            GameMode::Spectator => "Spectator",
        };
        notify_staff_action(
            &sender,
            &target,
            rgb_text(tr(cfg.lang, "Gamemode set to ", "Gamemode diubah ke "), COLOR_CREAM)
                .add_child(bold_text(label, COLOR_ACCENT)),
            rgb_text(tr(cfg.lang, "Set gamemode of ", "Mengubah gamemode "), COLOR_CREAM)
                .add_child(bold_text(&target.get_name(), COLOR_ACCENT))
                .add_child(rgb_text(" → ", COLOR_MUTED))
                .add_child(bold_text(label, COLOR_ACCENT)),
        );
        Ok(1)
    }
}

struct EssVersionCmd;
impl CommandHandler for EssVersionCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        sender.send_message(nx_header(&format!("NXEssentials v{PLUGIN_VERSION}")));
        sender.send_message(
            rgb_text("  ", COLOR_MUTED)
                .add_child(rgb_text(
                    tr(
                        cfg.lang,
                        "Homes, warps, spawn, RTP, TPA, back, AFK, PM/reply & utilities by ",
                        "Home, warp, spawn, RTP, TPA, back, AFK, PM/reply & utilitas oleh ",
                    ),
                    COLOR_MUTED,
                ))
                .add_child(rgb_text(PLUGIN_AUTHOR, COLOR_ACCENT)),
        );
        Ok(1)
    }
}

struct EssHelpCmd;
impl CommandHandler for EssHelpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        sender.send_message(nx_divider());
        sender.send_message(nx_header(&format!("NXEssentials v{PLUGIN_VERSION}")));
        let groups: [(&str, &str); 5] = match cfg.lang {
            Lang::En => [
                ("Homes", "/sethome [name] • /home [name] • /delhome <name> • /homes"),
                ("Travel", "/spawn • /warp <name> • /warps • /rtp • /back"),
                ("TPA", "/tpa • /tpahere • /tpaccept • /tpdeny • /tpcancel"),
                ("Social", "/pm • /r • /afk • /ping • /seen • /near • /rules"),
                ("Tools", "/ec (/enderchest) • /trash (/disposal) • /hat"),
            ],
            Lang::Id => [
                ("Home", "/sethome [nama] • /home [nama] • /delhome <nama> • /homes"),
                ("Travel", "/spawn • /warp <nama> • /warps • /rtp • /back"),
                ("TPA", "/tpa • /tpahere • /tpaccept • /tpdeny • /tpcancel"),
                ("Sosial", "/pm • /r • /afk • /ping • /seen • /near • /rules"),
                ("Alat", "/ec (/enderchest) • /trash (/disposal) • /hat"),
            ],
        };
        for (label, cmds) in groups {
            sender.send_message(
                rgb_text("  ◆ ", COLOR_ACCENT)
                    .add_child(bold_text(&format!("{label}: "), COLOR_CREAM))
                    .add_child(rgb_text(cmds, COLOR_MUTED)),
            );
        }
        if check_utility_perm(&sender).await {
            sender.send_message(
                rgb_text("  ◆ ", COLOR_INFO)
                    .add_child(bold_text("Staff: ", COLOR_CREAM))
                    .add_child(rgb_text("/heal • /feed • /fly • /god • /speed • /repair • /nick • /gms /gmc /gma /gmsp", COLOR_MUTED)),
            );
        }
        if sender.is_console() || sender.has_permission(PERM_ADMIN.to_string()).await {
            sender.send_message(
                rgb_text("  ◆ ", COLOR_DONE)
                    .add_child(bold_text("Admin: ", COLOR_CREAM))
                    .add_child(rgb_text("/setspawn • /setwarp • /delwarp • /nxe admin reload", COLOR_MUTED)),
            );
        }
        sender.send_message(nx_divider());
        Ok(1)
    }
}

struct EssAdminReloadCmd;
impl CommandHandler for EssAdminReloadCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !sender.is_console() && !sender.has_permission(PERM_ADMIN.to_string()).await {
            return Err(CommandError::PermissionDenied);
        }
        let Some(dir) = current_data_dir() else {
            return Err(err_cmd("Data folder unavailable."));
        };
        let cfg = load_or_create_config(&dir).map_err(|err| err_cmd(&err))?;
        if let Ok(mut slot) = CONFIG.lock() {
            *slot = cfg.clone();
        }
        sender.send_message(nx_ok(rgb_text(
            tr(cfg.lang, "NXEssentials config reloaded.", "Config NXEssentials dimuat ulang."),
            COLOR_CREAM,
        )));
        Ok(1)
    }
}

struct JoinHandler;
impl EventHandler<PlayerJoinEvent> for JoinHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Ok(ev) = event.get() else { return };
        let cfg = current_config();
        let key = uuid_key(ev.player.get_id());
        let entity_id = ev.player.as_entity().get_id() as i32;
        let lower = normalize_username(&ev.player.get_name());
        let (is_first_join, saved_nick) = if let Ok(mut st) = STATE.lock() {
            st.entity_to_uuid.insert(entity_id, key);
            st.last_activity.insert(key, now_unix_secs());
            let prev = st.seen.get(&lower).cloned();
            (prev.is_none(), prev.map(|r| r.nick).unwrap_or_default())
        } else {
            (false, String::new())
        };
        if !saved_nick.is_empty() {
            apply_nick(&ev.player, &saved_nick, &cfg);
        }
        update_seen_record(&ev.player, true, None);
        if is_first_join && cfg.spawn_on_first_join
            && let Some(loc) = resolve_spawn_location(&server_ref, &ev.player.get_world())
            && let Some(w) = resolve_world(&server_ref, &loc.world)
        {
            ev.player
                .teleport((loc.x, loc.y, loc.z), Some(loc.yaw), Some(loc.pitch), w)
                .await;
        }
    }
}

struct LeaveHandler;
impl EventHandler<PlayerLeaveEvent> for LeaveHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        let entity_id = ev.player.as_entity().get_id() as i32;
        let hex = uuid_hex(ev.player.get_id());
        update_seen_record(&ev.player, true, None);
        if let Ok(mut st) = STATE.lock() {
            st.pending_tps.remove(&key);
            st.rtp_in_flight.remove(&key);
            st.last_activity.remove(&key);
            st.afk_players.remove(&key);
            st.entity_to_uuid.remove(&entity_id);
            st.tpa.clear_player(&hex);
        }
        persist_seen();
    }
}

struct DeathHandler;
impl EventHandler<PlayerDeathEvent> for DeathHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerDeathEvent>) {
        let Ok(ev) = event.get() else { return };
        let loc = player_location(&ev.player);
        if let Ok(mut st) = STATE.lock() {
            st.last_back.insert(uuid_key(ev.player.get_id()), loc);
        }
    }
}

struct RespawnHandler;
impl EventHandler<PlayerRespawnEvent> for RespawnHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerRespawnEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let cfg = current_config();
        if !cfg.spawn_on_respawn_without_bed || ev.player.get_respawn_location_full().is_some() {
            return;
        }
        if let Some(loc) = resolve_spawn_location(&server_ref, &ev.respawned_world)
            && let Some(w) = resolve_world(&server_ref, &loc.world)
        {
            ev.respawned_world = w;
            ev.position = (loc.x, loc.y, loc.z);
            ev.yaw = loc.yaw;
            ev.pitch = loc.pitch;
            let _ = event.set(ev);
        }
    }
}

struct MoveHandler;
impl EventHandler<PlayerMoveEvent> for MoveHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerMoveEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        let cfg = current_config();
        let moved_for_afk = moved_beyond(ev.from_position, ev.to_position, AFK_MOVE_THRESHOLD);
        let cancel_tp = if cfg.cancel_on_move {
            let cur_world = ev.player.get_world().get_name();
            if let Ok(mut st) = STATE.lock() {
                let hit = st.pending_tps.get(&key).is_some_and(|req| {
                    req.origin_world != cur_world
                        || moved_beyond(req.origin_pos, ev.to_position, MOVE_CANCEL_THRESHOLD)
                });
                if hit {
                    st.pending_tps.remove(&key);
                }
                hit
            } else {
                false
            }
        } else {
            false
        };
        if cancel_tp {
            play_sound(&ev.player, Sound::BlockNoteBlockBass, 0.5, 0.8);
            send_err(
                &ev.player,
                rgb_text(
                    tr(cfg.lang, "Teleport cancelled because you moved.", "Teleport dibatalkan karena kamu bergerak."),
                    COLOR_CREAM,
                ),
            );
            send_bar(
                &ev.player,
                "✖",
                COLOR_WARN,
                tr(cfg.lang, "Teleport cancelled (moved)", "Teleport batal (bergerak)"),
                COLOR_CREAM,
            );
            send_tp_title(
                &ev.player,
                tr(cfg.lang, "CANCELLED", "DIBATALKAN"),
                tr(cfg.lang, "You moved during warmup", "Kamu bergerak saat warmup"),
                COLOR_WARN,
            );
        }
        if moved_for_afk {
            mark_active(&ev.player, &server_ref, true);
        }
    }
}

struct DamageHandler;
impl EventHandler<EntityDamageEvent> for DamageHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, EntityDamageEvent>) {
        let Ok(ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.cancel_on_damage {
            return;
        }
        let cancelled_uid = if let Ok(mut st) = STATE.lock() {
            st.entity_to_uuid.get(&ev.entity_id).copied().and_then(|key| {
                st.pending_tps.remove(&key).map(|req| req.uuid)
            })
        } else {
            None
        };
        if let Some(uid) = cancelled_uid
            && let Some(p) = server_ref.get_player_by_uuid(uid)
        {
            play_sound(&p, Sound::BlockNoteBlockBass, 0.5, 0.8);
            send_err(
                &p,
                rgb_text(
                    tr(cfg.lang, "Teleport cancelled because you took damage.", "Teleport dibatalkan karena menerima damage."),
                    COLOR_CREAM,
                ),
            );
            send_bar(
                &p,
                "✖",
                COLOR_WARN,
                tr(cfg.lang, "Teleport cancelled (damage)", "Teleport batal (damage)"),
                COLOR_CREAM,
            );
            send_tp_title(
                &p,
                tr(cfg.lang, "CANCELLED", "DIBATALKAN"),
                tr(cfg.lang, "You took damage during warmup", "Kamu menerima damage saat warmup"),
                COLOR_WARN,
            );
        }
    }
}

struct ChatHandler;
impl EventHandler<PlayerChatEvent> for ChatHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerChatEvent>) {
        let Ok(ev) = event.get() else { return };
        mark_active(&ev.player, &server_ref, true);
    }
}

struct CommandPreprocessHandler;
impl EventHandler<PlayerCommandPreprocessEvent> for CommandPreprocessHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerCommandPreprocessEvent>) {
        let Ok(ev) = event.get() else { return };
        let trimmed = ev.command.trim().trim_start_matches('/');
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let bare = cmd.split_once(':').map(|(_, c)| c).unwrap_or(&cmd);
        if bare != "afk" {
            mark_active(&ev.player, &server_ref, true);
        }
        // Track vanilla whisper targets so /r works after /msg, /tell, or /w.
        if matches!(bare, "msg" | "tell" | "w")
            && let Some(target_name) = parts.next()
            && let Some(target) = find_online_player(&server_ref, target_name)
            && let Ok(mut st) = STATE.lock()
        {
            st.last_reply.insert(uuid_key(ev.player.get_id()), target.get_id());
            st.last_reply.insert(uuid_key(target.get_id()), ev.player.get_id());
        }
    }
}

struct NxEssentialsPlugin;

impl Plugin for NxEssentialsPlugin {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "nxessentials".into(),
            version: PLUGIN_VERSION.into(),
            authors: vec![PLUGIN_AUTHOR.into()],
            description: "Essential SMP commands: homes, warps, spawn, RTP, TPA, back, AFK, PM/reply, and utilities (requires NXCore) by JustSEMI.".into(),
            dependencies: vec!["nxcore".into()],
            permissions: vec!["fs.read.data".into(), "fs.write.data".into()],
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        let data_dir = PathBuf::from(context.get_data_folder());
        if let Ok(mut slot) = DATA_DIR.lock() {
            *slot = Some(data_dir.clone());
        }
        match load_or_create_config(&data_dir) {
            Ok(cfg) => {
                if let Ok(mut slot) = CONFIG.lock() {
                    *slot = cfg;
                }
            }
            Err(err) => warn!("{err} (path: {}); using default config.", data_dir.display()),
        }
        if let Ok(mut st) = STATE.lock() {
            st.homes = load_homes(&data_dir);
            st.warps = load_warps(&data_dir);
            st.spawn = load_spawn(&data_dir);
            st.seen = load_seen(&data_dir);
        }

        context.register_permission(&Permission {
            node: PERM_USE.to_string(),
            description: "Use NXEssentials player commands".to_string(),
            default: PermissionDefault::Allow,
            children: Vec::new(),
        })?;
        context.register_permission(&Permission {
            node: PERM_VIP_HOMES.to_string(),
            description: "Grant expanded VIP home limit".to_string(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;
        context.register_permission(&Permission {
            node: PERM_BYPASS.to_string(),
            description: "Bypass teleport warmups and cooldowns".to_string(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;
        context.register_permission(&Permission {
            node: PERM_UTILITY.to_string(),
            description: "Use staff utility commands (heal/feed/fly/god/speed/repair/nick/gm)".to_string(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;
        context.register_permission(&Permission {
            node: PERM_ADMIN.to_string(),
            description: "Administer NXEssentials spawns, warps, and config".to_string(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;

        // Homes
        context
            .register_command(
                Command::new(&["sethome".to_string()], "Set a home location")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(SetHomeCmd(true)))
                    .execute(SetHomeCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["home".to_string()], "Teleport to a saved home")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(HomeCmd(true)))
                    .execute(HomeCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["delhome".to_string()], "Delete a saved home")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(DelHomeCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["homes".to_string()], "List your saved homes").execute(HomesCmd),
                PERM_USE.to_string(),
            )
            .await;

        // Spawn & Warps
        context
            .register_command(
                Command::new(&["spawn".to_string()], "Teleport to server spawn").execute(SpawnCmd),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["setspawn".to_string()], "Set server spawn location").execute(SetSpawnCmd),
                PERM_ADMIN.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["setwarp".to_string()], "Create or update a server warp")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(SetWarpCmd)),
                PERM_ADMIN.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["delwarp".to_string()], "Delete a server warp")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(DelWarpCmd)),
                PERM_ADMIN.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["warp".to_string()], "Teleport to a server warp")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).execute(WarpCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["warps".to_string()], "List server warps").execute(WarpsCmd),
                PERM_USE.to_string(),
            )
            .await;

        // RTP & Back
        context
            .register_command(
                Command::new(&["rtp".to_string()], "Randomly teleport to a safe location").execute(RtpCmd),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["back".to_string()], "Return to your previous or death location").execute(BackCmd),
                PERM_USE.to_string(),
            )
            .await;

        // TPA
        context
            .register_command(
                Command::new(&["tpa".to_string()], "Request to teleport to a player")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(TpaCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpahere".to_string()], "Request a player to teleport to you")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(TpaHereCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpaccept".to_string()], "Accept a teleport request")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(TpAcceptCmd(true)))
                    .execute(TpAcceptCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpdeny".to_string()], "Deny a teleport request")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(TpDenyCmd(true)))
                    .execute(TpDenyCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpcancel".to_string()], "Cancel your outgoing teleport requests").execute(TpCancelCmd),
                PERM_USE.to_string(),
            )
            .await;

        // Messaging & Info
        context
            .register_command(
                Command::new(&["pm".to_string()], "Send a private message")
                    .then(
                        CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                            .then(CommandNode::argument("message", &ArgumentType::String(StringType::Greedy)).execute(PmCmd)),
                    ),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["r".to_string(), "reply".to_string()], "Reply to your last private message")
                    .then(CommandNode::argument("message", &ArgumentType::String(StringType::Greedy)).execute(ReplyCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["afk".to_string()], "Toggle AFK status").execute(AfkCmd),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["ping".to_string()], "Show latency")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(PingCmd(true)))
                    .execute(PingCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["seen".to_string()], "Check when a player was last online")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(SeenCmd)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["near".to_string()], "List nearby players")
                    .then(CommandNode::argument("radius", &ArgumentType::Integer((Some(10), Some(2000)))).execute(NearCmd(true)))
                    .execute(NearCmd(false)),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["rules".to_string()], "View server rules").execute(RulesCmd),
                PERM_USE.to_string(),
            )
            .await;

        // Player Utilities
        context
            .register_command(
                Command::new(&["enderchest".to_string(), "ec".to_string()], "Open your ender chest").execute(EnderChestCmd),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["trash".to_string(), "disposal".to_string()], "Open a disposal GUI").execute(TrashCmd),
                PERM_USE.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["hat".to_string()], "Wear your held item as a hat").execute(HatCmd),
                PERM_USE.to_string(),
            )
            .await;

        // Staff Utilities
        context
            .register_command(
                Command::new(&["heal".to_string()], "Restore health, food, and clear effects")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(HealCmd(true)))
                    .execute(HealCmd(false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["feed".to_string()], "Restore food and saturation")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(FeedCmd(true)))
                    .execute(FeedCmd(false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["fly".to_string()], "Toggle flight")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(FlyCmd(true)))
                    .execute(FlyCmd(false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["god".to_string()], "Toggle invulnerability")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(GodCmd(true)))
                    .execute(GodCmd(false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["speed".to_string()], "Set walk or fly speed (1-10)")
                    .then(CommandNode::argument("value", &ArgumentType::Integer((Some(1), Some(10)))).execute(SpeedCmd)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["repair".to_string()], "Repair held item").execute(RepairCmd),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["nick".to_string()], "Change display nickname")
                    .then(CommandNode::argument("nick", &ArgumentType::String(StringType::Greedy)).execute(NickCmd)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["gms".to_string()], "Switch to Survival mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(GamemodeShortcutCmd(GameMode::Survival, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Survival, false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["gmc".to_string()], "Switch to Creative mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(GamemodeShortcutCmd(GameMode::Creative, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Creative, false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["gma".to_string()], "Switch to Adventure mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(GamemodeShortcutCmd(GameMode::Adventure, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Adventure, false)),
                PERM_UTILITY.to_string(),
            )
            .await;
        context
            .register_command(
                Command::new(&["gmsp".to_string()], "Switch to Spectator mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).execute(GamemodeShortcutCmd(GameMode::Spectator, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Spectator, false)),
                PERM_UTILITY.to_string(),
            )
            .await;

        // Suite Main Command
        let admin_node = CommandNode::literal("admin").then(CommandNode::literal("reload").execute(EssAdminReloadCmd));
        let main_cmd = Command::new(
            &["nxessentials".to_string(), "nxe".to_string(), "ess".to_string()],
            "NXEssentials SMP utilities",
        )
        .then(CommandNode::literal("help").execute(EssHelpCmd))
        .then(CommandNode::literal("version").execute(EssVersionCmd))
        .then(CommandNode::literal("ver").execute(EssVersionCmd))
        .then(admin_node)
        .execute(EssHelpCmd);
        context.register_command(main_cmd, PERM_USE.to_string()).await;

        // Events
        context.register_event_handler::<PlayerJoinEvent, _>(JoinHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerLeaveEvent, _>(LeaveHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerDeathEvent, _>(DeathHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerRespawnEvent, _>(RespawnHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerMoveEvent, _>(MoveHandler, EventPriority::Normal, true);
        context.register_event_handler::<EntityDamageEvent, _>(DamageHandler, EventPriority::Lowest, true);
        context.register_event_handler::<PlayerChatEvent, _>(ChatHandler, EventPriority::Normal, true);
        context.register_event_handler::<PlayerCommandPreprocessEvent, _>(CommandPreprocessHandler, EventPriority::Normal, true);

        start_tick_task();
        info!(
            "NXEssentials v{PLUGIN_VERSION} by {PLUGIN_AUTHOR} loaded (requires NXCore; homes, warps, spawn, RTP, TPA, utilities). Run /nxessentials help in-game."
        );
        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> Result<()> {
        if let Ok(mut slot) = TICK_TASK_ID.lock()
            && let Some(task_id) = slot.take()
        {
            scheduler::cancel_task(task_id);
        }
        persist_homes();
        persist_warps();
        persist_spawn();
        persist_seen();
        Ok(())
    }
}

register_plugin!(NxEssentialsPlugin);
