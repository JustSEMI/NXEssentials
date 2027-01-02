use std::collections::HashMap;
use std::sync::Arc;

use pumpkin_plugin_api::{
    Inventory, ItemStack, ItemStackExt, Screen,
    common::RgbColor,
    gui::Gui,
    text::TextComponent,
};

use crate::claims::Claim;
use crate::config::{EssentialsConfig, Lang, tr};
use crate::kits::KitDef;
use crate::menu::MenuAction;
use crate::store::{Location, format_duration};
use crate::{COLOR_ACCENT, COLOR_CREAM, COLOR_DONE, COLOR_INFO, COLOR_MUTED, COLOR_WARN, COLOR_WHITE, parse_styled_segments};

pub const GUI_PAGE_SIZE: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiPageKind {
    Kits,
    Warps,
    Homes,
    Claims,
    Baltop,
}

#[derive(Debug, Clone)]
pub enum GuiAction {
    ClaimKit(String),
    TeleportWarp(String),
    TeleportHome(String),
    InspectClaim(u64),
    OpenPage(GuiPageKind, usize),
    RunCommand {
        cmd: String,
        close_on_click: bool,
    },
    Close,
}

#[derive(Clone)]
pub struct OpenMenu {
    pub screen: Screen,
    pub total_slots: usize,
    pub gui_gen: u64,
    pub core_gen: u64,
    pub inv: Option<Arc<Inventory>>,
    pub actions: HashMap<i16, GuiAction>,
}

pub struct BuiltGui {
    pub gui: Gui,
    pub inv: Arc<Inventory>,
    pub slots: Vec<Option<ItemStack>>,
    pub menu: OpenMenu,
}

fn plain(text: &str, color: RgbColor) -> TextComponent {
    TextComponent::text(text).color_rgb(color).bold(false).italic(false)
}

fn fmt_coord(val: f64) -> String {
    if !val.is_finite() {
        return "0".to_string();
    }
    let rounded = val.round();
    if rounded == 0.0 {
        "0".to_string()
    } else {
        format!("{rounded:.0}")
    }
}

fn screen_for_count(_count: usize) -> (Screen, usize) {
    // Use a uniform 54-slot double chest across all NXEssentials GUIs.
    (Screen::Generic9x6, 54)
}

fn content_slots(total_slots: usize) -> Vec<usize> {
    let rows = total_slots / 9;
    let mut out = Vec::new();
    for r in 1..rows.saturating_sub(1) {
        for c in 1..=7 {
            out.push(r * 9 + c);
        }
    }
    out
}

async fn make_item(
    key: &str,
    count: u8,
    name: TextComponent,
    lore: Vec<TextComponent>,
    glint: bool,
) -> ItemStack {
    let normalized = {
        let lower = key.trim().to_ascii_lowercase();
        if lower.is_empty() {
            "minecraft:paper".to_string()
        } else if lower.contains(':') {
            lower
        } else {
            format!("minecraft:{lower}")
        }
    };
    let item = ItemStack::of(&normalized, count.clamp(1, 64));
    item.set_custom_name(Some(name)).await;
    if !lore.is_empty() {
        item.set_lore(lore).await;
    }
    if glint {
        item.set_enchantment_glint_override(Some(true)).await;
    }
    item
}

async fn build_frame(
    total_slots: usize,
    cfg: &EssentialsConfig,
) -> (Vec<Option<ItemStack>>, usize) {
    let mut slots: Vec<Option<ItemStack>> = (0..total_slots).map(|_| None).collect();
    let rows = total_slots / 9;
    let last_row = rows.saturating_sub(1);
    let border_tpl = make_item(&cfg.gui_border_item, 1, plain(" ", COLOR_MUTED), Vec::new(), false).await;
    let accent_tpl = make_item(&cfg.gui_accent_item, 1, plain(" ", COLOR_MUTED), Vec::new(), false).await;
    for r in 0..rows {
        for c in 0..9 {
            let is_border = r == 0 || r == last_row || c == 0 || c == 8;
            if !is_border {
                continue;
            }
            let is_corner = (r == 0 || r == last_row) && (c == 0 || c == 8);
            let item = if is_corner {
                accent_tpl.clone().await
            } else {
                border_tpl.clone().await
            };
            slots[r * 9 + c] = Some(item);
        }
    }
    let close_slot = last_row * 9 + 4;
    slots[close_slot] = Some(
        make_item(
            "minecraft:barrier",
            1,
            plain(tr(cfg.lang, "Close", "Tutup"), COLOR_WARN),
            vec![plain(tr(cfg.lang, "Click or press Esc.", "Klik atau tekan Esc."), COLOR_MUTED)],
            false,
        )
        .await,
    );
    (slots, close_slot)
}

