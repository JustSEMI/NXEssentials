# NXEssentials

Plugin perintah essential SMP untuk **Pumpkin `0.3.0+`** (membutuhkan `NXCore`).

## Fitur
- **Home**: `/sethome [nama]`, `/home [nama]`, `/delhome <nama>`, `/homes`
- **Spawn & Warp**: `/spawn`, `/setspawn`, `/warp <nama>`, `/warps`, `/setwarp <nama>`, `/delwarp <nama>`
- **RTP Aman**: `/rtp` dengan load chunk otomatis, patuh world border, filter biome laut/sungai, dan cek blok bahaya (lava, magma, kaktus, dll.)
- **TPA**: `/tpa`, `/tpahere`, `/tpaccept [player]`, `/tpdeny [player]`, `/tpcancel`
- **Back**: `/back` (kembali ke lokasi teleport atau kematian terakhir)
- **Pesan & Info**: `/pm`, `/r` (`/reply`), `/afk`, `/ping`, `/seen`, `/near`, `/rules`
- **Utilitas Player**: `/ec` (`/enderchest`), `/trash` (`/disposal`), `/hat`
- **Utilitas Staff** (`nxessentials:utility`): `/heal`, `/feed`, `/fly`, `/god`, `/speed <1-10>`, `/repair`, `/nick <nama|reset>`, `/gms`, `/gmc`, `/gma`, `/gmsp`

## Permission
- `nxessentials:use` (Allow): perintah player dasar
- `nxessentials:homes.vip` (OP 2): batas home lebih besar (`vip_max_homes`)
- `nxessentials:bypass` (OP 2): lewati warmup dan cooldown teleport
- `nxessentials:utility` (OP 2): perintah utilitas staff
- `nxessentials:admin` (OP 2): `/setspawn`, `/setwarp`, `/delwarp`, `/nxessentials admin reload`, dan target player lain

## Build
```bash
cargo build --release --target wasm32-wasip3
```
