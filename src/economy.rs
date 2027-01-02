use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceRecord {
    pub uuid_hex: String,
    pub username_lower: String,
    pub exact_name: String,
    pub balance: i64,
}

pub type BalancesMap = HashMap<String, BalanceRecord>;

pub fn is_uuid_hex(raw: &str) -> bool {
    raw.len() == 32 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_uuid_hex(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if is_uuid_hex(&trimmed) {
        trimmed
    } else {
        String::new()
    }
}

fn find_key(map: &BalancesMap, uuid_hex: &str, name: &str) -> Option<String> {
    let uid = normalize_uuid_hex(uuid_hex);
    if !uid.is_empty() && map.contains_key(&uid) {
        return Some(uid);
    }
    let lower = normalize_name(name);
    if !lower.is_empty() {
        if map.contains_key(&lower) {
            return Some(lower);
        }
        if let Some((k, _)) = map.iter().find(|(_, r)| r.username_lower == lower) {
            return Some(k.clone());
        }
    }
    None
}

fn sanitize_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

pub fn normalize_name(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

pub fn format_money(amount: i64, symbol: &str) -> String {
    let mut val = amount.unsigned_abs();
    let mut buf = [0u8; 32];
    let mut pos = buf.len();
    let mut digits = 0usize;
    loop {
        if digits > 0 && digits.is_multiple_of(3) {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (val % 10) as u8;
        val /= 10;
        digits += 1;
        if val == 0 {
            break;
        }
    }
    let formatted = std::str::from_utf8(&buf[pos..]).unwrap_or("0");
    let mut out = String::with_capacity((amount < 0) as usize + symbol.len() + formatted.len());
    if amount < 0 {
        out.push('-');
    }
    out.push_str(symbol);
    out.push_str(formatted);
    out
}

pub fn format_money_compact(amount: i64, symbol: &str) -> String {
    let abs = amount.unsigned_abs();
    let sign = if amount < 0 { "-" } else { "" };
    const UNITS: [(u64, &str); 5] = [
        (1_000_000_000_000_000, "Q"),
        (1_000_000_000_000, "T"),
        (1_000_000_000, "B"),
        (1_000_000, "M"),
        (1_000, "K"),
    ];
    for (div, suffix) in UNITS {
        if abs >= div {
            let whole = abs / div;
            // Truncate to 1 decimal place so $999,999,688,930 renders as $999.9B instead of $1T.
            let tenth = (abs % div) / (div / 10);
            return if tenth == 0 {
                format!("{sign}{symbol}{whole}{suffix}")
            } else {
                format!("{sign}{symbol}{whole}.{tenth}{suffix}")
            };
        }
    }
    format!("{sign}{symbol}{abs}")
}

pub fn migrate_legacy_account(map: &mut BalancesMap, uuid_hex: &str, exact_name: &str) -> bool {
    let uid = normalize_uuid_hex(uuid_hex);
    let lower = normalize_name(exact_name);
    let trimmed_exact = exact_name.trim();
    if uid.is_empty() || lower.is_empty() {
        return false;
    }
    if let Some(rec) = map.get_mut(&uid) {
        let mut changed = false;
        if rec.uuid_hex != uid {
            rec.uuid_hex = uid;
            changed = true;
        }
        if rec.username_lower != lower {
            rec.username_lower = lower;
            changed = true;
        }
        if !trimmed_exact.is_empty() && rec.exact_name != trimmed_exact {
            rec.exact_name = trimmed_exact.to_string();
            changed = true;
        }
        return changed;
    }
    if let Some(mut legacy) = map.remove(&lower) {
        legacy.uuid_hex = uid.clone();
        legacy.username_lower = lower;
        if !trimmed_exact.is_empty() {
            legacy.exact_name = trimmed_exact.to_string();
        }
        map.insert(uid, legacy);
        return true;
    }
    false
}

pub fn ensure_account(
    map: &mut BalancesMap,
    uuid_hex: &str,
    exact_name: &str,
    starting_balance: i64,
) -> bool {
    let uid = normalize_uuid_hex(uuid_hex);
    let lower = normalize_name(exact_name);
    if lower.is_empty() && uid.is_empty() {
        return false;
    }
    if !uid.is_empty() && migrate_legacy_account(map, &uid, exact_name) {
        return true;
    }
    if let Some(key) = find_key(map, &uid, exact_name) {
        let Some(rec) = map.get_mut(&key) else {
            return false;
        };
        let mut changed = false;
        if !uid.is_empty() && rec.uuid_hex.is_empty() {
            // Re-key already handled by migrate_legacy_account when key == lower.
            rec.uuid_hex = uid;
            changed = true;
        }
        let trimmed_exact = exact_name.trim();
        if !trimmed_exact.is_empty() && rec.exact_name != trimmed_exact {
            rec.exact_name = trimmed_exact.to_string();
            changed = true;
        }
        if !lower.is_empty() && rec.username_lower != lower {
            rec.username_lower = lower;
            changed = true;
        }
        return changed;
    }
    let key = if !uid.is_empty() {
        uid.clone()
    } else {
        lower.clone()
    };
    map.insert(
        key,
        BalanceRecord {
            uuid_hex: uid,
            username_lower: lower,
            exact_name: exact_name.trim().to_string(),
            balance: starting_balance.max(0),
        },
    );
    true
}

pub fn get_balance(
    map: &BalancesMap,
    uuid_hex: &str,
    username: &str,
    starting_balance: i64,
) -> i64 {
    find_key(map, uuid_hex, username)
        .and_then(|k| map.get(&k))
        .map(|r| r.balance)
        .unwrap_or_else(|| starting_balance.max(0))
}

pub fn deposit_delta(
    map: &mut BalancesMap,
    uuid_hex: &str,
    exact_name: &str,
    amount: i64,
    starting_balance: i64,
    max_balance: i64,
) -> Result<(i64, i64), &'static str> {
    if amount <= 0 {
        return Err("invalid_amount");
    }
    let lower = normalize_name(exact_name);
    let uid = normalize_uuid_hex(uuid_hex);
    if lower.is_empty() && uid.is_empty() {
        return Err("invalid_name");
    }
    let cap = max_balance.max(1);
    let start = starting_balance.clamp(0, cap);
    ensure_account(map, &uid, exact_name, start);
    let key = find_key(map, &uid, exact_name).ok_or("invalid_name")?;
    let rec = map.get_mut(&key).ok_or("invalid_name")?;
    let prev = rec.balance.clamp(0, cap);
    let next = prev.saturating_add(amount).min(cap);
    rec.balance = next;
    Ok((next, next - prev))
}

#[cfg(test)]
pub fn deposit(
    map: &mut BalancesMap,
    uuid_hex: &str,
    exact_name: &str,
    amount: i64,
    starting_balance: i64,
    max_balance: i64,
) -> Result<i64, &'static str> {
    deposit_delta(map, uuid_hex, exact_name, amount, starting_balance, max_balance)
        .map(|(next, _)| next)
}

pub fn withdraw(
    map: &mut BalancesMap,
    uuid_hex: &str,
    exact_name: &str,
    amount: i64,
    starting_balance: i64,
) -> Result<i64, &'static str> {
    if amount <= 0 {
        return Err("invalid_amount");
    }
    let lower = normalize_name(exact_name);
    let uid = normalize_uuid_hex(uuid_hex);
    if lower.is_empty() && uid.is_empty() {
        return Err("invalid_name");
    }
    let start = starting_balance.max(0);
    let current = get_balance(map, &uid, exact_name, start);
    if current < amount {
        return Err("insufficient_funds");
    }
    ensure_account(map, &uid, exact_name, start);
    let key = find_key(map, &uid, exact_name).ok_or("invalid_name")?;
    let rec = map.get_mut(&key).ok_or("invalid_name")?;
    rec.balance = current - amount;
    Ok(rec.balance)
}