async fn add_nav_arrows(
    slots: &mut [Option<ItemStack>],
    actions: &mut HashMap<i16, GuiAction>,
    total_slots: usize,
    kind: GuiPageKind,
    page: usize,
    total_pages: usize,
    lang: Lang,
) {
    if total_pages <= 1 {
        return;
    }
    let last_row = (total_slots / 9).saturating_sub(1);
    if page > 1 {
        let prev_slot = last_row * 9 + 3;
        slots[prev_slot] = Some(
            make_item(
                "minecraft:arrow",
                1,
                plain(tr(lang, "Previous Page", "Halaman Sebelumnya"), COLOR_ACCENT),
                vec![plain(&format!("{}/{}", page - 1, total_pages), COLOR_MUTED)],
                false,
            )
            .await,
        );
        actions.insert(prev_slot as i16, GuiAction::OpenPage(kind, page - 1));
    }
    if page < total_pages {
        let next_slot = last_row * 9 + 5;
        slots[next_slot] = Some(
            make_item(
                "minecraft:arrow",
                1,
                plain(tr(lang, "Next Page", "Halaman Berikutnya"), COLOR_ACCENT),
                vec![plain(&format!("{}/{}", page + 1, total_pages), COLOR_MUTED)],
                false,
            )
            .await,
        );
        actions.insert(next_slot as i16, GuiAction::OpenPage(kind, page + 1));
    }
}

fn title_component(raw: &str) -> TextComponent {
    parse_styled_segments(raw, true, COLOR_CREAM).0
}

async fn finalize_gui(
    title_raw: &str,
    screen: Screen,
    total_slots: usize,
    slots: Vec<Option<ItemStack>>,
    actions: HashMap<i16, GuiAction>,
) -> BuiltGui {
    let gui = Gui::new(screen, title_component(title_raw));
    gui.set_allow_grab_items(false).await;
    gui.set_allow_put_items(false).await;
    let inv = Arc::new(gui.get_inventory().await);
    BuiltGui {
        gui,
        inv: Arc::clone(&inv),
        slots,
        menu: OpenMenu {
            screen,
            total_slots,
            gui_gen: 0,
            core_gen: 0,
            inv: Some(inv),
            actions,
        },
    }
}

pub struct KitGuiEntry {
    pub def: KitDef,
    pub cooldown_secs: Option<u64>,
}

