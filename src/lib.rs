mod claims;
mod config;
mod economy;
mod gui;
mod kits;
mod ranks;
mod richtext;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use pumpkin_plugin_api::{
    Context, EventHandler, EventPriority, EventRef, ItemStack, ItemStackExt, Plugin, PluginMetadata,
    Result, Screen, Server, TextComponent,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion,
        CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
    },
    command_wit::Number,
    commands::{CommandHandler, CommandSuggestionHandler},
    common::{BlockPos, GameMode, RgbColor},
    enchantment::Enchantment,
    events::{
        BlockBreakEvent, BlockBurnEvent, BlockExplodeEvent, BlockFromToEvent,
        BlockPistonExtendEvent, BlockPistonRetractEvent, BlockPlaceEvent,
        EntityDamageByEntityEvent, EntityDamageEvent, EntityExplodeEvent, InventoryClickEvent,
        InventoryCloseEvent, InventoryMoveItemEvent, PlayerBucketEmptyEvent, PlayerBucketFillEvent,
        PlayerChangedWorldEvent, PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerDeathEvent,
        PlayerInteractEntityEvent, PlayerInteractEvent, PlayerJoinEvent, PlayerLeaveEvent,
        PlayerMoveEvent, PlayerPermissionCheckEvent, PlayerRespawnEvent, SignChangeEvent,
    },
    gui::Gui,
    host::{
        biomes::Biome,
        entity_types::EntityType,
        event::InteractAction,
        sounds::{Sound, SoundCategory},
        world::{World, WorldSpawnLocation, get_block_by_name},
    },
    particles::Particle,
    permission::{Permission, PermissionChild, PermissionDefault, PermissionLevel},
    player::Player,
    register_plugin, scheduler,
    uuid::Uuid,
};
use tracing::{info, warn};

use crate::claims::{
    ClaimError, ClaimStore, is_protected_interact_block, load_claim_store, normalize_item_id,
    save_claim_blocks_body, save_claims_body,
};
use crate::config::{
    EssentialsConfig, Lang, PERM_SPECS, PermRule, load_or_create_config, perm_node, tr,
};
use crate::economy::{
    BalanceRecord, BalancesMap, deposit_delta as eco_deposit_delta,
    ensure_account as eco_ensure_account, format_money, get_balance as eco_get_balance,
    load_balances, save_balances, set_balance as eco_set_balance, transfer as eco_transfer,
    withdraw as eco_withdraw,
};
use crate::gui::{
    GuiAction, GuiPageKind, KitGuiEntry, OpenMenu, build_baltop_gui, build_claims_gui,
    build_homes_gui, build_kits_gui, build_warps_gui,
};
use crate::kits::{
    KitDef, KitStore, load_or_create_kits, normalize_kit_name, save_kit_cooldowns,
};
use crate::ranks::{
    RANK_OPTIONS_HINT, RankDef, RankStore, clean_prefix, load_or_create_ranks_with_warnings,
    normalize_rank_name, save_assignments, save_ranks,
};
use crate::store::{
    Cooldowns, HomesMap, Location, RtpRng, SeenMap, SeenRecord, TpaKind, TpaQueue, TpaRequest,
    WarpsMap, clean_nick, format_duration, is_safe_rtp_spot, load_homes, load_hub, load_seen,
    load_spawn, load_warps, moved_beyond, normalize_key, normalize_username, sample_rtp_xz,
    save_homes, save_hub, save_seen, save_spawn, save_warps,
};

type UuidKey = (u64, u64);

const PLUGIN_AUTHOR: &str = "JustSEMI";
const PLUGIN_VERSION: &str = env!("CARGO_PKG_VERSION");

const COLOR_CREAM: RgbColor = RgbColor { r: 0xF4, g: 0xF2, b: 0xF8 };
const COLOR_ACCENT: RgbColor = RgbColor { r: 0xB7, g: 0x84, b: 0xF7 };
const COLOR_DONE: RgbColor = RgbColor { r: 0x86, g: 0xE0, b: 0xA3 };
const COLOR_MUTED: RgbColor = RgbColor { r: 0x9C, g: 0x94, b: 0xA8 };
const COLOR_WARN: RgbColor = RgbColor { r: 0xF2, g: 0x7D, b: 0x8F };
const COLOR_INFO: RgbColor = RgbColor { r: 0xD4, g: 0xB5, b: 0xFC };
const COLOR_WHITE: RgbColor = RgbColor { r: 0xFF, g: 0xFF, b: 0xFF };
const COLOR_DIVIDER: RgbColor = RgbColor { r: 0x5A, g: 0x4F, b: 0x6B };
const TITLE_CHARCOAL: RgbColor = RgbColor { r: 0x35, g: 0x31, b: 0x2C };

const MOVE_CANCEL_THRESHOLD: f64 = 0.25;
const AFK_MOVE_THRESHOLD: f64 = 0.15;
const MAX_CONCURRENT_RTP: usize = 2;
const RTP_FAIL_COOLDOWN_SECS: u64 = 10;
const PM_COOLDOWN_SECS: u64 = 1;
const BALTOP_PER_PAGE: usize = 10;
const MAX_CLAIM_OUTLINE_MARKERS: usize = 64;
const DIRTY_FLUSH_EVERY_TICKS: u64 = 15;
const KIT_PRUNE_EVERY_TICKS: u64 = 60;

#[derive(Default)]
struct DirtyFlags {
    homes: bool,
    seen: bool,
    balances: bool,
    claims: bool,
    claim_blocks: bool,
    kit_cooldowns: bool,
}

#[derive(Clone, Default)]
struct BaltopCache {
    dirty: bool,
    sorted: Vec<BalanceRecord>,
    total_sum: i64,
}

struct CachedConfig {
    cfg: Arc<EssentialsConfig>,
    prefix_spans: Arc<Vec<crate::richtext::StyledSpan>>,
}

impl CachedConfig {
    fn from_config(cfg: EssentialsConfig) -> Self {
        let trimmed = cfg.prefix.trim();
        let spans = if trimmed.is_empty() {
            Vec::new()
        } else {
            let base = crate::richtext::HexRgb {
                r: COLOR_ACCENT.r,
                g: COLOR_ACCENT.g,
                b: COLOR_ACCENT.b,
            };
            crate::richtext::parse_styled_spans(&format!("{trimmed} "), base)
        };
        Self {
            cfg: Arc::new(cfg),
            prefix_spans: Arc::new(spans),
        }
    }
}

#[derive(Clone)]
enum PendingTarget {
    Fixed {
        loc: Location,
        label: String,
        bucket: &'static str,
        cooldown_secs: u64,
    },
    Rtp {
        cooldown_secs: u64,
    },
    Tpa {
        target_uuid: Uuid,
        target_name: String,
        requester_hex: String,
        requester_bypass: bool,
        cooldown_secs: u64,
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
    hub: Option<Location>,
    seen: SeenMap,
    balances: BalancesMap,
    baltop_cache: BaltopCache,
    claims: ClaimStore,
    claim_sel: HashMap<UuidKey, (String, i32, i32)>,
    claim_last_click: HashMap<UuidKey, (u64, i32, i32)>,
    claim_markers: HashMap<UuidKey, (u64, String, Vec<BlockPos>)>,
    claim_bypass: HashSet<UuidKey>,
    open_guis: HashMap<UuidKey, OpenMenu>,
    suppress_closes: HashMap<UuidKey, u32>,
    last_back: HashMap<UuidKey, Location>,
    cooldowns: Cooldowns,
    tpa: TpaQueue,
    pending_tps: HashMap<UuidKey, PendingTeleport>,
    rtp_in_flight: HashSet<UuidKey>,
    last_activity: HashMap<UuidKey, u64>,
    afk_players: HashSet<UuidKey>,
    last_reply: HashMap<UuidKey, Uuid>,
    entity_to_uuid: HashMap<i32, UuidKey>,
    online_by_lower: HashMap<String, Uuid>,
    nxvar_last_warps: Option<usize>,
    nxvar_last_player: HashMap<UuidKey, String>,
    dirty: DirtyFlags,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            homes: HashMap::new(),
            warps: HashMap::new(),
            spawn: None,
            hub: None,
            seen: HashMap::new(),
            balances: HashMap::new(),
            baltop_cache: BaltopCache {
                dirty: true,
                sorted: Vec::new(),
                total_sum: 0,
            },
            claims: ClaimStore::default(),
            claim_sel: HashMap::new(),
            claim_last_click: HashMap::new(),
            claim_markers: HashMap::new(),
            claim_bypass: HashSet::new(),
            open_guis: HashMap::new(),
            suppress_closes: HashMap::new(),
            last_back: HashMap::new(),
            cooldowns: Cooldowns::default(),
            tpa: TpaQueue::default(),
            pending_tps: HashMap::new(),
            rtp_in_flight: HashSet::new(),
            last_activity: HashMap::new(),
            afk_players: HashSet::new(),
            last_reply: HashMap::new(),
            entity_to_uuid: HashMap::new(),
            online_by_lower: HashMap::new(),
            nxvar_last_warps: None,
            nxvar_last_player: HashMap::new(),
            dirty: DirtyFlags::default(),
        }
    }

    fn invalidate_baltop(&mut self) {
        self.baltop_cache.dirty = true;
    }

    fn baltop_page(&mut self, page: usize, per_page: usize) -> (Vec<BalanceRecord>, usize, usize, i64) {
        if self.baltop_cache.dirty {
            let mut all: Vec<BalanceRecord> = self.balances.values().cloned().collect();
            all.sort_by(|a, b| {
                b.balance
                    .cmp(&a.balance)
                    .then_with(|| a.username_lower.cmp(&b.username_lower))
            });
            let total_sum = all
                .iter()
                .fold(0i64, |acc, r| acc.saturating_add(r.balance.max(0)));
            self.baltop_cache = BaltopCache {
                dirty: false,
                sorted: all,
                total_sum,
            };
        }
        let step = per_page.max(1);
        let total_pages = self.baltop_cache.sorted.len().div_ceil(step).max(1);
        let clamped_page = page.clamp(1, total_pages);
        let start = (clamped_page - 1) * step;
        let slice = self
            .baltop_cache
            .sorted
            .iter()
            .skip(start)
            .take(step)
            .cloned()
            .collect();
        (slice, clamped_page, total_pages, self.baltop_cache.total_sum)
    }
}

static CONFIG: LazyLock<Mutex<CachedConfig>> =
    LazyLock::new(|| Mutex::new(CachedConfig::from_config(EssentialsConfig::default())));
static STARTUP_PERMS: LazyLock<Mutex<HashMap<String, PermRule>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RANKS: LazyLock<Mutex<RankStore>> = LazyLock::new(|| Mutex::new(RankStore::default()));
static KITS: LazyLock<Mutex<KitStore>> = LazyLock::new(|| Mutex::new(KitStore::default()));
static DATA_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));
static STATE: LazyLock<Mutex<RuntimeState>> = LazyLock::new(|| Mutex::new(RuntimeState::new()));
static TICK_TASK_ID: LazyLock<Mutex<Option<u32>>> = LazyLock::new(|| Mutex::new(None));
static VARS_REGISTERED: AtomicBool = AtomicBool::new(false);
static VARS_TICK_COUNTER: AtomicU64 = AtomicU64::new(0);
static MARKER_TOKEN: AtomicU64 = AtomicU64::new(1);
static GUI_GEN: AtomicU64 = AtomicU64::new(1);
static RTP_GLOBAL_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

fn current_config() -> Arc<EssentialsConfig> {
    CONFIG
        .lock()
        .map(|c| Arc::clone(&c.cfg))
        .unwrap_or_else(|_| Arc::new(EssentialsConfig::default()))
}

fn current_prefix_spans() -> Arc<Vec<crate::richtext::StyledSpan>> {
    CONFIG
        .lock()
        .map(|c| Arc::clone(&c.prefix_spans))
        .unwrap_or_else(|_| Arc::new(Vec::new()))
}

fn store_config(cfg: EssentialsConfig) {
    if let Ok(mut slot) = CONFIG.lock() {
        *slot = CachedConfig::from_config(cfg);
    }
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
    TextComponent::text(text).color_rgb(color).bold(false).italic(false)
}

fn spans_to_component(spans: &[crate::richtext::StyledSpan]) -> TextComponent {
    let mut root = TextComponent::text("").bold(false).italic(false);
    for span in spans {
        let color = RgbColor {
            r: span.color.r,
            g: span.color.g,
            b: span.color.b,
        };
        root = root.add_child(
            TextComponent::text(&span.text)
                .color_rgb(color)
                .bold(span.bold)
                .italic(span.italic),
        );
    }
    root
}

fn prefix_badge() -> TextComponent {
    let spans = current_prefix_spans();
    if spans.is_empty() {
        TextComponent::text("").bold(false).italic(false)
    } else {
        spans_to_component(&spans)
    }
}

fn nx_badge(symbol: &str, sym_color: RgbColor) -> TextComponent {
    prefix_badge()
        .add_child(rgb_text(symbol, sym_color))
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
        .add_child(
            parse_styled_segments(&format!("<gradient:#FFFFFF:#B784F7>{title}</gradient>"), true, COLOR_CREAM).0,
        )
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
        rgb_text(symbol, sym_color)
            .add_child(rgb_text(" ", COLOR_MUTED))
            .add_child(rgb_text(text, text_color)),
    );
}

fn send_tp_title(player: &Player, title: &str, subtitle: &str, title_color: RgbColor) {
    player.send_title_animation(4, 28, 12);
    player.show_title(TextComponent::text(title).color_rgb(title_color).bold(true).italic(false));
    player.show_subtitle(rgb_text(subtitle, COLOR_CREAM));
}

fn warmup_bar(rem: u64, total: u64, lang: Lang) -> TextComponent {
    let clamped_total = total.max(1).min(8) as usize;
    let filled = if total <= 8 {
        rem.min(total) as usize
    } else {
        ((rem.saturating_mul(clamped_total as u64)) / total.max(1)).clamp(1, clamped_total as u64) as usize
    };
    let mut comp = rgb_text("✦ ", COLOR_INFO)
        .add_child(rgb_text(tr(lang, "Teleporting in ", "Teleport dalam "), COLOR_CREAM))
        .add_child(rgb_text(&format!("{rem}s "), COLOR_ACCENT));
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

fn parse_styled_segments(
    raw: &str,
    allow_colors: bool,
    base_color: RgbColor,
) -> (TextComponent, RgbColor, bool, bool) {
    if !allow_colors {
        return (
            TextComponent::text(raw)
                .color_rgb(base_color)
                .bold(false)
                .italic(false),
            base_color,
            false,
            false,
        );
    }
    let base = crate::richtext::HexRgb {
        r: base_color.r,
        g: base_color.g,
        b: base_color.b,
    };
    let spans = crate::richtext::parse_styled_spans(raw, base);
    let mut root = TextComponent::text("").bold(false).italic(false);
    let mut tail = (base_color, false, false);
    for span in spans {
        let color = RgbColor {
            r: span.color.r,
            g: span.color.g,
            b: span.color.b,
        };
        tail = (color, span.bold, span.italic);
        root = root.add_child(
            TextComponent::text(&span.text)
                .color_rgb(color)
                .bold(span.bold)
                .italic(span.italic),
        );
    }
    (root, tail.0, tail.1, tail.2)
}

fn parse_nick_component(raw: &str, allow_colors: bool) -> TextComponent {
    parse_styled_segments(raw, allow_colors, COLOR_CREAM).0
}

struct IdentityTemplate {
    prefix_spans: Vec<crate::richtext::StyledSpan>,
    separator: String,
    username: String,
    nick_spans: Vec<crate::richtext::StyledSpan>,
    tail_color: RgbColor,
    tail_bold: bool,
    tail_italic: bool,
    has_prefix: bool,
    has_nick: bool,
}

impl IdentityTemplate {
    fn build(
        prefix: &str,
        separator: &str,
        username: &str,
        nick: &str,
        allow_nick_colors: bool,
    ) -> Self {
        let trimmed_prefix = prefix.trim();
        let has_prefix = !trimmed_prefix.is_empty();
        let has_nick = !nick.is_empty();
        let (prefix_spans, tail_color, tail_bold, tail_italic) = if has_prefix {
            let base = crate::richtext::HexRgb {
                r: COLOR_WHITE.r,
                g: COLOR_WHITE.g,
                b: COLOR_WHITE.b,
            };
            let spans = crate::richtext::parse_styled_spans(trimmed_prefix, base);
            let tail = spans
                .last()
                .map(|s| {
                    (
                        RgbColor {
                            r: s.color.r,
                            g: s.color.g,
                            b: s.color.b,
                        },
                        s.bold,
                        s.italic,
                    )
                })
                .unwrap_or((COLOR_WHITE, false, false));
            (spans, tail.0, tail.1, tail.2)
        } else {
            (Vec::new(), COLOR_WHITE, false, false)
        };
        let nick_spans = if has_nick {
            if allow_nick_colors {
                let base = crate::richtext::HexRgb {
                    r: tail_color.r,
                    g: tail_color.g,
                    b: tail_color.b,
                };
                crate::richtext::parse_styled_spans(nick, base)
            } else {
                vec![crate::richtext::StyledSpan {
                    text: nick.to_string(),
                    color: crate::richtext::HexRgb {
                        r: tail_color.r,
                        g: tail_color.g,
                        b: tail_color.b,
                    },
                    bold: false,
                    italic: false,
                }]
            }
        } else {
            Vec::new()
        };
        Self {
            prefix_spans,
            separator: separator.to_string(),
            username: username.to_string(),
            nick_spans,
            tail_color,
            tail_bold,
            tail_italic,
            has_prefix,
            has_nick,
        }
    }

    fn to_component(&self) -> TextComponent {
        if !self.has_prefix {
            return spans_to_component(&self.nick_spans);
        }
        let mut root = spans_to_component(&self.prefix_spans);
        if !self.separator.is_empty() {
            root = root.add_child(TextComponent::text(&self.separator).italic(false));
        }
        if !self.has_nick {
            let mut name = TextComponent::text(&self.username)
                .color_rgb(self.tail_color)
                .italic(self.tail_italic);
            if self.tail_bold {
                name = name.bold(true);
            }
            root = root.add_child(name);
        } else {
            root = root.add_child(spans_to_component(&self.nick_spans));
        }
        root
    }
}

fn apply_identity(player: &Player, nick: &str, cfg: &EssentialsConfig) {
    let (prefix, sep) = RANKS
        .lock()
        .ok()
        .and_then(|rs| {
            let def = rs.resolve_player(&player.get_name())?;
            Some((def.prefix.clone(), rs.prefix_separator.clone()))
        })
        .unwrap_or_default();
    if prefix.trim().is_empty() && nick.is_empty() {
        player.clear_display_name();
        player.set_tab_list_name(None);
        return;
    }
    let uname = player.get_name();
    let tpl = IdentityTemplate::build(&prefix, &sep, &uname, nick, cfg.allow_nick_colors);
    player.set_display_name(tpl.to_component());
    player.set_tab_list_name(Some(tpl.to_component()));
}

fn refresh_player_identity(player: &Player, cfg: &EssentialsConfig) {
    let lower = normalize_username(&player.get_name());
    let saved_nick = STATE
        .lock()
        .ok()
        .and_then(|st| st.seen.get(&lower).map(|r| r.nick.clone()))
        .unwrap_or_default();
    apply_identity(player, &saved_nick, cfg);
}

fn refresh_all_identities(server_ref: &Server, cfg: &EssentialsConfig) {
    for p in server_ref.get_all_players() {
        refresh_player_identity(&p, cfg);
    }
}

fn persist_ranks() {
    if let Some(dir) = current_data_dir()
        && let Ok(rs) = RANKS.lock()
        && let Err(err) = save_ranks(&dir, &rs)
    {
        warn!("{err}");
    }
}

fn persist_rank_assignments() {
    if let Some(dir) = current_data_dir()
        && let Ok(rs) = RANKS.lock()
        && let Err(err) = save_assignments(&dir, &rs)
    {
        warn!("{err}");
    }
}

fn mark_dirty_homes() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.homes = true;
    }
}

fn mark_dirty_seen() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.seen = true;
    }
}

fn mark_dirty_balances() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.balances = true;
        st.invalidate_baltop();
    }
}

fn mark_dirty_claims() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.claims = true;
    }
}

fn mark_dirty_claim_blocks() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.claim_blocks = true;
    }
}

fn mark_dirty_kit_cooldowns() {
    if let Ok(mut st) = STATE.lock() {
        st.dirty.kit_cooldowns = true;
    }
}

fn flush_dirty(force_all: bool) {
    let Some(dir) = current_data_dir() else { return };
    let (homes, seen, balances, claims, claim_blocks, kit_cd) = match STATE.lock() {
        Ok(mut st) => {
            let h = (force_all || st.dirty.homes).then(|| {
                st.dirty.homes = false;
                st.homes.clone()
            });
            let s = (force_all || st.dirty.seen).then(|| {
                st.dirty.seen = false;
                st.seen.clone()
            });
            let b = (force_all || st.dirty.balances).then(|| {
                st.dirty.balances = false;
                st.balances.clone()
            });
            let c = (force_all || st.dirty.claims).then(|| {
                st.dirty.claims = false;
                st.claims.serialize_claims()
            });
            let cb = (force_all || st.dirty.claim_blocks).then(|| {
                st.dirty.claim_blocks = false;
                st.claims.serialize_bonus()
            });
            let kc = st.dirty.kit_cooldowns || force_all;
            st.dirty.kit_cooldowns = false;
            (h, s, b, c, cb, kc)
        }
        Err(_) => return,
    };

    let mut fail_h = false;
    let mut fail_s = false;
    let mut fail_b = false;
    let mut fail_c = false;
    let mut fail_cb = false;
    let mut fail_kc = false;

    if let Some(snap) = homes
        && let Err(err) = save_homes(&dir, &snap)
    {
        warn!("NXEssentials failed to save homes.tsv: {err}");
        fail_h = true;
    }
    if let Some(snap) = seen
        && let Err(err) = save_seen(&dir, &snap)
    {
        warn!("NXEssentials failed to save seen.tsv: {err}");
        fail_s = true;
    }
    if let Some(snap) = balances
        && let Err(err) = save_balances(&dir, &snap)
    {
        warn!("NXEssentials failed to save balances.tsv: {err}");
        fail_b = true;
    }
    if let Some(body) = claims
        && let Err(err) = save_claims_body(&dir, &body)
    {
        warn!("NXEssentials failed to save claims.tsv: {err}");
        fail_c = true;
    }
    if let Some(body) = claim_blocks
        && let Err(err) = save_claim_blocks_body(&dir, &body)
    {
        warn!("NXEssentials failed to save claim_blocks.tsv: {err}");
        fail_cb = true;
    }
    if kit_cd
        && let Ok(ks) = KITS.lock()
        && let Err(err) = save_kit_cooldowns(&dir, &ks)
    {
        warn!("NXEssentials failed to save kit_cooldowns.tsv: {err}");
        fail_kc = true;
    }

    if (fail_h || fail_s || fail_b || fail_c || fail_cb || fail_kc)
        && let Ok(mut st) = STATE.lock()
    {
        st.dirty.homes |= fail_h;
        st.dirty.seen |= fail_s;
        st.dirty.balances |= fail_b;
        st.dirty.claims |= fail_c;
        st.dirty.claim_blocks |= fail_cb;
        st.dirty.kit_cooldowns |= fail_kc;
    }
}

async fn has_inventory_space_for_kit(player: &Player, kit: &KitDef) -> bool {
    let storage = player.get_inventory().get_storage_contents();
    let mut empty_slots = 0usize;
    let mut slot_info: Vec<(String, u8, u8)> = Vec::new();
    for slot in storage {
        match slot {
            None => empty_slots += 1,
            Some(item) => {
                let count = item.get_count().await;
                let key = normalize_item_id(&item.get_registry_key().await);
                if count == 0 || key == "minecraft:air" {
                    empty_slots += 1;
                    continue;
                }
                let has_custom = item.get_custom_name().await.is_some();
                if !has_custom {
                    let max = item.get_max_count().await.max(1);
                    if count < max {
                        slot_info.push((key, count, max));
                    }
                }
            }
        }
    }
    for entry in &kit.items {
        let key = normalize_item_id(&entry.item);
        let probe = ItemStack::of(&key, 1);
        let max = probe.get_max_count().await.max(1);
        let mut remaining = entry.count;
        if entry.name.is_none() && max > 1 {
            for (sk, sc, sm) in &mut slot_info {
                if *sk == key && *sc < *sm {
                    let room = *sm - *sc;
                    let take = remaining.min(room);
                    *sc += take;
                    remaining -= take;
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }
        if remaining > 0 {
            let slots_needed = (remaining as usize).div_ceil(max as usize);
            if empty_slots < slots_needed {
                return false;
            }
            empty_slots -= slots_needed;
        }
    }
    true
}

async fn grant_kit_items(player: &Player, kit: &KitDef) -> bool {
    let mut all_ok = true;
    for entry in &kit.items {
        let item = ItemStack::of(&entry.item, entry.count);
        if let Some(ref custom_name) = entry.name {
            let (styled, _, _, _) = parse_styled_segments(custom_name, true, COLOR_WHITE);
            item.set_custom_name(Some(styled)).await;
        }
        if player.get_inventory().give_item(item, false).await.is_some() {
            all_ok = false;
        }
    }
    all_ok
}

async fn can_use_kit_player(player: &Player, kit: &KitDef) -> bool {
    if !has_perm_player(player, "kit").await {
        return false;
    }
    if kit.permission.is_empty() {
        return true;
    }
    player.has_permission(kit.permission.clone()).await
}

async fn can_use_kit(sender: &CommandSender, kit: &KitDef) -> bool {
    if sender.is_console() {
        return true;
    }
    if !has_perm(sender, "kit").await {
        return false;
    }
    if kit.permission.is_empty() {
        return true;
    }
    sender.has_permission(kit.permission.clone()).await
}

struct KitNameSuggest;
impl CommandSuggestionHandler for KitNameSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let defs: Vec<KitDef> = KITS
            .lock()
            .ok()
            .map(|ks| ks.kits.values().cloned().collect())
            .unwrap_or_default();
        let mut allowed = Vec::new();
        for def in defs {
            if can_use_kit(&sender, &def).await {
                allowed.push(def.name);
            }
        }
        build_suggestions(&request, allowed, false)
    }
}

