# NXEssentials

Essential SMP commands for **Pumpkin `0.3.0+`** (requires `NXCore`).

## Features
- **Homes**: `/sethome [name]`, `/home [name]`, `/delhome <name>`, `/homes`
- **Spawn & Warps**: `/spawn`, `/setspawn`, `/warp <name>`, `/warps`, `/setwarp <name>`, `/delwarp <name>`
- **Safe RTP**: `/rtp` with chunk loading, world border clamping, biome avoidance, and liquid/hazard filtering
- **TPA**: `/tpa`, `/tpahere`, `/tpaccept [player]`, `/tpdeny [player]`, `/tpcancel`
- **Back**: `/back` (previous teleport or death location)
- **Messaging & Info**: `/pm`, `/r` (`/reply`), `/afk`, `/ping`, `/seen`, `/near`, `/rules`
- **Utilities**: `/ec` (`/enderchest`), `/trash` (`/disposal`), `/hat`
- **Staff Utilities** (`nxessentials:utility`): `/heal`, `/feed`, `/fly`, `/god`, `/speed <1-10>`, `/repair`, `/nick <name|reset>`, `/gms`, `/gmc`, `/gma`, `/gmsp`

## Permissions
- `nxessentials:use` (Allow): core player commands
- `nxessentials:homes.vip` (OP 2): expanded home limit (`vip_max_homes`)
- `nxessentials:bypass` (OP 2): skip teleport warmups and cooldowns
- `nxessentials:utility` (OP 2): staff utility commands
- `nxessentials:admin` (OP 2): `/setspawn`, `/setwarp`, `/delwarp`, `/nxessentials admin reload`, and targeting other players

## Build
```bash
cargo build --release --target wasm32-wasip3
```