pub async fn build_kits_gui(
    entries: &[KitGuiEntry],
    page: usize,
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let total_pages = entries.len().div_ceil(GUI_PAGE_SIZE).max(1);
    let cur = page.clamp(1, total_pages);
    let start = cur.saturating_sub(1).saturating_mul(GUI_PAGE_SIZE);
    let slice = &entries[start.min(entries.len())..(start + GUI_PAGE_SIZE).min(entries.len())];
    let (screen, total) = if total_pages > 1 {
        (Screen::Generic9x6, 54)
    } else {
        screen_for_count(slice.len())
    };
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    for (idx, slot) in content_slots(total).into_iter().enumerate() {
        let Some(entry) = slice.get(idx) else { break };
        let (status_text, status_color, ready) = match entry.cooldown_secs {
            None => (tr(cfg.lang, "Ready", "Siap").to_string(), COLOR_DONE, true),
            Some(u64::MAX) => (tr(cfg.lang, "Claimed", "Sudah diambil").to_string(), COLOR_MUTED, false),
            Some(secs) => (format_duration(secs), COLOR_WARN, false),
        };
        let mut lore = Vec::new();
        if !entry.def.description.trim().is_empty() {
            lore.push(plain(&entry.def.description, COLOR_CREAM));
        }
        lore.push(
            plain(tr(cfg.lang, "Status: ", "Status: "), COLOR_MUTED)
                .add_child(plain(&status_text, status_color)),
        );
        lore.push(plain(tr(cfg.lang, "Items:", "Isi kit:"), COLOR_INFO));
        for it in entry.def.items.iter().take(6) {
            let short = it.item.strip_prefix("minecraft:").unwrap_or(&it.item);
            lore.push(plain(&format!("  • {}x {short}", it.count), COLOR_CREAM));
        }
        if ready {
            lore.push(plain(tr(cfg.lang, "Click to claim.", "Klik untuk mengambil."), COLOR_ACCENT));
        }
        slots[slot] = Some(
            make_item(
                entry.def.effective_icon(),
                1,
                plain(&entry.def.name, if ready { COLOR_WHITE } else { COLOR_MUTED }),
                lore,
                ready,
            )
            .await,
        );
        actions.insert(slot as i16, GuiAction::ClaimKit(entry.def.name.clone()));
    }
    add_nav_arrows(&mut slots, &mut actions, total, GuiPageKind::Kits, cur, total_pages, cfg.lang).await;
    finalize_gui(&cfg.kits_gui_title, screen, total, slots, actions).await
}

pub async fn build_warps_gui(
    warps: &[(String, Location)],
    page: usize,
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let total_pages = warps.len().div_ceil(GUI_PAGE_SIZE).max(1);
    let cur = page.clamp(1, total_pages);
    let start = cur.saturating_sub(1).saturating_mul(GUI_PAGE_SIZE);
    let slice = &warps[start.min(warps.len())..(start + GUI_PAGE_SIZE).min(warps.len())];
    let (screen, total) = if total_pages > 1 {
        (Screen::Generic9x6, 54)
    } else {
        screen_for_count(slice.len())
    };
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    for (idx, slot) in content_slots(total).into_iter().enumerate() {
        let Some((name, loc)) = slice.get(idx) else { break };
        let lore = vec![
            plain(&format!("{}: {}", tr(cfg.lang, "World", "World"), loc.world), COLOR_MUTED),
            plain(
                &format!(
                    "{}: {}, {}, {}",
                    tr(cfg.lang, "Coords", "Koordinat"),
                    fmt_coord(loc.x),
                    fmt_coord(loc.y),
                    fmt_coord(loc.z)
                ),
                COLOR_INFO,
            ),
            plain(tr(cfg.lang, "Click to teleport.", "Klik untuk teleport."), COLOR_ACCENT),
        ];
        slots[slot] = Some(
            make_item("minecraft:ender_pearl", 1, plain(name, COLOR_WHITE), lore, false).await,
        );
        actions.insert(slot as i16, GuiAction::TeleportWarp(name.clone()));
    }
    add_nav_arrows(&mut slots, &mut actions, total, GuiPageKind::Warps, cur, total_pages, cfg.lang).await;
    finalize_gui(&cfg.warps_gui_title, screen, total, slots, actions).await
}