async fn open_ess_gui(player: &Player, gui: Gui, mut menu: OpenMenu) {
    let key = uuid_key(player.get_id());
    menu.gui_gen = GUI_GEN.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut st) = STATE.lock() {
        if st.open_guis.insert(key, menu).is_some() {
            *st.suppress_closes.entry(key).or_insert(0) += 1;
        }
    }
    player.open_gui(gui).await;
}

fn clear_open_gui_for_other_screen(player: &Player) {
    let key = uuid_key(player.get_id());
    if let Ok(mut st) = STATE.lock()
        && st.open_guis.remove(&key).is_some()
    {
        *st.suppress_closes.entry(key).or_insert(0) += 1;
    }
}

async fn claim_kit_by_name(player: &Player, raw_name: &str, cfg: &EssentialsConfig) -> i32 {
    if !has_perm_player(player, "kit").await {
        send_err(player, rgb_text(tr(cfg.lang, "No permission for kits.", "Tidak punya izin untuk kit."), COLOR_WARN));
        return 0;
    }
    let Ok(kit_name) = normalize_kit_name(raw_name) else {
        send_err(player, rgb_text(tr(cfg.lang, "Invalid kit name.", "Nama kit tidak valid."), COLOR_WARN));
        return 0;
    };
    let uid = uuid_hex(player.get_id());
    let now = now_unix_secs();
    let Some(kit) = KITS.lock().ok().and_then(|ks| ks.kits.get(&kit_name).cloned()) else {
        send_err(
            player,
            rgb_text(&format!("{}: {kit_name}", tr(cfg.lang, "Kit not found", "Kit tidak ditemukan")), COLOR_WARN),
        );
        return 0;
    };
    if !kit.permission.is_empty() && !player.has_permission(kit.permission.clone()).await {
        send_err(player, rgb_text(tr(cfg.lang, "No permission for this kit.", "Tidak punya izin untuk kit ini."), COLOR_WARN));
        return 0;
    }
    if kit.items.is_empty() {
        send_err(player, rgb_text(tr(cfg.lang, "This kit has no items configured.", "Kit ini belum memiliki item."), COLOR_WARN));
        return 0;
    }
    if !has_inventory_space_for_kit(player, &kit).await {
        send_err(
            player,
            rgb_text(
                tr(cfg.lang, "Not enough inventory space to claim this kit.", "Slot inventory tidak cukup untuk mengambil kit ini."),
                COLOR_WARN,
            ),
        );
        return 0;
    }
    // Atomically reserve in-flight and cooldown before awaiting item grants.
    let key = (uid.clone(), kit_name.clone());
    let reserve = KITS.lock().map(|mut ks| {
        if ks.in_flight.contains(&key) {
            return Err(Some(0u64));
        }
        let Some(def) = ks.kits.get(&kit_name).cloned() else {
            return Err(None);
        };
        if let Some(secs) = ks.remaining_cooldown(&uid, &kit_name, now, &def) {
            return Err(Some(secs));
        }
        let prev = ks.cooldowns.get(&key).copied();
        ks.in_flight.insert(key.clone());
        if def.cooldown_secs > 0 || def.once {
            ks.record_claim(&uid, &kit_name, now);
        }
        Ok((def, prev))
    });
    let (reserved_kit, prev_ts) = match reserve {
        Ok(Ok(pair)) => pair,
        Ok(Err(Some(0))) => {
            send_err(player, rgb_text(tr(cfg.lang, "Kit claim already in progress.", "Pengambilan kit sedang diproses."), COLOR_WARN));
            return 0;
        }
        Ok(Err(Some(secs))) => {
            let msg = if secs == u64::MAX {
                tr(cfg.lang, "You already claimed this kit.", "Kamu sudah pernah mengambil kit ini.").to_string()
            } else {
                format!(
                    "{} {}",
                    tr(cfg.lang, "Kit on cooldown:", "Kit masih cooldown:"),
                    format_duration(secs)
                )
            };
            send_err(player, rgb_text(&msg, COLOR_WARN));
            return 0;
        }
        _ => {
            send_err(player, rgb_text(tr(cfg.lang, "Kit is temporarily unavailable.", "Kit sedang tidak tersedia."), COLOR_WARN));
            return 0;
        }
    };
    let granted_all = grant_kit_items(player, &reserved_kit).await;
    if let Ok(mut ks) = KITS.lock() {
        ks.in_flight.remove(&key);
        if !granted_all {
            ks.rollback_claim(&uid, &kit_name, prev_ts);
        }
    }
    if !granted_all {
        send_err(
            player,
            rgb_text(
                tr(cfg.lang, "Inventory filled up during kit claim; cooldown was reset.", "Inventory penuh saat mengambil kit; cooldown direset."),
                COLOR_WARN,
            ),
        );
        return 0;
    }
    if reserved_kit.cooldown_secs > 0 || reserved_kit.once {
        mark_dirty_kit_cooldowns();
    }
    play_sound(player, Sound::EntityPlayerLevelup, 0.55, 1.25);
    send_ok(
        player,
        rgb_text(
            &format!(
                "{} {}",
                tr(cfg.lang, "Claimed kit:", "Berhasil mengambil kit:"),
                reserved_kit.name
            ),
            COLOR_CREAM,
        ),
    );
    1
}

struct EssGuiCloseHandler;
impl EventHandler<InventoryCloseEvent> for EssGuiCloseHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryCloseEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        if let Ok(mut st) = STATE.lock() {
            if let Some(skip) = st.suppress_closes.get_mut(&key)
                && *skip > 0
            {
                *skip -= 1;
                if *skip == 0 {
                    st.suppress_closes.remove(&key);
                }
                return;
            }
            st.open_guis.remove(&key);
        }
    }
}

struct EssGuiClickHandler;
impl EventHandler<InventoryClickEvent> for EssGuiClickHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, InventoryClickEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let pid = ev.player.get_id();
        let key = uuid_key(pid);
        let menu = STATE
            .lock()
            .ok()
            .and_then(|st| st.open_guis.get(&key).cloned());
        let Some(menu) = menu else { return };

        if ev.window_type != Some(menu.screen) {
            return;
        }
        ev.cancelled = true;
        let raw_slot = ev.raw_slot;
        let _ = event.set(ev);
        if !(0..menu.total_slots as i16).contains(&raw_slot) {
            return;
        }
        let Some(action) = menu.actions.get(&raw_slot).cloned() else {
            return;
        };
        let Some(player) = server_ref.get_player_by_uuid(pid) else {
            return;
        };
        let cfg = current_config();
        let remove_if_current = || {
            if let Ok(mut st) = STATE.lock()
                && st.open_guis.get(&key).is_some_and(|m| m.gui_gen == menu.gui_gen)
            {
                st.open_guis.remove(&key);
            }
        };
        match action {
            GuiAction::Close => {
                remove_if_current();
                play_sound(&player, Sound::UiButtonClick, 0.5, 1.0);
                player.close_inventory().await;
            }
            GuiAction::OpenPage(kind, page) => {
                play_sound(&player, Sound::UiButtonClick, 0.5, 1.1);
                match kind {
                    GuiPageKind::Kits => open_kits_gui_page(&player, page, &cfg).await,
                    GuiPageKind::Warps => open_warps_gui_page(&player, page, &cfg).await,
                    GuiPageKind::Homes => send_homes_list_page(&player, page, &cfg).await,
                    GuiPageKind::Claims => send_claims_list_page(&player, page, &cfg).await,
                    GuiPageKind::Baltop => open_baltop_gui_page(&player, page, &cfg).await,
                }
            }
            GuiAction::ClaimKit(name) => {
                remove_if_current();
                player.close_inventory().await;
                let _ = claim_kit_by_name(&player, &name, &cfg).await;
            }
            GuiAction::TeleportWarp(name) => {
                remove_if_current();
                play_sound(&player, Sound::UiButtonClick, 0.55, 1.15);
                player.close_inventory().await;
                let _ = do_warp(&server_ref, &player, &name, &cfg).await;
            }
            GuiAction::TeleportHome(name) => {
                remove_if_current();
                play_sound(&player, Sound::UiButtonClick, 0.55, 1.15);
                player.close_inventory().await;
                let _ = do_home(&server_ref, &player, &name).await;
            }
            GuiAction::InspectClaim(id) => {
                remove_if_current();
                play_sound(&player, Sound::UiButtonClick, 0.55, 1.15);
                player.close_inventory().await;
                let found = STATE
                    .lock()
                    .ok()
                    .and_then(|st| st.claims.claims.iter().find(|c| c.id == id).cloned());
                if let Some(c) = found {
                    if crate::claims::canonical_world_key(&player.get_world().get_name())
                        == crate::claims::canonical_world_key(&c.world)
                    {
                        let (_, y, _) = player.get_position();
                        show_claim_outline(&player, c.min_x, c.max_x, c.min_z, c.max_z, y.floor() as i32, &cfg);
                    }
                    let trusted = if c.trusted.is_empty() {
                        "-".to_string()
                    } else {
                        c.trusted.join(", ")
                    };
                    send_info(
                        &player,
                        rgb_text(
                            &format!("Claim #{} • {} • Trust: {}", c.id, format_claim_bounds(&c), trusted),
                            COLOR_CREAM,
                        ),
                    );
                }
            }
        }
    }
}

async fn send_kits_list(sender: &CommandSender, cfg: &EssentialsConfig) {
    send_kits_list_page(sender, 1, cfg).await;
}

async fn open_kits_gui_page(player: &Player, page: usize, cfg: &EssentialsConfig) {
    let defs: Vec<KitDef> = KITS
        .lock()
        .ok()
        .map(|ks| ks.kits.values().cloned().collect())
        .unwrap_or_default();
    let uid = uuid_hex(player.get_id());
    let now = now_unix_secs();
    let mut entries = Vec::new();
    for def in defs {
        if !can_use_kit_player(player, &def).await {
            continue;
        }
        let cd_state = KITS
            .lock()
            .ok()
            .and_then(|ks| ks.remaining_cooldown(&uid, &def.name, now, &def));
        entries.push(KitGuiEntry {
            def,
            cooldown_secs: cd_state,
        });
    }
    let (gui, menu) = build_kits_gui(&entries, page, cfg).await;
    open_ess_gui(player, gui, menu).await;
}

async fn send_kits_list_page(sender: &CommandSender, page: usize, cfg: &EssentialsConfig) {
    if cfg.gui_enabled
        && cfg.kits_gui
        && let Some(player) = sender.as_player()
    {
        open_kits_gui_page(&player, page, cfg).await;
        return;
    }
    let defs: Vec<KitDef> = KITS
        .lock()
        .ok()
        .map(|ks| ks.kits.values().cloned().collect())
        .unwrap_or_default();
    let uid = sender.as_player().map(|p| uuid_hex(p.get_id())).unwrap_or_default();
    let now = now_unix_secs();
    let mut entries = Vec::new();
    for def in defs {
        if !can_use_kit(sender, &def).await {
            continue;
        }
        let cd_state = if uid.is_empty() {
            None
        } else {
            KITS.lock()
                .ok()
                .and_then(|ks| ks.remaining_cooldown(&uid, &def.name, now, &def))
        };
        entries.push(KitGuiEntry {
            def,
            cooldown_secs: cd_state,
        });
    }
    sender.send_message(nx_divider());
    sender.send_message(nx_header(tr(cfg.lang, "Kits", "Daftar Kit")));
    for entry in &entries {
        let (status_label, status_color) = match entry.cooldown_secs {
            None => (tr(cfg.lang, "Ready", "Siap").to_string(), COLOR_DONE),
            Some(u64::MAX) => (tr(cfg.lang, "Claimed", "Sudah diambil").to_string(), COLOR_MUTED),
            Some(secs) => (format_duration(secs), COLOR_WARN),
        };
        sender.send_message(
            rgb_text(&format!("  /kit {} ", entry.def.name), COLOR_ACCENT)
                .add_child(rgb_text(&format!("[{status_label}]"), status_color))
                .add_child(rgb_text(
                    &format!(" • {} item(s)", entry.def.items.len()),
                    COLOR_MUTED,
                )),
        );
    }
    if entries.is_empty() {
        sender.send_message(rgb_text(
            tr(cfg.lang, "  No kits available.", "  Belum ada kit tersedia."),
            COLOR_MUTED,
        ));
    }
    sender.send_message(nx_divider());
}

struct KitsListCmd;
impl CommandHandler for KitsListCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "kit").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        send_kits_list(&sender, &cfg).await;
        Ok(1)
    }
}

struct KitClaimCmd;
impl CommandHandler for KitClaimCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "kit").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let Some(raw_name) = get_string_arg(&args, "kit") else {
            send_kits_list(&sender, &cfg).await;
            return Ok(1);
        };
        Ok(claim_kit_by_name(&player, &raw_name, &cfg).await)
    }
}

struct KitGiveCmd;
impl CommandHandler for KitGiveCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "kit.admin").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let (Some(target_name), Some(raw_kit)) = (get_string_arg(&args, "player"), get_string_arg(&args, "kit")) else {
            return Err(err_cmd("Usage: /kit give <player> <kit>"));
        };
        let Ok(kit_name) = normalize_kit_name(&raw_kit) else {
            return Err(err_cmd("Invalid kit name."));
        };
        let Some(target) = find_online_player(&server_ref, &target_name) else {
            return Err(err_cmd(tr(cfg.lang, "Player is not online.", "Pemain sedang tidak online.")));
        };
        let Some(kit) = KITS.lock().ok().and_then(|ks| ks.kits.get(&kit_name).cloned()) else {
            return Err(err_cmd(tr(cfg.lang, "Kit not found.", "Kit tidak ditemukan.")));
        };
        if !has_inventory_space_for_kit(&target, &kit).await {
            return Err(err_cmd(tr(cfg.lang, "Target inventory does not have enough space.", "Inventory target tidak cukup.")));
        }
        let _ = grant_kit_items(&target, &kit).await;
        play_sound(&target, Sound::EntityPlayerLevelup, 0.55, 1.25);
        notify_staff_action(
            &sender,
            &target,
            rgb_text(&format!("{} {}", tr(cfg.lang, "Received kit:", "Menerima kit:"), kit.name), COLOR_CREAM),
            rgb_text(&format!("Gave kit {} to ", kit.name), COLOR_CREAM)
                .add_child(rgb_text(&target.get_name(), COLOR_WHITE)),
        );
        Ok(1)
    }
}

struct KitResetCmd;
impl CommandHandler for KitResetCmd {
    async fn handle(
        &self,
        sender: CommandSender,
        server_ref: Server,
        args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "kit.admin").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let (Some(target_name), Some(raw_kit)) = (get_string_arg(&args, "player"), get_string_arg(&args, "kit")) else {
            return Err(err_cmd("Usage: /kit reset <player> <kit>"));
        };
        let Ok(kit_name) = normalize_kit_name(&raw_kit) else {
            return Err(err_cmd("Invalid kit name."));
        };
        let uid = find_online_player(&server_ref, &target_name)
            .map(|p| uuid_hex(p.get_id()))
            .or_else(|| {
                STATE
                    .lock()
                    .ok()
                    .and_then(|st| st.seen.get(&normalize_username(&target_name)).map(|r| r.uuid_hex.clone()))
            })
            .unwrap_or_default();
        if uid.is_empty() {
            return Err(err_cmd(tr(cfg.lang, "Player not found.", "Pemain tidak ditemukan.")));
        }
        let reset = KITS
            .lock()
            .ok()
            .is_some_and(|mut ks| ks.reset_claim(&uid, &kit_name));
        if reset {
            mark_dirty_kit_cooldowns();
        }
        sender.send_message(nx_ok(
            rgb_text(
                &format!("{} {kit_name} for ", tr(cfg.lang, "Reset kit cooldown:", "Reset cooldown kit:")),
                COLOR_CREAM,
            )
            .add_child(rgb_text(&target_name, COLOR_WHITE)),
        ));
        Ok(1)
    }
}

fn player_base_claim_blocks(name: &str, cfg: &EssentialsConfig) -> u64 {
    RANKS
        .lock()
        .ok()
        .and_then(|rs| rs.resolve_player(name)?.claim_blocks)
        .unwrap_or(cfg.default_claim_blocks)
}

fn is_claim_bypassing(player: &Player) -> bool {
    let key = uuid_key(player.get_id());
    STATE.lock().ok().is_some_and(|st| st.claim_bypass.contains(&key))
}

fn resolve_block_state_id(raw: &str) -> Option<u16> {
    let key = normalize_item_id(raw);
    if key.is_empty() {
        return None;
    }
    let short = key.strip_prefix("minecraft:").unwrap_or(&key);
    let found = get_block_by_name(&key).or_else(|| get_block_by_name(short));
    match found {
        Some(b) => Some(b.default_state_id),
        None => {
            warn!("NXEssentials claim marker block not found: {raw}");
            None
        }
    }
}

fn ground_marker_y(world: &World, x: i32, hint_y: i32, z: i32) -> Option<i32> {
    if !world.is_chunk_loaded(x.div_euclid(16), z.div_euclid(16)) {
        return None;
    }
    let start_here = world.get_block(BlockPos { x, y: hint_y, z });
    if !start_here.is_air {
        // Inside terrain or water: walk up to the surface.
        for dy in 0..=16 {
            let up = hint_y.saturating_add(dy);
            let here = world.get_block(BlockPos { x, y: up, z });
            let above = world.get_block(BlockPos { x, y: up.saturating_add(1), z });
            if !here.is_air && above.is_air {
                return Some(up);
            }
        }
        return None;
    }
    // Above ground or over water/ravine: walk down to the first solid or liquid surface.
    for dy in 1..=32 {
        let down = hint_y.saturating_sub(dy);
        let here = world.get_block(BlockPos { x, y: down, z });
        let above = world.get_block(BlockPos { x, y: down.saturating_add(1), z });
        if !here.is_air && above.is_air {
            return Some(down);
        }
    }
    None
}

fn clear_claim_markers(player: &Player) {
    let key = uuid_key(player.get_id());
    let cur_world = player.get_world().get_name();
    let prev = STATE
        .lock()
        .ok()
        .and_then(|mut st| st.claim_markers.remove(&key));
    if let Some((_, marker_world, list)) = prev
        && crate::claims::canonical_world_key(&marker_world)
            == crate::claims::canonical_world_key(&cur_world)
    {
        for pos in list {
            player.reset_block_change(pos);
        }
    }
}

fn apply_claim_markers(
    player: &Player,
    markers: Vec<(BlockPos, u16)>,
    duration_secs: u64,
) {
    clear_claim_markers(player);
    if markers.is_empty() || duration_secs == 0 {
        return;
    }
    let pid = player.get_id();
    let key = uuid_key(pid);
    let world_name = player.get_world().get_name();
    let token = MARKER_TOKEN.fetch_add(1, Ordering::Relaxed);
    let positions: Vec<BlockPos> = markers.iter().map(|(pos, _)| *pos).collect();
    if let Ok(mut st) = STATE.lock() {
        st.claim_markers.insert(key, (token, world_name.clone(), positions));
    }
    // Delay sending by 2 ticks so cancelled right-click re-sync packets do not overwrite fake blocks.
    let send_world = world_name.clone();
    scheduler::schedule_delayed_task(2, move |server_ref| async move {
        let active = STATE
            .lock()
            .ok()
            .and_then(|st| st.claim_markers.get(&key).map(|(t, _, _)| *t))
            == Some(token);
        if !active {
            return;
        }
        if let Some(p) = server_ref.get_player_by_uuid(pid)
            && crate::claims::canonical_world_key(&p.get_world().get_name())
                == crate::claims::canonical_world_key(&send_world)
        {
            for (pos, state_id) in markers {
                p.send_block_change(pos, state_id);
            }
        }
    });
    scheduler::schedule_delayed_task(
        duration_secs.clamp(2, 120) * 20 + 2,
        move |server_ref| async move {
            let to_reset = STATE.lock().ok().and_then(|mut st| {
                let (cur_token, _, _) = st.claim_markers.get(&key)?;
                if *cur_token != token {
                    return None;
                }
                st.claim_markers.remove(&key).map(|(_, w, list)| (w, list))
            });
            if let Some((marker_world, list)) = to_reset
                && let Some(p) = server_ref.get_player_by_uuid(pid)
                && crate::claims::canonical_world_key(&p.get_world().get_name())
                    == crate::claims::canonical_world_key(&marker_world)
            {
                for pos in list {
                    p.reset_block_change(pos);
                }
            }
        },
    );
}

fn show_corner_marker(player: &Player, x: i32, y: i32, z: i32, cfg: &EssentialsConfig) {
    spawn_claim_marker(player, x, y, z);
    if cfg.marker_duration_secs > 0
        && let Some(state_id) = resolve_block_state_id(&cfg.marker_corner_block)
    {
        apply_claim_markers(
            player,
            vec![(BlockPos { x, y, z }, state_id)],
            cfg.marker_duration_secs,
        );
    }
}

fn show_claim_outline(
    player: &Player,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    hint_y: i32,
    cfg: &EssentialsConfig,
) {
    let min_x = min_x.min(max_x);
    let max_x = min_x.max(max_x);
    let min_z = min_z.min(max_z);
    let max_z = min_z.max(max_z);
    spawn_claim_corners(player, min_x, max_x, min_z, max_z, hint_y);
    if cfg.marker_duration_secs == 0 {
        return;
    }
    let corner_id = resolve_block_state_id(&cfg.marker_corner_block);
    let edge_id = resolve_block_state_id(&cfg.marker_edge_block);
    if corner_id.is_none() && edge_id.is_none() {
        return;
    }
    let world = player.get_world();
    let mut markers: Vec<(BlockPos, u16)> = Vec::new();
    let mut seen: HashSet<(i32, i32)> = HashSet::new();
    let corners = [(min_x, min_z), (min_x, max_z), (max_x, min_z), (max_x, max_z)];
    if let Some(cid) = corner_id {
        for (cx, cz) in corners {
            if markers.len() >= MAX_CLAIM_OUTLINE_MARKERS {
                break;
            }
            if seen.insert((cx, cz))
                && let Some(cy) = ground_marker_y(&world, cx, hint_y, cz)
            {
                markers.push((BlockPos { x: cx, y: cy, z: cz }, cid));
            }
        }
    }
    if let Some(eid) = edge_id && markers.len() < MAX_CLAIM_OUTLINE_MARKERS {
        let width = (max_x as i64 - min_x as i64).unsigned_abs();
        let depth = (max_z as i64 - min_z as i64).unsigned_abs();
        let budget = (MAX_CLAIM_OUTLINE_MARKERS.saturating_sub(markers.len())) as u64;
        let perimeter = width.saturating_add(depth).saturating_mul(2).max(1);
        let base_step = perimeter.div_ceil(budget.max(1)).max(6);
        let step_x = i64::try_from(base_step.max(width.div_ceil(4).max(6))).unwrap_or(i64::MAX);
        let step_z = i64::try_from(base_step.max(depth.div_ceil(4).max(6))).unwrap_or(i64::MAX);
        let mut add_edge = |ex: i32, ez: i32| -> bool {
            if markers.len() >= MAX_CLAIM_OUTLINE_MARKERS {
                return false;
            }
            if seen.insert((ex, ez))
                && let Some(ey) = ground_marker_y(&world, ex, hint_y, ez)
            {
                markers.push((BlockPos { x: ex, y: ey, z: ez }, eid));
            }
            markers.len() < MAX_CLAIM_OUTLINE_MARKERS
        };
        let mut room = true;
        let mut x = i64::from(min_x).checked_add(step_x);
        while room && let Some(cur_x) = x {
            // Avoid placing edge markers directly beside corner glowstone.
            if cur_x.saturating_add(2) >= i64::from(max_x) {
                break;
            }
            if !add_edge(cur_x as i32, min_z) || !add_edge(cur_x as i32, max_z) {
                room = false;
                break;
            }
            x = cur_x.checked_add(step_x);
        }
        if room {
            let mut z = i64::from(min_z).checked_add(step_z);
            while let Some(cur_z) = z {
                if cur_z.saturating_add(2) >= i64::from(max_z) {
                    break;
                }
                if !add_edge(min_x, cur_z as i32) || !add_edge(max_x, cur_z as i32) {
                    break;
                }
                z = cur_z.checked_add(step_z);
            }
        }
    }
    apply_claim_markers(player, markers, cfg.marker_duration_secs);
}

fn spawn_claim_marker(player: &Player, x: i32, y: i32, z: i32) {
    player.spawn_particles(
        Particle::HappyVillager,
        (x as f64 + 0.5, y as f64 + 1.2, z as f64 + 0.5),
        8,
        (0.25, 0.4, 0.25),
        0.02,
    );
}

fn spawn_claim_corners(player: &Player, min_x: i32, max_x: i32, min_z: i32, max_z: i32, y: i32) {
    for (cx, cz) in [(min_x, min_z), (min_x, max_z), (max_x, min_z), (max_x, max_z)] {
        spawn_claim_marker(player, cx, y, cz);
    }
}

fn deny_claim_action(player: &Player, owner: &str, cfg: &EssentialsConfig) {
    let msg = match cfg.lang {
        Lang::En => format!("This land is claimed by {owner}."),
        Lang::Id => format!("Lahan ini diklaim oleh {owner}."),
    };
    player.show_actionbar(rgb_text(&msg, COLOR_WARN));
}

