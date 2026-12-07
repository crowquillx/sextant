//! Turning fetched trade listings into display rows and a price summary.

use sextant_net::{ExchangeListing, Listing, OnlineStatus, Rates};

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

/// One display row per listing, merging consecutive listings by the same account at the same
/// price. Returns the rows and, for each row, the index of the listing a whisper should use.
pub fn listing_rows(listings: &[Listing], now: i64) -> (Vec<ListingRow>, Vec<usize>) {
    let mut rows: Vec<ListingRow> = Vec::new();
    let mut index: Vec<usize> = Vec::new();
    let mut last: Option<(&str, Option<(f64, &str)>)> = None;
    for (i, l) in listings.iter().enumerate() {
        let key = (l.account.as_str(), l.price.as_ref().map(|p| (p.amount, p.currency.as_str())));
        if last == Some(key)
            && let Some(row) = rows.last_mut()
        {
            row.count += 1;
            continue;
        }
        last = Some(key);
        let mut detail = Vec::new();
        if let Some(n) = l.item.stack_size.filter(|n| *n > 1) {
            detail.push(format!("×{n}"));
        }
        if let Some(il) = l.item.ilvl.filter(|v| *v > 0) {
            detail.push(format!("ilvl {il}"));
        }
        if l.item.corrupted {
            detail.push("corrupted".into());
        }
        rows.push(ListingRow {
            price: l.price.as_ref().map(|p| Money { amount: p.amount, currency: p.currency.clone() }),
            count: 1,
            seller: l.account.clone(),
            character: l.character.clone().unwrap_or_default(),
            presence: presence(l.status),
            age: age_of(l.indexed.as_deref(), now),
            detail: detail.join(" · "),
            instant: l.instant_buyout,
            can_whisper: l.whisper.is_some() || l.whisper_token.is_some(),
        });
        index.push(i);
    }
    (rows, index)
}

/// Rows for bulk exchange offers: the price is what you pay per one unit you get.
pub fn exchange_rows(listings: &[ExchangeListing], now: i64) -> Vec<ListingRow> {
    listings
        .iter()
        .filter_map(|l| {
            let o = l.offers.first()?;
            let per_unit = if o.get_amount > 0.0 { o.pay_amount / o.get_amount } else { o.pay_amount };
            let ratio = if o.pay_amount >= o.get_amount {
                format!("{} : 1", fmt_amount(o.pay_amount / o.get_amount.max(f64::MIN_POSITIVE)))
            } else {
                format!("1 : {}", fmt_amount(o.get_amount / o.pay_amount.max(f64::MIN_POSITIVE)))
            };
            let stock = o.stock.map(|s| format!("stock {s}")).unwrap_or_default();
            Some(ListingRow {
                price: Some(Money { amount: per_unit, currency: o.pay_currency.clone() }),
                count: 1,
                seller: l.account.clone(),
                character: l.character.clone().unwrap_or_default(),
                presence: presence(l.status),
                age: age_of(l.indexed.as_deref(), now),
                detail: [ratio, stock].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "),
                instant: false,
                can_whisper: l.whisper.is_some() || o.pay_whisper.is_some() || l.whisper_token.is_some(),
            })
        })
        .collect()
}

/// The price summary of a result set.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub median: Money,
    pub low: f64,
    pub high: f64,
    pub sample: usize,
    pub histogram: Vec<(String, u32)>,
}

/// Summarises prices in one currency. With exchange rates every price is converted into the
/// most common currency of the set; without them only prices already in it count.
pub fn summarize(prices: &[Money], rates: Option<&Rates>) -> Option<Summary> {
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
    let unit = counts.iter().max_by_key(|(_, n)| *n)?.0.to_owned();
    let mut values: Vec<f64> = prices
        .iter()
        .filter_map(|p| if p.currency == unit { Some(p.amount) } else { rates.and_then(|r| r.convert(p.amount, &p.currency, &unit)) })
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    // Price fixers sit alone far below everyone else: a listing well under both the next one
    // and the one three places up is dropped. Real cheap listings come in clusters and survive.
    let mut start = 0;
    while values.len() - start >= 5 && start < values.len() / 4 + 1 && values[start] < values[start + 1] * 0.6 && values[start] < values[start + 3] * 0.4 {
        start += 1;
    }
    // The same at the other end: a lone listing over three times the price three places down
    // is someone's joke, not the market.
    let mut end = values.len();
    while end - start >= 5 && values.len() - end < values.len() / 4 + 1 && values[end - 1] > values[end - 4] * 3.0 {
        end -= 1;
    }
    let kept = &values[start..end];
    // Buyers take the cheap end, so the estimate is the middle of the cheaper half.
    let cheap = &kept[..kept.len().div_ceil(2).max(kept.len().min(5))];
    let median = cheap[cheap.len() / 2];
    let (low, high) = (kept[0], kept[kept.len() - 1]);

    let mut histogram = Vec::new();
    if kept.len() >= 4 && high > low {
        const BUCKETS: usize = 8;
        // The last bucket collects the long tail above the 85th percentile.
        let p85 = kept[((kept.len() - 1) as f64 * 0.85) as usize];
        let cap = if p85 > low { p85 } else { high };
        let step = (cap - low) / (BUCKETS - 1) as f64;
        let mut counts = [0u32; BUCKETS];
        for v in kept {
            let i = if step > 0.0 { (((v - low) / step) as usize).min(BUCKETS - 1) } else { 0 };
            counts[i] += 1;
        }
        for (i, n) in counts.iter().enumerate() {
            let at = low + step * i as f64;
            let label = if i == BUCKETS - 1 && high > cap { format!("{}+", fmt_amount(at)) } else { fmt_amount(at) };
            histogram.push((label, *n));
        }
    }
    Some(Summary { median: Money { amount: median, currency: unit }, low, high, sample: kept.len(), histogram })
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
        assert_eq!(s.histogram.iter().map(|(_, n)| n).sum::<u32>(), 5);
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
    fn summary_of_nothing() {
        assert!(summarize(&[], None).is_none());
    }
}
