//! Turning fetched trade listings into display rows and a price summary.

use sextant_core::exchange_lots;
use sextant_net::{Conversion, ExchangeListing, ExchangeOffer, ListedItem, Listing, ListingAction, ModKind, OnlineStatus, Rates};

use crate::ui::model::*;

/// Seconds since the Unix epoch for an API timestamp like `2026-12-07T10:15:00Z`.
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, h, mi, sec) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146097 + doe - 719468) * 86400 + h * 3600 + mi * 60 + sec)
}

/// `45s`, `12m`, `3h`, `2d`, `5w`.
pub fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        86400..1_209_600 => format!("{}d", s / 86400),
        _ => format!("{}w", s / 604800),
    }
}

/// `02:41`, `1:02:41`.
pub fn fmt_clock(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

/// `1h 12m`, `3m 50s`, `42s`.
pub fn fmt_span(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

fn presence(s: OnlineStatus) -> Presence {
    match s {
        OnlineStatus::Online => Presence::Online,
        OnlineStatus::Afk => Presence::Afk,
        OnlineStatus::Offline => Presence::Offline,
    }
}

fn age_of(indexed: Option<&str>, now: i64) -> String {
    indexed.and_then(parse_iso).map(|t| fmt_age(now - t)).unwrap_or_default()
}

/// How listing rows are built.
#[derive(Clone, Copy, Debug, Default)]
pub struct RowOpts<'a> {
    /// Whispers may go through the trade site when the listing carries a token for it.
    pub direct_whisper: bool,
    /// Id of the listing the site asked a travel confirmation for.
    pub confirm: Option<&'a str>,
    /// The league being searched; a seller playing elsewhere is pointed out.
    pub league: &'a str,
}

/// What the row's button does for this listing: the library's choice, except that a direct
/// whisper is only used when the user allows it and falls back to pasting the whisper.
pub fn row_action(l: &Listing, direct_whisper: bool) -> RowAction {
    match l.action() {
        ListingAction::TravelToHideout(_) => RowAction::Travel,
        ListingAction::DirectWhisper(_) if direct_whisper || l.whisper.is_none() => RowAction::DirectWhisper,
        ListingAction::DirectWhisper(_) | ListingAction::CopyWhisper(_) => RowAction::Whisper,
        ListingAction::OpenOnSite => RowAction::Site,
    }
}

fn item_rarity(item: &ListedItem) -> Rarity {
    match (item.frame_type, item.rarity.as_deref().map(str::to_lowercase).as_deref()) {
        (Some(3 | 9 | 10), _) | (_, Some("unique")) => Rarity::Unique,
        (Some(2), _) | (_, Some("rare")) => Rarity::Rare,
        (Some(1), _) | (_, Some("magic")) => Rarity::Magic,
        (Some(4), _) | (_, Some("gem")) => Rarity::Gem,
        (Some(5), _) | (_, Some("currency")) => Rarity::Currency,
        (Some(6), _) => Rarity::Card,
        _ => Rarity::Normal,
    }
}

/// The short facts shown on the collapsed row.
fn brief(item: &ListedItem) -> String {
    let mut d = Vec::new();
    if let Some(n) = item.stack_size.filter(|n| *n > 1) {
        d.push(format!("×{n}"));
    }
    if let Some(t) = item.map_tier() {
        d.push(format!("T{t}"));
    }
    if let Some(il) = item.ilvl.filter(|v| *v > 0) {
        d.push(format!("ilvl {il}"));
    }
    if let Some(l) = item.level().filter(|_| item.frame_type == Some(4)) {
        d.push(format!("lvl {l}"));
    }
    if let Some(q) = item.quality().filter(|q| *q > 0) {
        d.push(format!("{q}%"));
    }
    if let Some(l) = item.links().filter(|l| *l >= 5) {
        d.push(format!("{l}L"));
    }
    if !item.identified {
        d.push("unid".into());
    }
    if item.flags.double_corrupted {
        d.push("2× corrupted".into());
    } else if item.corrupted {
        d.push("corrupted".into());
    }
    d.join(" · ")
}

/// Everything a listing says beyond its collapsed row, as `(kind, text)` lines.
pub fn listing_lines(l: &Listing, now: i64, league: &str) -> Vec<(String, String)> {
    let item = &l.item;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut info = |text: String| out.push(("info".into(), text));

    info(item.full_name());
    let mut seller = l.account.clone();
    if let Some(c) = l.character.as_deref().filter(|c| !c.is_empty()) {
        seller = format!("{c} ({seller})");
    }
    let state = match l.status {
        OnlineStatus::Online => "online",
        OnlineStatus::Afk => "AFK",
        OnlineStatus::Offline => "offline",
    };
    let mut who = vec![format!("Seller: {seller}"), state.to_owned()];
    if let Some(lang) = l.account_language.as_deref().filter(|lang| !lang.is_empty() && !lang.starts_with("en")) {
        let lang = super::trade::language_name(lang).unwrap_or(lang);
        who.push(format!("account language: {lang}"));
    }
    if let Some(r) = l.account_realm.as_deref().filter(|r| !r.is_empty() && *r != "pc" && *r != "poe2") {
        let realm = match r {
            "sony" => "PlayStation",
            "xbox" => "Xbox",
            other => other,
        };
        who.push(format!("realm: {realm}"));
    }
    match l.online_league.as_deref() {
        Some(playing) if !league.is_empty() && playing != league => who.push(format!("playing in {playing}")),
        _ => {}
    }
    info(who.join(" · "));

    let mut listed = Vec::new();
    if l.gone {
        listed.push("No longer available (sold or removed)".to_owned());
    }
    if l.instant_buyout {
        listed.push(match l.gold_fee {
            Some(fee) => format!("Instant buyout · merchant fee {fee} gold"),
            None => "Instant buyout".to_owned(),
        });
    } else if let Some(fee) = l.gold_fee {
        listed.push(format!("Fee {fee} gold"));
    }
    if l.in_demand {
        listed.push("In demand: travelling may require confirmation".to_owned());
    }
    if let Some(p) = &l.price
        && !p.kind.is_empty()
    {
        let kind = match p.kind.as_str() {
            "~b/o" => "Buyout",
            "~price" => "Fixed price",
            other => other,
        };
        listed.push(format!("{kind} {} {}", fmt_amount(p.amount), currency_short(&p.currency)));
    }
    if let Some(t) = l.indexed.as_deref().and_then(parse_iso) {
        listed.push(format!("listed {} ago", fmt_age(now - t)));
    }
    if let Some(m) = l.method.as_deref().filter(|m| !m.is_empty()) {
        let via = match m {
            "psapi" => "public stash",
            other => other,
        };
        listed.push(format!("via {via}"));
    }
    if let Some(name) = l.stash_name.as_deref().filter(|n| !n.is_empty()) {
        listed.push(match l.stash_pos {
            Some((x, y)) => format!("stash “{name}” · left {}, top {}", x + 1, y + 1),
            None => format!("stash “{name}”"),
        });
    }
    if !listed.is_empty() {
        info(listed.join(" · "));
    }
    if let Some(note) = item.note.as_deref().filter(|n| !n.is_empty()) {
        info(format!("Note: {note}"));
    }

    let prop = |out: &mut Vec<(String, String)>, text: String| out.push(("prop".into(), text));
    let mut facts = Vec::new();
    if let Some(r) = item.rarity.as_deref().filter(|r| !r.is_empty()) {
        facts.push(if item.is_relic() { format!("{r} (relic / foil)") } else { r.to_owned() });
    } else if item.is_relic() {
        facts.push("Relic / foil".to_owned());
    }
    if let Some(il) = item.ilvl.filter(|v| *v > 0) {
        facts.push(format!("Item level {il}"));
    }
    if let Some(t) = item.map_tier() {
        facts.push(format!("Tier {t}"));
    }
    if let Some(t) = item.talisman_tier {
        facts.push(format!("Talisman tier {t}"));
    }
    if let Some(t) = item.unidentified_tier {
        facts.push(format!("Unidentified tier {t}"));
    }
    if let Some(n) = item.stack_size {
        facts.push(match item.max_stack_size {
            Some(max) => format!("Stack {n} / {max}"),
            None => format!("Stack {n}"),
        });
    }
    if item.w > 0 && item.h > 0 {
        let cells = if item.w == 1 && item.h == 1 { "cell" } else { "cells" };
        facts.push(format!("{}×{} {cells}", item.w, item.h));
    }
    if !facts.is_empty() {
        prop(&mut out, facts.join(" · "));
    }
    let f = &item.flags;
    let flags: Vec<&str> = [
        (!item.identified, "Unidentified"),
        (item.corrupted && !f.double_corrupted, "Corrupted"),
        (f.double_corrupted, "Twice corrupted"),
        (f.duplicated, "Mirrored"),
        (f.fractured, "Fractured"),
        (f.synthesised, "Synthesised"),
        (f.split, "Split"),
        (f.replica, "Replica"),
        (f.veiled, "Veiled"),
        (f.searing, "Searing Exarch"),
        (f.tangled, "Eater of Worlds"),
        (f.unmodifiable, "Unmodifiable"),
        (f.sanctified, "Sanctified"),
        (f.desecrated, "Desecrated"),
        (f.support, "Support gem"),
        (f.abyss_jewel, "Abyss jewel"),
        (f.delve, "Delve"),
        (f.ruthless, "Ruthless"),
        (f.memory_item, "Memory item"),
        (f.locked_to_character, "Locked to character"),
        (f.locked_to_account, "Locked to account"),
        (!item.verified, "Not verified by the trade site"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, label)| *label)
    .collect();
    if !flags.is_empty() || !item.influences.is_empty() {
        let mut all: Vec<String> = item.influences.iter().map(|i| format!("{i} influence")).collect();
        all.extend(flags.iter().map(|s| (*s).to_owned()));
        prop(&mut out, all.join(" · "));
    }
    for p in item.properties.iter().chain(&item.notable_properties).chain(&item.additional_properties) {
        let text = p.display();
        if !text.is_empty() {
            prop(&mut out, match p.progress {
                Some(progress) if p.values.is_empty() => format!("{text} {:.0}%", progress * 100.0),
                _ => text,
            });
        }
    }
    if !item.sockets.is_empty() {
        let links = item.links().filter(|n| *n > 1).map(|n| format!(" ({n}-link)")).unwrap_or_default();
        prop(&mut out, format!("Sockets: {}{links}", item.socket_string()));
    }
    if !item.gem_sockets.is_empty() {
        prop(&mut out, format!("Gem sockets: {}", item.gem_sockets.join(" ")));
    }
    if !item.requirements.is_empty() {
        let reqs: Vec<String> = item.requirements.iter().map(|r| format!("{} {}{}", r.name, r.value().unwrap_or(""), r.suffix.as_deref().map(|s| format!(" {s}")).unwrap_or_default())).collect();
        prop(&mut out, format!("Requires {}", reqs.join(", ")));
    }
    if !item.next_level_requirements.is_empty() {
        let reqs: Vec<String> = item.next_level_requirements.iter().map(|r| format!("{} {}", r.name, r.value().unwrap_or(""))).collect();
        prop(&mut out, format!("Next level requires {}", reqs.join(", ")));
    }
    for s in &item.granted_skills {
        prop(&mut out, format!("Grants {}", s.display()));
    }
    let x = &item.extended;
    let mut ext = Vec::new();
    for (label, v) in [("DPS", x.dps), ("pDPS", x.pdps), ("eDPS", x.edps), ("Armour", x.ar), ("Evasion", x.ev), ("ES", x.es), ("Ward", x.ward), ("Block", x.block)] {
        if let Some(v) = v.filter(|v| *v > 0.0) {
            ext.push(format!("{label} {}", fmt_amount(v)));
        }
    }
    if let Some(p) = x.base_defence_percentile {
        ext.push(format!("Base defence percentile {p}%"));
    }
    match (x.prefixes, x.suffixes) {
        (None, None) => {}
        (p, s) => {
            let (p, s) = (p.unwrap_or(0), s.unwrap_or(0));
            ext.push(format!("{p} {}, {s} {}", if p == 1 { "prefix" } else { "prefixes" }, if s == 1 { "suffix" } else { "suffixes" }));
        }
    }
    if !ext.is_empty() {
        prop(&mut out, ext.join(" · "));
    }

    // Modifier lines in the order the game shows them; pseudo totals last.
    let rank = |k: &ModKind| match k {
        ModKind::Enchant => 0,
        ModKind::Scourge => 1,
        ModKind::Implicit => 2,
        ModKind::Pseudo => 9,
        _ => 3,
    };
    let mut mods: Vec<&sextant_net::ListedMod> = item.mods.iter().collect();
    mods.sort_by_key(|m| rank(&m.kind));
    for m in mods {
        let tiers: Vec<String> = m
            .tiers
            .iter()
            .map(|t| [t.tier.as_str(), t.name.as_str()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty())
            .collect();
        let text = m.text.replace('\n', " · ");
        out.push((m.kind.label().to_owned(), if tiers.is_empty() { text } else { format!("{text}  [{}]", tiers.join(", ")) }));
    }
    for (area, faction, mods) in &item.logbook_areas {
        prop(&mut out, format!("{area} ({faction}){}", if mods.is_empty() { String::new() } else { format!(": {}", mods.join("; ")) }));
    }
    for (name, tier) in &item.ultimatum_mods {
        prop(&mut out, format!("Ultimatum: {name} (tier {tier})"));
    }
    for s in &item.socketed_items {
        prop(&mut out, format!("Socketed: {}", s.full_name()));
    }
    for d in [&item.descr_text, &item.sec_descr_text, &item.extended.text].into_iter().flatten() {
        if !d.is_empty() && item.mods.is_empty() {
            prop(&mut out, sextant_net::strip_markup(d));
        }
    }
    out
}

/// One display row per listing, merging consecutive listings of the same item by the same
/// account at the same price. Returns the rows and, for each row, the index of the listing its
/// button acts on.
pub fn listing_rows(listings: &[Listing], now: i64, opts: RowOpts) -> (Vec<ListingRow>, Vec<usize>) {
    let mut rows: Vec<ListingRow> = Vec::new();
    let mut index: Vec<usize> = Vec::new();
    let names: Vec<String> = listings.iter().map(|l| l.item.full_name()).collect();
    let mixed = names.windows(2).any(|w| w[0] != w[1]);
    /// Seller, price, item name and whether it is gone: equal on consecutive rows of one offer.
    type RowKey<'a> = (&'a str, Option<(f64, &'a str)>, &'a str, bool);
    let mut last: Option<RowKey> = None;
    for (i, l) in listings.iter().enumerate() {
        let key = (l.account.as_str(), l.price.as_ref().map(|p| (p.amount, p.currency.as_str())), names[i].as_str(), l.gone);
        if last == Some(key)
            && let Some(row) = rows.last_mut()
            && opts.confirm != Some(l.id.as_str())
            // Only listings that are bought the same way share a row and its button.
            && row.action == row_action(l, opts.direct_whisper)
        {
            row.count += 1;
            continue;
        }
        last = Some(key);
        let action = row_action(l, opts.direct_whisper);
        rows.push(ListingRow {
            price: l.price.as_ref().map(|p| Money { amount: p.amount, currency: p.currency.clone() }),
            count: 1,
            seller: l.account.clone(),
            character: l.character.clone().unwrap_or_default(),
            presence: presence(l.status),
            age: age_of(l.indexed.as_deref(), now),
            detail: brief(&l.item),
            instant: l.instant_buyout,
            can_whisper: !l.gone,
            name: if mixed { names[i].clone() } else { String::new() },
            rarity: item_rarity(&l.item),
            action,
            gone: l.gone,
            fee: l.gold_fee,
            confirm: opts.confirm == Some(l.id.as_str()),
            lines: listing_lines(l, now, opts.league),
            offers: Vec::new(),
        });
        index.push(i);
    }
    (rows, index)
}

fn ratio(pay: f64, get: f64) -> String {
    if pay >= get { format!("{} : 1", fmt_amount(pay / get.max(f64::MIN_POSITIVE))) } else { format!("1 : {}", fmt_amount(get / pay.max(f64::MIN_POSITIVE))) }
}

/// One offer scaled to the wanted quantity (one lot when none was asked for). The lot count
/// comes from the seller's stock when the site reported it; without a stock figure the offer is
/// taken at its word.
pub fn offer_row(index: usize, o: &ExchangeOffer, wanted: Option<u32>) -> OfferRow {
    // Without a wanted quantity the question is what one lot costs.
    let want = wanted.map(f64::from).filter(|w| *w > 0.0).unwrap_or(o.get_amount).max(1.0);
    let (lots, receive, pay, covers) = match o.stock.and_then(|stock| exchange_lots(o.get_amount, o.pay_amount, stock as f64, want)) {
        Some(l) => (l.lots, l.receive, l.pay, l.covers_wanted),
        None => {
            let lots = o.lots_for(want);
            let (receive, pay) = o.totals(lots);
            // Stock known but short of a single lot: nothing can be bought whole.
            (lots.min(u64::from(u32::MAX)) as u32, receive, pay, lots > 0 && receive + 1e-9 >= want)
        }
    };
    OfferRow {
        index,
        unit: Money { amount: o.unit_price(), currency: o.pay_currency.clone() },
        ratio: ratio(o.pay_amount, o.get_amount),
        stock: o.stock,
        lots,
        receive,
        pay,
        pay_currency: o.pay_currency.clone(),
        get_currency: o.get_currency.clone(),
        covers,
    }
}

/// Rows for bulk exchange sellers: the price is what one wanted item costs in the seller's
/// cheapest offer, and every offer is listed with the lots the wanted quantity takes.
pub fn exchange_rows(listings: &[ExchangeListing], now: i64, wanted: Option<u32>, opts: RowOpts) -> Vec<ListingRow> {
    listings
        .iter()
        .filter_map(|l| {
            let best = l.best_offer(None)?;
            let mut offers: Vec<OfferRow> = l.offers.iter().enumerate().map(|(i, o)| offer_row(i, o, wanted)).collect();
            offers.sort_by(|a, b| (a.index != best).cmp(&(b.index != best)).then(a.unit.amount.total_cmp(&b.unit.amount)));
            let o = &offers[0];
            let mut detail = vec![o.ratio.clone()];
            if let Some(s) = o.stock {
                detail.push(format!("stock {s}"));
            }
            if wanted.is_some() && o.lots > 0 {
                detail.push(format!("{} for {}", fmt_amount(o.receive), fmt_amount(o.pay)));
            }
            let offline = l.status == OnlineStatus::Offline;
            let action = if l.whisper_token.is_some() && !offline && (opts.direct_whisper || l.whisper.is_none()) {
                RowAction::DirectWhisper
            } else if l.whisper.is_some() {
                RowAction::Whisper
            } else if l.whisper_token.is_some() && !offline {
                RowAction::DirectWhisper
            } else {
                RowAction::Site
            };
            let mut lines = Vec::new();
            let mut who = vec![format!("Seller: {}", match l.character.as_deref().filter(|c| !c.is_empty()) {
                Some(c) => format!("{c} ({})", l.account),
                None => l.account.clone(),
            })];
            if let Some(lang) = l.account_language.as_deref().filter(|lang| !lang.is_empty() && !lang.starts_with("en")) {
                let lang = super::trade::language_name(lang).unwrap_or(lang);
                who.push(format!("account language: {lang}"));
            }
            match l.online_league.as_deref() {
                Some(playing) if !opts.league.is_empty() && playing != opts.league => who.push(format!("playing in {playing}")),
                _ => {}
            }
            if let Some(t) = l.indexed.as_deref().and_then(parse_iso) {
                who.push(format!("listed {} ago", fmt_age(now - t)));
            }
            lines.push(("info".to_owned(), who.join(" · ")));
            Some(ListingRow {
                price: Some(o.unit.clone()),
                count: 1,
                seller: l.account.clone(),
                character: l.character.clone().unwrap_or_default(),
                presence: presence(l.status),
                age: age_of(l.indexed.as_deref(), now),
                detail: detail.join(" · "),
                instant: false,
                can_whisper: true,
                name: String::new(),
                rarity: Rarity::Currency,
                action,
                gone: false,
                fee: None,
                confirm: false,
                lines,
                offers,
            })
        })
        .collect()
}

/// The price summary of a result set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub median: Money,
    pub low: f64,
    pub high: f64,
    pub sample: usize,
    pub histogram: Vec<PriceBar>,
    /// Prices that could not be compared and were left out, in words.
    pub note: Option<String>,
    /// The prices counted, cheapest first, in the estimate's currency.
    pub prices: Vec<f64>,
    /// How many of them, from the bottom, the estimate is the middle of, and their range.
    pub cheap: usize,
    pub cheap_range: (f64, f64),
    /// How many were converted from another currency.
    pub converted: usize,
    /// What was left out and why, in words.
    pub dropped: Vec<String>,
}

/// What one listing asks.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub money: Money,
    pub seller: String,
    /// Seconds since it was listed or last repriced.
    pub age: Option<i64>,
    /// It can be bought without the seller.
    pub instant: bool,
}