pub async fn build_homes_gui(
    homes: &[(String, Location)],
    page: usize,
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let total_pages = homes.len().div_ceil(GUI_PAGE_SIZE).max(1);
    let cur = page.clamp(1, total_pages);
    let start = cur.saturating_sub(1).saturating_mul(GUI_PAGE_SIZE);
    let slice = &homes[start.min(homes.len())..(start + GUI_PAGE_SIZE).min(homes.len())];
    let (screen, total) = if total_pages > 1 {
        (Screen::Generic9x6, 54)
    } else {
        screen_for_count(slice.len())
    };
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    for (idx, slot) in content_slots(total).into_iter().enumerate() {
        let Some((name, loc)) = slice.get(idx) else { break };
        let lore = vec![
            plain(&format!("{}: {}", tr(cfg.lang, "World", "World"), loc.world), COLOR_MUTED),
            plain(
                &format!(
                    "{}: {}, {}, {}",
                    tr(cfg.lang, "Coords", "Koordinat"),
                    fmt_coord(loc.x),
                    fmt_coord(loc.y),
                    fmt_coord(loc.z)
                ),
                COLOR_INFO,
            ),
            plain(tr(cfg.lang, "Click to teleport.", "Klik untuk teleport."), COLOR_ACCENT),
        ];
        slots[slot] = Some(
            make_item("minecraft:red_bed", 1, plain(name, COLOR_WHITE), lore, false).await,
        );
        actions.insert(slot as i16, GuiAction::TeleportHome(name.clone()));
    }
    add_nav_arrows(&mut slots, &mut actions, total, GuiPageKind::Homes, cur, total_pages, cfg.lang).await;
    finalize_gui(&cfg.homes_gui_title, screen, total, slots, actions).await
}

pub async fn build_claims_gui(
    claims: &[Claim],
    used: u64,
    remaining: u64,
    page: usize,
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let total_pages = claims.len().div_ceil(GUI_PAGE_SIZE).max(1);
    let cur = page.clamp(1, total_pages);
    let start = cur.saturating_sub(1).saturating_mul(GUI_PAGE_SIZE);
    let slice = &claims[start.min(claims.len())..(start + GUI_PAGE_SIZE).min(claims.len())];
    let (screen, total) = if total_pages > 1 {
        (Screen::Generic9x6, 54)
    } else {
        screen_for_count(slice.len().max(1))
    };
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    slots[4] = Some(
        make_item(
            "minecraft:amethyst_shard",
            1,
            plain(tr(cfg.lang, "Claim Summary", "Ringkasan Klaim"), COLOR_ACCENT),
            vec![
                plain(
                    &format!("{}: {}", tr(cfg.lang, "Claims", "Jumlah klaim"), claims.len()),
                    COLOR_CREAM,
                ),
                plain(
                    &format!("{}: {used}", tr(cfg.lang, "Used blocks", "Blok terpakai")),
                    COLOR_MUTED,
                ),
                plain(
                    &format!("{}: {remaining}", tr(cfg.lang, "Remaining blocks", "Sisa blok")),
                    COLOR_DONE,
                ),
            ],
            false,
        )
        .await,
    );

    let claim_icon = if cfg.claim_item.trim().is_empty() {
        "minecraft:golden_shovel"
    } else {
        cfg.claim_item.as_str()
    };
    for (idx, slot) in content_slots(total).into_iter().enumerate() {
        let Some(c) = slice.get(idx) else { break };
        let trusted = if c.trusted.is_empty() {
            "-".to_string()
        } else {
            c.trusted.join(", ")
        };
        let lore = vec![
            plain(&format!("World: {}", c.world), COLOR_MUTED),
            plain(&format!("({}, {}) -> ({}, {})", c.min_x, c.min_z, c.max_x, c.max_z), COLOR_INFO),
            plain(&format!("{}: {} blocks", tr(cfg.lang, "Size", "Luas"), c.area()), COLOR_DONE),
            plain(&format!("{}: {trusted}", tr(cfg.lang, "Trusted", "Dipercaya")), COLOR_CREAM),
            plain(tr(cfg.lang, "Click to show info & markers.", "Klik untuk info & penanda."), COLOR_ACCENT),
        ];
        slots[slot] = Some(
            make_item(
                claim_icon,
                1,
                plain(&format!("Claim #{}", c.id), COLOR_WHITE),
                lore,
                false,
            )
            .await,
        );
        actions.insert(slot as i16, GuiAction::InspectClaim(c.id));
    }
    add_nav_arrows(&mut slots, &mut actions, total, GuiPageKind::Claims, cur, total_pages, cfg.lang).await;
    finalize_gui(&cfg.claims_gui_title, screen, total, slots, actions).await
}