fn claim_error_text(err: &ClaimError, cfg: &EssentialsConfig) -> String {
    match (err, cfg.lang) {
        (ClaimError::TooSmall { min }, Lang::En) => {
            format!("Claim is too small (minimum {min}x{min} blocks).")
        }
        (ClaimError::TooSmall { min }, Lang::Id) => {
            format!("Ukuran klaim terlalu kecil (minimal {min}x{min} blok).")
        }
        (ClaimError::TooLarge, Lang::En) => {
            "Claim area is too large.".to_string()
        }
        (ClaimError::TooLarge, Lang::Id) => {
            "Ukuran klaim terlalu besar.".to_string()
        }
        (ClaimError::TooManyClaims { max }, Lang::En) => {
            format!("You reached the claim limit ({max}).")
        }
        (ClaimError::TooManyClaims { max }, Lang::Id) => {
            format!("Kamu sudah mencapai batas jumlah klaim ({max}).")
        }
        (ClaimError::Overlaps { owner }, Lang::En) => {
            format!("This area overlaps with {owner}'s claim.")
        }
        (ClaimError::Overlaps { owner }, Lang::Id) => {
            format!("Area ini bertabrakan dengan klaim milik {owner}.")
        }
        (ClaimError::NotEnoughBlocks { needed, remaining }, Lang::En) => {
            format!("Not enough claim blocks (need {needed}, remaining {remaining}).")
        }
        (ClaimError::NotEnoughBlocks { needed, remaining }, Lang::Id) => {
            format!("Claim block tidak cukup (butuh {needed}, sisa {remaining}).")
        }
    }
}

fn format_claim_bounds(c: &crate::claims::Claim) -> String {
    format!(
        "{} ({}, {}) -> ({}, {}) [{} blks]",
        c.world,
        c.min_x,
        c.min_z,
        c.max_x,
        c.max_z,
        c.area()
    )
}

async fn check_claim_allowed(
    player: &Player,
    world: &str,
    x: i32,
    z: i32,
    cfg: &EssentialsConfig,
) -> Option<String> {
    if !cfg.claims_enabled {
        return None;
    }
    let bypass = match STATE.lock() {
        Ok(st) => st.claim_bypass.contains(&uuid_key(player.get_id())),
        Err(_) => return Some("protection error".to_string()),
    };
    if bypass {
        return None;
    }
    let uid = uuid_hex(player.get_id());
    let name = player.get_name();
    match STATE.lock() {
        Ok(st) => {
            let claim = st.claims.claim_at(world, x, z)?;
            if claim.is_trusted(&uid, &name) {
                None
            } else {
                Some(claim.owner_name.clone())
            }
        }
        Err(_) => Some("protection error".to_string()),
    }
}

fn is_protected_claim_entity(entity_type: EntityType) -> bool {
    matches!(
        entity_type,
        EntityType::ArmorStand
            | EntityType::ItemFrame
            | EntityType::GlowItemFrame
            | EntityType::Painting
            | EntityType::Villager
            | EntityType::WanderingTrader
            | EntityType::Minecart
            | EntityType::ChestMinecart
            | EntityType::FurnaceMinecart
            | EntityType::HopperMinecart
            | EntityType::TntMinecart
            | EntityType::SpawnerMinecart
            | EntityType::CommandBlockMinecart
            | EntityType::OakBoat
            | EntityType::OakChestBoat
            | EntityType::SpruceBoat
            | EntityType::SpruceChestBoat
            | EntityType::BirchBoat
            | EntityType::BirchChestBoat
            | EntityType::JungleBoat
            | EntityType::JungleChestBoat
            | EntityType::AcaciaBoat
            | EntityType::AcaciaChestBoat
            | EntityType::DarkOakBoat
            | EntityType::DarkOakChestBoat
            | EntityType::MangroveBoat
            | EntityType::MangroveChestBoat
            | EntityType::CherryBoat
            | EntityType::CherryChestBoat
            | EntityType::PaleOakBoat
            | EntityType::PaleOakChestBoat
            | EntityType::PoplarBoat
            | EntityType::PoplarChestBoat
            | EntityType::Horse
            | EntityType::Donkey
            | EntityType::Mule
            | EntityType::Llama
            | EntityType::TraderLlama
            | EntityType::Wolf
            | EntityType::Cat
            | EntityType::Parrot
            | EntityType::IronGolem
            | EntityType::SnowGolem
            | EntityType::LeashKnot
    )
}

fn direction_offset(dir: &str) -> (i32, i32) {
    match dir.trim().to_ascii_lowercase().as_str() {
        "north" => (0, -1),
        "south" => (0, 1),
        "west" => (-1, 0),
        "east" => (1, 0),
        _ => (0, 0),
    }
}

struct ClaimInteractHandler;
impl EventHandler<PlayerInteractEvent> for ClaimInteractHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerInteractEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled || ev.action != InteractAction::RightClickBlock {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let Some(pos) = ev.clicked_pos else { return };
        let pid = ev.player.get_id();
        let world_name = ev.player.get_world().get_name();

        let held_item = ev.player.get_item_in_hand(ev.hand);
        let held_key = if let Some(item) = held_item {
            normalize_item_id(&item.get_registry_key().await)
        } else {
            String::new()
        };
        let claim_tool = normalize_item_id(&cfg.claim_item);
        let inspect_tool = normalize_item_id(&cfg.inspect_item);

        if !inspect_tool.is_empty() && held_key == inspect_tool {
            let pkey = uuid_key(pid);
            let now_ns = now_unix_nanos();
            let debounced = STATE.lock().ok().is_some_and(|mut st| {
                if let Some((prev_ns, px, pz)) = st.claim_last_click.get(&pkey).copied()
                    && px == pos.x
                    && pz == pos.z
                    && now_ns.saturating_sub(prev_ns) < 750_000_000
                {
                    return true;
                }
                st.claim_last_click.insert(pkey, (now_ns, pos.x, pos.z));
                false
            });
            let info = STATE
                .lock()
                .ok()
                .and_then(|st| st.claims.claim_at(&world_name, pos.x, pos.z).cloned());
            if let Some(c) = info {
                ev.cancelled = true;
                let _ = event.set(ev);
                if debounced {
                    return;
                }
                if let Some(player) = server_ref.get_player_by_uuid(pid) {
                    show_claim_outline(&player, c.min_x, c.max_x, c.min_z, c.max_z, pos.y, &cfg);
                    let trusted = if c.trusted.is_empty() {
                        "-".to_string()
                    } else {
                        c.trusted.join(", ")
                    };
                    send_info(
                        &player,
                        rgb_text(
                            &format!(
                                "Claim #{} • {} • {} • Trust: {}",
                                c.id,
                                c.owner_name,
                                format_claim_bounds(&c),
                                trusted
                            ),
                            COLOR_CREAM,
                        ),
                    );
                }
            }
            return;
        }

        if !claim_tool.is_empty() && held_key == claim_tool {
            if !has_perm_player(&ev.player, "claim").await {
                return;
            }
            let uid = uuid_hex(pid);
            let name = ev.player.get_name();
            let pkey = uuid_key(pid);
            let now_ns = now_unix_nanos();
            // Prevent repeated interact packets from firing both corners on one click.
            let debounced = STATE.lock().ok().is_some_and(|mut st| {
                if let Some((prev_ns, px, pz)) = st.claim_last_click.get(&pkey).copied()
                    && px == pos.x
                    && pz == pos.z
                    && now_ns.saturating_sub(prev_ns) < 750_000_000
                {
                    return true;
                }
                st.claim_last_click.insert(pkey, (now_ns, pos.x, pos.z));
                false
            });
            ev.cancelled = true;
            let _ = event.set(ev);
            if debounced {
                return;
            }
            let Some(player) = server_ref.get_player_by_uuid(pid) else { return };
            let first = STATE.lock().ok().and_then(|mut st| {
                if let Some((sel_w, x1, z1)) = st.claim_sel.get(&pkey).cloned()
                    && crate::claims::canonical_world_key(&sel_w)
                        == crate::claims::canonical_world_key(&world_name)
                {
                    Some((x1, z1))
                } else {
                    st.claim_sel.insert(pkey, (world_name.clone(), pos.x, pos.z));
                    None
                }
            });
            match first {
                None => {
                    show_corner_marker(&player, pos.x, pos.y, pos.z, &cfg);
                    play_sound(&player, Sound::UiButtonClick, 0.7, 1.2);
                    let msg = match cfg.lang {
                        Lang::En => format!(
                            "Corner 1 set at ({}, {}). Right-click the opposite corner to finish (/claim cancel to clear).",
                            pos.x, pos.z
                        ),
                        Lang::Id => format!(
                            "Pojok 1 diset di ({}, {}). Klik kanan pojok seberangnya untuk klaim (/claim cancel untuk batal).",
                            pos.x, pos.z
                        ),
                    };
                    send_info(&player, rgb_text(&msg, COLOR_CREAM));
                }
                Some((x1, z1)) if x1 == pos.x && z1 == pos.z => {
                    show_corner_marker(&player, pos.x, pos.y, pos.z, &cfg);
                    let msg = match cfg.lang {
                        Lang::En => format!(
                            "Corner 1 is already set at ({}, {}). Right-click a different opposite corner (min {}x{}).",
                            pos.x, pos.z, cfg.min_claim_size, cfg.min_claim_size
                        ),
                        Lang::Id => format!(
                            "Pojok 1 sudah diset di ({}, {}). Klik kanan pojok lain yang berseberangan (min {}x{}).",
                            pos.x, pos.z, cfg.min_claim_size, cfg.min_claim_size
                        ),
                    };
                    send_info(&player, rgb_text(&msg, COLOR_CREAM));
                }
                Some((x1, z1)) => {
                    let base = player_base_claim_blocks(&name, &cfg);
                    let now = now_unix_secs();
                    let result = STATE.lock().ok().map(|mut st| {
                        let res = st.claims.create_claim(
                            &uid,
                            &name,
                            &world_name,
                            x1,
                            z1,
                            pos.x,
                            pos.z,
                            cfg.min_claim_size,
                            base,
                            cfg.max_claims_per_player,
                            now,
                        );
                        if res.is_ok() {
                            st.claim_sel.remove(&pkey);
                            st.dirty.claims = true;
                        }
                        let rem = st.claims.remaining_blocks(&uid, &name, base);
                        (res, rem)
                    });
                    if let Some((Ok(claim), rem)) = result {
                        show_claim_outline(&player, claim.min_x, claim.max_x, claim.min_z, claim.max_z, pos.y, &cfg);
                        play_sound(&player, Sound::EntityPlayerLevelup, 0.6, 1.3);
                        let msg = match cfg.lang {
                            Lang::En => format!(
                                "Claim #{} created ({} blocks). Remaining: {} blocks.",
                                claim.id,
                                claim.area(),
                                rem
                            ),
                            Lang::Id => format!(
                                "Klaim #{} berhasil dibuat ({} blok). Sisa: {} blok.",
                                claim.id,
                                claim.area(),
                                rem
                            ),
                        };
                        send_ok(&player, rgb_text(&msg, COLOR_CREAM));
                    } else if let Some((Err(err), _)) = result {
                        play_sound(&player, Sound::EntityVillagerNo, 0.7, 1.0);
                        send_err(&player, rgb_text(&claim_error_text(&err, &cfg), COLOR_WARN));
                    }
                }
            }
            return;
        }

        if is_protected_interact_block(&ev.block)
            && let Some(owner) = check_claim_allowed(&ev.player, &world_name, pos.x, pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimBreakHandler;
impl EventHandler<BlockBreakEvent> for ClaimBreakHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, BlockBreakEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let Some(ref p) = ev.player else { return };
        let pid = p.get_id();
        let cfg = current_config();
        let world_name = ev.target_world.get_name();
        if let Some(owner) =
            check_claim_allowed(p, &world_name, ev.block_pos.x, ev.block_pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimPlaceHandler;
impl EventHandler<BlockPlaceEvent> for ClaimPlaceHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, BlockPlaceEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        let pid = ev.player.get_id();
        let world_name = ev.player.get_world().get_name();
        if let Some(owner) =
            check_claim_allowed(&ev.player, &world_name, ev.block_pos.x, ev.block_pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimBucketEmptyHandler;
impl EventHandler<PlayerBucketEmptyEvent> for ClaimBucketEmptyHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerBucketEmptyEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        let pid = ev.player.get_id();
        let world_name = ev.target_world.get_name();
        if let Some(owner) =
            check_claim_allowed(&ev.player, &world_name, ev.block_pos.x, ev.block_pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimBucketFillHandler;
impl EventHandler<PlayerBucketFillEvent> for ClaimBucketFillHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerBucketFillEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        let pid = ev.player.get_id();
        let world_name = ev.target_world.get_name();
        if let Some(owner) =
            check_claim_allowed(&ev.player, &world_name, ev.block_pos.x, ev.block_pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimEntityExplodeHandler;
impl EventHandler<EntityExplodeEvent> for ClaimEntityExplodeHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, EntityExplodeEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled || !cfg.protect_explosions {
            return;
        }
        let world_name = ev.target_world.get_name();
        let before = ev.affected_blocks.len();
        match STATE.lock() {
            Ok(st) => {
                ev.affected_blocks
                    .retain(|bp| st.claims.claim_at(&world_name, bp.x, bp.z).is_none());
            }
            Err(_) => {
                ev.affected_blocks.clear();
            }
        }
        if ev.affected_blocks.len() != before {
            let _ = event.set(ev);
        }
    }
}

struct ClaimBlockExplodeHandler;
impl EventHandler<BlockExplodeEvent> for ClaimBlockExplodeHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockExplodeEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled || !cfg.protect_explosions {
            return;
        }
        let world_name = ev.target_world.get_name();
        let before = ev.affected_blocks.len();
        match STATE.lock() {
            Ok(st) => {
                ev.affected_blocks
                    .retain(|bp| st.claims.claim_at(&world_name, bp.x, bp.z).is_none());
            }
            Err(_) => {
                ev.affected_blocks.clear();
            }
        }
        if ev.affected_blocks.len() != before {
            let _ = event.set(ev);
        }
    }
}

struct ClaimBlockFromToHandler;
impl EventHandler<BlockFromToEvent> for ClaimBlockFromToHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockFromToEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world_name = ev.target_world.get_name();
        let blocked = match STATE.lock() {
            Ok(st) => {
                if let Some(to_claim) = st.claims.claim_at(&world_name, ev.to_pos.x, ev.to_pos.z) {
                    match st.claims.claim_at(&world_name, ev.from_pos.x, ev.from_pos.z) {
                        Some(from_claim) => from_claim.id != to_claim.id && !from_claim.is_owner(&to_claim.owner_uuid, &to_claim.owner_name),
                        None => true,
                    }
                } else {
                    false
                }
            }
            Err(_) => true,
        };
        if blocked {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct ClaimBlockBurnHandler;
impl EventHandler<BlockBurnEvent> for ClaimBlockBurnHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockBurnEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world_name = ev.target_world.get_name();
        let blocked = match STATE.lock() {
            Ok(st) => st.claims.claim_at(&world_name, ev.block_pos.x, ev.block_pos.z).is_some(),
            Err(_) => true,
        };
        if blocked {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct ClaimSignChangeHandler;
impl EventHandler<SignChangeEvent> for ClaimSignChangeHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, SignChangeEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        let pid = ev.player.get_id();
        let world_name = ev.target_world.get_name();
        if let Some(owner) =
            check_claim_allowed(&ev.player, &world_name, ev.block_pos.x, ev.block_pos.z, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimInteractEntityHandler;
impl EventHandler<PlayerInteractEntityEvent> for ClaimInteractEntityHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerInteractEntityEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world = ev.player.get_world();
        let Some(entity) = world.get_entity_by_id(ev.entity_id) else {
            return;
        };
        if !is_protected_claim_entity(entity.get_type()) {
            return;
        }
        let (ex, _, ez) = entity.get_position();
        let world_name = world.get_name();
        let pid = ev.player.get_id();
        if let Some(owner) =
            check_claim_allowed(&ev.player, &world_name, ex.floor() as i32, ez.floor() as i32, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            if let Some(player) = server_ref.get_player_by_uuid(pid) {
                deny_claim_action(&player, &owner, &cfg);
            }
        }
    }
}

struct ClaimInventoryMoveItemHandler;
impl EventHandler<InventoryMoveItemEvent> for ClaimInventoryMoveItemHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryMoveItemEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world_name = ev.target_world.get_name();
        let blocked = match STATE.lock() {
            Ok(st) => {
                if let Some(src_claim) =
                    st.claims.claim_at(&world_name, ev.source_pos.x, ev.source_pos.z)
                {
                    match st.claims.claim_at(&world_name, ev.target_pos.x, ev.target_pos.z) {
                        Some(dst_claim) => {
                            src_claim.id != dst_claim.id
                                && !dst_claim.is_owner(&src_claim.owner_uuid, &src_claim.owner_name)
                        }
                        None => true,
                    }
                } else {
                    false
                }
            }
            Err(_) => true,
        };
        if blocked {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct ClaimPistonExtendHandler;
impl EventHandler<BlockPistonExtendEvent> for ClaimPistonExtendHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockPistonExtendEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world_name = ev.target_world.get_name();
        let (dx, dz) = direction_offset(&ev.direction);
        let blocked = match STATE.lock() {
            Ok(st) => {
                let src_owner = st
                    .claims
                    .claim_at(&world_name, ev.block_pos.x, ev.block_pos.z)
                    .map(|c| (c.owner_uuid.clone(), c.owner_name.clone()));
                ev.blocks.iter().any(|bp| {
                    let check_cross = |x: i32, z: i32| {
                        match (st.claims.claim_at(&world_name, x, z), &src_owner) {
                            (Some(c), Some((ou, on))) => !c.is_owner(ou, on),
                            (Some(_), None) => true,
                            (None, _) => false,
                        }
                    };
                    check_cross(bp.x, bp.z) || check_cross(bp.x.saturating_add(dx), bp.z.saturating_add(dz))
                })
            }
            Err(_) => true,
        };
        if blocked {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct ClaimPistonRetractHandler;
impl EventHandler<BlockPistonRetractEvent> for ClaimPistonRetractHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, BlockPistonRetractEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let world_name = ev.target_world.get_name();
        let blocked = match STATE.lock() {
            Ok(st) => {
                let src_owner = st
                    .claims
                    .claim_at(&world_name, ev.block_pos.x, ev.block_pos.z)
                    .map(|c| (c.owner_uuid.clone(), c.owner_name.clone()));
                ev.blocks.iter().any(|bp| {
                    match (st.claims.claim_at(&world_name, bp.x, bp.z), &src_owner) {
                        (Some(c), Some((ou, on))) => !c.is_owner(ou, on),
                        (Some(_), None) => true,
                        (None, _) => false,
                    }
                })
            }
            Err(_) => true,
        };
        if blocked {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct PlayerChangedWorldHandler;
impl EventHandler<PlayerChangedWorldEvent> for PlayerChangedWorldHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerChangedWorldEvent>) {
        let Ok(ev) = event.get() else { return };
        let key = uuid_key(ev.player.get_id());
        let to_world = ev.to_world.get_name();
        if let Ok(mut st) = STATE.lock() {
            st.claim_markers.remove(&key);
            if let Some((sel_w, _, _)) = st.claim_sel.get(&key)
                && crate::claims::canonical_world_key(sel_w)
                    != crate::claims::canonical_world_key(&to_world)
            {
                st.claim_sel.remove(&key);
            }
        }
    }
}

struct ClaimPvpHandler;
impl EventHandler<EntityDamageByEntityEvent> for ClaimPvpHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, EntityDamageByEntityEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        let cfg = current_config();
        if !cfg.claims_enabled {
            return;
        }
        let (victim_key, attacker_key) = STATE
            .lock()
            .ok()
            .map(|st| {
                let vk = st.entity_to_uuid.get(&ev.entity_id).copied();
                let ak = ev
                    .shooter_uuid
                    .map(uuid_key)
                    .or_else(|| st.entity_to_uuid.get(&ev.damager_id).copied());
                (vk, ak)
            })
            .unwrap_or((None, None));
        let Some(ak) = attacker_key else {
            return;
        };
        let Some(ap) = server_ref.get_player_by_uuid(Uuid { high: ak.0, low: ak.1 }) else {
            return;
        };
        if let Some(vk) = victim_key {
            if cfg.pvp_in_claims || vk == ak {
                return;
            }
            let Some(vp) = server_ref.get_player_by_uuid(Uuid { high: vk.0, low: vk.1 }) else {
                return;
            };
            let vw = vp.get_world().get_name();
            let aw = ap.get_world().get_name();
            let (vx, _, vz) = vp.get_position();
            let (ax, _, az) = ap.get_position();
            let in_claim = match STATE.lock() {
                Ok(st) => {
                    st.claims.claim_at(&vw, vx.floor() as i32, vz.floor() as i32).is_some()
                        || st.claims.claim_at(&aw, ax.floor() as i32, az.floor() as i32).is_some()
                }
                Err(_) => true,
            };
            if in_claim {
                ev.cancelled = true;
                let _ = event.set(ev);
                ap.show_actionbar(rgb_text(
                    tr(cfg.lang, "PvP is disabled inside claims.", "PvP dimatikan di dalam area klaim."),
                    COLOR_WARN,
                ));
            }
            return;
        }
        // Protect non-player owned entities (villagers, armor stands, item frames, vehicles, pets) inside claims.
        let Some(victim_ent) = ev.target_world.get_entity_by_id(ev.entity_id) else {
            return;
        };
        if !is_protected_claim_entity(victim_ent.get_type()) {
            return;
        }
        let (vx, _, vz) = victim_ent.get_position();
        let vw = ev.target_world.get_name();
        if let Some(owner) =
            check_claim_allowed(&ap, &vw, vx.floor() as i32, vz.floor() as i32, &cfg).await
        {
            ev.cancelled = true;
            let _ = event.set(ev);
            deny_claim_action(&ap, &owner, &cfg);
        }
    }
}

async fn has_perm_player(player: &Player, key: &str) -> bool {
    player.has_permission(perm_node(key)).await
}

struct ClaimInfoCmd;
impl CommandHandler for ClaimInfoCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let world_name = player.get_world().get_name();
        let (x, y, z) = player.get_position();
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let found = STATE
            .lock()
            .ok()
            .and_then(|st| st.claims.claim_at(&world_name, bx, bz).cloned());
        if let Some(c) = found {
            show_claim_outline(&player, c.min_x, c.max_x, c.min_z, c.max_z, by, &cfg);
            let trusted = if c.trusted.is_empty() {
                "-".to_string()
            } else {
                c.trusted.join(", ")
            };
            sender.send_message(nx_divider());
            sender.send_message(nx_header(&format!("Claim #{}", c.id)));
            sender.send_message(
                rgb_text(tr(cfg.lang, "  Owner: ", "  Pemilik: "), COLOR_MUTED)
                    .add_child(rgb_text(&c.owner_name, COLOR_WHITE)),
            );
            sender.send_message(
                rgb_text(tr(cfg.lang, "  Area: ", "  Area: "), COLOR_MUTED)
                    .add_child(rgb_text(&format_claim_bounds(&c), COLOR_CREAM)),
            );
            sender.send_message(
                rgb_text(tr(cfg.lang, "  Trusted: ", "  Dipercaya: "), COLOR_MUTED)
                    .add_child(rgb_text(&trusted, COLOR_INFO)),
            );
            sender.send_message(nx_divider());
        } else {
            let msg = match cfg.lang {
                Lang::En => format!(
                    "No claim here. Right-click 2 opposite corners with {} to claim.",
                    cfg.claim_item
                ),
                Lang::Id => format!(
                    "Belum ada klaim di sini. Klik kanan 2 pojok berseberangan dengan {} untuk klaim.",
                    cfg.claim_item
                ),
            };
            send_info(&player, rgb_text(&msg, COLOR_CREAM));
        }
        Ok(1)
    }
}

async fn send_claims_list_page(player: &Player, page: usize, cfg: &EssentialsConfig) {
    let uid = uuid_hex(player.get_id());
    let name = player.get_name();
    let base = player_base_claim_blocks(&name, cfg);
    let (owned, used, rem) = STATE
        .lock()
        .ok()
        .map(|st| {
            let list: Vec<crate::claims::Claim> =
                st.claims.claims_of(&uid, &name).into_iter().cloned().collect();
            let (_, used, rem) = st.claims.claim_stats(&uid, &name, base);
            (list, used, rem)
        })
        .unwrap_or_default();
    if cfg.gui_enabled && cfg.claims_gui {
        let (gui, menu) = build_claims_gui(&owned, used, rem, page, cfg).await;
        open_ess_gui(player, gui, menu).await;
        return;
    }
    player.send_system_message(nx_divider(), false);
    player.send_system_message(
        nx_header(&format!(
            "{} ({}/{})",
            tr(cfg.lang, "Your Claims", "Klaim Kamu"),
            owned.len(),
            cfg.max_claims_per_player
        )),
        false,
    );
    if owned.is_empty() {
        player.send_system_message(
            rgb_text(
                tr(cfg.lang, "  You have no claims yet.", "  Kamu belum punya klaim."),
                COLOR_MUTED,
            ),
            false,
        );
    } else {
        for c in &owned {
            player.send_system_message(
                rgb_text(&format!("  #{} ", c.id), COLOR_ACCENT)
                    .add_child(rgb_text(&format_claim_bounds(c), COLOR_CREAM))
                    .add_child(rgb_text(&format!(" • trust: {}", c.trusted.len()), COLOR_MUTED)),
                false,
            );
        }
    }
    player.send_system_message(
        rgb_text(
            &format!(
                "  {}: {used} | {}: {rem}",
                tr(cfg.lang, "Used", "Terpakai"),
                tr(cfg.lang, "Remaining", "Sisa")
            ),
            COLOR_INFO,
        ),
        false,
    );
    player.send_system_message(nx_divider(), false);
}

struct ClaimListCmd;
impl CommandHandler for ClaimListCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        send_claims_list_page(&player, 1, &cfg).await;
        Ok(1)
    }
}

