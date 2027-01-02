# NXEssentials

[English](README.md) | Bahasa Indonesia

Plugin perintah essential SMP untuk **Pumpkin `0.3.1+`** (membutuhkan `NXCore`).

## Fitur
- **Home**: `/sethome [nama]`, `/home [nama]`, `/delhome <nama>`, `/homes`
- **Menu Server & GUI Double Chest**: `/menu` (`/nxmenu`, diatur di `menu.toml`). Default `style = "dialog"` (tombol native Java multi-action dengan kartu profil item, divider solid, `columns`, `button_width`, `top_padding`, dan `SimpleForm` di Bedrock), lengkap dengan fallback `"chest"` dan opsi item join (`join_item_enabled`). GUI double chest 54 slot yang seragam untuk `/kits`, `/warps`, `/homes`, `/claims`, dan `/baltop`.
- **Spawn, Hub & Warp**: `/spawn`, `/setspawn`, `/hub` (`/lobby`, cooldown terpisah `hub_cooldown_secs`), `/sethub` (`/setlobby`), `/warp <nama>`, `/warps`, `/setwarp <nama>` (`/warpset <nama>`), `/delwarp <nama>`
- **RTP Aman**: `/rtp` dengan pencarian chunk 3 fase (`prefer_loaded_chunks`, opsi `loaded_chunks_only`), cek area sekitar datar (`flat_radius`, `flat_max_delta`), proteksi overhang/heightmap, patuh world border, filter biome laut/sungai, dan cek blok bahaya
- **Animasi Teleport & Batal**: magic circle berputar di bawah player saat warmup `/rtp` dan `/tpa` (warna, radius, dan durasi bypass bisa diatur), partikel departure dan ripple arrival, serta batal saat bergerak/terkena damage untuk semua countdown aktif
- **TPA**: `/tpa`, `/tpahere`, `/tpaccept [player]`, `/tpdeny [player]`, `/tpcancel`
- **Back**: `/back` (kembali ke lokasi teleport atau kematian terakhir)
- **Pesan & Info**: `/pm`, `/r` (`/reply`), `/afk`, `/ping`, `/seen`, `/near`, `/rules`
- **Alat player**: `/ec` (`/enderchest`), `/trash` (`/disposal`), `/hat`
- **Klaim Lahan** (`[claims]` di `config.toml`, disimpan di `claims.tsv` dan `claim_blocks.tsv`): klaim pakai golden shovel, inspeksi pakai stick, penanda sudut/tepi sementara di sisi client, proteksi event, serta GUI & subcommand `/claim`
- **Kit** (`kits.toml` dan `kit_cooldowns.tsv`): `/kit`, GUI `/kits`, cooldown/once/permission per kit, serta give/reset admin
- **Ekonomi** (`[economy]` di `config.toml`, disimpan di `balances.tsv`): `/balance [player]` (`/bal`, `/money`), `/pay <player> <jumlah>`, `/baltop [hal]` (`/moneytop`), `/eco give|take|set|reset <player> [jumlah]`
- **Rank** (`nxessentials:command.rank`, disimpan di `ranks.toml` dan `player_ranks.tsv`): `/rank` mengatur prefix di sebelah kiri nama player pada chat dan tablist (mendukung `&`, `&#RRGGBB`, `<gradient:#A:#B>`, dan `<rainbow>`), permission allow/deny dengan wildcard (lewat `PlayerPermissionCheckEvent`), dan batas per rank (`max_homes`, `warmup`, `rtp_cooldown`, `home_cooldown`, `spawn_cooldown`, `warp_cooldown`, `back_cooldown`, `tpa_cooldown`, `heal_cooldown`, `feed_cooldown`)
- **Utilitas tambahan** (permission terpisah per command): `/heal`, `/feed`, `/fly`, `/god`, `/speed <1-10>`, `/repair`, `/nick <nama|reset>`, `/gms`, `/gmc`, `/gma`, `/gmsp`

## Rank
- `/rank list` | `/rank info <rank>` | `/rank create <rank> [prefix]` | `/rank delete <rank>`
- `/rank setprefix <rank> <prefix|none>` | `/rank setpriority <rank> <angka>` | `/rank default <rank>`
- `/rank set <rank> <opsi> <nilai|default>`
- `/rank perm add|deny|remove <rank> <node>` | `/rank perm list <rank>`
- `/rank user <player> set <rank>` | `/rank user <player> clear` | `/rank user <player> info`

## Permission
Setiap command mendaftarkan node `nxessentials:command.<node>` sendiri (misalnya `nxessentials:command.balance`, `nxessentials:command.balance.others`, `nxessentials:command.fly`), sedangkan perk non-command tetap di `nxessentials:bypass`, `nxessentials:homes.vip`, `nxessentials:warp.<name>`, dan parent `nxessentials:admin`. Default akses diatur lewat `[permissions]` di `config.toml` dengan key singkat (`"allow"`, `"deny"`, atau `"op:0"`..`"op:4"`). Perubahan pada `[permissions]` aktif setelah server direstart.

- Command player (default `"allow"`): `sethome`, `home`, `delhome`, `homes`, `spawn`, `hub`, `menu`, `warp`, `warps`, `rtp`, `back`, `tpa`, `tpahere`, `tpaccept`, `tpdeny`, `tpcancel`, `balance`, `balance.others`, `pay`, `baltop`, `claim`, `kit`, `pm`, `reply`, `afk`, `ping`, `ping.others`, `seen`, `near`, `rules`, `enderchest`, `trash`, `hat`
- Command utilitas (default `"op:2"`): `heal`, `heal.others`, `feed`, `feed.others`, `fly`, `fly.others`, `god`, `god.others`, `speed`, `repair`, `nick`, `gamemode.survival`, `gamemode.creative`, `gamemode.adventure`, `gamemode.spectator`, `gamemode.others`
- Node server dan batas (default `"op:2"`): `help`, `eco`, `claim.blocks.others`, `claim.admin`, `kit.admin`, `homes.vip`, `bypass`, `rank`, `setspawn`, `sethub`, `setwarp`, `delwarp`, `reload`, `admin`

Catatan: node `.others` juga membutuhkan node command dasarnya (misalnya `heal.others` membutuhkan `heal`). Node yang diisi `"deny"` atau level OP lebih tinggi dari `admin` tidak ikut diwarisi `nxessentials:admin`.

## Build
```bash
cargo build --release --target wasm32-wasip3
```