pub fn set_balance(
    map: &mut BalancesMap,
    uuid_hex: &str,
    exact_name: &str,
    amount: i64,
    max_balance: i64,
) -> Result<i64, &'static str> {
    if amount < 0 {
        return Err("invalid_amount");
    }
    let uid = normalize_uuid_hex(uuid_hex);
    let cap = max_balance.max(1);
    let clamped = amount.min(cap);
    ensure_account(map, &uid, exact_name, 0);
    let key = find_key(map, &uid, exact_name).ok_or("invalid_name")?;
    let rec = map.get_mut(&key).ok_or("invalid_name")?;
    rec.balance = clamped;
    Ok(clamped)
}

#[allow(clippy::too_many_arguments)]
pub fn transfer(
    map: &mut BalancesMap,
    from_uuid: &str,
    from_name: &str,
    to_uuid: &str,
    to_name: &str,
    amount: i64,
    min_pay: i64,
    starting_balance: i64,
    max_balance: i64,
) -> Result<(i64, i64), &'static str> {
    let from_uid = normalize_uuid_hex(from_uuid);
    let to_uid = normalize_uuid_hex(to_uuid);
    let from_lower = normalize_name(from_name);
    let to_lower = normalize_name(to_name);
    if (from_lower.is_empty() && from_uid.is_empty())
        || (to_lower.is_empty() && to_uid.is_empty())
    {
        return Err("invalid_name");
    }
    let same_uuid = !from_uid.is_empty() && !to_uid.is_empty() && from_uid == to_uid;
    let same_name = !from_lower.is_empty() && from_lower == to_lower;
    if same_uuid || same_name {
        return Err("self_transfer");
    }
    if amount < min_pay.max(1) {
        return Err("below_min");
    }
    let cap = max_balance.max(1);
    let start = starting_balance.clamp(0, cap);
    let from_bal = get_balance(map, &from_uid, from_name, start);
    if from_bal < amount {
        return Err("insufficient_funds");
    }
    let to_bal = get_balance(map, &to_uid, to_name, start);
    if amount > cap || to_bal > cap - amount {
        return Err("target_cap");
    }
    ensure_account(map, &from_uid, from_name, start);
    ensure_account(map, &to_uid, to_name, start);
    let from_key = find_key(map, &from_uid, from_name).ok_or("invalid_name")?;
    let to_key = find_key(map, &to_uid, to_name).ok_or("invalid_name")?;
    let new_from = from_bal - amount;
    let new_to = to_bal + amount;
    if let Some(rec) = map.get_mut(&from_key) {
        rec.balance = new_from;
    }
    if let Some(rec) = map.get_mut(&to_key) {
        rec.balance = new_to;
    }
    Ok((new_from, new_to))
}