struct ClaimBlocksCmd(bool);
impl CommandHandler for ClaimBlocksCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        let req_perm = if self.0 { "claim.blocks.others" } else { "claim" };
        if !has_perm(&sender, req_perm).await {
            return Err(CommandError::PermissionDenied);
        }
        let (target_name, target_uid) = if self.0 {
            let name = get_string_arg(&args, "player")
                .ok_or_else(|| err_cmd("Usage: /claim blocks <player>"))?;
            let uid = server_ref
                .get_player_by_name(&name)
                .map(|p| uuid_hex(p.get_id()))
                .or_else(|| {
                    STATE
                        .lock()
                        .ok()
                        .and_then(|st| st.seen.get(&normalize_username(&name)).map(|r| r.uuid_hex.clone()))
                })
                .unwrap_or_default();
            (name, uid)
        } else {
            let p = require_player(&sender, cfg.lang)?;
            (p.get_name(), uuid_hex(p.get_id()))
        };
        let base = player_base_claim_blocks(&target_name, &cfg);
        let (bonus, used, total, rem) = STATE
            .lock()
            .ok()
            .map(|st| {
                let bonus = st.claims.bonus_of(&target_name);
                let (_, used, rem) = st.claims.claim_stats(&target_uid, &target_name, base);
                let total = st.claims.total_budget(&target_name, base);
                (bonus, used, total, rem)
            })
            .unwrap_or((0, 0, base, base));
        sender.send_message(nx_info(
            rgb_text(&target_name, COLOR_WHITE).add_child(rgb_text(
                &format!(
                    " • {} {rem} / {total} (base {base} + bonus {bonus}, used {used})",
                    tr(cfg.lang, "Claim blocks:", "Claim block:")
                ),
                COLOR_CREAM,
            )),
        ));
        Ok(1)
    }
}

struct ClaimTrustCmd(bool);
impl CommandHandler for ClaimTrustCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let Some(target) = get_string_arg(&args, "player") else {
            return Err(err_cmd("Usage: /claim trust|untrust <player>"));
        };
        let world_name = player.get_world().get_name();
        let (x, _, z) = player.get_position();
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        let uid = uuid_hex(player.get_id());
        let name = player.get_name();
        let is_bypass = is_claim_bypassing(&player);
        let outcome = STATE.lock().ok().map(|mut st| {
            let Some(c) = st.claims.claim_at_mut(&world_name, bx, bz) else {
                return Err(tr(cfg.lang, "You are not standing in a claim.", "Kamu tidak sedang di dalam area klaim."));
            };
            if !is_bypass && !c.is_owner(&uid, &name) {
                return Err(tr(cfg.lang, "Only the claim owner can change trust.", "Hanya pemilik klaim yang bisa mengatur trust."));
            }
            let changed = if self.0 {
                c.add_trust(&target)
            } else {
                c.remove_trust(&target)
            };
            Ok((c.id, changed))
        });
        match outcome {
            Some(Ok((id, changed))) => {
                if changed {
                    mark_dirty_claims();
                }
                let msg = match (self.0, cfg.lang) {
                    (true, Lang::En) => format!("Trusted {target} in claim #{id}."),
                    (true, Lang::Id) => format!("{target} sekarang dipercaya di klaim #{id}."),
                    (false, Lang::En) => format!("Removed trust for {target} in claim #{id}."),
                    (false, Lang::Id) => format!("Trust {target} dihapus dari klaim #{id}."),
                };
                send_ok(&player, rgb_text(&msg, COLOR_CREAM));
            }
            Some(Err(msg)) => send_err(&player, rgb_text(msg, COLOR_WARN)),
            None => {}
        }
        Ok(1)
    }
}

struct ClaimAbandonCmd;
impl CommandHandler for ClaimAbandonCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let world_name = player.get_world().get_name();
        let (x, _, z) = player.get_position();
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        let uid = uuid_hex(player.get_id());
        let name = player.get_name();
        let is_bypass = is_claim_bypassing(&player);
        let outcome = STATE.lock().ok().map(|mut st| {
            let Some(c) = st.claims.claim_at(&world_name, bx, bz) else {
                return Err(tr(cfg.lang, "You are not standing in a claim.", "Kamu tidak sedang di dalam area klaim."));
            };
            if !is_bypass && !c.is_owner(&uid, &name) {
                return Err(tr(cfg.lang, "You do not own this claim.", "Kamu bukan pemilik klaim ini."));
            }
            let id = c.id;
            let freed = c.area();
            st.claims.remove_claim(id);
            Ok((id, freed))
        });
        match outcome {
            Some(Ok((id, freed))) => {
                mark_dirty_claims();
                let msg = match cfg.lang {
                    Lang::En => format!("Abandoned claim #{id} ({freed} blocks freed)."),
                    Lang::Id => format!("Klaim #{id} dilepas ({freed} blok kembali)."),
                };
                send_ok(&player, rgb_text(&msg, COLOR_CREAM));
            }
            Some(Err(msg)) => send_err(&player, rgb_text(msg, COLOR_WARN)),
            None => {}
        }
        Ok(1)
    }
}

struct ClaimAbandonAllCmd;
impl CommandHandler for ClaimAbandonAllCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let uid = uuid_hex(player.get_id());
        let name = player.get_name();
        let (count, freed) = STATE
            .lock()
            .ok()
            .map(|mut st| st.claims.abandon_all(&uid, &name))
            .unwrap_or((0, 0));
        if count > 0 {
            mark_dirty_claims();
        }
        let msg = match cfg.lang {
            Lang::En => format!("Abandoned {count} claim(s) ({freed} blocks freed)."),
            Lang::Id => format!("{count} klaim dilepas ({freed} blok kembali)."),
        };
        send_ok(&player, rgb_text(&msg, COLOR_CREAM));
        Ok(1)
    }
}

struct ClaimCancelCmd;
impl CommandHandler for ClaimCancelCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let cleared = STATE
            .lock()
            .ok()
            .and_then(|mut st| st.claim_sel.remove(&uuid_key(player.get_id())))
            .is_some();
        if cleared {
            clear_claim_markers(&player);
            send_ok(&player, rgb_text(tr(cfg.lang, "Claim selection cleared.", "Seleksi klaim dibatalkan."), COLOR_CREAM));
        } else {
            send_info(&player, rgb_text(tr(cfg.lang, "No active claim selection.", "Tidak ada seleksi klaim aktif."), COLOR_MUTED));
        }
        Ok(1)
    }
}

#[derive(Clone, Copy)]
enum ClaimBlockAction {
    Give,
    Take,
    Set,
}

struct ClaimAdminBlocksCmd(ClaimBlockAction);
impl CommandHandler for ClaimAdminBlocksCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim.admin").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let (Some(target), Some(amount_i64)) = (get_string_arg(&args, "player"), get_i64_arg(&args, "amount")) else {
            return Err(err_cmd("Usage: /claim giveblocks|takeblocks|setblocks <player> <amount>"));
        };
        let amount = amount_i64.max(0) as u64;
        let updated = STATE.lock().ok().map(|mut st| match self.0 {
            ClaimBlockAction::Give => st.claims.add_bonus(&target, amount, cfg.max_bonus_blocks),
            ClaimBlockAction::Take => st.claims.take_bonus(&target, amount),
            ClaimBlockAction::Set => st.claims.set_bonus(&target, amount, cfg.max_bonus_blocks),
        });
        if let Some(new_bonus) = updated {
            mark_dirty_claim_blocks();
            sender.send_message(nx_ok(
                rgb_text(&target, COLOR_WHITE).add_child(rgb_text(
                    &format!(" • bonus claim blocks: {new_bonus}"),
                    COLOR_CREAM,
                )),
            ));
        }
        Ok(1)
    }
}

struct ClaimAdminDeleteCmd;
impl CommandHandler for ClaimAdminDeleteCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim.admin").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let world_name = player.get_world().get_name();
        let (x, _, z) = player.get_position();
        let (bx, bz) = (x.floor() as i32, z.floor() as i32);
        let removed = STATE.lock().ok().and_then(|mut st| {
            let id = st.claims.claim_at(&world_name, bx, bz)?.id;
            st.claims.remove_claim(id)
        });
        if let Some(c) = removed {
            mark_dirty_claims();
            send_ok(&player, rgb_text(&format!("Deleted claim #{} ({}).", c.id, c.owner_name), COLOR_CREAM));
        } else {
            send_err(&player, rgb_text(tr(cfg.lang, "You are not standing in a claim.", "Kamu tidak sedang di dalam area klaim."), COLOR_WARN));
        }
        Ok(1)
    }
}

struct ClaimAdminBypassCmd;
impl CommandHandler for ClaimAdminBypassCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "claim.admin").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let key = uuid_key(player.get_id());
        let enabled = STATE
            .lock()
            .ok()
            .map(|mut st| {
                if st.claim_bypass.remove(&key) {
                    false
                } else {
                    st.claim_bypass.insert(key);
                    true
                }
            })
            .unwrap_or(false);
        let msg = if enabled {
            tr(cfg.lang, "Claim bypass enabled.", "Bypass klaim diaktifkan.")
        } else {
            tr(cfg.lang, "Claim bypass disabled.", "Bypass klaim dimatikan.")
        };
        send_ok(&player, rgb_text(msg, COLOR_CREAM));
        Ok(1)
    }
}

fn get_i64_arg(args: &ConsumedArgs, key: &str) -> Option<i64> {
    match args.get_value(key) {
        Arg::Num(Ok(Number::Int64(n))) => Some(n),
        Arg::Num(Ok(Number::Int32(n))) => Some(i64::from(n)),
        _ => None,
    }
}

fn check_economy_enabled(sender: &CommandSender, cfg: &EssentialsConfig) -> bool {
    if !cfg.economy_enabled {
        sender.send_message(nx_err(rgb_text(
            tr(cfg.lang, "Economy is currently disabled.", "Fitur ekonomi sedang dinonaktifkan."),
            COLOR_WARN,
        )));
        return false;
    }
    true
}

fn resolve_exact_name(server_ref: &Server, raw_name: &str) -> String {
    if let Some(p) = find_online_player(server_ref, raw_name) {
        return p.get_name();
    }
    let lower = normalize_username(raw_name);
    if let Ok(st) = STATE.lock() {
        if let Some(rec) = st.balances.get(&lower) {
            return rec.exact_name.clone();
        }
        if let Some(rec) = st.seen.get(&lower) {
            return rec.exact_name.clone();
        }
    }
    raw_name.trim().to_string()
}

fn is_valid_account_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 24
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
}

fn known_account_exists(server_ref: &Server, raw_name: &str) -> bool {
    if find_online_player(server_ref, raw_name).is_some() {
        return true;
    }
    let lower = normalize_username(raw_name);
    STATE
        .lock()
        .ok()
        .is_some_and(|st| st.balances.contains_key(&lower) || st.seen.contains_key(&lower))
}

struct BalanceCmd(bool);
impl CommandHandler for BalanceCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        let cfg = current_config();
        if !check_economy_enabled(&sender, &cfg) {
            return Ok(0);
        }
        let (target_name, is_self) = if self.0 {
            if !has_perm(&sender, "balance.others").await {
                return Err(CommandError::PermissionDenied);
            }
            let raw = get_string_arg(&args, "player").unwrap_or_default();
            let resolved = resolve_exact_name(&server_ref, &raw);
            let same = sender.is_player() && resolved.eq_ignore_ascii_case(&sender.get_name());
            (resolved, same)
        } else {
            if !has_perm(&sender, "balance").await {
                return Err(CommandError::PermissionDenied);
            }
            let player = require_player(&sender, cfg.lang)?;
            (player.get_name(), true)
        };
        let bal = STATE
            .lock()
            .ok()
            .map(|st| eco_get_balance(&st.balances, &target_name, cfg.starting_balance))
            .unwrap_or(cfg.starting_balance);
        let formatted = format_money(bal, &cfg.currency_symbol);
        let msg = if is_self {
            rgb_text(tr(cfg.lang, "Balance: ", "Saldo: "), COLOR_CREAM)
                .add_child(rgb_text(&formatted, COLOR_DONE))
                .add_child(rgb_text(&format!(" {}", cfg.currency_name), COLOR_MUTED))
        } else {
            rgb_text(&target_name, COLOR_WHITE)
                .add_child(rgb_text(tr(cfg.lang, " • Balance: ", " • Saldo: "), COLOR_CREAM))
                .add_child(rgb_text(&formatted, COLOR_DONE))
                .add_child(rgb_text(&format!(" {}", cfg.currency_name), COLOR_MUTED))
        };
        sender.send_message(nx_info(msg));
        Ok(1)
    }
}

struct PayCmd;
impl CommandHandler for PayCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "pay").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        if !check_economy_enabled(&sender, &cfg) {
            return Ok(0);
        }
        let player = require_player(&sender, cfg.lang)?;
        let from_name = player.get_name();
        let raw_target = get_string_arg(&args, "player").unwrap_or_default();
        if !is_valid_account_name(&raw_target) {
            send_err(&player, rgb_text(tr(cfg.lang, "Invalid player name.", "Nama player tidak valid."), COLOR_WARN));
            return Ok(0);
        }
        if !known_account_exists(&server_ref, &raw_target) {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&raw_target, COLOR_WARN)),
            );
            return Ok(0);
        }
        let to_name = resolve_exact_name(&server_ref, &raw_target);
        let amount = get_i64_arg(&args, "amount").unwrap_or(0);
        let res = STATE.lock().ok().map(|mut st| {
            eco_transfer(
                &mut st.balances,
                &from_name,
                &to_name,
                amount,
                cfg.min_pay,
                cfg.starting_balance,
                cfg.max_balance,
            )
        });
        match res {
            Some(Ok((new_from, _))) => {
                mark_dirty_balances();
                let amt_txt = format_money(amount, &cfg.currency_symbol);
                let bal_txt = format_money(new_from, &cfg.currency_symbol);
                play_sound(&player, Sound::EntityExperienceOrbPickup, 0.5, 1.25);
                send_ok(
                    &player,
                    rgb_text(tr(cfg.lang, "Sent ", "Mengirim "), COLOR_CREAM)
                        .add_child(rgb_text(&amt_txt, COLOR_DONE))
                        .add_child(rgb_text(tr(cfg.lang, " to ", " ke "), COLOR_CREAM))
                        .add_child(rgb_text(&to_name, COLOR_WHITE))
                        .add_child(rgb_text(&format!(" ({bal_txt})"), COLOR_MUTED)),
                );
                if let Some(target) = find_online_player(&server_ref, &to_name) {
                    play_sound(&target, Sound::EntityExperienceOrbPickup, 0.5, 1.35);
                    send_ok(
                        &target,
                        rgb_text(tr(cfg.lang, "Received ", "Menerima "), COLOR_CREAM)
                            .add_child(rgb_text(&amt_txt, COLOR_DONE))
                            .add_child(rgb_text(tr(cfg.lang, " from ", " dari "), COLOR_CREAM))
                            .add_child(rgb_text(&from_name, COLOR_WHITE)),
                    );
                }
                Ok(1)
            }
            Some(Err("self_transfer")) => {
                send_err(&player, rgb_text(tr(cfg.lang, "You cannot pay yourself.", "Tidak bisa transfer ke diri sendiri."), COLOR_WARN));
                Ok(0)
            }
            Some(Err("below_min")) => {
                let min_txt = format_money(cfg.min_pay, &cfg.currency_symbol);
                send_err(
                    &player,
                    rgb_text(tr(cfg.lang, "Minimum payment is ", "Minimal transfer "), COLOR_WARN)
                        .add_child(rgb_text(&min_txt, COLOR_CREAM)),
                );
                Ok(0)
            }
            Some(Err("insufficient_funds")) => {
                send_err(&player, rgb_text(tr(cfg.lang, "Insufficient balance.", "Saldo tidak cukup."), COLOR_WARN));
                Ok(0)
            }
            Some(Err("target_cap")) => {
                send_err(&player, rgb_text(tr(cfg.lang, "Recipient reached the max balance limit.", "Saldo penerima sudah mencapai batas maksimal."), COLOR_WARN));
                Ok(0)
            }
            _ => {
                send_err(&player, rgb_text(tr(cfg.lang, "Transfer failed.", "Transfer gagal."), COLOR_WARN));
                Ok(0)
            }
        }
    }
}

async fn open_baltop_gui_page(player: &Player, req_page: usize, cfg: &EssentialsConfig) {
    let (rows, page, total_pages, total_sum) = STATE
        .lock()
        .ok()
        .map(|mut st| st.baltop_page(req_page, BALTOP_PER_PAGE))
        .unwrap_or_else(|| (Vec::new(), 1, 1, 0));
    let pairs: Vec<(String, i64)> = rows
        .into_iter()
        .map(|r| (r.exact_name, r.balance))
        .collect();
    let (gui, menu) = build_baltop_gui(
        &pairs,
        page,
        BALTOP_PER_PAGE,
        total_pages,
        total_sum,
        &cfg.currency_symbol,
        format_money,
        cfg,
    )
    .await;
    open_ess_gui(player, gui, menu).await;
}

async fn send_baltop_page(sender: &CommandSender, req_page: usize, cfg: &EssentialsConfig) {
    if cfg.gui_enabled
        && cfg.baltop_gui
        && let Some(player) = sender.as_player()
    {
        open_baltop_gui_page(&player, req_page, cfg).await;
        return;
    }
    let (rows, page, total_pages, total_sum) = STATE
        .lock()
        .ok()
        .map(|mut st| st.baltop_page(req_page, BALTOP_PER_PAGE))
        .unwrap_or_else(|| (Vec::new(), 1, 1, 0));
    sender.send_message(nx_divider());
    sender.send_message(nx_header(&format!(
        "{} ({page}/{total_pages}) • {}: {}",
        tr(cfg.lang, "Balance Top", "Saldo Teratas"),
        tr(cfg.lang, "Total", "Total"),
        format_money(total_sum, &cfg.currency_symbol)
    )));
    if rows.is_empty() {
        sender.send_message(rgb_text(
            tr(cfg.lang, "  No player balances recorded yet.", "  Belum ada data saldo player."),
            COLOR_MUTED,
        ));
    } else {
        for (idx, rec) in rows.iter().enumerate() {
            let rank = page.saturating_sub(1).saturating_mul(BALTOP_PER_PAGE) + idx + 1;
            sender.send_message(
                rgb_text(&format!("  #{rank} "), COLOR_MUTED)
                    .add_child(rgb_text(&rec.exact_name, COLOR_WHITE))
                    .add_child(rgb_text(" • ", COLOR_DIVIDER))
                    .add_child(rgb_text(&format_money(rec.balance, &cfg.currency_symbol), COLOR_DONE)),
            );
        }
    }
    sender.send_message(nx_divider());
}

struct BaltopCmd(bool);
impl CommandHandler for BaltopCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "baltop").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        if !check_economy_enabled(&sender, &cfg) {
            return Ok(0);
        }
        let req_page = if self.0 {
            get_int_arg(&args, "page").unwrap_or(1).max(1) as usize
        } else {
            1
        };
        send_baltop_page(&sender, req_page, &cfg).await;
        Ok(1)
    }
}

#[derive(Clone, Copy)]
enum EcoAction {
    Give,
    Take,
    Set,
    Reset,
}

struct EcoMutateCmd(EcoAction);
impl CommandHandler for EcoMutateCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "eco").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        if !check_economy_enabled(&sender, &cfg) {
            return Ok(0);
        }
        let raw_target = get_string_arg(&args, "player").unwrap_or_default();
        let target_name = resolve_exact_name(&server_ref, &raw_target);
        let amount = match self.0 {
            EcoAction::Reset => cfg.starting_balance,
            _ => get_i64_arg(&args, "amount").unwrap_or(0),
        };
        let res = STATE.lock().ok().map(|mut st| match self.0 {
            EcoAction::Give => eco_deposit_delta(&mut st.balances, &target_name, amount, cfg.starting_balance, cfg.max_balance),
            EcoAction::Take => eco_withdraw(&mut st.balances, &target_name, amount, cfg.starting_balance).map(|b| (b, amount)),
            EcoAction::Set | EcoAction::Reset => eco_set_balance(&mut st.balances, &target_name, amount, cfg.max_balance).map(|b| (b, amount)),
        });
        match res {
            Some(Ok((new_bal, delta))) => {
                mark_dirty_balances();
                let bal_txt = format_money(new_bal, &cfg.currency_symbol);
                let amt_txt = format_money(delta, &cfg.currency_symbol);
                let action_txt = match self.0 {
                    EcoAction::Give => format!("+ {amt_txt}"),
                    EcoAction::Take => format!("- {amt_txt}"),
                    EcoAction::Set => format!("= {bal_txt}"),
                    EcoAction::Reset => "reset".to_string(),
                };
                sender.send_message(nx_ok(
                    rgb_text(&target_name, COLOR_WHITE)
                        .add_child(rgb_text(&format!(" ({action_txt}) • "), COLOR_MUTED))
                        .add_child(rgb_text(&bal_txt, COLOR_DONE)),
                ));
                if matches!(self.0, EcoAction::Give)
                    && delta > 0
                    && let Some(target) = find_online_player(&server_ref, &target_name)
                {
                    send_info(
                        &target,
                        rgb_text(tr(cfg.lang, "Received ", "Menerima "), COLOR_CREAM)
                            .add_child(rgb_text(&amt_txt, COLOR_DONE))
                            .add_child(rgb_text(&format!(" ({})", cfg.currency_name), COLOR_MUTED)),
                    );
                }
                Ok(1)
            }
            Some(Err("insufficient_funds")) => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Target does not have enough balance.", "Saldo target tidak cukup."), COLOR_WARN)));
                Ok(0)
            }
            _ => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid amount.", "Jumlah tidak valid."), COLOR_WARN)));
                Ok(0)
            }
        }
    }
}

fn effective_warmup_secs(player: &Player, cfg: &EssentialsConfig) -> u64 {
    RANKS
        .lock()
        .ok()
        .and_then(|rs| rs.resolve_player(&player.get_name()).and_then(|r| r.warmup_secs))
        .unwrap_or(cfg.warmup_secs)
}

fn effective_cooldown_secs(player: &Player, bucket: &str, cfg: &EssentialsConfig) -> u64 {
    let base = match bucket {
        "rtp" => cfg.rtp_cooldown_secs,
        "home" => cfg.home_cooldown_secs,
        "spawn" => cfg.spawn_cooldown_secs,
        "warp" => cfg.warp_cooldown_secs,
        "back" => cfg.back_cooldown_secs,
        "tpa" => cfg.tpa_cooldown_secs,
        "heal" => cfg.heal_cooldown_secs,
        "feed" => cfg.feed_cooldown_secs,
        _ => 0,
    };
    RANKS
        .lock()
        .ok()
        .and_then(|rs| rs.resolve_player(&player.get_name()).and_then(|r| r.cooldown_override(bucket)))
        .unwrap_or(base)
}

