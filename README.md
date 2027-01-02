# NXEssentials

English | [Bahasa Indonesia](README.id.md)

Essential SMP commands for **Pumpkin `0.3.1+`** (requires `NXCore`).

## Features
- **Homes**: `/sethome [name]`, `/home [name]`, `/delhome <name>`, `/homes`
- **Server Menu & Double Chest GUIs**: `/menu` (`/nxmenu`, configured in `menu.toml`). Defaults to `style = "dialog"` (native Java multi-action buttons with item profile card, divider, `columns`, `button_width`, `top_padding`, and Bedrock `SimpleForm`), with optional `"chest"` fallback and join item (`join_item_enabled`). Uniform 54-slot double chest GUIs for `/kits`, `/warps`, `/homes`, `/claims`, and `/baltop`.
- **Spawn, Hub & Warps**: `/spawn`, `/setspawn`, `/hub` (`/lobby`, separate `hub_cooldown_secs`), `/sethub` (`/setlobby`), `/warp <name>`, `/warps`, `/setwarp <name>` (`/warpset <name>`), `/delwarp <name>`
- **Safe RTP**: `/rtp` with 3-phase chunk selection (`prefer_loaded_chunks`, optional `loaded_chunks_only`), flat surrounding check (`flat_radius`, `flat_max_delta`), overhang/heightmap guard, world border clamping, biome avoidance, and liquid/hazard filtering
- **Teleport Animation & Cancel**: rotating magic circle under the player during `/rtp` and `/tpa` warmups (configurable colors, radius, bypass duration), departure and expanding arrival ripples, and cancel-on-move/damage for all active countdowns
- **TPA**: `/tpa`, `/tpahere`, `/tpaccept [player]`, `/tpdeny [player]`, `/tpcancel`
- **Back**: `/back` (previous teleport or death location)
- **Messaging & Info**: `/pm`, `/r` (`/reply`), `/afk`, `/ping`, `/seen`, `/near`, `/rules`
- **Tools**: `/ec` (`/enderchest`), `/trash` (`/disposal`), `/hat`
- **Land Claims** (`[claims]` in `config.toml`, stored in `claims.tsv` and `claim_blocks.tsv`): golden shovel claiming, stick inspection, temporary client-side corner/edge markers, protection events, `/claim` GUI and management subcommands
- **Kits** (`kits.toml` and `kit_cooldowns.tsv`): `/kit`, `/kits` GUI, per-kit cooldowns/once/permissions, admin give/reset
- **Economy** (`[economy]` in `config.toml`, stored in `balances.tsv`): `/balance [player]` (`/bal`, `/money`), `/pay <player> <amount>`, `/baltop [page]` (`/moneytop`), `/eco give|take|set|reset <player> [amount]`
- **Ranks** (`nxessentials:command.rank`, stored in `ranks.toml` and `player_ranks.tsv`): `/rank` manages prefixes shown before player names in chat and tablist (supports `&`, `&#RRGGBB`, `<gradient:#A:#B>`, and `<rainbow>`), wildcard allow/deny permissions (evaluated via `PlayerPermissionCheckEvent`), and per-rank overrides (`max_homes`, `warmup`, `rtp_cooldown`, `home_cooldown`, `spawn_cooldown`, `warp_cooldown`, `back_cooldown`, `tpa_cooldown`, `heal_cooldown`, `feed_cooldown`)
- **Additional utilities** (individual permissions): `/heal`, `/feed`, `/fly`, `/god`, `/speed <1-10>`, `/repair`, `/nick <name|reset>`, `/gms`, `/gmc`, `/gma`, `/gmsp`

## Ranks
- `/rank list` | `/rank info <rank>` | `/rank create <rank> [prefix]` | `/rank delete <rank>`
- `/rank setprefix <rank> <prefix|none>` | `/rank setpriority <rank> <num>` | `/rank default <rank>`
- `/rank set <rank> <option> <value|default>`
- `/rank perm add|deny|remove <rank> <node>` | `/rank perm list <rank>`
- `/rank user <player> set <rank>` | `/rank user <player> clear` | `/rank user <player> info`

## Permissions
Every command registers its own `nxessentials:command.<node>` permission (for example `nxessentials:command.balance`, `nxessentials:command.balance.others`, `nxessentials:command.fly`), while non-command perks stay at `nxessentials:bypass`, `nxessentials:homes.vip`, `nxessentials:warp.<name>`, and parent `nxessentials:admin`. Defaults are configured under `[permissions]` in `config.toml` using the short key names (`"allow"`, `"deny"`, or `"op:0"`..`"op:4"`). Changes to `[permissions]` apply after a server restart.

- Player commands (default `"allow"`): `sethome`, `home`, `delhome`, `homes`, `spawn`, `hub`, `menu`, `warp`, `warps`, `rtp`, `back`, `tpa`, `tpahere`, `tpaccept`, `tpdeny`, `tpcancel`, `balance`, `balance.others`, `pay`, `baltop`, `claim`, `kit`, `pm`, `reply`, `afk`, `ping`, `ping.others`, `seen`, `near`, `rules`, `enderchest`, `trash`, `hat`
- Utility commands (default `"op:2"`): `heal`, `heal.others`, `feed`, `feed.others`, `fly`, `fly.others`, `god`, `god.others`, `speed`, `repair`, `nick`, `gamemode.survival`, `gamemode.creative`, `gamemode.adventure`, `gamemode.spectator`, `gamemode.others`
- Server and limit nodes (default `"op:2"`): `help`, `eco`, `claim.blocks.others`, `claim.admin`, `kit.admin`, `homes.vip`, `bypass`, `rank`, `setspawn`, `sethub`, `setwarp`, `delwarp`, `reload`, `admin`

Note: `.others` nodes require the base command node too (for example, `heal.others` requires `heal`). Setting a node to `"deny"` or an OP level above `admin` excludes it from `nxessentials:admin` children.

## Build
```bash
cargo build --release --target wasm32-wasip3
```