/// In-person listings nobody took for this long are asking too much, or the seller does not answer.
const STALE: i64 = 14 * 86_400;

/// Summarises listings: one price per seller, as someone with ten copies (or ten bait listings)
/// is still one opinion, and without listings that have sat there for weeks.
pub fn summarize_asks(asks: &[Ask], rates: Option<&Rates>) -> Option<Summary> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    // Cheapest first, as the trade site sends them: the first of a seller is their cheapest.
    let one_each: Vec<&Ask> = asks.iter().filter(|a| a.seller.is_empty() || seen.insert(&a.seller)).collect();
    let repeats = asks.len() - one_each.len();
    let stale = |a: &&Ask| !a.instant && a.age.is_some_and(|age| age > STALE);
    let fresh: Vec<&Ask> = one_each.iter().copied().filter(|a| !stale(a)).collect();
    let (kept, old) = if fresh.len() >= 5 { (&fresh, one_each.len() - fresh.len()) } else { (&one_each, 0) };
    let prices: Vec<Money> = kept.iter().map(|a| a.money.clone()).collect();
    let mut s = summarize_from(&prices, |i| kept[i].instant, rates)?;
    let mut dropped = Vec::new();
    if repeats > 0 {
        dropped.push(if repeats == 1 { "1 more by a seller already counted".to_owned() } else { format!("{repeats} more by sellers already counted") });
    }
    if old > 0 {
        dropped.push(format!("{old} listed over two weeks ago and never sold"));
    }
    dropped.append(&mut s.dropped);
    s.dropped = dropped;
    Some(s)
}