async fn effective_max_homes(player: &Player, cfg: &EssentialsConfig) -> usize {
    let rank_override = RANKS
        .lock()
        .ok()
        .and_then(|rs| rs.resolve_player(&player.get_name()).and_then(|r| r.max_homes));
    if let Some(n) = rank_override {
        return n;
    }
    if player.has_permission(perm_node("homes.vip")).await {
        cfg.vip_max_homes
    } else {
        cfg.default_max_homes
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

fn parse_uuid_hex(hex: &str) -> Option<Uuid> {
    if hex.len() != 32 {
        return None;
    }
    let high = u64::from_str_radix(&hex[..16], 16).ok()?;
    let low = u64::from_str_radix(&hex[16..], 16).ok()?;
    Some(Uuid { high, low })
}

fn find_online_player(server_ref: &Server, name: &str) -> Option<Player> {
    let lower = normalize_username(name);
    if lower.is_empty() {
        return None;
    }
    if let Some(uid) = STATE.lock().ok().and_then(|st| st.online_by_lower.get(&lower).copied())
        && let Some(p) = server_ref.get_player_by_uuid(uid)
    {
        return Some(p);
    }
    let found = server_ref
        .get_all_players()
        .into_iter()
        .find(|p| p.get_name().eq_ignore_ascii_case(lower.trim()))?;
    if let Ok(mut st) = STATE.lock() {
        st.online_by_lower.insert(lower, found.get_id());
    }
    Some(found)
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
    if name.eq_ignore_ascii_case("minecraft:overworld")
        && let Some(w) = server_ref.get_world_by_name("world")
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
    let overworld = resolve_world(server_ref, "world")
        .or_else(|| server_ref.get_all_worlds().into_iter().next())
        .or_else(|| fallback_world.get_name().pipe_or_clone(server_ref, fallback_world))?;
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
    fn pipe_or_clone(&self, server_ref: &Server, fallback: &World) -> Option<World>;
}

impl WorldFallback for String {
    fn pipe_or_clone(&self, server_ref: &Server, fallback: &World) -> Option<World> {
        server_ref
            .get_world_by_name(self)
            .or_else(|| server_ref.get_all_worlds().into_iter().next())
            .or_else(|| server_ref.get_world_by_name(&fallback.get_dimension()))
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

fn persist_hub() {
    let Some(dir) = current_data_dir() else { return };
    let loc = STATE.lock().ok().and_then(|st| st.hub.clone());
    if let Some(hub) = loc
        && let Err(err) = save_hub(&dir, &hub)
    {
        warn!("NXEssentials failed to save hub.tsv: {err}");
    }
}

async fn can_use_warp_player(player: &Player, warp_name: &str) -> bool {
    let specific = perm_node(&format!("warp.{warp_name}"));
    let rank_check = match RANKS.lock() {
        Ok(rs) => rs
            .resolve_player(&player.get_name())
            .and_then(|r| r.check_permission(&specific)),
        Err(_) => return false,
    };
    if rank_check == Some(false) {
        return false;
    }
    if player.has_permission_set(&specific) == Some(false) {
        return false;
    }
    true
}

async fn can_use_warp_sender(sender: &CommandSender, warp_name: &str) -> bool {
    if sender.is_console() {
        return true;
    }
    if let Some(p) = sender.as_player() {
        return can_use_warp_player(&p, warp_name).await;
    }
    true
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

async fn has_perm(sender: &CommandSender, key: &str) -> bool {
    sender.is_console() || sender.has_permission(perm_node(key)).await
}

async fn has_bypass(player: &Player) -> bool {
    player.has_permission(perm_node("bypass")).await
}

async fn has_bypass_sender(sender: &CommandSender) -> bool {
    sender.is_console() || sender.has_permission(perm_node("bypass")).await
}

fn to_permission_default(rule: PermRule) -> PermissionDefault {
    match rule {
        PermRule::Allow => PermissionDefault::Allow,
        PermRule::Deny => PermissionDefault::Deny,
        PermRule::Op(0) => PermissionDefault::Op(PermissionLevel::Zero),
        PermRule::Op(1) => PermissionDefault::Op(PermissionLevel::One),
        PermRule::Op(2) => PermissionDefault::Op(PermissionLevel::Two),
        PermRule::Op(3) => PermissionDefault::Op(PermissionLevel::Three),
        PermRule::Op(_) => PermissionDefault::Op(PermissionLevel::Four),
    }
}

const fn gamemode_perm_key(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "gamemode.survival",
        GameMode::Creative => "gamemode.creative",
        GameMode::Adventure => "gamemode.adventure",
        GameMode::Spectator => "gamemode.spectator",
    }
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
                .add_child(rgb_text(&dur, COLOR_WARN)),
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
        let inside_claim = STATE
            .lock()
            .ok()
            .is_some_and(|st| st.claims.claim_at(&world_name, x, z).is_some());
        if inside_claim {
            continue;
        }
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
            .add_child(rgb_text(&loc.world, COLOR_WARN)),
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
                        .add_child(rgb_text(&label, COLOR_DONE))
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
        PendingTarget::Rtp { cooldown_secs } => {
            if !cfg.rtp_enabled {
                send_err(
                    &player,
                    rgb_text(
                        tr(cfg.lang, "RTP is currently disabled.", "RTP sedang dinonaktifkan."),
                        COLOR_WARN,
                    ),
                );
                return;
            }
            if !req.bypass_cd && !check_cooldown(&player, "rtp_fail", cfg, false) {
                return;
            }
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
            struct RtpPermit;
            impl Drop for RtpPermit {
                fn drop(&mut self) {
                    RTP_GLOBAL_IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let acquired = loop {
                let cur = RTP_GLOBAL_IN_FLIGHT.load(Ordering::Acquire);
                if cur >= MAX_CONCURRENT_RTP {
                    break false;
                }
                if RTP_GLOBAL_IN_FLIGHT
                    .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    break true;
                }
            };
            if !acquired {
                if let Ok(mut st) = STATE.lock() {
                    st.rtp_in_flight.remove(&key);
                }
                send_err(
                    &player,
                    rgb_text(
                        tr(cfg.lang, "RTP is busy right now. Please try again shortly.", "RTP sedang sibuk. Coba beberapa saat lagi."),
                        COLOR_WARN,
                    ),
                );
                return;
            }
            let _permit = RtpPermit;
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
                        set_cooldown_for_hex(&owner_hex, "rtp", cooldown_secs, req.bypass_cd);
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
                    set_cooldown_for_hex(&owner_hex, "rtp_fail", RTP_FAIL_COOLDOWN_SECS, req.bypass_cd);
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
            requester_bypass,
            cooldown_secs,
        } => {
            let Some(dest_player) = server_ref.get_player_by_uuid(target_uuid) else {
                send_err(
                    &player,
                    rgb_text(&target_name, COLOR_WHITE)
                        .add_child(rgb_text(tr(cfg.lang, " is no longer online.", " sudah offline."), COLOR_WARN)),
                );
                return;
            };
            let loc = player_location(&dest_player);
            if execute_teleport(server_ref, &player, &loc, cfg).await {
                set_cooldown_for_hex(&requester_hex, "tpa", cooldown_secs, requester_bypass);
                send_tp(
                    &player,
                    rgb_text(tr(cfg.lang, "Teleported to ", "Berhasil teleport ke "), COLOR_CREAM)
                        .add_child(rgb_text(&target_name, COLOR_DONE)),
                );
                send_tp_title(
                    &player,
                    &target_name,
                    tr(cfg.lang, "Teleport complete", "Teleport selesai"),
                    COLOR_DONE,
                );
                send_tp(
                    &dest_player,
                    rgb_text(&player.get_name(), COLOR_WHITE)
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
    let warmup = effective_warmup_secs(player, cfg);
    let req = PendingTeleport {
        uuid: player.get_id(),
        origin_pos: player.get_position(),
        origin_world: player.get_world().get_name(),
        total_secs: warmup,
        fire_at: now_unix_secs() + warmup,
        last_shown_rem: warmup + 1,
        target,
        bypass_cd: bypass,
    };
    if bypass || warmup == 0 {
        execute_pending_target(server_ref, req, cfg).await;
        return;
    }
    if let Ok(mut st) = STATE.lock() {
        st.pending_tps.insert(key, req);
    }
    send_tp(
        player,
        rgb_text(tr(cfg.lang, "Teleporting in ", "Teleport dalam "), COLOR_CREAM)
            .add_child(rgb_text(&format!("{warmup}s"), COLOR_ACCENT))
            .add_child(rgb_text(" • ", COLOR_MUTED))
            .add_child(rgb_text(tr(cfg.lang, "Stand still!", "Jangan bergerak!"), COLOR_MUTED)),
    );
    player.show_actionbar(warmup_bar(warmup, warmup, cfg.lang));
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
                .add_child(rgb_text(&name, COLOR_WHITE))
                .add_child(rgb_text(tr(cfg.lang, " is now AFK.", " sekarang sedang AFK."), COLOR_MUTED))
        } else {
            nx_badge("•", COLOR_DONE)
                .add_child(rgb_text(&name, COLOR_WHITE))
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

fn sanitize_nxvar_val(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\r' && c != '\n' && c != '=')
        .collect()
}

async fn push_nxvars_snapshot(server_ref: &Server, cfg: &EssentialsConfig) {
    let players = server_ref.get_all_players();
    if players.is_empty() {
        return;
    }
    if !VARS_REGISTERED.load(Ordering::Relaxed) {
        let reg = b"nxvar:register\tnxessentials\trank,rank_prefix,nick,balance,balance_raw,homes,max_homes,afk,warps,claim_blocks,claim_used,claims\tNXEssentials ranks, economy, homes, claims, and status".to_vec();
        if let Ok(Ok(_)) =
            pumpkin_plugin_api::host::ipc::send_ipc_message("nxcore".to_string(), reg).await
        {
            VARS_REGISTERED.store(true, Ordering::Relaxed);
        } else {
            return;
        }
    }
    let warps_count = STATE.lock().ok().map(|st| st.warps.len()).unwrap_or(0);
    let warps_changed = STATE
        .lock()
        .ok()
        .is_some_and(|mut st| {
            if st.nxvar_last_warps == Some(warps_count) {
                false
            } else {
                st.nxvar_last_warps = Some(warps_count);
                true
            }
        });
    if warps_changed {
        let warps_msg = format!("nxvar:set_global\tnxessentials\twarps\t{warps_count}").into_bytes();
        let _ = pumpkin_plugin_api::host::ipc::send_ipc_message("nxcore".to_string(), warps_msg).await;
    }

    for p in players {
        let key = uuid_key(p.get_id());
        let uid = uuid_hex(p.get_id());
        let name = p.get_name();
        let name_low = normalize_username(&name);
        // Resolve rank data before locking STATE to avoid nested lock ordering.
        let (rank_name, rank_prefix, rank_max_homes, rank_cb) = RANKS
            .lock()
            .ok()
            .and_then(|rs| {
                let r = rs.resolve_player(&name)?;
                Some((r.name.clone(), r.prefix.clone(), r.max_homes, r.claim_blocks))
            })
            .unwrap_or_else(|| ("default".to_string(), String::new(), None, None));
        let max_homes = match rank_max_homes {
            Some(n) => n,
            None if p.has_permission(perm_node("homes.vip")).await => cfg.vip_max_homes,
            None => cfg.default_max_homes,
        };
        let base_cb = rank_cb.unwrap_or(cfg.default_claim_blocks);
        let (bal_raw, homes_count, afk, nick, claim_rem, claim_used, claim_count) = STATE
            .lock()
            .ok()
            .map(|st| {
                let bal = eco_get_balance(&st.balances, &name, cfg.starting_balance);
                let homes = st.homes.get(&uid).map(|m| m.len()).unwrap_or(0);
                let afk = st.afk_players.contains(&key);
                let nick = st
                    .seen
                    .get(&name_low)
                    .map(|r| r.nick.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| name.clone());
                let (c_cnt, c_used, c_rem) = st.claims.claim_stats(&uid, &name, base_cb);
                (bal, homes, afk, nick, c_rem, c_used, c_cnt)
            })
            .unwrap_or_else(|| (cfg.starting_balance, 0, false, name.clone(), base_cb, 0, 0));
        let bal_fmt = format_money(bal_raw, &cfg.currency_symbol);
        let payload_str = format!(
            "nxvar:set_player\t{uid}\t{}\tnxessentials\trank={}\trank_prefix={}\tnick={}\tbalance={}\tbalance_raw={bal_raw}\thomes={homes_count}\tmax_homes={max_homes}\tafk={afk}\tclaim_blocks={claim_rem}\tclaim_used={claim_used}\tclaims={claim_count}",
            sanitize_nxvar_val(&name),
            sanitize_nxvar_val(&rank_name),
            sanitize_nxvar_val(&rank_prefix),
            sanitize_nxvar_val(&nick),
            sanitize_nxvar_val(&bal_fmt),
        );
        let changed = STATE.lock().ok().is_some_and(|mut st| {
            if st.nxvar_last_player.get(&key).map(String::as_str) == Some(payload_str.as_str()) {
                false
            } else {
                st.nxvar_last_player.insert(key, payload_str.clone());
                true
            }
        });
        if changed {
            let _ = pumpkin_plugin_api::host::ipc::send_ipc_message(
                "nxcore".to_string(),
                payload_str.into_bytes(),
            )
            .await;
        }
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
        let tick = VARS_TICK_COUNTER.fetch_add(1, Ordering::Relaxed);
        if tick.is_multiple_of(KIT_PRUNE_EVERY_TICKS)
            && let Ok(mut ks) = KITS.lock()
            && ks.prune_expired(now) > 0
        {
            drop(ks);
            mark_dirty_kit_cooldowns();
        }
        if tick.is_multiple_of(DIRTY_FLUSH_EVERY_TICKS) {
            flush_dirty(false);
        }
        if tick.is_multiple_of(2) {
            push_nxvars_snapshot(&server_ref, &cfg).await;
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
    let max_homes = effective_max_homes(player, &cfg).await;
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
            mark_dirty_homes();
            play_sound(player, Sound::EntityExperienceOrbPickup, 0.55, 1.2);
            send_ok(
                player,
                rgb_text(tr(cfg.lang, "Saved home ", "Home tersimpan: "), COLOR_CREAM)
                    .add_child(rgb_text(&home_name, COLOR_ACCENT))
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
                .add_child(rgb_text(&format!("({limit}/{limit})"), COLOR_WARN)),
            );
            Ok(0)
        }
        None => Ok(0),
    }
}

async fn do_home(server_ref: &Server, player: &Player, raw_name: &str) -> std::result::Result<i32, CommandError> {
    if !has_perm_player(player, "home").await {
        return Err(CommandError::PermissionDenied);
    }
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
                .add_child(rgb_text(&requested, COLOR_WARN))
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
            cooldown_secs: effective_cooldown_secs(player, "home", &cfg),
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
        if !has_perm(&sender, "sethome").await {
            return Err(CommandError::PermissionDenied);
        }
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
        if !has_perm(&sender, "home").await {
            return Err(CommandError::PermissionDenied);
        }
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
        if !has_perm(&sender, "delhome").await {
            return Err(CommandError::PermissionDenied);
        }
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
            mark_dirty_homes();
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Deleted home ", "Home dihapus: "), COLOR_CREAM)
                    .add_child(rgb_text(&key, COLOR_ACCENT)),
            );
            Ok(1)
        } else {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "Home not found: ", "Home tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&key, COLOR_WARN)),
            );
            Ok(0)
        }
    }
}

async fn send_homes_list_page(player: &Player, page: usize, cfg: &EssentialsConfig) {
    let owner = uuid_hex(player.get_id());
    let max_homes = effective_max_homes(player, cfg).await;
    let mut entries: Vec<(String, Location)> = STATE
        .lock()
        .ok()
        .and_then(|st| st.homes.get(&owner).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()))
        .unwrap_or_default();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if cfg.gui_enabled && cfg.homes_gui {
        let (gui, menu) = build_homes_gui(&entries, page, cfg).await;
        open_ess_gui(player, gui, menu).await;
        return;
    }
    let names: Vec<String> = entries.into_iter().map(|(k, _)| k).collect();
    if names.is_empty() {
        send_info(
            player,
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
}

struct HomesCmd;
impl CommandHandler for HomesCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "homes").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        send_homes_list_page(&player, 1, &cfg).await;
        Ok(1)
    }
}

struct SpawnCmd;
impl CommandHandler for SpawnCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "spawn").await {
            return Err(CommandError::PermissionDenied);
        }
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
                cooldown_secs: effective_cooldown_secs(&player, "spawn", &cfg),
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
        if !has_perm(&sender, "setspawn").await {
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
                .add_child(rgb_text(&loc.world, COLOR_ACCENT))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&loc)),
        );
        Ok(1)
    }
}

struct HubCmd;
impl CommandHandler for HubCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "hub").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let loc = STATE
            .lock()
            .ok()
            .and_then(|st| st.hub.clone().or_else(|| st.spawn.clone()));
        let Some(loc) = loc else {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "Hub/spawn is not set yet. Use /sethub or /setspawn.", "Hub/spawn belum diset. Gunakan /sethub atau /setspawn."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        };
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "spawn", &cfg, bypass) {
            return Ok(0);
        }
        queue_or_run_teleport(
            &server_ref,
            &player,
            PendingTarget::Fixed {
                loc,
                label: "hub".into(),
                bucket: "spawn",
                cooldown_secs: effective_cooldown_secs(&player, "spawn", &cfg),
            },
            &cfg,
            bypass,
        )
        .await;
        Ok(1)
    }
}

struct SetHubCmd;
impl CommandHandler for SetHubCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "sethub").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let loc = player_location(&player);
        if let Ok(mut st) = STATE.lock() {
            st.hub = Some(loc.clone());
        }
        persist_hub();
        play_sound(&player, Sound::EntityExperienceOrbPickup, 0.6, 1.15);
        send_ok(
            &player,
            rgb_text(tr(cfg.lang, "Hub updated in ", "Hub diatur di "), COLOR_CREAM)
                .add_child(rgb_text(&loc.world, COLOR_ACCENT))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&loc)),
        );
        Ok(1)
    }
}

struct SetWarpCmd;
impl CommandHandler for SetWarpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "setwarp").await {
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
                .add_child(rgb_text(&warp_name, COLOR_ACCENT))
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(format_coords_tag(&loc)),
        );
        Ok(1)
    }
}

struct DelWarpCmd;
impl CommandHandler for DelWarpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "delwarp").await {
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
                    .add_child(rgb_text(&warp_name, COLOR_ACCENT)),
            ));
            Ok(1)
        } else {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Warp not found: ", "Warp tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&warp_name, COLOR_WARN)),
            ));
            Ok(0)
        }
    }
}

async fn do_warp(server_ref: &Server, player: &Player, raw: &str, cfg: &EssentialsConfig) -> i32 {
    if !has_perm_player(player, "warp").await {
        send_err(
            player,
            rgb_text(
                tr(cfg.lang, "You do not have permission to use warps.", "Kamu tidak punya izin untuk warp."),
                COLOR_WARN,
            ),
        );
        return 0;
    }
    let warp_name = normalize_key(raw).unwrap_or_else(|_| raw.to_string());
    let loc = STATE.lock().ok().and_then(|st| st.warps.get(&warp_name).cloned());
    let Some(loc) = loc else {
        send_err(
            player,
            rgb_text(tr(cfg.lang, "Warp not found: ", "Warp tidak ditemukan: "), COLOR_CREAM)
                .add_child(rgb_text(&warp_name, COLOR_WARN))
                .add_child(rgb_text(" • ", COLOR_MUTED))
                .add_child(rgb_text(tr(cfg.lang, "Try /warps", "Cek /warps"), COLOR_ACCENT)),
        );
        return 0;
    };
    if !can_use_warp_player(player, &warp_name).await {
        send_err(
            player,
            rgb_text(
                tr(cfg.lang, "You do not have permission to use this warp.", "Kamu tidak punya izin untuk warp ini."),
                COLOR_WARN,
            ),
        );
        return 0;
    }
    let bypass = has_bypass(player).await;
    if !check_cooldown(player, "warp", cfg, bypass) {
        return 0;
    }
    queue_or_run_teleport(
        server_ref,
        player,
        PendingTarget::Fixed {
            loc,
            label: format!("warp {warp_name}"),
            bucket: "warp",
            cooldown_secs: effective_cooldown_secs(player, "warp", cfg),
        },
        cfg,
        bypass,
    )
    .await;
    1
}

struct WarpCmd;
impl CommandHandler for WarpCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "warp").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let raw = get_string_arg(&args, "name").unwrap_or_default();
        Ok(do_warp(&server_ref, &player, &raw, &cfg).await)
    }
}

async fn open_warps_gui_page(player: &Player, page: usize, cfg: &EssentialsConfig) {
    let raw_entries: Vec<(String, Location)> = STATE
        .lock()
        .ok()
        .map(|st| st.warps.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let mut entries = Vec::new();
    for (name, loc) in raw_entries {
        if can_use_warp_player(player, &name).await {
            entries.push((name, loc));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let (gui, menu) = build_warps_gui(&entries, page, cfg).await;
    open_ess_gui(player, gui, menu).await;
}

async fn send_warps_list_page(sender: &CommandSender, page: usize, cfg: &EssentialsConfig) {
    if cfg.gui_enabled
        && cfg.warps_gui
        && let Some(player) = sender.as_player()
    {
        open_warps_gui_page(&player, page, cfg).await;
        return;
    }
    let raw_entries: Vec<(String, Location)> = STATE
        .lock()
        .ok()
        .map(|st| st.warps.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let mut entries = Vec::new();
    for (name, loc) in raw_entries {
        if can_use_warp_sender(sender, &name).await {
            entries.push((name, loc));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let names: Vec<String> = entries.into_iter().map(|(k, _)| k).collect();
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
}

struct WarpsCmd;
impl CommandHandler for WarpsCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "warps").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        send_warps_list_page(&sender, 1, &cfg).await;
        Ok(1)
    }
}

struct RtpCmd;
impl CommandHandler for RtpCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rtp").await {
            return Err(CommandError::PermissionDenied);
        }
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
        if !check_cooldown(&player, "rtp", &cfg, bypass)
            || !check_cooldown(&player, "rtp_fail", &cfg, bypass)
        {
            return Ok(0);
        }
        queue_or_run_teleport(
            &server_ref,
            &player,
            PendingTarget::Rtp {
                cooldown_secs: effective_cooldown_secs(&player, "rtp", &cfg),
            },
            &cfg,
            bypass,
        )
        .await;
        Ok(1)
    }
}

struct BackCmd;
impl CommandHandler for BackCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "back").await {
            return Err(CommandError::PermissionDenied);
        }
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
                cooldown_secs: effective_cooldown_secs(&player, "back", &cfg),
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
                .add_child(rgb_text(target_name, COLOR_WARN)),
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
    let from_hex = uuid_hex(player.get_id());
    let to_name = target.get_name();
    let now = now_unix_secs();
    let pushed = STATE.lock().ok().map(|mut st| {
        st.tpa.push(
            TpaRequest {
                from_uuid_hex: from_hex.clone(),
                from_name: from_name.clone(),
                to_uuid_hex: uuid_hex(target.get_id()),
                kind,
                expires_at: now.saturating_add(cfg.tpa_expire_secs),
            },
            now,
        )
    });
    match pushed {
        Some(Ok(())) => {
            set_cooldown_for_hex(
                &from_hex,
                "tpa",
                effective_cooldown_secs(&player, "tpa", &cfg).min(5),
                bypass,
            );
        }
        Some(Err("different_kind")) => {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "You already have a different pending request to this player.", "Sudah ada request berbeda yang aktif untuk player ini."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        Some(Err("sender_cap")) => {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "Too many outgoing teleport requests. Cancel one first.", "Terlalu banyak request teleport keluar."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        Some(Err("target_cap")) => {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "That player has too many pending teleport requests.", "Player tersebut memiliki terlalu banyak request pending."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        _ => return Ok(0),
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
            .add_child(rgb_text(&to_name, COLOR_WHITE))
            .add_child(rgb_text(&format!(" ({}s)", cfg.tpa_expire_secs), COLOR_MUTED)),
    );
    let recv_action = match kind {
        TpaKind::ToTarget => tr(cfg.lang, " wants to teleport to you", " ingin teleport ke kamu"),
        TpaKind::TargetHere => tr(cfg.lang, " wants you to teleport to them", " memintamu teleport ke lokasinya"),
    };
    target.send_system_message(nx_divider(), false);
    send_tp(
        &target,
        rgb_text(&from_name, COLOR_WHITE).add_child(rgb_text(recv_action, COLOR_CREAM)),
    );
    target.send_system_message(
        rgb_text("     ", COLOR_MUTED)
            .add_child(rgb_text("[✔ /tpaccept]", COLOR_DONE))
            .add_child(rgb_text("   ", COLOR_MUTED))
            .add_child(rgb_text("[✖ /tpdeny]", COLOR_WARN))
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
        if !has_perm(&sender, "tpa").await {
            return Err(CommandError::PermissionDenied);
        }
        let target = get_string_arg(&args, "player").unwrap_or_default();
        send_tpa_request(&server_ref, &sender, &target, TpaKind::ToTarget).await
    }
}

struct TpaHereCmd;
impl CommandHandler for TpaHereCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "tpahere").await {
            return Err(CommandError::PermissionDenied);
        }
        let target = get_string_arg(&args, "player").unwrap_or_default();
        send_tpa_request(&server_ref, &sender, &target, TpaKind::TargetHere).await
    }
}

struct TpAcceptCmd(bool);
impl CommandHandler for TpAcceptCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "tpaccept").await {
            return Err(CommandError::PermissionDenied);
        }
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
        let requester_opt = parse_uuid_hex(&req.from_uuid_hex)
            .and_then(|uid| server_ref.get_player_by_uuid(uid));
        let Some(requester) = requester_opt else {
            send_err(
                &target,
                rgb_text(&req.from_name, COLOR_WHITE)
                    .add_child(rgb_text(tr(cfg.lang, " is no longer online.", " sudah offline."), COLOR_WARN)),
            );
            return Ok(0);
        };
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.45, 1.25);
        play_sound(&requester, Sound::EntityExperienceOrbPickup, 0.5, 1.35);
        send_ok(
            &target,
            rgb_text(tr(cfg.lang, "Accepted request from ", "Menerima request dari "), COLOR_CREAM)
                .add_child(rgb_text(&req.from_name, COLOR_WHITE)),
        );
        send_ok(
            &requester,
            rgb_text(&target.get_name(), COLOR_WHITE)
                .add_child(rgb_text(tr(cfg.lang, " accepted your teleport request.", " menerima request teleport kamu."), COLOR_CREAM)),
        );
        let req_bypass = has_bypass(&requester).await;
        let tpa_cd = effective_cooldown_secs(&requester, "tpa", &cfg);
        match req.kind {
            TpaKind::ToTarget => {
                queue_or_run_teleport(
                    &server_ref,
                    &requester,
                    PendingTarget::Tpa {
                        target_uuid: target.get_id(),
                        target_name: target.get_name(),
                        requester_hex: req.from_uuid_hex,
                        requester_bypass: req_bypass,
                        cooldown_secs: tpa_cd,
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
                        requester_bypass: req_bypass,
                        cooldown_secs: tpa_cd,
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
        if !has_perm(&sender, "tpdeny").await {
            return Err(CommandError::PermissionDenied);
        }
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
                .add_child(rgb_text(&req.from_name, COLOR_CREAM)),
        );
        if let Some(requester) = parse_uuid_hex(&req.from_uuid_hex)
            .and_then(|uid| server_ref.get_player_by_uuid(uid))
        {
            play_sound(&requester, Sound::BlockNoteBlockBass, 0.45, 0.85);
            send_err(
                &requester,
                rgb_text(&target.get_name(), COLOR_WHITE)
                    .add_child(rgb_text(tr(cfg.lang, " denied your teleport request.", " menolak request teleport kamu."), COLOR_CREAM)),
            );
        }
        Ok(1)
    }
}

struct TpCancelCmd;
impl CommandHandler for TpCancelCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "tpcancel").await {
            return Err(CommandError::PermissionDenied);
        }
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
                    .add_child(rgb_text(&count.to_string(), COLOR_ACCENT)),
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
    let out_msg = rgb_text("[PM] ", COLOR_ACCENT)
        .add_child(rgb_text("You", COLOR_MUTED))
        .add_child(rgb_text(" → ", COLOR_DIVIDER))
        .add_child(rgb_text(&t_name, COLOR_WHITE))
        .add_child(rgb_text(" » ", COLOR_MUTED))
        .add_child(rgb_text(message, COLOR_CREAM));
    let in_msg = rgb_text("[PM] ", COLOR_INFO)
        .add_child(rgb_text(&s_name, COLOR_WHITE))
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
        if !has_perm(&sender, "pm").await {
            return Err(CommandError::PermissionDenied);
        }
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
                    .add_child(rgb_text(&target_name, COLOR_WARN)),
            );
            return Ok(0);
        };
        if uuid_key(target.get_id()) == uuid_key(player.get_id()) {
            send_err(
                &player,
                rgb_text(tr(cfg.lang, "You cannot message yourself.", "Tidak bisa mengirim PM ke diri sendiri."), COLOR_WARN),
            );
            return Ok(0);
        }
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "pm", &cfg, bypass) {
            return Ok(0);
        }
        set_cooldown_for_hex(&uuid_hex(player.get_id()), "pm", PM_COOLDOWN_SECS, bypass);
        send_pm(&player, &target, &msg);
        Ok(1)
    }
}