#[cfg(test)]
pub fn top_balances(
    map: &BalancesMap,
    page: usize,
    per_page: usize,
) -> (Vec<&BalanceRecord>, usize, usize, i64) {
    let mut all: Vec<&BalanceRecord> = map.values().collect();
    all.sort_by(|a, b| b.balance.cmp(&a.balance).then_with(|| a.username_lower.cmp(&b.username_lower)));
    let total_sum = all
        .iter()
        .fold(0i64, |acc, r| acc.saturating_add(r.balance.max(0)));
    let step = per_page.max(1);
    let total_pages = all.len().div_ceil(step).max(1);
    let clamped_page = page.clamp(1, total_pages);
    let start = (clamped_page - 1) * step;
    let slice = all.into_iter().skip(start).take(step).collect();
    (slice, clamped_page, total_pages, total_sum)
}

pub fn serialize_balances(map: &BalancesMap) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_unstable();
    let mut out = String::new();
    for k in keys {
        let r = &map[k];
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            sanitize_field(&r.uuid_hex),
            sanitize_field(&r.username_lower),
            sanitize_field(&r.exact_name),
            r.balance.max(0),
        ));
    }
    out
}

pub fn parse_balances(text: &str) -> BalancesMap {
    let mut out = BalancesMap::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        match cols.len() {
            3 => {
                // Legacy 3-column row: username_lower \t exact_name \t balance
                let lower = normalize_name(cols[0]);
                if lower.is_empty() {
                    continue;
                }
                let Ok(bal) = cols[2].parse::<i64>() else { continue };
                if bal < 0 {
                    continue;
                }
                out.insert(
                    lower.clone(),
                    BalanceRecord {
                        uuid_hex: String::new(),
                        username_lower: lower,
                        exact_name: cols[1].to_string(),
                        balance: bal,
                    },
                );
            }
            4 => {
                let raw_uid = cols[0].trim();
                let uid = if raw_uid.is_empty() {
                    String::new()
                } else {
                    let norm = normalize_uuid_hex(raw_uid);
                    if norm.is_empty() {
                        continue;
                    }
                    norm
                };
                let lower = normalize_name(cols[1]);
                if lower.is_empty() && uid.is_empty() {
                    continue;
                }
                let Ok(bal) = cols[3].parse::<i64>() else { continue };
                if bal < 0 {
                    continue;
                }
                let key = if !uid.is_empty() {
                    uid.clone()
                } else {
                    lower.clone()
                };
                out.insert(
                    key,
                    BalanceRecord {
                        uuid_hex: uid,
                        username_lower: lower,
                        exact_name: cols[2].to_string(),
                        balance: bal,
                    },
                );
            }
            _ => continue,
        }
    }
    out
}

pub fn load_balances(data_dir: &Path) -> BalancesMap {
    fs::read_to_string(data_dir.join("balances.tsv"))
        .map(|s| parse_balances(&s))
        .unwrap_or_default()
}