/// At most this many bars fit the panel with their labels.
const MAX_BARS: usize = 10;

/// How many listings ask each price, in steps of a round number: sellers ask round prices, so
/// bars cut anywhere else are labelled with prices nobody asks. `prices` is sorted and not empty.
fn price_bars(prices: &[f64], unit: &str) -> Vec<PriceBar> {
    let (low, high) = (prices[0], prices[prices.len() - 1]);
    // The dearest few must not stretch the rest into one bar: they share the last one.
    let p85 = prices[((prices.len() - 1) as f64 * 0.85) as usize];
    let cap = if p85 > low { p85 } else { high };
    // The smallest difference two labels around `v` can show (see `fmt_amount`): below one
    // they show two significant digits.
    let finest = |v: f64| {
        if v >= 99.95 {
            1.0
        } else if v >= 10.0 {
            0.1
        } else if v >= 0.1 || v <= 0.0 {
            0.01
        } else {
            10f64.powi(v.log10().floor() as i32 - 1)
        }
    };
    let nth = |v: f64, step: f64| (v / step + 1e-6).floor();
    // A price past any real one (a typo of a seller's) saturates rather than overflows.
    let bars = |step: f64| ((nth(cap, step) - nth(low, step)) as usize).saturating_add(1);
    // The dearest label decides how fine the steps may be.
    let top = |step: f64| nth(high, step).min(nth(low, step) + (MAX_BARS - 1) as f64) * step;
    let Some(step) = (-10..=15).flat_map(|e| [1.0, 2.0, 5.0].map(|n| n * 10f64.powi(e))).find(|step| bars(*step) <= MAX_BARS && *step >= finest(top(*step)) * 0.999) else { return Vec::new() };
    let first = nth(low, step);
    let count = ((nth(high, step) - first) as usize).saturating_add(1).min(MAX_BARS);
    let place = |v: f64| ((nth(v, step) - first) as usize).min(count - 1);
    (0..count)
        .map(|i| {
            let held: Vec<f64> = prices.iter().copied().filter(|v| place(*v) == i).collect();
            let at = fmt_amount((first + i as f64) * step);
            let label = if i == 0 && first == 0.0 {
                format!("<{}", fmt_amount(step))
            } else if i == count - 1 && nth(high, step) > first + i as f64 {
                format!("{at}+")
            } else {
                at
            };
            let help = match held.as_slice() {
                [] => "No listings here".to_owned(),
                [one] => format!("1 listing at {} {unit}", fmt_amount(*one)),
                [a, .., b] if fmt_amount(*a) == fmt_amount(*b) => format!("{} listings at {} {unit}", held.len(), fmt_amount(*a)),
                [a, .., b] => format!("{} listings at {}–{} {unit}", held.len(), fmt_amount(*a), fmt_amount(*b)),
            };
            PriceBar { label, help, count: held.len() as u32 }
        })
        .collect()
}