struct ReplyCmd;
impl CommandHandler for ReplyCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "reply").await {
            return Err(CommandError::PermissionDenied);
        }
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
        let bypass = has_bypass(&player).await;
        if !check_cooldown(&player, "pm", &cfg, bypass) {
            return Ok(0);
        }
        set_cooldown_for_hex(&uuid_hex(player.get_id()), "pm", PM_COOLDOWN_SECS, bypass);
        send_pm(&player, &target, &msg);
        Ok(1)
    }
}

struct AfkCmd;
impl CommandHandler for AfkCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "afk").await {
            return Err(CommandError::PermissionDenied);
        }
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
            if !has_perm(&sender, "ping.others").await {
                return Err(CommandError::PermissionDenied);
            }
            let name = get_string_arg(&args, "player").unwrap_or_default();
            let Some(p) = find_online_player(&server_ref, &name) else {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                return Ok(0);
            };
            p
        } else {
            if !has_perm(&sender, "ping").await {
                return Err(CommandError::PermissionDenied);
            }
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
            rgb_text(&target.get_name(), COLOR_WHITE)
                .add_child(rgb_text(" • Ping: ", COLOR_CREAM))
                .add_child(rgb_text(&format!("{ping}ms"), color))
                .add_child(rgb_text(&format!(" ({quality})"), COLOR_MUTED)),
        ));
        Ok(1)
    }
}

struct SeenCmd;
impl CommandHandler for SeenCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "seen").await {
            return Err(CommandError::PermissionDenied);
        }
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
                rgb_text(&p.get_name(), COLOR_WHITE)
                    .add_child(rgb_text(" • ", COLOR_MUTED))
                    .add_child(rgb_text(status, st_color)),
            ));
            return Ok(1);
        }
        let lower = normalize_username(&name);
        let rec = STATE.lock().ok().and_then(|st| st.seen.get(&lower).cloned());
        let Some(rec) = rec else {
            sender.send_message(nx_info(
                rgb_text(tr(cfg.lang, "No record found for ", "Belum ada data untuk "), COLOR_MUTED)
                    .add_child(rgb_text(&name, COLOR_CREAM)),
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
            rgb_text(&rec.exact_name, COLOR_WHITE)
                .add_child(rgb_text(tr(cfg.lang, " • Last seen ", " • Terakhir online "), COLOR_CREAM))
                .add_child(rgb_text(&ago, COLOR_INFO))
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
        if !has_perm(&sender, "near").await {
            return Err(CommandError::PermissionDenied);
        }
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
                    .add_child(rgb_text(n, COLOR_WHITE))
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
        if !has_perm(&sender, "rules").await {
            return Err(CommandError::PermissionDenied);
        }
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
        if !has_perm(&sender, "enderchest").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        clear_open_gui_for_other_screen(&player);
        player.open_ender_chest().await;
        play_sound(&player, Sound::BlockBarrelOpen, 0.5, 1.1);
        send_bar(&player, "✦", COLOR_INFO, tr(cfg.lang, "Ender Chest opened", "Ender Chest dibuka"), COLOR_CREAM);
        Ok(1)
    }
}

struct TrashCmd;
impl CommandHandler for TrashCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "trash").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        clear_open_gui_for_other_screen(&player);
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
        if !has_perm(&sender, "hat").await {
            return Err(CommandError::PermissionDenied);
        }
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
        let hand_key = normalize_item_id(&hand_item.get_registry_key().await);
        if hand_item.get_count().await == 0 || hand_key == "minecraft:air" || hand_key.is_empty() {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "Hold an item in your main hand first.", "Pegang item di tangan utama terlebih dahulu."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        let old_helmet = inv.get_helmet();
        if let Some(ref helm) = old_helmet
            && helm
                .get_enchantments()
                .await
                .iter()
                .any(|e| matches!(e.enchantment, Enchantment::BindingCurse))
        {
            send_err(
                &player,
                rgb_text(
                    tr(cfg.lang, "Cannot remove a helmet with Curse of Binding.", "Tidak bisa melepas helm dengan Curse of Binding."),
                    COLOR_WARN,
                ),
            );
            return Ok(0);
        }
        inv.set_helmet(Some(hand_item)).await;
        inv.set_main_hand(old_helmet).await;
        inv.sync();
        play_sound(&player, Sound::ItemArmorEquipGeneric, 0.6, 1.1);
        send_ok(&player, rgb_text(tr(cfg.lang, "Enjoy your new hat!", "Item berhasil dipasang jadi topi!"), COLOR_CREAM));
        Ok(1)
    }
}

async fn resolve_target_or_self(
    sender: &CommandSender,
    server_ref: &Server,
    args: &ConsumedArgs,
    has_player_arg: bool,
    others_perm: &str,
    lang: Lang,
) -> std::result::Result<Player, CommandError> {
    if has_player_arg {
        let name = get_string_arg(args, "player").unwrap_or_default();
        if !has_perm(sender, others_perm).await {
            return Err(CommandError::PermissionDenied);
        }
        return find_online_player(server_ref, &name).ok_or_else(|| {
            CommandError::CommandFailed(nx_err(
                rgb_text(tr(lang, "Player not found: ", "Player tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&name, COLOR_WARN)),
            ))
        });
    }
    require_player(sender, lang)
}

struct HealCmd(bool);
impl CommandHandler for HealCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "heal").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, "heal.others", cfg.lang).await?;
        let bypass = has_bypass_sender(&sender).await;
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
        set_cooldown_for_hex(
            &uuid_hex(target.get_id()),
            "heal",
            effective_cooldown_secs(&target, "heal", &cfg),
            bypass,
        );
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.55, 1.3);
        notify_staff_action(
            &sender,
            &target,
            rgb_text(tr(cfg.lang, "Health, hunger, and effects restored.", "HP, lapar, dan efek negatif dipulihkan."), COLOR_CREAM),
            rgb_text(tr(cfg.lang, "Healed ", "Memulihkan "), COLOR_CREAM).add_child(rgb_text(&target.get_name(), COLOR_WHITE)),
        );
        Ok(1)
    }
}

struct FeedCmd(bool);
impl CommandHandler for FeedCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "feed").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, "feed.others", cfg.lang).await?;
        let bypass = has_bypass_sender(&sender).await;
        if !check_cooldown(&target, "feed", &cfg, bypass) {
            return Ok(0);
        }
        target.set_food_level(20).await;
        target.set_saturation(20.0);
        target.set_exhaustion(0.0);
        set_cooldown_for_hex(
            &uuid_hex(target.get_id()),
            "feed",
            effective_cooldown_secs(&target, "feed", &cfg),
            bypass,
        );
        play_sound(&target, Sound::EntityExperienceOrbPickup, 0.5, 1.2);
        notify_staff_action(
            &sender,
            &target,
            rgb_text(tr(cfg.lang, "Your hunger has been restored.", "Lapar sudah terisi penuh."), COLOR_CREAM),
            rgb_text(tr(cfg.lang, "Fed ", "Mengisi lapar "), COLOR_CREAM).add_child(rgb_text(&target.get_name(), COLOR_WHITE)),
        );
        Ok(1)
    }
}

struct FlyCmd(bool);
impl CommandHandler for FlyCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "fly").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, "fly.others", cfg.lang).await?;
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
            .add_child(rgb_text(state_lbl, st_color));
        let sender_msg = rgb_text(tr(cfg.lang, "Flight for ", "Mode terbang "), COLOR_CREAM)
            .add_child(rgb_text(&target.get_name(), COLOR_WHITE))
            .add_child(rgb_text(": ", COLOR_MUTED))
            .add_child(rgb_text(state_lbl, st_color));
        notify_staff_action(&sender, &target, target_msg, sender_msg);
        send_bar(&target, "✦", st_color, &format!("Flight: {state_lbl}"), COLOR_CREAM);
        Ok(1)
    }
}

struct GodCmd(bool);
impl CommandHandler for GodCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "god").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.0, "god.others", cfg.lang).await?;
        let next = !target.as_entity().is_invulnerable();
        target.set_invulnerable(next);
        let (state_lbl, st_color) = if next {
            (tr(cfg.lang, "ENABLED", "AKTIF"), COLOR_DONE)
        } else {
            (tr(cfg.lang, "DISABLED", "NONAKTIF"), COLOR_WARN)
        };
        let target_msg = rgb_text(tr(cfg.lang, "God mode: ", "God mode: "), COLOR_CREAM)
            .add_child(rgb_text(state_lbl, st_color));
        let sender_msg = rgb_text("God mode ", COLOR_CREAM)
            .add_child(rgb_text(&target.get_name(), COLOR_WHITE))
            .add_child(rgb_text(": ", COLOR_MUTED))
            .add_child(rgb_text(state_lbl, st_color));
        notify_staff_action(&sender, &target, target_msg, sender_msg);
        send_bar(&target, "✦", st_color, &format!("God mode: {state_lbl}"), COLOR_CREAM);
        Ok(1)
    }
}

struct SpeedCmd;
impl CommandHandler for SpeedCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "speed").await {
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
                    .add_child(rgb_text(&level.to_string(), COLOR_ACCENT)),
            );
        } else {
            let speed = if level == 1 { 0.1 } else { 0.1 + ((level - 1) as f32) * 0.05 };
            player.set_walk_speed(speed.clamp(0.1, 0.55));
            send_ok(
                &player,
                rgb_text(tr(cfg.lang, "Walk speed set to ", "Kecepatan jalan diatur ke "), COLOR_CREAM)
                    .add_child(rgb_text(&level.to_string(), COLOR_ACCENT)),
            );
        }
        Ok(1)
    }
}

struct RepairCmd;
impl CommandHandler for RepairCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "repair").await {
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
        if !has_perm(&sender, "nick").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let player = require_player(&sender, cfg.lang)?;
        let raw = get_string_arg(&args, "nick").unwrap_or_default();
        if raw.trim().eq_ignore_ascii_case("reset") || raw.trim().eq_ignore_ascii_case("off") {
            apply_identity(&player, "", &cfg);
            update_seen_record(&player, false, Some(String::new()));
            mark_dirty_seen();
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
        apply_identity(&player, &cleaned, &cfg);
        update_seen_record(&player, false, Some(cleaned.clone()));
        mark_dirty_seen();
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
        if !has_perm(&sender, gamemode_perm_key(self.0)).await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target = resolve_target_or_self(&sender, &server_ref, &args, self.1, "gamemode.others", cfg.lang).await?;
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
                .add_child(rgb_text(label, COLOR_ACCENT)),
            rgb_text(tr(cfg.lang, "Set gamemode of ", "Mengubah gamemode "), COLOR_CREAM)
                .add_child(rgb_text(&target.get_name(), COLOR_WHITE))
                .add_child(rgb_text(" → ", COLOR_MUTED))
                .add_child(rgb_text(label, COLOR_ACCENT)),
        );
        Ok(1)
    }
}

struct EssVersionCmd;
impl CommandHandler for EssVersionCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "help").await {
            return Err(CommandError::PermissionDenied);
        }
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
        if !has_perm(&sender, "help").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        sender.send_message(nx_divider());
        sender.send_message(nx_header(&format!("NXEssentials v{PLUGIN_VERSION}")));
        let groups: [(&str, &[(&str, &str)]); 7] = match cfg.lang {
            Lang::En => [
                ("Homes", &[("sethome", "/sethome [name]"), ("home", "/home [name]"), ("delhome", "/delhome <name>"), ("homes", "/homes")]),
                ("Claims", &[("claim", "/claim info"), ("claim", "/claim list"), ("claim", "/claim blocks"), ("claim", "/claim trust <player>"), ("claim", "/claim abandon")]),
                ("Travel", &[("spawn", "/spawn"), ("hub", "/hub"), ("warp", "/warp <name>"), ("warps", "/warps"), ("rtp", "/rtp"), ("back", "/back")]),
                ("TPA", &[("tpa", "/tpa"), ("tpahere", "/tpahere"), ("tpaccept", "/tpaccept"), ("tpdeny", "/tpdeny"), ("tpcancel", "/tpcancel")]),
                ("Economy", &[("balance", "/bal [player]"), ("pay", "/pay <player> <amount>"), ("baltop", "/baltop [page]")]),
                ("Social", &[("pm", "/pm"), ("reply", "/r"), ("afk", "/afk"), ("ping", "/ping"), ("seen", "/seen"), ("near", "/near"), ("rules", "/rules")]),
                ("Tools", &[("kit", "/kits"), ("enderchest", "/ec (/enderchest)"), ("trash", "/trash (/disposal)"), ("hat", "/hat")]),
            ],
            Lang::Id => [
                ("Home", &[("sethome", "/sethome [nama]"), ("home", "/home [nama]"), ("delhome", "/delhome <nama>"), ("homes", "/homes")]),
                ("Klaim", &[("claim", "/claim info"), ("claim", "/claim list"), ("claim", "/claim blocks"), ("claim", "/claim trust <player>"), ("claim", "/claim abandon")]),
                ("Travel", &[("spawn", "/spawn"), ("hub", "/hub"), ("warp", "/warp <nama>"), ("warps", "/warps"), ("rtp", "/rtp"), ("back", "/back")]),
                ("TPA", &[("tpa", "/tpa"), ("tpahere", "/tpahere"), ("tpaccept", "/tpaccept"), ("tpdeny", "/tpdeny"), ("tpcancel", "/tpcancel")]),
                ("Ekonomi", &[("balance", "/bal [player]"), ("pay", "/pay <player> <jumlah>"), ("baltop", "/baltop [hal]")]),
                ("Sosial", &[("pm", "/pm"), ("reply", "/r"), ("afk", "/afk"), ("ping", "/ping"), ("seen", "/seen"), ("near", "/near"), ("rules", "/rules")]),
                ("Alat", &[("kit", "/kits"), ("enderchest", "/ec (/enderchest)"), ("trash", "/trash (/disposal)"), ("hat", "/hat")]),
            ],
        };
        let mut shown = 0usize;
        for (label, entries) in groups {
            let mut visible = Vec::new();
            for (perm_key, cmd_label) in entries {
                if has_perm(&sender, perm_key).await {
                    visible.push(*cmd_label);
                }
            }
            if !visible.is_empty() {
                shown += 1;
                sender.send_message(
                    rgb_text("  ◆ ", COLOR_ACCENT)
                        .add_child(rgb_text(&format!("{label}: "), COLOR_CREAM))
                        .add_child(rgb_text(&visible.join(" • "), COLOR_MUTED)),
                );
            }
        }
        if shown == 0 {
            sender.send_message(rgb_text(
                tr(cfg.lang, "  No commands available.", "  Tidak ada perintah yang tersedia."),
                COLOR_MUTED,
            ));
        }
        sender.send_message(nx_divider());
        Ok(1)
    }
}

fn opt_val_text(v: Option<u64>, suffix: &str) -> String {
    match v {
        Some(n) => format!("{n}{suffix}"),
        None => "default".to_string(),
    }
}

fn send_rank_help(sender: &CommandSender, lang: Lang) {
    sender.send_message(nx_divider());
    sender.send_message(nx_header(tr(lang, "Rank Management", "Pengaturan Rank")));
    let lines: [&str; 6] = [
        "/rank list • /rank info <rank> • /rank default <rank>",
        "/rank create <rank> [prefix] • /rank delete <rank>",
        "/rank setprefix <rank> <prefix|none> • /rank setpriority <rank> <num>",
        "/rank set <rank> <option> <value|default>",
        "/rank perm add|deny|remove <rank> <node> • /rank perm list <rank>",
        "/rank user <player> set <rank> | clear | info",
    ];
    for line in lines {
        sender.send_message(rgb_text("  ◆ ", COLOR_ACCENT).add_child(rgb_text(line, COLOR_MUTED)));
    }
    sender.send_message(
        rgb_text(tr(lang, "  Options: ", "  Opsi: "), COLOR_CREAM)
            .add_child(rgb_text(RANK_OPTIONS_HINT, COLOR_INFO)),
    );
    sender.send_message(nx_divider());
}

struct RankHelpCmd;
impl CommandHandler for RankHelpCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        send_rank_help(&sender, current_config().lang);
        Ok(1)
    }
}

struct RankListCmd;
impl CommandHandler for RankListCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let (default_name, rows): (String, Vec<RankDef>) = RANKS
            .lock()
            .ok()
            .map(|rs| (rs.default_rank.clone(), rs.sorted_ranks().into_iter().cloned().collect()))
            .unwrap_or_default();
        sender.send_message(nx_divider());
        sender.send_message(nx_header(&format!("{} ({})", tr(cfg.lang, "Ranks", "Daftar Rank"), rows.len())));
        for r in rows {
            let mut line = rgb_text("  ◆ ", COLOR_ACCENT)
                .add_child(rgb_text(&r.name, COLOR_CREAM));
            if r.name == default_name {
                line = line.add_child(rgb_text(" [default]", COLOR_DONE));
            }
            if !r.prefix.trim().is_empty() {
                line = line
                    .add_child(rgb_text(" ", COLOR_MUTED))
                    .add_child(parse_styled_segments(&r.prefix, true, COLOR_WHITE).0);
            }
            line = line.add_child(rgb_text(
                &format!(
                    " • prio {} • homes {} • rtp {} • +{} -{}",
                    r.priority,
                    opt_val_text(r.max_homes.map(|n| n as u64), ""),
                    opt_val_text(r.rtp_cooldown_secs, "s"),
                    r.permissions.len(),
                    r.deny.len(),
                ),
                COLOR_MUTED,
            ));
            sender.send_message(line);
        }
        sender.send_message(nx_divider());
        Ok(1)
    }
}

struct RankInfoCmd;
impl CommandHandler for RankInfoCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let found = RANKS.lock().ok().and_then(|rs| Some((rs.default_rank.clone(), rs.ranks.get(&name)?.clone())));
        let Some((default_name, r)) = found else {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&name, COLOR_WARN)),
            ));
            return Ok(0);
        };
        sender.send_message(nx_divider());
        let mut head = nx_header(&format!("Rank: {}", r.name));
        if r.name == default_name {
            head = head.add_child(rgb_text(" [default]", COLOR_DONE));
        }
        sender.send_message(head);
        let mut pref_line = rgb_text(tr(cfg.lang, "  Prefix: ", "  Prefix: "), COLOR_CREAM);
        if r.prefix.trim().is_empty() {
            pref_line = pref_line.add_child(rgb_text("(none)", COLOR_MUTED));
        } else {
            pref_line = pref_line.add_child(parse_styled_segments(&r.prefix, true, COLOR_WHITE).0);
        }
        pref_line = pref_line.add_child(rgb_text(&format!("  •  Priority: {}", r.priority), COLOR_MUTED));
        sender.send_message(pref_line);
        sender.send_message(rgb_text(
            &format!(
                "  Limits: homes={} • warmup={} • rtp={} • home={} • spawn={} • warp={} • back={} • tpa={} • heal={} • feed={}",
                opt_val_text(r.max_homes.map(|n| n as u64), ""),
                opt_val_text(r.warmup_secs, "s"),
                opt_val_text(r.rtp_cooldown_secs, "s"),
                opt_val_text(r.home_cooldown_secs, "s"),
                opt_val_text(r.spawn_cooldown_secs, "s"),
                opt_val_text(r.warp_cooldown_secs, "s"),
                opt_val_text(r.back_cooldown_secs, "s"),
                opt_val_text(r.tpa_cooldown_secs, "s"),
                opt_val_text(r.heal_cooldown_secs, "s"),
                opt_val_text(r.feed_cooldown_secs, "s"),
            ),
            COLOR_INFO,
        ));
        let allow_txt = if r.permissions.is_empty() { "(none)".to_string() } else { r.permissions.join(", ") };
        let deny_txt = if r.deny.is_empty() { "(none)".to_string() } else { r.deny.join(", ") };
        sender.send_message(rgb_text("  Allow: ", COLOR_DONE).add_child(rgb_text(&allow_txt, COLOR_MUTED)));
        sender.send_message(rgb_text("  Deny: ", COLOR_WARN).add_child(rgb_text(&deny_txt, COLOR_MUTED)));
        sender.send_message(nx_divider());
        Ok(1)
    }
}

struct RankCreateCmd(bool);
impl CommandHandler for RankCreateCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(
                tr(cfg.lang, "Rank name must be 1-24 letters, numbers, '_' or '-'.", "Nama rank harus 1-24 huruf, angka, '_' atau '-'."),
                COLOR_WARN,
            )));
            return Ok(0);
        };
        let prefix = if self.0 {
            clean_prefix(&get_string_arg(&args, "prefix").unwrap_or_default())
        } else {
            String::new()
        };
        let inserted = RANKS.lock().ok().map(|mut rs| {
            if rs.ranks.contains_key(&name) {
                return false;
            }
            let mut def = RankDef::empty(&name);
            def.prefix = prefix.clone();
            rs.ranks.insert(name.clone(), def);
            true
        });
        if inserted != Some(true) {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Rank already exists: ", "Rank sudah ada: "), COLOR_CREAM)
                    .add_child(rgb_text(&name, COLOR_WARN)),
            ));
            return Ok(0);
        }
        persist_ranks();
        let mut msg = rgb_text(tr(cfg.lang, "Created rank ", "Rank dibuat: "), COLOR_CREAM)
            .add_child(rgb_text(&name, COLOR_ACCENT));
        if !prefix.is_empty() {
            msg = msg
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(parse_styled_segments(&prefix, true, COLOR_WHITE).0);
        }
        sender.send_message(nx_ok(msg));
        Ok(1)
    }
}

fn sender_is_privileged_op4(sender: &CommandSender) -> bool {
    sender.is_console()
        || sender
            .as_player()
            .is_some_and(|p| p.get_permission_level() == PermissionLevel::Four)
}

fn sender_max_rank_priority(sender: &CommandSender) -> i32 {
    if sender_is_privileged_op4(sender) {
        return i32::MAX;
    }
    RANKS
        .lock()
        .ok()
        .map(|rs| rs.player_priority(&sender.get_name()))
        .unwrap_or(i32::MIN)
}

fn is_wildcard_node(node: &str) -> bool {
    node.trim().contains('*')
}

struct RankDeleteCmd;
impl CommandHandler for RankDeleteCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        let outcome = RANKS.lock().ok().map(|mut rs| {
            if rs.default_rank == name {
                return Err("is_default");
            }
            let Some(def) = rs.ranks.get(&name) else {
                return Err("not_found");
            };
            if !is_op4 && def.priority > rs.player_priority(&sender.get_name()) {
                return Err("too_high");
            }
            rs.ranks.remove(&name);
            rs.assignments.retain(|_, r| r != &name);
            Ok(())
        });
        match outcome {
            Some(Ok(())) => {
                persist_ranks();
                persist_rank_assignments();
                refresh_all_identities(&server_ref, &cfg);
                sender.send_message(nx_ok(
                    rgb_text(tr(cfg.lang, "Deleted rank ", "Rank dihapus: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_ACCENT)),
                ));
                Ok(1)
            }
            Some(Err("is_default")) => {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Cannot delete the active default rank.", "Tidak bisa menghapus rank default yang sedang aktif."),
                    COLOR_WARN,
                )));
                Ok(0)
            }
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Cannot delete a rank above your priority.", "Tidak bisa menghapus rank di atas prioritasmu."),
                    COLOR_WARN,
                )));
                Ok(0)
            }
            _ => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                Ok(0)
            }
        }
    }
}

struct RankDefaultCmd;
impl CommandHandler for RankDefaultCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        let candidate = RANKS.lock().ok().and_then(|rs| rs.ranks.get(&name).cloned());
        let Some(def) = candidate else {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&name, COLOR_WARN)),
            ));
            return Ok(0);
        };
        if !is_op4 {
            if def.priority > sender_max_rank_priority(&sender) || def.permissions.iter().any(|p| is_wildcard_node(p)) {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Cannot set default_rank to a privileged rank.", "Tidak bisa mengatur default_rank ke rank istimewa."),
                    COLOR_WARN,
                )));
                return Ok(0);
            }
            for perm in &def.permissions {
                if !sender.has_permission(perm.clone()).await {
                    sender.send_message(nx_err(rgb_text(
                        tr(cfg.lang, "Cannot set default_rank to a rank with permissions you lack.", "Tidak bisa mengatur default_rank ke rank dengan izin yang tidak kamu miliki."),
                        COLOR_WARN,
                    )));
                    return Ok(0);
                }
            }
        }
        if let Ok(mut rs) = RANKS.lock() {
            rs.default_rank = name.clone();
        }
        persist_ranks();
        refresh_all_identities(&server_ref, &cfg);
        sender.send_message(nx_ok(
            rgb_text(tr(cfg.lang, "Default rank set to ", "Rank default diatur ke "), COLOR_CREAM)
                .add_child(rgb_text(&name, COLOR_ACCENT)),
        ));
        Ok(1)
    }
}

struct RankSetPrefixCmd;
impl CommandHandler for RankSetPrefixCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let raw_prefix = get_string_arg(&args, "prefix").unwrap_or_default();
        let next_prefix = if matches!(raw_prefix.trim().to_ascii_lowercase().as_str(), "none" | "off" | "clear") {
            String::new()
        } else {
            clean_prefix(&raw_prefix)
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        let res = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            let Some(def) = rs.ranks.get_mut(&name) else { return Err("not_found") };
            if !is_op4 && def.priority > caller_prio {
                return Err("too_high");
            }
            def.prefix = next_prefix.clone();
            Ok(())
        });
        match res {
            Some(Ok(())) => {}
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Cannot modify a rank above your priority.", "Tidak bisa mengubah rank di atas prioritasmu."), COLOR_WARN)));
                return Ok(0);
            }
            _ => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                return Ok(0);
            }
        }
        persist_ranks();
        refresh_all_identities(&server_ref, &cfg);
        let mut msg = rgb_text(tr(cfg.lang, "Updated prefix for ", "Prefix diperbarui untuk "), COLOR_CREAM)
            .add_child(rgb_text(&name, COLOR_ACCENT))
            .add_child(rgb_text(": ", COLOR_MUTED));
        if next_prefix.is_empty() {
            msg = msg.add_child(rgb_text("(none)", COLOR_MUTED));
        } else {
            msg = msg.add_child(parse_styled_segments(&next_prefix, true, COLOR_WHITE).0);
        }
        sender.send_message(nx_ok(msg));
        Ok(1)
    }
}

