# Changelog

## 0.2.0 - 2026-12-25
- Made chat `prefix` configurable in `config.toml` (default `"[Ess]"`, removing hardcoded `"[NX]"`).
- Switched releases from build-number tags (`vX.Y.Z-build.N`) to semantic version tags (`vX.Y.Z`).

## v0.1.0 (build 2)
- Upgraded all chat, actionbar, and title notifications to match the NX Suite visual style (`[NX]` prefix badge, status glyphs `✔`/`✖`/`✦`/`»`, bold highlighted names/coords, divider frames).
- Added warmup countdown progress pips (`▪`/`▫`) in the actionbar with ascending tick audio feedback.
- Added arrival and cancellation title/subtitle feedback for teleports (`/home`, `/spawn`, `/warp`, `/rtp`, `/back`, `/tpa`).
- Redesigned `/tpa` & `/tpahere` prompt card with highlighted `[✔ /tpaccept]` / `[✖ /tpdeny]` hints and actionbar ping.
- Styled `/pm` & `/r` whispers with `[PM] You → Target » message` and actionbar alert.
- Added structured bulleted layouts for `/homes`, `/warps`, `/near`, `/rules`, and `/nxessentials help`.
- Added dual feedback (sender + target) on staff commands affecting other players and localized `/speed` & `/gms`/`/gmc`/`/gma`/`/gmsp` messages.

## v0.1.0 (build 1)
- Initial release of `NXEssentials` (requires `NXCore`).
- Homes: `/sethome [name]`, `/home [name]`, `/delhome <name>`, `/homes` with configurable default/VIP limits (`nxessentials:homes.vip`).
- Spawn & Warps: `/spawn`, `/setspawn`, `/warp <name>`, `/warps`, `/setwarp <name>`, `/delwarp <name>`.
- Random Teleport (`/rtp`): safe surface and Nether candidate search with async chunk loading, biome filtering (oceans/rivers), hazard checks, and world border awareness.
- Teleport Requests: `/tpa`, `/tpahere`, `/tpaccept`, `/tpdeny`, `/tpcancel` with expiry and warmup cancel-on-move/damage.
- `/back` returning to previous teleport or death location.
- Messaging & Social: `/pm`, `/r` (`/reply`, also tracks vanilla `/msg`/`/tell`/`/w`), `/afk` (manual & auto), `/ping`, `/seen`, `/near`, `/rules`.
- Utilities: `/ec` (`/enderchest`), `/trash` (`/disposal`), `/hat`.
- Staff Utilities (`nxessentials:utility`): `/heal`, `/feed`, `/fly`, `/god`, `/speed`, `/repair`, `/nick` (with `&` color/format support), `/gms`, `/gmc`, `/gma`, `/gmsp`.
- Atomic TSV persistence (`homes.tsv`, `warps.tsv`, `spawn.tsv`, `seen.tsv`), `en`/`id` i18n, and `/nxessentials admin reload`.