/// Summarises prices in one currency. With exchange rates every price is converted into the
/// most common currency of the set; without them only prices already in it count. What had to
/// be left out is said in [`Summary::note`].
pub fn summarize(prices: &[Money], rates: Option<&Rates>) -> Option<Summary> {
    summarize_from(prices, |_| true, rates)
}

/// [`summarize`], knowing which of the prices can be paid at once, without the seller (by index).
fn summarize_from(prices: &[Money], instant: impl Fn(usize) -> bool, rates: Option<&Rates>) -> Option<Summary> {
    if prices.is_empty() {
        return None;
    }
    // The trade site returns listings cheapest first, so the cheaper half decides which
    // currency this item is traded in.
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for p in &prices[..prices.len().div_ceil(2)] {
        match counts.iter_mut().find(|(c, _)| *c == p.currency) {
            Some((_, n)) => *n += 1,
            None => counts.push((&p.currency, 1)),
        }
    }
    // Of two that come up as often, the one the rest can be converted into, then the cheaper.
    let unit = counts.iter().rev().max_by_key(|(c, n)| (*n, rates.is_none_or(|r| r.knows(c))))?.0.to_owned();
    let others = prices.iter().filter(|p| p.currency != unit).map(|p| (p.amount, p.currency.as_str()));
    let converted = match rates {
        Some(r) => r.convert_all(others, &unit),
        None => {
            let mut skipped: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
            for (_, c) in others {
                *skipped.entry(c).or_default() += 1;
            }
            Conversion { values: Vec::new(), skipped: skipped.into_iter().map(|(c, n)| (c.to_owned(), n)).collect() }
        }
    };
    let note = converted.note();
    let from_others = converted.values.len();
    let value = |p: &Money| if p.currency == unit { Some(p.amount) } else { rates?.convert(p.amount, &p.currency, &unit) };
    let mut marked: Vec<(f64, bool)> = prices.iter().enumerate().filter_map(|(i, p)| Some((value(p)?, instant(i)))).filter(|(v, _)| v.is_finite() && *v > 0.0).collect();
    if marked.is_empty() {
        return None;
    }
    marked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let values: Vec<f64> = marked.iter().map(|(v, _)| *v).collect();
    // Price fixers sit alone far below everyone else: a listing well under both the next one
    // and the one three places up is dropped. Real cheap listings come in clusters and survive.
    let mut start = 0;
    while values.len() - start >= 5 && start < (values.len() / 5).max(1) && values[start] < values[start + 1] * 0.6 && values[start] < values[start + 3] * 0.4 {
        start += 1;
    }
    // They also come in small groups. Those only go when every one of them needs the seller:
    // an offer anyone can take at once, at a fraction of what the rest ask, would be gone if
    // the item were worth what the rest ask.
    let group = (2..=values.len().div_ceil(3)).rev().find(|n| values.len() - n >= 5 && values[*n] > values[n - 1] * 4.0 && marked[..*n].iter().all(|(_, instant)| !instant));
    let start = start.max(group.unwrap_or(0));
    // The same at the other end: a lone listing over three times the price three places down
    // is someone's joke, not the market.
    let mut end = values.len();
    while end - start >= 5 && values.len() - end < values.len() / 4 + 1 && values[end - 1] > values[end - 4] * 3.0 {
        end -= 1;
    }
    let kept = &values[start..end];
    // Buyers take the cheap end, so the estimate is the middle of the cheaper half.
    let cheap = &kept[..kept.len().div_ceil(2).max(kept.len().min(5))];
    // With only a handful, the lower of the two in the middle: one hopeful seller is half of them.
    let median = cheap[if kept.len() < 8 { (cheap.len() - 1) / 2 } else { cheap.len() / 2 }];
    let (low, high) = (kept[0], kept[kept.len() - 1]);

    let histogram = if kept.len() >= 4 && high > low { price_bars(kept, currency_short(&unit)) } else { Vec::new() };
    let mut dropped = Vec::new();
    if start > 0 {
        dropped.push(format!("{start} far below the rest, likely bait"));
    }
    if end < values.len() {
        dropped.push(format!("{} far above the rest", values.len() - end));
    }
    Some(Summary {
        median: Money { amount: median, currency: unit },
        low,
        high,
        sample: kept.len(),
        histogram,
        note,
        prices: kept.to_vec(),
        cheap: cheap.len(),
        cheap_range: (cheap[0], cheap[cheap.len() - 1]),
        converted: from_others,
        dropped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_timestamps() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(parse_iso("2026-12-07T10:15:30Z"), Some(1_796_638_530));
        assert_eq!(parse_iso("nope"), None);
    }

    #[test]
    fn ages_and_clocks() {
        assert_eq!(fmt_age(5), "5s");
        assert_eq!(fmt_age(125), "2m");
        assert_eq!(fmt_age(7300), "2h");
        assert_eq!(fmt_age(200_000), "2d");
        assert_eq!(fmt_clock(161), "02:41");
        assert_eq!(fmt_clock(3761), "1:02:41");
        assert_eq!(fmt_span(4320), "1h 12m");
        assert_eq!(fmt_span(230), "3m 50s");
    }

    fn m(a: f64, c: &str) -> Money {
        Money { amount: a, currency: c.into() }
    }

    #[test]
    fn summary_ignores_price_fixers_and_other_currencies() {
        let prices = vec![m(1.0, "chaos"), m(40.0, "chaos"), m(45.0, "chaos"), m(50.0, "chaos"), m(55.0, "chaos"), m(60.0, "chaos"), m(1.0, "divine")];
        let s = summarize(&prices, None).unwrap();
        assert_eq!(s.median.currency, "chaos");
        assert_eq!(s.low, 40.0);
        assert_eq!(s.high, 60.0);
        assert_eq!(s.median.amount, 50.0);
        assert_eq!(s.sample, 5);
        assert_eq!(s.histogram.iter().map(|b| b.count).sum::<u32>(), 5);
    }

    fn bars(prices: &[f64]) -> Vec<(String, u32)> {
        let bars = price_bars(prices, "chaos");
        assert!(bars.len() <= MAX_BARS, "{} bars", bars.len());
        bars.into_iter().map(|b| (b.label, b.count)).collect()
    }

    #[test]
    fn price_bars_stand_at_round_prices() {
        // The dear tail shares the last bar.
        let labels: Vec<String> = bars(&[25.0, 25.0, 27.0, 30.0, 30.0, 30.0, 30.0, 34.0, 60.0, 90.0]).into_iter().map(|(l, _)| l).collect();
        assert_eq!(labels, ["25", "26", "27", "28", "29", "30", "31", "32", "33", "34+"]);
        // Unless there is room for it.
        let asked: Vec<String> = bars(&[25.0, 28.0, 30.0, 30.0, 31.0]).into_iter().map(|(l, n)| format!("{l}:{n}")).collect();
        assert_eq!(asked, ["25:1", "26:0", "27:0", "28:1", "29:0", "30:2", "31:1"]);
        // Nothing is asked at zero.
        assert_eq!(bars(&[2.0, 8.0, 30.0, 44.0, 44.0])[0], ("<5".to_owned(), 1));
        // A spread too fine to label is not cut finer than the labels.
        assert_eq!(bars(&[0.4, 0.401, 0.41, 0.41]), [("0.4".to_owned(), 2), ("0.41".to_owned(), 2)]);
        assert_eq!(bars(&[120.0, 120.4, 121.0, 121.0]), [("120".to_owned(), 2), ("121".to_owned(), 2)]);
        // Prices of a few thousandths of a divine are told apart like their labels.
        let labels: Vec<(String, u32)> = bars(&[0.002, 0.004, 0.004, 0.006]);
        assert_eq!(labels.iter().map(|(l, n)| format!("{l}:{n}")).collect::<Vec<_>>().join(" "), "0.002:1 0.0025:0 0.003:0 0.0035:0 0.004:2 0.0045:0 0.005:0 0.0055:0 0.006:1");
    }

    #[test]
    fn a_price_past_any_real_one_does_not_stop_the_chart() {
        for prices in [[1.0, 1.0, 1.0, 1e20], [0.01, 0.02, 0.03, f64::MAX], [1.0, 2.0, 1e19, 1e20]] {
            let bars = price_bars(&prices, "chaos");
            assert!(bars.len() <= MAX_BARS);
        }
    }

    #[test]
    fn price_bars_never_lose_a_listing() {
        for scale in [0.0004, 0.003, 0.01, 0.07, 0.3, 0.9, 1.0, 13.0, 95.0, 977.0] {
            for spread in [1.01, 1.5, 3.0, 40.0, 900.0] {
                let mut prices: Vec<f64> = (0..40).map(|i| scale * (1.0 + (spread - 1.0) * f64::from(i * i) / 1521.0)).collect();
                prices.sort_by(f64::total_cmp);
                let bars = bars(&prices);
                assert_eq!(bars.iter().map(|b| b.1).sum::<u32>(), 40, "{scale} {spread}");
                let mut labels: Vec<&str> = bars.iter().map(|b| b.0.as_str()).collect();
                labels.dedup();
                assert_eq!(labels.len(), bars.len(), "{labels:?}");
            }
        }
    }

    #[test]
    fn price_bars_say_what_they_hold() {
        let help: Vec<String> = price_bars(&[25.0, 30.0, 30.0, 41.0, 44.0, 60.0, 60.0, 61.0], "chaos").into_iter().map(|b| b.help).collect();
        assert_eq!(help, ["1 listing at 25 chaos", "2 listings at 30 chaos", "No listings here", "2 listings at 41–44 chaos", "No listings here", "No listings here", "No listings here", "3 listings at 60–61 chaos"]);
    }

    #[test]
    fn summary_follows_the_cheap_cluster() {
        // A real spread: a cheap cluster and a long expensive tail.
        let prices: Vec<Money> = [3.0, 5.0, 7.0, 8.0, 10.0, 12.0, 15.0, 20.0, 30.0, 30.0, 40.0, 45.0, 50.0, 60.0, 80.0, 100.0].iter().map(|v| m(*v, "divine")).collect();
        let s = summarize(&prices, None).unwrap();
        assert_eq!(s.low, 3.0, "3 is part of the cheap cluster, not a price fixer");
        assert_eq!(s.high, 100.0);
        assert!(s.median.amount >= 10.0 && s.median.amount <= 15.0, "estimate {} should sit in the cheap half", s.median.amount);
    }

    #[test]
    fn summary_drops_absurd_asks_and_uses_the_cheap_currency() {
        let mut prices: Vec<Money> = [30.0, 100.0, 150.0, 200.0, 250.0, 300.0].iter().map(|v| m(*v, "exalted")).collect();
        prices.extend([1.0, 2.0, 3.0, 5.0, 9763.0].iter().map(|v| m(*v, "divine")));
        // Without rates only the exalted listings can be compared.
        let s = summarize(&prices, None).unwrap();
        assert_eq!(s.median.currency, "exalted");
        assert_eq!((s.low, s.sample), (100.0, 5), "the lone 30 is far below the rest");
        // With rates everything is converted and the troll listing goes.
        let rates = Rates { primary: "divine".into(), per_primary: [("divine".to_owned(), 1.0), ("exalted".to_owned(), 400.0)].into_iter().collect() };
        let s = summarize(&prices, Some(&rates)).unwrap();
        assert_eq!(s.median.currency, "exalted");
        assert!(s.high <= 5.0 * 400.0, "high {} still includes the 9763 div listing", s.high);
    }

    #[test]
    fn a_tie_goes_to_the_currency_with_a_rate() {
        let rates = Rates { primary: "divine".into(), per_primary: [("divine".to_owned(), 1.0), ("chaos".to_owned(), 250.0)].into_iter().collect() };
        for first in [["chaos", "odd-coin"], ["odd-coin", "chaos"]] {
            let prices = [m(3.0, first[0]), m(5.0, first[1]), m(6.0, "chaos"), m(7.0, "chaos")];
            let s = summarize(&prices, Some(&rates)).unwrap();
            assert_eq!(s.median.currency, "chaos", "{first:?}");
        }
        // Without rates, the currency of the cheapest.
        assert_eq!(summarize(&[m(3.0, "chaos"), m(1.0, "divine")], None).unwrap().median.currency, "chaos");
    }

    #[test]
    fn summary_of_nothing() {
        assert!(summarize(&[], None).is_none());
    }

    fn ask(v: f64, seller: &str, days: i64, instant: bool) -> Ask {
        Ask { money: m(v, "chaos"), seller: seller.into(), age: Some(days * 86_400), instant }
    }

    #[test]
    fn a_seller_counts_once_and_old_listings_do_not() {
        let mut asks = vec![ask(5.0, "a", 0, true), ask(5.0, "a", 0, true), ask(5.5, "a", 0, true)];
        asks.extend([ask(8.0, "b", 60, false), ask(9.0, "c", 60, true)]);
        asks.extend(["d", "e", "f"].map(|s| ask(10.0, s, 1, false)));
        let s = summarize_asks(&asks, None).unwrap();
        // b has waited two months for someone to whisper; c can be bought right now.
        assert_eq!(s.prices, vec![5.0, 9.0, 10.0, 10.0, 10.0]);
        assert_eq!(s.dropped, vec!["2 more by sellers already counted", "1 listed over two weeks ago and never sold"]);
        assert_eq!((s.cheap, s.sample), (5, 5));
    }

    #[test]
    fn a_group_of_price_fixers_does_not_set_the_price() {
        let asks = |prices: &[f64], instant: bool| -> Vec<Ask> { prices.iter().enumerate().map(|(i, v)| ask(*v, &format!("seller {i}"), 0, instant)).collect() };
        let fixed = [1.0, 1.0, 2.0, 50.0, 55.0, 60.0, 60.0, 70.0, 75.0, 80.0];
        let s = summarize_asks(&asks(&fixed, false), None).unwrap();
        assert_eq!((s.median.amount, s.low, s.sample), (60.0, 50.0, 7));
        assert_eq!(s.dropped, vec!["3 far below the rest, likely bait"]);
        // Three offers anyone can take at 1 or 2 chaos, and nobody does: that is the price.
        let s = summarize_asks(&asks(&fixed, true), None).unwrap();
        assert_eq!((s.median.amount, s.sample), (2.0, 10));
        // One of them is enough to say so.
        let mut mixed = asks(&fixed, false);
        mixed[1].instant = true;
        assert_eq!(summarize_asks(&mixed, None).unwrap().sample, 10);
        // Cheap listings that lead up to the rest are the market, as is a half at a low price.
        for market in [&[3.0, 5.0, 7.0, 8.0, 10.0, 12.0, 15.0, 20.0, 30.0, 30.0][..], &[1.0, 1.0, 1.0, 1.0, 1.0, 10.0, 10.0, 10.0, 10.0, 10.0]] {
            assert_eq!(summarize_asks(&asks(market, false), None).unwrap().sample, 10, "{market:?}");
        }
        // Too few are left to tell who is right.
        assert_eq!(summarize_asks(&asks(&[1.0, 1.0, 50.0, 55.0, 60.0, 65.0], false), None).unwrap().sample, 6);
        // Bait in small change, the item in divines.
        let rates = Rates { primary: "divine".into(), per_primary: [("divine".to_owned(), 1.0), ("chaos".to_owned(), 250.0), ("alch".to_owned(), 1000.0), ("alt".to_owned(), 4000.0)].into_iter().collect() };
        let mut odd: Vec<Ask> = ["alt", "alch", "chaos"].map(|c| Ask { money: m(1.0, c), seller: c.into(), age: None, instant: false }).into();
        odd.extend([2.0, 2.0, 2.5, 3.0, 3.0, 3.0, 4.0].iter().enumerate().map(|(i, v)| Ask { money: m(*v, "divine"), seller: i.to_string(), age: None, instant: false }));
        let s = summarize_asks(&odd, Some(&rates)).unwrap();
        assert_eq!((s.median.amount, s.median.currency.as_str(), s.converted), (2.5, "divine", 3));
    }

    #[test]
    fn old_listings_are_better_than_none() {
        let asks = [ask(5.0, "a", 60, false), ask(6.0, "b", 60, false)];
        assert_eq!(summarize_asks(&asks, None).unwrap().sample, 2);
    }
}