struct RankSetPriorityCmd;
impl CommandHandler for RankSetPriorityCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let prio = get_int_arg(&args, "priority").unwrap_or(0).clamp(-1000, 10_000);
        let is_op4 = sender_is_privileged_op4(&sender);
        let res = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            let Some(def) = rs.ranks.get_mut(&name) else { return Err("not_found") };
            if !is_op4 && (def.priority > caller_prio || prio > caller_prio) {
                return Err("too_high");
            }
            def.priority = prio;
            Ok(())
        });
        match res {
            Some(Ok(())) => {}
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Cannot set or modify priority above your own.", "Tidak bisa mengubah prioritas di atas prioritasmu."), COLOR_WARN)));
                return Ok(0);
            }
            _ => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                return Ok(0);
            }
        }
        persist_ranks();
        sender.send_message(nx_ok(
            rgb_text(tr(cfg.lang, "Set priority of ", "Prioritas "), COLOR_CREAM)
                .add_child(rgb_text(&name, COLOR_ACCENT))
                .add_child(rgb_text(&format!(" -> {prio}"), COLOR_INFO)),
        ));
        Ok(1)
    }
}

struct RankSetOptionCmd;
impl CommandHandler for RankSetOptionCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let opt = get_string_arg(&args, "option").unwrap_or_default();
        let val = get_string_arg(&args, "value").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        let res = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            let Some(def) = rs.ranks.get_mut(&name) else { return Err("not_found") };
            if !is_op4 && def.priority > caller_prio {
                return Err("too_high");
            }
            def.set_option(&opt, &val)
        });
        match res {
            Some(Ok(saved)) => {
                persist_ranks();
                let label = match saved {
                    Some(n) => n.to_string(),
                    None => "default".to_string(),
                };
                sender.send_message(nx_ok(
                    rgb_text(&name, COLOR_ACCENT)
                        .add_child(rgb_text(&format!(" • {opt} = "), COLOR_CREAM))
                        .add_child(rgb_text(&label, COLOR_INFO)),
                ));
                Ok(1)
            }
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Cannot modify a rank above your priority.", "Tidak bisa mengubah rank di atas prioritasmu."), COLOR_WARN)));
                Ok(0)
            }
            Some(Err("not_found")) => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                Ok(0)
            }
            Some(Err("unknown_option")) => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Unknown option. Use: ", "Opsi tidak dikenal. Gunakan: "), COLOR_WARN)
                        .add_child(rgb_text(RANK_OPTIONS_HINT, COLOR_MUTED)),
                ));
                Ok(0)
            }
            _ => {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Value must be a non-negative integer or 'default'.", "Nilai harus angka bulat non-negatif atau 'default'."),
                    COLOR_WARN,
                )));
                Ok(0)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PermAction {
    Add,
    Deny,
    Remove,
}

struct RankPermMutateCmd(PermAction);
impl CommandHandler for RankPermMutateCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let raw_node = get_string_arg(&args, "node").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let Ok(norm_node) = crate::ranks::normalize_perm_node(&raw_node) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid permission node.", "Node permission tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        if matches!(self.0, PermAction::Add) && !is_op4 {
            if is_wildcard_node(&norm_node) || !sender.has_permission(norm_node.clone()).await {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "You cannot grant wildcard permissions or nodes you do not hold.", "Tidak bisa memberi wildcard atau permission yang tidak kamu miliki."),
                    COLOR_WARN,
                )));
                return Ok(0);
            }
        }
        let res = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            let Some(def) = rs.ranks.get_mut(&name) else { return Err("not_found") };
            if !is_op4 && def.priority > caller_prio {
                return Err("too_high");
            }
            match self.0 {
                PermAction::Add => def.add_allow_perm(&norm_node).map(|n| (n, true)),
                PermAction::Deny => def.add_deny_perm(&norm_node).map(|n| (n, true)),
                PermAction::Remove => def.remove_perm(&norm_node),
            }
        });
        match res {
            Some(Ok((node, changed))) => {
                if changed {
                    persist_ranks();
                }
                let action_lbl = match self.0 {
                    PermAction::Add => tr(cfg.lang, "Allowed", "Diizinkan"),
                    PermAction::Deny => tr(cfg.lang, "Denied", "Ditolak"),
                    PermAction::Remove if changed => tr(cfg.lang, "Removed", "Dihapus"),
                    PermAction::Remove => tr(cfg.lang, "Not present", "Tidak ada di rank"),
                };
                sender.send_message(nx_ok(
                    rgb_text(&name, COLOR_ACCENT)
                        .add_child(rgb_text(&format!(" • {action_lbl}: "), COLOR_CREAM))
                        .add_child(rgb_text(&node, COLOR_INFO)),
                ));
                Ok(1)
            }
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Cannot modify a rank above your priority.", "Tidak bisa mengubah rank di atas prioritasmu."), COLOR_WARN)));
                Ok(0)
            }
            Some(Err("not_found")) => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&name, COLOR_WARN)),
                ));
                Ok(0)
            }
            _ => {
                sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid permission node.", "Node permission tidak valid."), COLOR_WARN)));
                Ok(0)
            }
        }
    }
}

struct RankPermListCmd;
impl CommandHandler for RankPermListCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let raw_name = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(name) = normalize_rank_name(&raw_name) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let found = RANKS.lock().ok().and_then(|rs| rs.ranks.get(&name).cloned());
        let Some(r) = found else {
            sender.send_message(nx_err(
                rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                    .add_child(rgb_text(&name, COLOR_WARN)),
            ));
            return Ok(0);
        };
        sender.send_message(nx_header(&format!("Permissions: {}", r.name)));
        let allow_txt = if r.permissions.is_empty() { "(none)".to_string() } else { r.permissions.join(", ") };
        let deny_txt = if r.deny.is_empty() { "(none)".to_string() } else { r.deny.join(", ") };
        sender.send_message(rgb_text("  Allow: ", COLOR_DONE).add_child(rgb_text(&allow_txt, COLOR_MUTED)));
        sender.send_message(rgb_text("  Deny: ", COLOR_WARN).add_child(rgb_text(&deny_txt, COLOR_MUTED)));
        Ok(1)
    }
}

struct RankUserSetCmd;
impl CommandHandler for RankUserSetCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target_name = get_string_arg(&args, "player").unwrap_or_default();
        let lower = normalize_username(&target_name);
        if lower.is_empty() {
            return Ok(0);
        }
        let raw_rank = get_string_arg(&args, "rank").unwrap_or_default();
        let Ok(rank_name) = normalize_rank_name(&raw_rank) else {
            sender.send_message(nx_err(rgb_text(tr(cfg.lang, "Invalid rank name.", "Nama rank tidak valid."), COLOR_WARN)));
            return Ok(0);
        };
        let is_op4 = sender_is_privileged_op4(&sender);
        let outcome = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            let target_prio = rs.player_priority(&target_name);
            let Some(dest_rank) = rs.ranks.get(&rank_name) else {
                return Err("not_found");
            };
            if !is_op4 && (dest_rank.priority > caller_prio || target_prio > caller_prio) {
                return Err("too_high");
            }
            rs.assignments.insert(lower.clone(), rank_name.clone());
            Ok(())
        });
        match outcome {
            Some(Ok(())) => {}
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Cannot promote or modify a rank above your priority.", "Tidak bisa menaikkan atau mengubah rank di atas prioritasmu."),
                    COLOR_WARN,
                )));
                return Ok(0);
            }
            _ => {
                sender.send_message(nx_err(
                    rgb_text(tr(cfg.lang, "Rank not found: ", "Rank tidak ditemukan: "), COLOR_CREAM)
                        .add_child(rgb_text(&rank_name, COLOR_WARN)),
                ));
                return Ok(0);
            }
        }
        persist_rank_assignments();
        if let Some(online) = find_online_player(&server_ref, &target_name) {
            refresh_player_identity(&online, &cfg);
        }
        sender.send_message(nx_ok(
            rgb_text(&target_name, COLOR_WHITE)
                .add_child(rgb_text(tr(cfg.lang, " rank set to ", " rank diatur ke "), COLOR_CREAM))
                .add_child(rgb_text(&rank_name, COLOR_DONE)),
        ));
        Ok(1)
    }
}

struct RankUserClearCmd;
impl CommandHandler for RankUserClearCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let cfg = current_config();
        let target_name = get_string_arg(&args, "player").unwrap_or_default();
        let lower = normalize_username(&target_name);
        let is_op4 = sender_is_privileged_op4(&sender);
        let res = RANKS.lock().ok().map(|mut rs| {
            let caller_prio = rs.player_priority(&sender.get_name());
            if !is_op4 && rs.player_priority(&target_name) > caller_prio {
                return Err("too_high");
            }
            Ok(rs.assignments.remove(&lower).is_some())
        });
        let removed = match res {
            Some(Ok(r)) => r,
            Some(Err("too_high")) => {
                sender.send_message(nx_err(rgb_text(
                    tr(cfg.lang, "Cannot modify a player with a higher rank priority.", "Tidak bisa mengubah pemain dengan prioritas rank lebih tinggi."),
                    COLOR_WARN,
                )));
                return Ok(0);
            }
            _ => false,
        };
        if removed {
            persist_rank_assignments();
        }
        if let Some(online) = find_online_player(&server_ref, &target_name) {
            refresh_player_identity(&online, &cfg);
        }
        sender.send_message(nx_ok(
            rgb_text(&target_name, COLOR_WHITE)
                .add_child(rgb_text(
                    tr(cfg.lang, " reset to default rank.", " dikembalikan ke rank default."),
                    COLOR_CREAM,
                )),
        ));
        Ok(1)
    }
}

struct RankUserInfoCmd;
impl CommandHandler for RankUserInfoCmd {
    async fn handle(&self, sender: CommandSender, _server: Server, args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "rank").await {
            return Err(CommandError::PermissionDenied);
        }
        let target_name = get_string_arg(&args, "player").unwrap_or_default();
        let info = RANKS.lock().ok().map(|rs| {
            let assigned = rs.assigned_rank_name(&target_name).map(str::to_string);
            let effective = rs.resolve_player(&target_name).cloned();
            (assigned, effective)
        });
        let Some((assigned, effective)) = info else { return Ok(0) };
        let eff_name = effective.as_ref().map(|r| r.name.as_str()).unwrap_or("(none)");
        let source = if assigned.is_some() { "assigned" } else { "default" };
        let mut msg = rgb_text(&target_name, COLOR_WHITE)
            .add_child(rgb_text(" • Rank: ", COLOR_CREAM))
            .add_child(rgb_text(eff_name, COLOR_DONE))
            .add_child(rgb_text(&format!(" ({source})"), COLOR_MUTED));
        if let Some(def) = effective
            && !def.prefix.trim().is_empty()
        {
            msg = msg
                .add_child(rgb_text(" ", COLOR_MUTED))
                .add_child(parse_styled_segments(&def.prefix, true, COLOR_WHITE).0);
        }
        sender.send_message(nx_info(msg));
        Ok(1)
    }
}

struct EssAdminReloadCmd;
impl CommandHandler for EssAdminReloadCmd {
    async fn handle(&self, sender: CommandSender, server_ref: Server, _args: ConsumedArgs) -> std::result::Result<i32, CommandError> {
        if !has_perm(&sender, "reload").await {
            return Err(CommandError::PermissionDenied);
        }
        let Some(dir) = current_data_dir() else {
            return Err(err_cmd("Data folder unavailable."));
        };
        let cfg = load_or_create_config(&dir).map_err(|err| err_cmd(&err))?;
        let (rank_store, rank_warnings) =
            load_or_create_ranks_with_warnings(&dir).map_err(|err| err_cmd(&err))?;
        for w in rank_warnings {
            warn!("NXEssentials: {w}");
        }
        let kit_store = load_or_create_kits(&dir).map_err(|err| err_cmd(&err))?;
        let perms_changed = STARTUP_PERMS
            .lock()
            .ok()
            .is_some_and(|prev| cfg.permissions_changed(&prev));
        store_config(cfg.clone());
        if let Ok(mut slot) = RANKS.lock() {
            *slot = rank_store;
        }
        if let Ok(mut slot) = KITS.lock() {
            *slot = kit_store;
        }
        refresh_all_identities(&server_ref, &cfg);
        let msg = if perms_changed {
            tr(
                cfg.lang,
                "Config and ranks reloaded. Restart the server to apply [permissions] changes.",
                "Config dan rank dimuat ulang. Restart server agar perubahan [permissions] aktif.",
            )
        } else {
            tr(
                cfg.lang,
                "NXEssentials config and ranks reloaded.",
                "Config dan rank NXEssentials dimuat ulang.",
            )
        };
        sender.send_message(nx_ok(rgb_text(msg, COLOR_CREAM)));
        Ok(1)
    }
}

struct JoinHandler;
impl EventHandler<PlayerJoinEvent> for JoinHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Ok(ev) = event.get() else { return };
        let cfg = current_config();
        let pid = ev.player.get_id();
        let key = uuid_key(pid);
        let entity_id = ev.player.as_entity().get_id() as i32;
        let lower = normalize_username(&ev.player.get_name());
        let (is_first_join, saved_nick) = if let Ok(mut st) = STATE.lock() {
            st.entity_to_uuid.insert(entity_id, key);
            st.online_by_lower.insert(lower.clone(), pid);
            st.last_activity.insert(key, now_unix_secs());
            let prev = st.seen.get(&lower).cloned();
            let created = eco_ensure_account(&mut st.balances, &ev.player.get_name(), cfg.starting_balance);
            if created {
                st.dirty.balances = true;
                st.invalidate_baltop();
            }
            (prev.is_none(), prev.map(|r| r.nick).unwrap_or_default())
        } else {
            (false, String::new())
        };
        apply_identity(&ev.player, &saved_nick, &cfg);
        update_seen_record(&ev.player, true, None);
        mark_dirty_seen();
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
        let pid = ev.player.get_id();
        let key = uuid_key(pid);
        let entity_id = ev.player.as_entity().get_id() as i32;
        let hex = uuid_hex(pid);
        let lower = normalize_username(&ev.player.get_name());
        update_seen_record(&ev.player, true, None);
        if let Ok(mut st) = STATE.lock() {
            st.pending_tps.remove(&key);
            st.rtp_in_flight.remove(&key);
            st.last_activity.remove(&key);
            st.afk_players.remove(&key);
            st.entity_to_uuid.remove(&entity_id);
            if st.online_by_lower.get(&lower).is_some_and(|&u| uuid_key(u) == key) {
                st.online_by_lower.remove(&lower);
            }
            st.open_guis.remove(&key);
            st.suppress_closes.remove(&key);
            st.claim_sel.remove(&key);
            st.claim_last_click.remove(&key);
            st.claim_markers.remove(&key);
            st.claim_bypass.remove(&key);
            st.last_back.remove(&key);
            st.last_reply.remove(&key);
            st.nxvar_last_player.remove(&key);
            st.tpa.clear_player(&hex);
            st.dirty.seen = true;
        }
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
        let now = now_unix_secs();
        let (cancel_tp, was_afk) = if let Ok(mut st) = STATE.lock() {
            let cancel_tp = if cfg.cancel_on_move && st.pending_tps.contains_key(&key) {
                let cur_world = ev.player.get_world().get_name();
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
            };
            let was_afk = if moved_for_afk {
                st.last_activity.insert(key, now);
                st.entity_to_uuid
                    .insert(ev.player.as_entity().get_id() as i32, key);
                st.afk_players.remove(&key)
            } else {
                false
            };
            (cancel_tp, was_afk)
        } else {
            (false, false)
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
        if was_afk {
            broadcast_afk_state(&server_ref, &ev.player, false, &cfg);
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

struct PermissionCheckHandler;
impl EventHandler<PlayerPermissionCheckEvent> for PermissionCheckHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerPermissionCheckEvent>) {
        let Ok(mut ev) = event.get() else { return };
        // Explicit config.toml [permissions] deny rules take precedence over rank allow rules.
        let config_key = ev
            .permission
            .strip_prefix("nxessentials:command.")
            .or_else(|| ev.permission.strip_prefix("nxessentials:"));
        if let Some(sub) = config_key
            && STARTUP_PERMS
                .lock()
                .ok()
                .and_then(|m| m.get(sub).copied())
                == Some(PermRule::Deny)
        {
            ev.permission_result = false;
            let _ = event.set(ev);
            return;
        }
        let decision = RANKS.lock().ok().and_then(|rs| {
            rs.resolve_player(&ev.player.get_name())
                .and_then(|r| r.check_permission(&ev.permission))
        });
        if let Some(allowed) = decision {
            ev.permission_result = allowed;
            let _ = event.set(ev);
        }
    }
}

struct ChatHandler;
impl EventHandler<PlayerChatEvent> for ChatHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerChatEvent>) {
        let Ok(mut ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
        mark_active(&ev.player, &server_ref, true);
        let uname = ev.player.get_name();
        let lower = normalize_username(&uname);
        let (prefix, sep) = RANKS
            .lock()
            .ok()
            .and_then(|rs| {
                let def = rs.resolve_player(&uname)?;
                Some((def.prefix.clone(), rs.prefix_separator.clone()))
            })
            .unwrap_or_default();
        let saved_nick = STATE
            .lock()
            .ok()
            .and_then(|st| st.seen.get(&lower).map(|r| r.nick.clone()))
            .unwrap_or_default();
        if prefix.trim().is_empty() && saved_nick.is_empty() {
            return;
        }
        let cfg = current_config();
        let msg_text = ev.message.clone();
        let recipients = std::mem::take(&mut ev.recipients);
        ev.cancelled = true;
        let _ = event.set(ev);
        let id_tpl = IdentityTemplate::build(&prefix, &sep, &uname, &saved_nick, cfg.allow_nick_colors);
        for recipient in recipients {
            let line = rgb_text("<", COLOR_WHITE)
                .add_child(id_tpl.to_component())
                .add_child(rgb_text("> ", COLOR_WHITE))
                .add_child(rgb_text(&msg_text, COLOR_WHITE));
            recipient.send_system_message(line, false);
        }
        if prefix.trim().is_empty() {
            info!("<{uname}> {msg_text}");
        } else {
            info!("{}{sep}{uname}: {msg_text}", prefix.trim());
        }
    }
}

struct CommandPreprocessHandler;
impl EventHandler<PlayerCommandPreprocessEvent> for CommandPreprocessHandler {
    async fn handle(&self, server_ref: Server, event: EventRef<'_, PlayerCommandPreprocessEvent>) {
        let Ok(ev) = event.get() else { return };
        if ev.cancelled {
            return;
        }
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
            && parts.next().is_some()
            && let Some(target) = find_online_player(&server_ref, target_name)
            && uuid_key(target.get_id()) != uuid_key(ev.player.get_id())
            && let Ok(mut st) = STATE.lock()
        {
            st.last_reply.insert(uuid_key(ev.player.get_id()), target.get_id());
            st.last_reply.insert(uuid_key(target.get_id()), ev.player.get_id());
        }
    }
}

fn build_suggestions(
    req: &SuggestionRequest,
    candidates: impl IntoIterator<Item = String>,
    allow_contains_fallback: bool,
) -> CommandSuggestions {
    let end = (req.cursor as usize).min(req.input.len());
    let start = (req.start as usize).min(end);
    let typed = req
        .input
        .get(start..end)
        .unwrap_or(&req.remaining)
        .trim()
        .to_ascii_lowercase();
    let list: Vec<String> = candidates.into_iter().collect();
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut values: Vec<String> = Vec::new();
    for val in &list {
        let low = val.to_ascii_lowercase();
        if (typed.is_empty() || low.starts_with(&typed)) && seen_lower.insert(low) {
            values.push(val.clone());
        }
    }
    if values.is_empty() && allow_contains_fallback && !typed.is_empty() {
        for val in &list {
            let low = val.to_ascii_lowercase();
            if low.contains(&typed) && seen_lower.insert(low) {
                values.push(val.clone());
            }
        }
    }
    values.sort_by_key(|a| a.to_ascii_lowercase());
    values.truncate(64);
    CommandSuggestions {
        start: req.start,
        length: end.saturating_sub(start) as u32,
        values: values
            .into_iter()
            .map(|value| CommandSuggestion {
                value,
                tooltip: None,
            })
            .collect(),
    }
}

struct HomeSuggest;
impl CommandSuggestionHandler for HomeSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let Some(player) = sender.as_player() else {
            return build_suggestions(&request, std::iter::empty(), false);
        };
        let owner = uuid_hex(player.get_id());
        let names: Vec<String> = STATE
            .lock()
            .ok()
            .and_then(|st| st.homes.get(&owner).map(|m| m.keys().cloned().collect()))
            .unwrap_or_default();
        build_suggestions(&request, names, false)
    }
}

struct WarpSuggest;
impl CommandSuggestionHandler for WarpSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let names: Vec<String> = STATE
            .lock()
            .ok()
            .map(|st| st.warps.keys().cloned().collect())
            .unwrap_or_default();
        let mut allowed = Vec::new();
        for name in names {
            if can_use_warp_sender(&sender, &name).await {
                allowed.push(name);
            }
        }
        build_suggestions(&request, allowed, false)
    }
}

struct OnlinePlayerSuggest(bool);
impl CommandSuggestionHandler for OnlinePlayerSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let self_name = sender.get_name();
        let names = server_ref
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .filter(|n| !self.0 || !n.eq_ignore_ascii_case(&self_name));
        build_suggestions(&request, names, false)
    }
}

struct SeenPlayerSuggest;
impl CommandSuggestionHandler for SeenPlayerSuggest {
    async fn suggest(
        &self,
        _sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let mut names: Vec<String> = server_ref
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .collect();
        if let Ok(st) = STATE.lock() {
            for rec in st.seen.values() {
                names.push(rec.exact_name.clone());
            }
        }
        build_suggestions(&request, names, false)
    }
}

struct TpaIncomingSuggest;
impl CommandSuggestionHandler for TpaIncomingSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let Some(player) = sender.as_player() else {
            return build_suggestions(&request, std::iter::empty(), false);
        };
        let to_hex = uuid_hex(player.get_id());
        let now = now_unix_secs();
        let names: Vec<String> = STATE
            .lock()
            .ok()
            .map(|mut st| st.tpa.incoming_senders(&to_hex, now))
            .unwrap_or_default();
        build_suggestions(&request, names, false)
    }
}

struct StaticSuggest(&'static [&'static str]);
impl CommandSuggestionHandler for StaticSuggest {
    async fn suggest(
        &self,
        _sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        build_suggestions(
            &request,
            self.0.iter().map(|s| (*s).to_string()),
            false,
        )
    }
}

struct RankNameSuggest;
impl CommandSuggestionHandler for RankNameSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !has_perm(&sender, "rank").await {
            return build_suggestions(&request, std::iter::empty(), false);
        }
        let names: Vec<String> = RANKS
            .lock()
            .ok()
            .map(|rs| rs.ranks.keys().cloned().collect())
            .unwrap_or_default();
        build_suggestions(&request, names, false)
    }
}

struct RankUserSuggest;
impl CommandSuggestionHandler for RankUserSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !has_perm(&sender, "rank").await {
            return build_suggestions(&request, std::iter::empty(), false);
        }
        let mut names: Vec<String> = server_ref
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .collect();
        if let Ok(st) = STATE.lock() {
            for rec in st.seen.values() {
                names.push(rec.exact_name.clone());
            }
        }
        if let Ok(rs) = RANKS.lock() {
            for user in rs.assignments.keys() {
                names.push(user.clone());
            }
        }
        build_suggestions(&request, names, false)
    }
}

struct RankPermNodeSuggest;
impl CommandSuggestionHandler for RankPermNodeSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !has_perm(&sender, "rank").await {
            return build_suggestions(&request, std::iter::empty(), false);
        }
        let mut nodes: Vec<String> = server_ref
            .get_all_permissions()
            .into_iter()
            .map(|p| p.node)
            .collect();
        for spec in PERM_SPECS {
            let n = perm_node(spec.key);
            if !nodes.contains(&n) {
                nodes.push(n);
            }
        }
        for w in [
            "nxessentials:*",
            "nxessentials:command.*",
            "nxessentials:command.gamemode.*",
            "nxessentials:command.claim.*",
            "nxessentials:command.kit.*",
            "nxcore:*",
            "nxcore:command.*",
            "nxskills:*",
            "nxskills:command.*",
            "nxquests:*",
            "nxquests:command.*",
            "nxtrade:*",
            "nxtrade:command.*",
            "nxauth:*",
            "nxauth:command.*",
            "nxtab:*",
            "nxtab:command.*",
            "*",
        ] {
            let s = w.to_string();
            if !nodes.contains(&s) {
                nodes.push(s);
            }
        }
        nodes.sort();
        build_suggestions(&request, nodes, true)
    }
}

struct RankExistingPermSuggest;
impl CommandSuggestionHandler for RankExistingPermSuggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        if !has_perm(&sender, "rank").await {
            return build_suggestions(&request, std::iter::empty(), false);
        }
        // Extract `<rank>` from `/rank perm remove <rank> <node>` when present.
        let tokens: Vec<&str> = request.input.split_whitespace().collect();
        let rank_opt = tokens.get(3).map(|s| s.to_ascii_lowercase());
        let nodes: Vec<String> = RANKS
            .lock()
            .ok()
            .map(|rs| {
                if let Some(rname) = rank_opt
                    && let Some(def) = rs.ranks.get(&rname)
                {
                    def.permissions
                        .iter()
                        .chain(def.deny.iter())
                        .cloned()
                        .collect()
                } else {
                    rs.ranks
                        .values()
                        .flat_map(|def| def.permissions.iter().chain(def.deny.iter()).cloned())
                        .collect()
                }
            })
            .unwrap_or_default();
        build_suggestions(&request, nodes, true)
    }
}

