//! `sextant preview <view>`: run one overlay view as an ordinary window with mock data. Rune's
//! headless flags work here (`--snap out.png --scene rare`), which overlays themselves cannot do.

use rune::{App, AppSpec, Cx, El, col};

use super::model::*;
use super::panel::{self, PanelState, Tab};
use super::theme::pal;
use super::{grid, hud, trades};
use crate::bus::Bus;

/// Runs the named preview. `args` are the remaining CLI arguments (headless flags).
pub fn run(view: &str, args: Vec<String>) -> Result<(), String> {
    let argv = std::iter::once("sextant-preview".to_owned()).chain(args);
    match view {
        "panel" => {
            let spec = AppSpec {
                scenes: &[
                    ("rare", |_| {}),
                    ("unique", |s| *s = mock_panel_unique()),
                    ("inspect", |s| s.tab = Tab::Inspect),
                    ("map", |s| { *s = mock_panel_map(); s.tab = Tab::Inspect; }),
                    ("market", |s| { s.tab = Tab::Market; s.market = mock_search(); s.market.status = SearchStatus::Done; s.market_title = "Headhunter Leather Belt".into(); }),
                    ("history", |s| { s.tab = Tab::Trends; s.trends = mock_trends(); }),
                    ("stash", |s| { s.tab = Tab::Stash; s.stash = mock_stash(); }),
                    ("stash-signed-out", |s| { s.tab = Tab::Stash; s.stash = StashView { supported: true, ..Default::default() }; }),
                    ("poe2", |s| { s.switch_game(true); s.tab = Tab::Trends; s.trends = mock_trends(); s.leagues = ["Covens".into(), "Runes of Aldur".into()]; }),
                    ("single", |s| { s.single = true; }),
                    ("saved", |s| { s.tab = Tab::Market; s.saved = vec![(1, "Headhunter Leather Belt".into()), (2, "Divine Orb".into()), (3, "Mageblood Heavy Belt".into())]; }),
                    ("empty", |s| { *s = PanelState::new(Bus::dead()); s.game = "PoE 2".into(); s.league = "Standard".into(); }),
                    ("notice", |s| s.set_notice(3, "Nothing was copied. Hover an item in the game and press the hotkey again.", Tone::Warn)),
                    ("loading", |s| { s.search = SearchView { status: SearchStatus::Loading, ..Default::default() }; }),
                ],
                ..AppSpec::new("Sextant panel preview", (panel::PANEL_WIDTH + 48.0, 900.0), mock_panel_rare, panel_host)
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "trades" => {
            let spec = AppSpec {
                scenes: &[("default", |_: &mut trades::TradesState| {}), ("compact", |s: &mut trades::TradesState| s.compact = true)],
                ..AppSpec::new("Sextant trades preview", (trades::TRADES_WIDTH + 48.0, 520.0), mock_trades, |s, cx| backdrop().child(trades::view(s, cx)))
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "hud" => {
            let spec = AppSpec::new("Sextant hud preview", (hud::HUD_WIDTH + 48.0, 420.0), mock_hud, |s, cx| backdrop().child(hud::view(s, cx)));
            App::new(spec).args(argv).run();
            Ok(())
        }
        "grid" => {
            let spec = AppSpec::new("Sextant grid preview", (960.0, 540.0), mock_grid, |s, cx| backdrop().padding(0.0).child(grid::view(s, cx)));
            App::new(spec).args(argv).run();
            Ok(())
        }
        "toast" => {
            let spec = AppSpec::new("Sextant toast preview", (560.0, 80.0), || hud::ToastState { text: "Rate limited by the trade site · retry in 12s".into(), tone: Tone::Warn, busy: false }, |s, cx| backdrop().child(hud::toast_view(s, cx)));
            App::new(spec).args(argv).run();
            Ok(())
        }
        other => Err(format!("unknown preview “{other}” (try: panel, trades, hud, grid, toast)")),
    }
}

/// Stand-in for the game behind the overlay, so translucency and shadows are judged honestly.
fn backdrop() -> El {
    col().w_full().h_full().padding(24.0).linear_gradient(160.0, [(0.0, rune::color::hex("#3a2f25").unwrap()), (0.5, rune::color::hex("#1d2a2e").unwrap()), (1.0, rune::color::hex("#0e0f13").unwrap())])
}

fn panel_host(s: &PanelState, cx: &mut Cx<PanelState>) -> El {
    let _ = pal();
    backdrop().child(panel::view(s, cx))
}

fn base_panel() -> PanelState {
    let mut s = PanelState::new(Bus::dead());
    s.game = "PoE 1".into();
    s.league = "Covens".into();
    s.leagues = ["Covens".into(), "Runes of Aldur".into()];
    s
}

pub fn mock_search() -> SearchView {
    let l = |amount: f64, cur: &str, count: u32, who: &str, presence: Presence, age: &str, detail: &str, instant: bool| ListingRow {
        price: Some(Money { amount, currency: cur.into() }),
        count,
        seller: format!("{who}#1234"),
        character: who.into(),
        presence,
        age: age.into(),
        detail: detail.into(),
        instant,
        can_whisper: true,
    };
    SearchView {
        status: SearchStatus::Done,
        total: 137,
        listings: vec![
            l(45.0, "chaos", 1, "Zana_Mapper", Presence::Online, "4m", "ilvl 84", false),
            l(50.0, "chaos", 3, "ExileOfWraeclast", Presence::Online, "12m", "ilvl 86", true),
            l(55.0, "chaos", 1, "ScionGoBrr", Presence::Afk, "1h", "ilvl 85", false),
            l(60.0, "chaos", 1, "Kirac_Enjoyer", Presence::Online, "2h", "ilvl 84", false),
            l(0.4, "divine", 2, "a_very_long_character_name_here", Presence::Online, "3h", "ilvl 83", true),
            l(70.0, "chaos", 1, "MavenWitness", Presence::Offline, "9h", "ilvl 86", false),
            l(75.0, "chaos", 1, "TujenHaggler", Presence::Online, "1d", "ilvl 84", false),
            l(0.5, "divine", 1, "SirusDied", Presence::Online, "2d", "ilvl 85", false),
        ],
        histogram: vec![("45".into(), 1), ("50".into(), 3), ("55".into(), 1), ("60".into(), 1), ("65".into(), 2), ("70".into(), 1), ("75".into(), 1), ("80+".into(), 1)],
        can_load_more: true,
    }
}

pub fn mock_panel_rare() -> PanelState {
    let mut s = base_panel();
    let stat = |text: &str, kind: &str, tier: &str, enabled: bool, min: Option<f64>, value: f64, searchable: bool| StatRow {
        text: text.into(),
        kind: kind.into(),
        tier: tier.into(),
        enabled,
        min,
        max: None,
        value: Some(value),
        searchable,
    };
    let item = ItemView {
        name: "Havoc Shell".into(),
        base: "Astral Plate".into(),
        rarity: Rarity::Rare,
        tags: vec![
            Tag::new("ilvl 86", Tone::Neutral),
            Tag::new("Quality 20%", Tone::Neutral),
            Tag::new("6L", Tone::Accent),
            Tag::new("Shaper", Tone::Info),
            Tag::new("Crafted", Tone::Info),
        ],
        props: vec![("Armour".into(), "1 842".into()), ("Requires level".into(), "62".into()), ("Strength".into(), "180".into())],
        mods: vec![
            ModView { text: "+12% to all Elemental Resistances".into(), kind: "implicit".into(), ..Default::default() },
            ModView { text: "+124 to maximum Life".into(), kind: "prefix".into(), tier: "T1".into(), roll: Some(0.82), range: "120–129".into() },
            ModView { text: "112% increased Armour".into(), kind: "prefix".into(), tier: "T2".into(), roll: Some(0.45), range: "101–120".into() },
            ModView { text: "+43% to Fire Resistance".into(), kind: "suffix".into(), tier: "T2".into(), roll: Some(0.4), range: "42–45".into() },
            ModView { text: "+38% to Cold Resistance".into(), kind: "suffix".into(), tier: "T3".into(), roll: Some(0.95), range: "36–41".into() },
            ModView { text: "+1 to Level of Socketed Support Gems".into(), kind: "fractured".into(), tier: "".into(), roll: None, range: "".into() },
            ModView { text: "10% of Physical Damage from Hits taken as Fire Damage".into(), kind: "crafted".into(), tier: "".into(), roll: Some(1.0), range: "8–10".into() },
        ],
        warnings: vec![],
        links: vec![("Wiki".into(), "https://www.poewiki.net/wiki/Astral_Plate".into()), ("PoEDB".into(), "https://poedb.tw/us/Astral_Plate".into()), ("Craft of Exile".into(), "https://www.craftofexile.com/".into())],
    };
    let query = QueryView {
        profiles: vec!["Quick".into(), "Exact".into(), "Broad".into(), "Base".into()],
        profile: 0,
        stats: vec![
            stat("+# total to maximum Life", "pseudo", "", true, Some(111.0), 124.0, true),
            stat("+#% total Elemental Resistance", "pseudo", "", true, Some(105.0), 117.0, true),
            stat("#% increased Armour", "explicit", "T2", true, Some(100.0), 112.0, true),
            stat("+#% to all Elemental Resistances", "implicit", "", false, Some(12.0), 12.0, true),
            stat("+# to Level of Socketed Support Gems", "fractured", "", true, Some(1.0), 1.0, true),
            stat("#% of Physical Damage from Hits taken as Fire Damage", "crafted", "", false, Some(9.0), 10.0, true),
            stat("Some new modifier the trade site does not index yet", "explicit", "", false, None, 1.0, false),
        ],
        toggles: vec![
            Toggle { id: "corrupted".into(), label: "Corrupted".into(), state: Some(false) },
            Toggle { id: "mirrored".into(), label: "Mirrored".into(), state: None },
            Toggle { id: "shaper".into(), label: "Shaper".into(), state: Some(true) },
        ],
        ranges: vec![
            RangeFilter { id: "ilvl".into(), label: "Item level".into(), enabled: false, min: Some(86.0), max: None },
            RangeFilter { id: "links".into(), label: "Linked sockets".into(), enabled: true, min: Some(6.0), max: None },
        ],
        choices: vec![
            Choice { id: "status".into(), label: "Sellers".into(), options: vec!["online".into(), "any".into(), "instant buyout".into()], selected: 0 },
            Choice { id: "listed".into(), label: "Listed".into(), options: vec!["any time".into(), "1 day".into(), "3 days".into(), "1 week".into()], selected: 2 },
        ],
        bulk: false,
    };
    s.set_item(1, item, query);
    s.search = mock_search();
    s.estimates = vec![
        Estimate { source: "Trade".into(), value: "≈ 55 chaos".into(), detail: "median of 20 · 45–80".into(), tone: Tone::Accent, trend: vec![] },
        Estimate { source: "poeprices.info".into(), value: "48–62 c".into(), detail: "confidence 81%".into(), tone: Tone::Neutral, trend: vec![] },
    ];
    s
}

pub fn mock_panel_unique() -> PanelState {
    let mut s = base_panel();
    let item = ItemView {
        name: "Headhunter".into(),
        base: "Leather Belt".into(),
        rarity: Rarity::Unique,
        tags: vec![Tag::new("ilvl 84", Tone::Neutral), Tag::new("Corrupted", Tone::Bad)],
        ..Default::default()
    };
    let query = QueryView {
        profiles: vec!["Quick".into(), "Exact".into(), "Broad".into()],
        stats: vec![
            StatRow { text: "+# to maximum Life".into(), kind: "explicit".into(), enabled: false, min: Some(54.0), value: Some(60.0), searchable: true, ..Default::default() },
            StatRow { text: "+# to Strength".into(), kind: "explicit".into(), enabled: false, min: Some(40.0), value: Some(45.0), searchable: true, ..Default::default() },
            StatRow { text: "#% increased Damage with Hits against Rare monsters".into(), kind: "explicit".into(), enabled: false, min: Some(20.0), value: Some(22.0), searchable: true, ..Default::default() },
        ],
        toggles: vec![Toggle { id: "corrupted".into(), label: "Corrupted".into(), state: Some(true) }],
        choices: vec![Choice { id: "status".into(), label: "Sellers".into(), options: vec!["online".into(), "any".into()], selected: 0 }],
        ..Default::default()
    };
    s.set_item(2, item, query);
    s.estimates = vec![
        Estimate { source: "poe.ninja".into(), value: "38.5 div".into(), detail: "214 listed · 7-day −6%".into(), tone: Tone::Accent, trend: vec![44.0, 43.5, 42.0, 41.0, 41.5, 40.0, 38.5] },
        Estimate { source: "Trade".into(), value: "≈ 37 div".into(), detail: "median of 20 · 35–45".into(), tone: Tone::Neutral, trend: vec![] },
    ];
    let mut search = mock_search();
    for (i, l) in search.listings.iter_mut().enumerate() {
        l.price = Some(Money { amount: 35.0 + i as f64 * 1.5, currency: "divine".into() });
        l.detail.clear();
    }
    search.histogram.clear();
    s.search = search;
    s
}

pub fn mock_panel_map() -> PanelState {
    let mut s = base_panel();
    let item = ItemView {
        name: "Forsaken Hollow".into(),
        base: "Crimson Temple Map".into(),
        rarity: Rarity::Rare,
        tags: vec![Tag::new("Tier 16", Tone::Accent), Tag::new("Quantity +98%", Tone::Good), Tag::new("Pack size +34%", Tone::Good)],
        props: vec![("Item Quantity".into(), "+98%".into()), ("Item Rarity".into(), "+54%".into()), ("Monster Pack Size".into(), "+34%".into())],
        mods: vec![
            ModView { text: "Monsters reflect 18% of Elemental Damage".into(), kind: "prefix".into(), ..Default::default() },
            ModView { text: "Players cannot Regenerate Life, Mana or Energy Shield".into(), kind: "suffix".into(), ..Default::default() },
            ModView { text: "Area contains two Unique Bosses".into(), kind: "prefix".into(), ..Default::default() },
            ModView { text: "+40% Monster Elemental Resistances".into(), kind: "suffix".into(), ..Default::default() },
        ],
        warnings: vec![
            WarningView { text: "Monsters reflect 18% of Elemental Damage".into(), note: "Deadly for elemental builds".into(), tone: Tone::Bad },
            WarningView { text: "Players cannot Regenerate Life, Mana or Energy Shield".into(), note: "No regeneration".into(), tone: Tone::Warn },
            WarningView { text: "Area contains two Unique Bosses".into(), note: "Good: extra boss drops".into(), tone: Tone::Good },
        ],
        links: vec![("Wiki".into(), "https://www.poewiki.net/wiki/Crimson_Temple_Map".into())],
    };
    s.set_item(4, item, QueryView::default());
    s
}

pub fn mock_trades() -> trades::TradesState {
    let mut s = trades::TradesState::new(Bus::dead());
    s.quick = vec!["1 min".into()];
    s.overflow = 2;
    s.cards = vec![
        TradeCard {
            id: 1, incoming: true, player: "ExileOfWraeclast".into(), item: "Havoc Shell Astral Plate".into(),
            price: Some(Money { amount: 55.0, currency: "chaos".into() }), league: "Covens".into(),
            location: "Stash tab “Sell 1” · left 3, top 5".into(), message: String::new(), age: "12s".into(),
            joined: true, repeats: 1, highlighted: true, expanded: true,
        },
        TradeCard {
            id: 2, incoming: true, player: "a_very_long_character_name_goes_here".into(), item: "Headhunter Leather Belt".into(),
            price: Some(Money { amount: 38.0, currency: "divine".into() }), league: "Covens".into(),
            location: "Stash tab “$$$” · left 11, top 2".into(), message: "can do 36 div right now if that works".into(), age: "1m".into(),
            joined: false, repeats: 3, highlighted: false, expanded: false,
        },
        TradeCard {
            id: 3, incoming: false, player: "Zana_Mapper".into(), item: "10 Chaos Orb".into(),
            price: Some(Money { amount: 1.0, currency: "divine".into() }), league: "Covens".into(),
            location: String::new(), message: String::new(), age: "3m".into(),
            joined: false, repeats: 1, highlighted: false, expanded: false,
        },
    ];
    s
}

pub fn mock_trends() -> TrendsView {
    let row = |name: &str, amount: f64, currency: &str, change: f32, detail: &str| TrendRow {
        name: name.into(),
        value: Some(Money { amount, currency: currency.into() }),
        change: Some(change),
        trend: (0..7).map(|i| change * i as f32 / 6.0 + if i % 2 == 0 { 1.5 } else { -1.0 }).collect(),
        icon: String::new(),
        detail: detail.into(),
    };
    TrendsView {
        categories: ["Currency", "Fragment", "Divination Card", "Unique Weapon", "Unique Armour", "Skill Gem", "Scarab"].map(String::from).to_vec(),
        category: 0,
        rows: vec![
            row("Mirror of Kalandra", 412.0, "divine", 3.0, "38 listed"),
            row("Mirror Shard", 21.0, "divine", -2.0, "112 listed"),
            row("Divine Orb", 186.0, "chaos", 12.0, ""),
            row("Sacred Orb", 64.0, "chaos", -18.0, "41 listed"),
            row("Exalted Orb", 14.5, "chaos", 0.2, ""),
            row("Orb of Annulment", 6.2, "chaos", 4.0, ""),
        ],
        note: "poe.ninja · Standard · 7-day change · updated 4 min ago".into(),
    }
}

pub fn mock_stash() -> StashView {
    let row = |name: &str, count: u32, amount: f64, currency: &str, tab: &str| StashRow { name: name.into(), count, total: Money { amount, currency: currency.into() }, tab: tab.into(), icon: String::new() };
    StashView {
        supported: true,
        signed_in: true,
        total: Some(Money { amount: 38.4, currency: "divine".into() }),
        total_alt: "≈ 7142 chaos".into(),
        history: vec![5200.0, 5350.0, 5100.0, 6020.0, 6400.0, 7142.0],
        delta: "+4 div in 2h".into(),
        tabs: vec![("Currency".into(), "21.3 div".into()), ("Fragments".into(), "6.1 div".into()), ("Div cards".into(), "5.8 div".into()), ("Dump 1".into(), "3.9 div".into()), ("Maps".into(), "240 c".into())],
        items: vec![row("Divine Orb", 14, 14.0, "divine", "Currency"), row("The Doctor", 1, 4.6, "divine", "Div cards"), row("Chaos Orb", 812, 4.4, "divine", "Currency"), row("Awakened Sextant", 60, 150.0, "chaos", "Currency")],
        updated: "3m ago".into(),
        unvalued: 214,
        ..Default::default()
    }
}

pub fn mock_hud() -> hud::HudState {
    let mut s = hud::HudState::new(Bus::dead());
    s.view = HudView {
        poe2: false,
        show_guide: true,
        show_session: true,
        act: "Act 2".into(),
        steps: vec![
            GuideStep { text: "Take the waypoint in The Crossroads".into(), zone: "The Crossroads".into(), done: true, ..Default::default() },
            GuideStep {
                text: "The Broken Bridge".into(),
                zone: "The Broken Bridge".into(),
                current: true,
                tags: vec![Tag::new("Waypoint", Tone::Info)],
                tasks: vec![("Get the waypoint".into(), false, vec![]), ("Kill Kraityn".into(), false, vec!["He is at the far end of the bridge".into()]), ("Logout to town".into(), false, vec![])],
                ..Default::default()
            },
            GuideStep { text: "Find the Trial of Ascendancy in The Crypt Level 1".into(), zone: "The Crypt Level 1".into(), optional: true, tags: vec![Tag::new("trial", Tone::Info)], ..Default::default() },
            GuideStep { text: "Head through The Chamber of Sins to Level 2".into(), zone: "The Chamber of Sins Level 1".into(), ..Default::default() },
        ],
        area: "The Broken Bridge".into(),
        area_time: "02:41".into(),
        stats: vec![("Session".into(), "1h 12m".into()), ("Areas/h".into(), "14.2".into()), ("Avg".into(), "3m 50s".into()), ("Deaths".into(), "2".into()), ("Levels".into(), "+6".into())],
    };
    s
}

pub fn mock_grid() -> grid::GridState {
    let game = [0.0, 0.0, 960.0, 540.0];
    grid::GridState {
        view: GridView { game, grid: grid::stash_rect(960.0, 540.0, false), poe2: false, cells: 12, cell: Some([3, 5, 2, 3]), label: "Havoc Shell → ExileOfWraeclast".into(), show_grid: true },
        ..Default::default()
    }
}