pub async fn build_baltop_gui(
    rows: &[(String, i64)],
    page: usize,
    per_page: usize,
    total_pages: usize,
    total_sum: i64,
    symbol: &str,
    fmt_money: fn(i64, &str) -> String,
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let (screen, total) = screen_for_count(rows.len().max(1));
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    slots[4] = Some(
        make_item(
            "minecraft:emerald",
            1,
            plain(
                &match cfg.lang {
                    Lang::En => format!("Economy (Page {page}/{total_pages})"),
                    Lang::Id => format!("Ekonomi (Hal {page}/{total_pages})"),
                },
                COLOR_ACCENT,
            ),
            vec![plain(
                &format!(
                    "{}: {}",
                    tr(cfg.lang, "Server total", "Total server"),
                    fmt_money(total_sum, symbol)
                ),
                COLOR_DONE,
            )],
            false,
        )
        .await,
    );

    let start_rank = page.saturating_sub(1).saturating_mul(per_page.max(1));
    for (idx, slot) in content_slots(total).into_iter().enumerate() {
        let Some((name, bal)) = rows.get(idx) else { break };
        let rank_num = start_rank + idx + 1;
        let icon = match rank_num {
            1 => "minecraft:nether_star",
            2 => "minecraft:diamond",
            3 => "minecraft:gold_ingot",
            _ => "minecraft:iron_ingot",
        };
        slots[slot] = Some(
            make_item(
                icon,
                1,
                plain(&format!("#{rank_num} {name}"), COLOR_WHITE),
                vec![plain(&fmt_money(*bal, symbol), COLOR_DONE)],
                rank_num == 1,
            )
            .await,
        );
    }
    add_nav_arrows(&mut slots, &mut actions, total, GuiPageKind::Baltop, page, total_pages, cfg.lang).await;
    finalize_gui(&cfg.baltop_gui_title, screen, total, slots, actions).await
}

pub struct RenderedMenuButton {
    pub slot: usize,
    pub icon: String,
    pub name: String,
    pub lore: Vec<String>,
    pub glint: bool,
    pub action: MenuAction,
    pub close_on_click: bool,
}

pub async fn build_server_menu_gui(
    title_raw: &str,
    buttons: &[RenderedMenuButton],
    cfg: &EssentialsConfig,
) -> BuiltGui {
    let (screen, total) = (Screen::Generic9x6, 54);
    let (mut slots, close_slot) = build_frame(total, cfg).await;
    let mut actions = HashMap::new();
    actions.insert(close_slot as i16, GuiAction::Close);

    for btn in buttons {
        if btn.slot >= total || btn.slot == close_slot {
            continue;
        }
        let name = parse_styled_segments(&btn.name, true, COLOR_WHITE).0;
        let lore: Vec<TextComponent> = btn
            .lore
            .iter()
            .map(|l| parse_styled_segments(l, true, COLOR_CREAM).0)
            .collect();
        slots[btn.slot] = Some(make_item(&btn.icon, 1, name, lore, btn.glint).await);
        let mapped = match &btn.action {
            MenuAction::Command(cmd) => Some(GuiAction::RunCommand {
                cmd: cmd.clone(),
                close_on_click: btn.close_on_click,
            }),
            MenuAction::OpenKits => Some(GuiAction::OpenPage(GuiPageKind::Kits, 1)),
            MenuAction::OpenWarps => Some(GuiAction::OpenPage(GuiPageKind::Warps, 1)),
            MenuAction::OpenHomes => Some(GuiAction::OpenPage(GuiPageKind::Homes, 1)),
            MenuAction::OpenClaims => Some(GuiAction::OpenPage(GuiPageKind::Claims, 1)),
            MenuAction::OpenBaltop => Some(GuiAction::OpenPage(GuiPageKind::Baltop, 1)),
            MenuAction::Close => Some(GuiAction::Close),
            MenuAction::None => None,
        };
        if let Some(act) = mapped {
            actions.insert(btn.slot as i16, act);
        }
    }

    finalize_gui(title_raw, screen, total, slots, actions).await
}