pub fn save_balances(data_dir: &Path, map: &BalancesMap) -> Result<(), String> {
    if !data_dir.as_os_str().is_empty()
        && !data_dir.exists()
        && let Err(err) = fs::create_dir_all(data_dir)
    {
        return Err(format!("failed to create data folder: {err}"));
    }
    let body = serialize_balances(map);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let target = data_dir.join("balances.tsv");
    let tmp = data_dir.join(format!(".balances.tsv.{nanos}.{seq}.tmp"));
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
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to replace {}: {err}", target.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_money_and_roundtrip() {
        assert_eq!(format_money(0, "$"), "$0");
        assert_eq!(format_money(1250, "$"), "$1,250");
        assert_eq!(format_money(1_000_000, "Rp "), "Rp 1,000,000");
        assert_eq!(format_money(-42, "$"), "-$42");
        assert_eq!(format_money_compact(0, "$"), "$0");
        assert_eq!(format_money_compact(999, "$"), "$999");
        assert_eq!(format_money_compact(1_000, "$"), "$1K");
        assert_eq!(format_money_compact(1_250, "$"), "$1.2K");
        assert_eq!(format_money_compact(1_000_000, "$"), "$1M");
        assert_eq!(format_money_compact(2_590_000, "$"), "$2.5M");
        assert_eq!(format_money_compact(999_999_688_930, "$"), "$999.9B");
        assert_eq!(format_money_compact(1_000_000_000_000, "$"), "$1T");
        assert_eq!(format_money_compact(-1_500_000, "$"), "-$1.5M");

        let uid = "26d7e723e3fa32bc8443fa158ebad012";
        let mut map = BalancesMap::new();
        deposit(&mut map, uid, "BlueZek", 500, 100, 10_000).unwrap();
        assert_eq!(get_balance(&map, uid, "bluezek", 100), 600);
        assert_eq!(get_balance(&map, "", "BlueZek", 100), 600);
        assert_eq!(parse_balances(&serialize_balances(&map)), map);
    }

    #[test]
    fn transfer_bounds_and_baltop() {
        let u_alice = "11111111111111111111111111111111";
        let u_bob = "22222222222222222222222222222222";
        let u_cara = "33333333333333333333333333333333";
        let mut map = BalancesMap::new();
        assert_eq!(transfer(&mut map, u_alice, "Alice", u_alice, "RenamedAlice", 10, 1, 100, 500), Err("self_transfer"));
        assert_eq!(transfer(&mut map, u_alice, "Alice", u_bob, "Bob", 0, 1, 100, 500), Err("below_min"));
        assert_eq!(transfer(&mut map, u_alice, "Alice", u_bob, "Bob", 200, 1, 100, 500), Err("insufficient_funds"));
        assert_eq!(transfer(&mut map, u_alice, "Alice", u_bob, "Bob", 60, 1, 100, 500), Ok((40, 160)));
        deposit(&mut map, u_cara, "Cara", 300, 100, 500).unwrap();

        let (page1, cur, pages, total) = top_balances(&map, 1, 2);
        assert_eq!((cur, pages, total), (1, 2, 600));
        assert_eq!(page1[0].exact_name, "Cara");
        assert_eq!(page1[1].exact_name, "Bob");

        let mut fresh = BalancesMap::new();
        assert_eq!(withdraw(&mut fresh, "", "Ghost", 50, 10), Err("insufficient_funds"));
        assert!(fresh.is_empty());
        assert_eq!(deposit_delta(&mut fresh, "", "Ann", 800, 100, 500), Ok((500, 400)));
        assert_eq!(transfer(&mut fresh, "", "Ann", "", "Dan", 600, 1, 100, 500), Err("insufficient_funds"));
        assert_eq!(transfer(&mut fresh, "", "Ann", "", "Dan", 450, 1, 100, 500), Err("target_cap"));
        assert!(!fresh.contains_key("dan"));
        assert!(parse_balances("bad\tBad\t-5\n").is_empty());
        assert!(parse_balances("not-a-uuid\tbad\tBad\t5\n").is_empty());
        assert_eq!(format_money(i64::MIN, "$"), "-$9,223,372,036,854,775,808");
    }

    #[test]
    fn legacy_three_column_auto_migrates_and_survives_rename() {
        let uid = "26d7e723e3fa32bc8443fa158ebad012";
        let mut map = parse_balances("bluezek\tBlueZek\t750\n");
        assert!(map.contains_key("bluezek"));
        assert!(migrate_legacy_account(&mut map, uid, "BlueZek"));
        assert!(!map.contains_key("bluezek"));
        assert_eq!(get_balance(&map, uid, "OtherName", 0), 750);
        // Simulate rename to NewZek while keeping the same UUID balance.
        assert!(ensure_account(&mut map, uid, "NewZek", 0));
        assert_eq!(map[uid].exact_name, "NewZek");
        assert_eq!(map[uid].username_lower, "newzek");
        assert_eq!(get_balance(&map, uid, "NewZek", 0), 750);
        // Different UUID reusing old name must not steal balance.
        let other = "eeaf5b3db09e3d7ba29dd7b432b6dbf0";
        assert!(ensure_account(&mut map, other, "BlueZek", 10));
        assert_eq!(get_balance(&map, other, "BlueZek", 0), 10);
        assert_eq!(get_balance(&map, uid, "NewZek", 0), 750);
    }
}