struct EcoAccountSuggest;
impl CommandSuggestionHandler for EcoAccountSuggest {
    async fn suggest(
        &self,
        _sender: CommandSender,
        server_ref: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let mut names: Vec<String> = server_ref
            .get_all_players()
            .into_iter()
            .map(|p| p.get_name())
            .collect();
        if let Ok(st) = STATE.lock() {
            for rec in st.balances.values() {
                names.push(rec.exact_name.clone());
            }
            for rec in st.seen.values() {
                names.push(rec.exact_name.clone());
            }
        }
        build_suggestions(&request, names, false)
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
        // Fallback runtime check if the loader does not reject missing metadata dependencies.
        if !context
            .get_server()
            .get_all_permissions()
            .iter()
            .any(|p| p.node.starts_with("nxcore:"))
        {
            return Err(
                "NXEssentials requires NXCore (nxcore.wasm). Place nxcore.wasm in plugins/ and restart the server."
                    .to_string(),
            );
        }
        let data_dir = PathBuf::from(context.get_data_folder());
        if let Ok(mut slot) = DATA_DIR.lock() {
            *slot = Some(data_dir.clone());
        }
        match load_or_create_config(&data_dir) {
            Ok(cfg) => store_config(cfg),
            Err(err) => warn!("{err} (path: {}); using default config.", data_dir.display()),
        }
        if let Ok(mut st) = STATE.lock() {
            st.homes = load_homes(&data_dir);
            st.warps = load_warps(&data_dir);
            st.spawn = load_spawn(&data_dir);
            st.hub = load_hub(&data_dir);
            st.seen = load_seen(&data_dir);
            st.balances = load_balances(&data_dir);
            st.invalidate_baltop();
            st.claims = load_claim_store(&data_dir);
        }
        match load_or_create_ranks_with_warnings(&data_dir) {
            Ok((store, warnings)) => {
                for w in warnings {
                    warn!("NXEssentials: {w}");
                }
                if let Ok(mut slot) = RANKS.lock() {
                    *slot = store;
                }
            }
            Err(err) => warn!("{err} (path: {}); using default rank store.", data_dir.display()),
        }
        match load_or_create_kits(&data_dir) {
            Ok(store) => {
                if let Ok(mut slot) = KITS.lock() {
                    *slot = store;
                }
            }
            Err(err) => warn!("{err} (path: {}); using default kit store.", data_dir.display()),
        }

        let active_cfg = current_config();
        if let Ok(mut slot) = STARTUP_PERMS.lock() {
            *slot = active_cfg.permissions.clone();
        }
        let admin_children: Vec<PermissionChild> = active_cfg
            .admin_children()
            .into_iter()
            .map(|key| PermissionChild {
                node: perm_node(key),
                value: true,
            })
            .collect();
        for spec in PERM_SPECS {
            let children = if spec.key == "admin" {
                admin_children.clone()
            } else {
                Vec::new()
            };
            context.register_permission(&Permission {
                node: perm_node(spec.key),
                description: spec.description.to_string(),
                default: to_permission_default(active_cfg.perm_rule(spec.key)),
                children,
            })?;
        }

        // Homes
        context
            .register_command(
                Command::new(&["sethome".to_string()], "Set a home location")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(HomeSuggest).execute(SetHomeCmd(true)))
                    .execute(SetHomeCmd(false)),
                perm_node("sethome"),
            )
            .await;
        context
            .register_command(
                Command::new(&["home".to_string()], "Teleport to a saved home")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(HomeSuggest).execute(HomeCmd(true)))
                    .execute(HomeCmd(false)),
                perm_node("home"),
            )
            .await;
        context
            .register_command(
                Command::new(&["delhome".to_string()], "Delete a saved home")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(HomeSuggest).execute(DelHomeCmd)),
                perm_node("delhome"),
            )
            .await;
        context
            .register_command(
                Command::new(&["homes".to_string()], "List your saved homes").execute(HomesCmd),
                perm_node("homes"),
            )
            .await;

        // Spawn, Hub & Warps
        context
            .register_command(
                Command::new(&["spawn".to_string()], "Teleport to or set server spawn")
                    .then(CommandNode::literal("set").execute(SetSpawnCmd))
                    .then(CommandNode::literal("create").execute(SetSpawnCmd))
                    .execute(SpawnCmd),
                perm_node("spawn"),
            )
            .await;
        context
            .register_command(
                Command::new(&["setspawn".to_string()], "Set server spawn location").execute(SetSpawnCmd),
                perm_node("setspawn"),
            )
            .await;
        context
            .register_command(
                Command::new(&["hub".to_string(), "lobby".to_string()], "Teleport to or set server hub")
                    .then(CommandNode::literal("set").execute(SetHubCmd))
                    .then(CommandNode::literal("create").execute(SetHubCmd))
                    .execute(HubCmd),
                perm_node("hub"),
            )
            .await;
        context
            .register_command(
                Command::new(&["sethub".to_string(), "setlobby".to_string()], "Set server hub location").execute(SetHubCmd),
                perm_node("sethub"),
            )
            .await;
        context
            .register_command(
                Command::new(&["setwarp".to_string()], "Create or update a server warp")
                    .then(
                        CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord))
                            .suggest(WarpSuggest)
                            .execute(SetWarpCmd),
                    ),
                perm_node("setwarp"),
            )
            .await;
        context
            .register_command(
                Command::new(&["delwarp".to_string()], "Delete a server warp")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(WarpSuggest).execute(DelWarpCmd)),
                perm_node("delwarp"),
            )
            .await;
        context
            .register_command(
                Command::new(&["warp".to_string()], "Teleport to a server warp")
                    .then(CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord)).suggest(WarpSuggest).execute(WarpCmd)),
                perm_node("warp"),
            )
            .await;
        let warps_cmd = Command::new(&["warps".to_string()], "List, create, or delete server warps")
            .then(
                CommandNode::literal("set").then(
                    CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord))
                        .suggest(WarpSuggest)
                        .execute(SetWarpCmd),
                ),
            )
            .then(
                CommandNode::literal("create").then(
                    CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord))
                        .suggest(WarpSuggest)
                        .execute(SetWarpCmd),
                ),
            )
            .then(
                CommandNode::literal("del").then(
                    CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord))
                        .suggest(WarpSuggest)
                        .execute(DelWarpCmd),
                ),
            )
            .then(
                CommandNode::literal("delete").then(
                    CommandNode::argument("name", &ArgumentType::String(StringType::SingleWord))
                        .suggest(WarpSuggest)
                        .execute(DelWarpCmd),
                ),
            )
            .execute(WarpsCmd);
        context.register_command(warps_cmd, perm_node("warps")).await;

        // RTP & Back
        context
            .register_command(
                Command::new(&["rtp".to_string()], "Randomly teleport to a safe location").execute(RtpCmd),
                perm_node("rtp"),
            )
            .await;
        context
            .register_command(
                Command::new(&["back".to_string()], "Return to your previous or death location").execute(BackCmd),
                perm_node("back"),
            )
            .await;

        // TPA
        context
            .register_command(
                Command::new(&["tpa".to_string()], "Request to teleport to a player")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(true)).execute(TpaCmd)),
                perm_node("tpa"),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpahere".to_string()], "Request a player to teleport to you")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(true)).execute(TpaHereCmd)),
                perm_node("tpahere"),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpaccept".to_string()], "Accept a teleport request")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(TpaIncomingSuggest).execute(TpAcceptCmd(true)))
                    .execute(TpAcceptCmd(false)),
                perm_node("tpaccept"),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpdeny".to_string()], "Deny a teleport request")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(TpaIncomingSuggest).execute(TpDenyCmd(true)))
                    .execute(TpDenyCmd(false)),
                perm_node("tpdeny"),
            )
            .await;
        context
            .register_command(
                Command::new(&["tpcancel".to_string()], "Cancel your outgoing teleport requests").execute(TpCancelCmd),
                perm_node("tpcancel"),
            )
            .await;

        // Messaging & Info
        context
            .register_command(
                Command::new(&["pm".to_string()], "Send a private message")
                    .then(
                        CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                            .suggest(OnlinePlayerSuggest(true))
                            .then(CommandNode::argument("message", &ArgumentType::String(StringType::Greedy)).execute(PmCmd)),
                    ),
                perm_node("pm"),
            )
            .await;
        context
            .register_command(
                Command::new(&["r".to_string(), "reply".to_string()], "Reply to your last private message")
                    .then(CommandNode::argument("message", &ArgumentType::String(StringType::Greedy)).execute(ReplyCmd)),
                perm_node("reply"),
            )
            .await;
        context
            .register_command(
                Command::new(&["afk".to_string()], "Toggle AFK status").execute(AfkCmd),
                perm_node("afk"),
            )
            .await;
        context
            .register_command(
                Command::new(&["ping".to_string()], "Show latency")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(PingCmd(true)))
                    .execute(PingCmd(false)),
                perm_node("ping"),
            )
            .await;
        context
            .register_command(
                Command::new(&["seen".to_string()], "Check when a player was last online")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(SeenPlayerSuggest).execute(SeenCmd)),
                perm_node("seen"),
            )
            .await;
        context
            .register_command(
                Command::new(&["near".to_string()], "List nearby players")
                    .then(CommandNode::argument("radius", &ArgumentType::Integer((Some(10), Some(2000)))).execute(NearCmd(true)))
                    .execute(NearCmd(false)),
                perm_node("near"),
            )
            .await;
        context
            .register_command(
                Command::new(&["rules".to_string()], "View server rules").execute(RulesCmd),
                perm_node("rules"),
            )
            .await;

        // Player tools
        context
            .register_command(
                Command::new(&["enderchest".to_string(), "ec".to_string()], "Open your ender chest").execute(EnderChestCmd),
                perm_node("enderchest"),
            )
            .await;
        context
            .register_command(
                Command::new(&["trash".to_string(), "disposal".to_string()], "Open a disposal GUI").execute(TrashCmd),
                perm_node("trash"),
            )
            .await;
        context
            .register_command(
                Command::new(&["hat".to_string()], "Wear your held item as a hat").execute(HatCmd),
                perm_node("hat"),
            )
            .await;

        // Extended utilities
        context
            .register_command(
                Command::new(&["heal".to_string()], "Restore health, food, and clear effects")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(HealCmd(true)))
                    .execute(HealCmd(false)),
                perm_node("heal"),
            )
            .await;
        context
            .register_command(
                Command::new(&["feed".to_string()], "Restore food and saturation")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(FeedCmd(true)))
                    .execute(FeedCmd(false)),
                perm_node("feed"),
            )
            .await;
        context
            .register_command(
                Command::new(&["fly".to_string()], "Toggle flight")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(FlyCmd(true)))
                    .execute(FlyCmd(false)),
                perm_node("fly"),
            )
            .await;
        context
            .register_command(
                Command::new(&["god".to_string()], "Toggle invulnerability")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(GodCmd(true)))
                    .execute(GodCmd(false)),
                perm_node("god"),
            )
            .await;
        context
            .register_command(
                Command::new(&["speed".to_string()], "Set walk or fly speed (1-10)")
                    .then(CommandNode::argument("value", &ArgumentType::Integer((Some(1), Some(10)))).execute(SpeedCmd)),
                perm_node("speed"),
            )
            .await;
        context
            .register_command(
                Command::new(&["repair".to_string()], "Repair held item").execute(RepairCmd),
                perm_node("repair"),
            )
            .await;
        context
            .register_command(
                Command::new(&["nick".to_string()], "Change display nickname")
                    .then(CommandNode::argument("nick", &ArgumentType::String(StringType::Greedy)).suggest(StaticSuggest(&["reset"])).execute(NickCmd)),
                perm_node("nick"),
            )
            .await;
        context
            .register_command(
                Command::new(&["gms".to_string()], "Switch to Survival mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(GamemodeShortcutCmd(GameMode::Survival, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Survival, false)),
                perm_node("gamemode.survival"),
            )
            .await;
        context
            .register_command(
                Command::new(&["gmc".to_string()], "Switch to Creative mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(GamemodeShortcutCmd(GameMode::Creative, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Creative, false)),
                perm_node("gamemode.creative"),
            )
            .await;
        context
            .register_command(
                Command::new(&["gma".to_string()], "Switch to Adventure mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(GamemodeShortcutCmd(GameMode::Adventure, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Adventure, false)),
                perm_node("gamemode.adventure"),
            )
            .await;
        context
            .register_command(
                Command::new(&["gmsp".to_string()], "Switch to Spectator mode")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(OnlinePlayerSuggest(false)).execute(GamemodeShortcutCmd(GameMode::Spectator, true)))
                    .execute(GamemodeShortcutCmd(GameMode::Spectator, false)),
                perm_node("gamemode.spectator"),
            )
            .await;

        let rank_cmd = Command::new(&["rank".to_string(), "ranks".to_string()], "Manage ranks, prefixes, permissions, and limits")
            .then(CommandNode::literal("help").execute(RankHelpCmd))
            .then(CommandNode::literal("list").execute(RankListCmd))
            .then(
                CommandNode::literal("info")
                    .then(CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord)).suggest(RankNameSuggest).execute(RankInfoCmd)),
            )
            .then(
                CommandNode::literal("create").then(
                    CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                        .then(CommandNode::argument("prefix", &ArgumentType::String(StringType::Greedy)).execute(RankCreateCmd(true)))
                        .execute(RankCreateCmd(false)),
                ),
            )
            .then(
                CommandNode::literal("delete")
                    .then(CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord)).suggest(RankNameSuggest).execute(RankDeleteCmd)),
            )
            .then(
                CommandNode::literal("default")
                    .then(CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord)).suggest(RankNameSuggest).execute(RankDefaultCmd)),
            )
            .then(
                CommandNode::literal("setprefix").then(
                    CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                        .suggest(RankNameSuggest)
                        .then(CommandNode::argument("prefix", &ArgumentType::String(StringType::Greedy)).suggest(StaticSuggest(&["none", "clear"])).execute(RankSetPrefixCmd)),
                ),
            )
            .then(
                CommandNode::literal("setpriority").then(
                    CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                        .suggest(RankNameSuggest)
                        .then(CommandNode::argument("priority", &ArgumentType::Integer((Some(-1000), Some(10_000)))).execute(RankSetPriorityCmd)),
                ),
            )
            .then(
                CommandNode::literal("set").then(
                    CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                        .suggest(RankNameSuggest)
                        .then(
                            CommandNode::argument("option", &ArgumentType::String(StringType::SingleWord))
                                .suggest(StaticSuggest(&[
                                    "max_homes",
                                    "claim_blocks",
                                    "warmup",
                                    "rtp_cooldown",
                                    "home_cooldown",
                                    "spawn_cooldown",
                                    "warp_cooldown",
                                    "back_cooldown",
                                    "tpa_cooldown",
                                    "heal_cooldown",
                                    "feed_cooldown",
                                ]))
                                .then(
                                    CommandNode::argument("value", &ArgumentType::String(StringType::SingleWord))
                                        .suggest(StaticSuggest(&["default", "0", "3", "5", "10", "15", "30", "60"]))
                                        .execute(RankSetOptionCmd),
                                ),
                        ),
                ),
            )
            .then(
                CommandNode::literal("perm")
                    .then(
                        CommandNode::literal("add").then(
                            CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                                .suggest(RankNameSuggest)
                                .then(CommandNode::argument("node", &ArgumentType::String(StringType::Greedy)).suggest(RankPermNodeSuggest).execute(RankPermMutateCmd(PermAction::Add))),
                        ),
                    )
                    .then(
                        CommandNode::literal("deny").then(
                            CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                                .suggest(RankNameSuggest)
                                .then(CommandNode::argument("node", &ArgumentType::String(StringType::Greedy)).suggest(RankPermNodeSuggest).execute(RankPermMutateCmd(PermAction::Deny))),
                        ),
                    )
                    .then(
                        CommandNode::literal("remove").then(
                            CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord))
                                .suggest(RankNameSuggest)
                                .then(CommandNode::argument("node", &ArgumentType::String(StringType::Greedy)).suggest(RankExistingPermSuggest).execute(RankPermMutateCmd(PermAction::Remove))),
                        ),
                    )
                    .then(
                        CommandNode::literal("list")
                            .then(CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord)).suggest(RankNameSuggest).execute(RankPermListCmd)),
                    ),
            )
            .then(
                CommandNode::literal("user").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(RankUserSuggest)
                        .then(
                            CommandNode::literal("set")
                                .then(CommandNode::argument("rank", &ArgumentType::String(StringType::SingleWord)).suggest(RankNameSuggest).execute(RankUserSetCmd)),
                        )
                        .then(CommandNode::literal("clear").execute(RankUserClearCmd))
                        .then(CommandNode::literal("info").execute(RankUserInfoCmd)),
                ),
            )
            .execute(RankHelpCmd);
        context.register_command(rank_cmd, perm_node("rank")).await;

        // Economy
        context
            .register_command(
                Command::new(&["balance".to_string(), "bal".to_string(), "money".to_string()], "Check balance")
                    .then(CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord)).suggest(EcoAccountSuggest).execute(BalanceCmd(true)))
                    .execute(BalanceCmd(false)),
                perm_node("balance"),
            )
            .await;
        context
            .register_command(
                Command::new(&["pay".to_string()], "Send money to another player")
                    .then(
                        CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                            .suggest(EcoAccountSuggest)
                            .then(
                                CommandNode::argument("amount", &ArgumentType::Long((Some(1), Some(i64::MAX))))
                                    .suggest(StaticSuggest(&["100", "500", "1000", "5000"]))
                                    .execute(PayCmd),
                            ),
                    ),
                perm_node("pay"),
            )
            .await;
        context
            .register_command(
                Command::new(&["baltop".to_string(), "moneytop".to_string()], "Show richest players")
                    .then(CommandNode::argument("page", &ArgumentType::Integer((Some(1), Some(1000)))).execute(BaltopCmd(true)))
                    .execute(BaltopCmd(false)),
                perm_node("baltop"),
            )
            .await;
        let eco_cmd = Command::new(&["eco".to_string(), "economy".to_string()], "Manage player balances")
            .then(
                CommandNode::literal("give").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(1), Some(i64::MAX))))
                                .suggest(StaticSuggest(&["100", "500", "1000", "5000"]))
                                .execute(EcoMutateCmd(EcoAction::Give)),
                        ),
                ),
            )
            .then(
                CommandNode::literal("take").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(1), Some(i64::MAX))))
                                .suggest(StaticSuggest(&["100", "500", "1000", "5000"]))
                                .execute(EcoMutateCmd(EcoAction::Take)),
                        ),
                ),
            )
            .then(
                CommandNode::literal("set").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(0), Some(i64::MAX))))
                                .suggest(StaticSuggest(&["0", "100", "1000", "5000"]))
                                .execute(EcoMutateCmd(EcoAction::Set)),
                        ),
                ),
            )
            .then(
                CommandNode::literal("reset").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .execute(EcoMutateCmd(EcoAction::Reset)),
                ),
            );
        context.register_command(eco_cmd, perm_node("eco")).await;

        let claim_cmd = Command::new(&["claim".to_string(), "claims".to_string()], "Manage golden shovel land claims")
            .then(CommandNode::literal("info").execute(ClaimInfoCmd))
            .then(CommandNode::literal("list").execute(ClaimListCmd))
            .then(
                CommandNode::literal("blocks")
                    .then(
                        CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                            .suggest(EcoAccountSuggest)
                            .execute(ClaimBlocksCmd(true)),
                    )
                    .execute(ClaimBlocksCmd(false)),
            )
            .then(
                CommandNode::literal("trust").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .execute(ClaimTrustCmd(true)),
                ),
            )
            .then(
                CommandNode::literal("untrust").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .execute(ClaimTrustCmd(false)),
                ),
            )
            .then(CommandNode::literal("abandon").execute(ClaimAbandonCmd))
            .then(CommandNode::literal("abandonall").then(CommandNode::literal("confirm").execute(ClaimAbandonAllCmd)))
            .then(CommandNode::literal("cancel").execute(ClaimCancelCmd))
            .then(
                CommandNode::literal("giveblocks").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(1), Some(10_000_000))))
                                .suggest(StaticSuggest(&["100", "500", "1000", "5000"]))
                                .execute(ClaimAdminBlocksCmd(ClaimBlockAction::Give)),
                        ),
                ),
            )
            .then(
                CommandNode::literal("takeblocks").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(1), Some(10_000_000))))
                                .suggest(StaticSuggest(&["100", "500", "1000"]))
                                .execute(ClaimAdminBlocksCmd(ClaimBlockAction::Take)),
                        ),
                ),
            )
            .then(
                CommandNode::literal("setblocks").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("amount", &ArgumentType::Long((Some(0), Some(10_000_000))))
                                .suggest(StaticSuggest(&["0", "1000", "5000", "10000"]))
                                .execute(ClaimAdminBlocksCmd(ClaimBlockAction::Set)),
                        ),
                ),
            )
            .then(CommandNode::literal("delete").execute(ClaimAdminDeleteCmd))
            .then(CommandNode::literal("bypass").execute(ClaimAdminBypassCmd))
            .execute(ClaimInfoCmd);
        context.register_command(claim_cmd, perm_node("claim")).await;

        let kits_cmd = Command::new(&["kits".to_string()], "List available item kits")
            .execute(KitsListCmd);
        context.register_command(kits_cmd, perm_node("kit")).await;
        let kit_cmd = Command::new(&["kit".to_string()], "Claim or manage configured item kits")
            .then(CommandNode::literal("list").execute(KitsListCmd))
            .then(
                CommandNode::literal("give").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("kit", &ArgumentType::String(StringType::SingleWord))
                                .suggest(KitNameSuggest)
                                .execute(KitGiveCmd),
                        ),
                ),
            )
            .then(
                CommandNode::literal("reset").then(
                    CommandNode::argument("player", &ArgumentType::String(StringType::SingleWord))
                        .suggest(EcoAccountSuggest)
                        .then(
                            CommandNode::argument("kit", &ArgumentType::String(StringType::SingleWord))
                                .suggest(KitNameSuggest)
                                .execute(KitResetCmd),
                        ),
                ),
            )
            .then(
                CommandNode::argument("kit", &ArgumentType::String(StringType::SingleWord))
                    .suggest(KitNameSuggest)
                    .execute(KitClaimCmd),
            )
            .execute(KitsListCmd);
        context.register_command(kit_cmd, perm_node("kit")).await;

        // Suite Main Command
        let main_cmd = Command::new(
            &["nxessentials".to_string(), "nxe".to_string(), "ess".to_string()],
            "NXEssentials SMP utilities",
        )
        .then(CommandNode::literal("help").execute(EssHelpCmd))
        .then(CommandNode::literal("version").execute(EssVersionCmd))
        .then(CommandNode::literal("ver").execute(EssVersionCmd))
        .then(CommandNode::literal("reload").execute(EssAdminReloadCmd))
        .execute(EssHelpCmd);
        context.register_command(main_cmd, perm_node("help")).await;

        // Events (Chat and GUI run after NXAuth's High gatekeepers).
        context.register_event_handler::<PlayerJoinEvent, _>(JoinHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerLeaveEvent, _>(LeaveHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerChangedWorldEvent, _>(PlayerChangedWorldHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerDeathEvent, _>(DeathHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerRespawnEvent, _>(RespawnHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerMoveEvent, _>(MoveHandler, EventPriority::Normal, true);
        context.register_event_handler::<EntityDamageEvent, _>(DamageHandler, EventPriority::Lowest, true);
        context.register_event_handler::<PlayerChatEvent, _>(ChatHandler, EventPriority::Low, true);
        context.register_event_handler::<PlayerCommandPreprocessEvent, _>(CommandPreprocessHandler, EventPriority::Normal, true);
        context.register_event_handler::<PlayerPermissionCheckEvent, _>(PermissionCheckHandler, EventPriority::Normal, false);
        context.register_event_handler::<PlayerInteractEvent, _>(ClaimInteractHandler, EventPriority::High, true);
        context.register_event_handler::<PlayerInteractEntityEvent, _>(ClaimInteractEntityHandler, EventPriority::High, true);
        context.register_event_handler::<BlockBreakEvent, _>(ClaimBreakHandler, EventPriority::High, true);
        context.register_event_handler::<BlockPlaceEvent, _>(ClaimPlaceHandler, EventPriority::High, true);
        context.register_event_handler::<SignChangeEvent, _>(ClaimSignChangeHandler, EventPriority::High, true);
        context.register_event_handler::<BlockFromToEvent, _>(ClaimBlockFromToHandler, EventPriority::High, true);
        context.register_event_handler::<BlockBurnEvent, _>(ClaimBlockBurnHandler, EventPriority::High, true);
        context.register_event_handler::<BlockPistonExtendEvent, _>(ClaimPistonExtendHandler, EventPriority::High, true);
        context.register_event_handler::<BlockPistonRetractEvent, _>(ClaimPistonRetractHandler, EventPriority::High, true);
        context.register_event_handler::<InventoryMoveItemEvent, _>(ClaimInventoryMoveItemHandler, EventPriority::High, true);
        context.register_event_handler::<PlayerBucketEmptyEvent, _>(ClaimBucketEmptyHandler, EventPriority::High, true);
        context.register_event_handler::<PlayerBucketFillEvent, _>(ClaimBucketFillHandler, EventPriority::High, true);
        context.register_event_handler::<EntityExplodeEvent, _>(ClaimEntityExplodeHandler, EventPriority::High, true);
        context.register_event_handler::<BlockExplodeEvent, _>(ClaimBlockExplodeHandler, EventPriority::High, true);
        context.register_event_handler::<EntityDamageByEntityEvent, _>(ClaimPvpHandler, EventPriority::High, true);
        context.register_event_handler::<InventoryClickEvent, _>(EssGuiClickHandler, EventPriority::Normal, true);
        context.register_event_handler::<InventoryCloseEvent, _>(EssGuiCloseHandler, EventPriority::Normal, false);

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
        persist_warps();
        persist_spawn();
        persist_hub();
        flush_dirty(true);
        Ok(())
    }
}

register_plugin!(NxEssentialsPlugin);
