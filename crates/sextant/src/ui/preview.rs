//! `sextant preview <view>`: run one overlay view as an ordinary window with mock data. Rune's
//! headless flags work here (`--snap out.png --scene rare`), which overlays themselves cannot do.

use rune::{App, AppSpec, Cx, El, col};

use super::model::*;
use super::panel::{self, PanelState, Tab};
use super::theme::pal;
use super::settings::SettingsState;
use super::{grid, hud, trades, tree};
use crate::bus::Bus;

/// Runs the named preview. `args` are the remaining CLI arguments (headless flags).
pub fn run(view: &str, args: Vec<String>) -> Result<(), String> {
    let argv = std::iter::once("sextant-preview".to_owned()).chain(args);
    match view {
        "panel" => {
            let spec = AppSpec {
                scenes: &[
                    ("rare", |_| {}),
                    ("why", |s: &mut PanelState| s.value_open = true),
                    ("why-tested", mock_tested),
                    ("why-poe2", |s| { let (item, query, value, est) = (s.item.clone().unwrap(), s.query.clone(), s.value.clone(), s.estimates.clone()); s.switch_game(true); s.tab = Tab::Price; s.single = true; s.set_item(1, item, query); s.value = value; s.estimates = est; s.leagues = ["Covens".into(), "Standard".into()]; }),
                    ("unique", |s| *s = mock_panel_unique()),
                    ("unidentified", |s| { *s = mock_panel_unique(); s.estimates.clear(); s.candidates = [("Headhunter", "≈ 75 div"), ("Screams of the Desiccated", "≈ 90 chaos"), ("Cyclopean Coil", "≈ 3 chaos"), ("Bear's Girdle", "≈ 2 chaos")].map(|(n, p)| Candidate { name: n.into(), price: p.into(), unsure: false }).into(); }),
                    ("inspect", |s| s.tab = Tab::Inspect),
                    ("map", |s| { *s = mock_panel_map(); s.tab = Tab::Inspect; }),
                    ("market", |s| { s.tab = Tab::Market; s.market = mock_search(); s.market.status = SearchStatus::Done; s.market_title = "Headhunter Leather Belt".into(); }),
                    ("build", |s| { s.tab = Tab::Build; s.build = mock_build(); }),
                    ("build-gear", |s| { s.tab = Tab::Build; s.build = mock_build(); s.build_section = 1; }),
                    ("build-stats", |s| { s.tab = Tab::Build; s.build = mock_build(); s.build_section = 3; }),
                    ("build-real", |s| { s.tab = Tab::Build; s.build = real_build(); s.build_section = 1; }),
                    ("build-real-stats", |s| { s.tab = Tab::Build; s.build = real_build(); s.build_section = 3; }),
                    ("build-tree", |s| { s.tab = Tab::Build; s.build = mock_build(); s.build_section = 2; }),
                    ("build-details", |s| { s.tab = Tab::Build; s.build = mock_build(); s.build_ui.details = true; }),
                    ("build-library", |s| { s.switch_game(true); s.tab = Tab::Build; s.build = mock_library(); s.build_section = super::panel_tools::BUILD_LIBRARY; s.build_ui.row = Some(2); }),
                    ("build-duplicate", |s| { s.tab = Tab::Build; s.build = BuildView { duplicate: Some(DuplicateView { name: "Ice Shot Deadeye".into(), existing: "My league starter".into() }), ..mock_build() }; }),
                    ("build-export", |s| { s.switch_game(true); s.tab = Tab::Build; s.build = BuildView { export: Some(mock_export()), can_export: true, ..mock_build() }; }),
                    ("build-real-clusters", |s| { s.tab = Tab::Build; s.build = real_cluster_build(); s.build_section = 2; }),
                    ("build-empty", |s| { s.tab = Tab::Build; s.build = BuildView { library: mock_build().library.into_iter().take(1).map(|r| LibraryRow { active: false, ..r }).collect(), import_hint: mock_build().import_hint, ..Default::default() }; }),
                    ("regex", |s| { s.tab = Tab::Tools; s.adopt_tools(mock_tools()); }),
                    ("strings", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools_section = 1; }),
                    ("sheets", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools_section = 2; }),
                    ("sheets-search", |s| { s.tab = Tab::Tools; s.tools = mock_tools_search(); s.tools_section = 2; s.local.sheet_search = rune::TextEdit::new("scarab"); }),
                    ("sheets-other-game", |s| { s.tab = Tab::Tools; s.tools = mock_tools_search(); s.tools.sheet = usize::MAX; s.tools.current.other_game = true; s.tools.current.title = "Precursor tablets".into(); s.tools_section = 2; }),
                    ("map-profile", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools_section = super::panel_tools::MAP_CHECK_SECTION; }),
                    ("map-profile-changed", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools_section = super::panel_tools::MAP_CHECK_SECTION; s.local.profile_changed_only = true; }),
                    ("map-profile-none", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools.profile = MapProfileView { build: "Ice Shot Deadeye".into(), exists: false, own: Vec::new(), errors: Vec::new(), settings_errors: Vec::new(), summary: String::new(), rules: mock_profile().rules.into_iter().map(|r| ProfileRuleView { state: 0, ..r }).collect(), ..mock_profile() }; s.tools_section = super::panel_tools::MAP_CHECK_SECTION; }),
                    ("map-profile-no-build", |s| { s.tab = Tab::Tools; s.tools = mock_tools(); s.tools.profile = MapProfileView { rules: mock_profile().rules.into_iter().map(|r| ProfileRuleView { state: 0, ..r }).collect(), ..Default::default() }; s.tools_section = super::panel_tools::MAP_CHECK_SECTION; }),
                    ("map-safe", |s| { *s = mock_panel_map(); s.tab = Tab::Inspect; if let Some(i) = &mut s.item { i.map = Some(MapCheckView { headline: "Nothing dangerous · 1 you want".into(), tone: Tone::Good, dangers: Vec::new(), unknown: Vec::new(), broken_rules: Vec::new(), profile: "Rated with the general settings".into(), ..mock_map_check() }); } }),
                    ("map-unknown", |s| { *s = mock_panel_map(); s.tab = Tab::Inspect; if let Some(i) = &mut s.item { i.map = Some(MapCheckView { headline: "No known danger · 1 not checked".into(), tone: Tone::Neutral, dangers: Vec::new(), good: Vec::new(), broken_rules: Vec::new(), ..mock_map_check() }); } }),
                    ("guide", |s| { s.tab = Tab::Tools; s.tools_section = 3; s.logs.guide = mock_guide_panel(); }),
                    ("guide-whole-act", |s| { s.tab = Tab::Tools; s.tools_section = 3; s.logs.guide = mock_guide_panel(); s.logs.whole_act = true; s.logs.gem_filter = rune::TextEdit::new("flame"); }),
                    ("guide-unknown-class", |s| { s.tab = Tab::Tools; s.tools_section = 3; s.logs.guide = GuidePanelView { character: "No character named yet: the guide follows whoever is playing".into(), class: String::new(), start_gems: None, images_note: "The route names 3 layout pictures for this zone; none of them is in /games/layouts.".into(), ..mock_guide_panel() }; }),
                    ("guide-edit", |s| { s.tab = Tab::Tools; s.tools_section = 3; s.logs.editing = true; s.logs.set_guide(GuidePanelView { edit: Some(mock_guide_edit()), ..mock_guide_panel() }); }),
                    ("guide-done", |s| { s.tab = Tab::Tools; s.tools_section = 3; s.logs.guide = GuidePanelView { finished: true, fraction: 1.0, progress: "All 212 steps done".into(), zone: String::new(), here: String::new(), ..mock_guide_panel() }; }),
                    ("session", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = mock_session_panel(); }),
                    ("session-paused", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = SessionPanelView { paused: true, pinned: false, character_note: "Picked up from the log (the first character seen levelling up or dying since the last login). Pin it if a party member was picked instead.".into(), log_warning: "This log is written by a Japanese client, which Sextant cannot read beyond area changes: no trade cards, level-ups, deaths or AFK state.".into(), ..mock_session_panel() }; }),
                    ("session-new", |s| { s.tab = Tab::Tools; s.tools_section = 4; let m = mock_session_panel(); s.logs.session = SessionPanelView { totals: m.totals.iter().take(2).cloned().collect(), by_kind: Vec::new(), splits: Vec::new(), summary: String::new(), area: "Felled Hideout · Hideout · 00:41".into(), ..m }; }),
                    ("session-maps", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = mock_session_panel(); s.logs.session_tab = 1; }),
                    ("session-levels", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = mock_session_panel(); s.logs.session_tab = 2; }),
                    ("session-log", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = mock_session_panel(); s.logs.session_tab = 3; }),
                    ("session-log-chat", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = mock_session_panel(); s.logs.session_tab = 3; s.logs.log_chatter = true; }),
                    ("session-empty", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session = SessionPanelView { character: "No character yet".into(), character_note: "The log names a character when it levels up, dies or is asked about with /whois. Until then deaths and levels cannot be told apart from a party member's.".into(), log: vec![("File".into(), "Client.txt has not been found; Settings → System says where Sextant looked.".into())], ..Default::default() }; }),
                    ("trade-log", |s| { s.tab = Tab::Tools; s.tools_section = 5; s.logs.trades = mock_trades_panel(); }),
                    ("trade-log-empty", |s| { s.tab = Tab::Tools; s.tools_section = 5; s.logs.trades = TradesPanelView { hideout: "Not known yet. Until you have entered your hideout twice, or set it in settings, a buyer joining any hideout you stand in counts as arrived.".into(), ..Default::default() }; }),
                    ("sales", |s| { s.switch_game(true); s.leagues = ["Covens".into(), "Runes of Aldur".into()]; s.tab = Tab::Sales; s.sales = mock_sales(); }),
                    ("sales-poe1", |s| { s.tab = Tab::Sales; s.sales = mock_sales(); }),
                    ("sales-open", |s| { s.switch_game(true); s.tab = Tab::Sales; s.sales = mock_sales(); s.local.sale_open = Some(s.sales.rows[0].id.clone()); }),
                    ("sales-exported", |s| { s.switch_game(true); s.tab = Tab::Sales; s.sales = SalesView { export_note: "Exported 212 sales to /state/sextant/exports/march.csv".into(), ..mock_sales() }; s.local.export_name = rune::TextEdit::new("march"); }),
                    ("sales-expired", |s| { s.switch_game(true); s.tab = Tab::Sales; s.sales = SalesView { expired: true, error: "pathofexile.com no longer accepts the stored session (POESESSID). Sign in again.".into(), poll: "Checks itself every 15 min · paused: the session has expired".into(), ..mock_sales() }; }),
                    ("sales-no-rates", |s| { s.switch_game(true); s.tab = Tab::Sales; s.sales = SalesView { converted: None, converted_note: "Prices from poe.ninja are not loaded, so the income cannot be added up in one currency.".into(), days: Vec::new(), ..mock_sales() }; }),
                    ("sales-signed-out", |s| { s.tab = Tab::Sales; s.sales = SalesView::default(); }),
                    ("modref", |s| { s.tab = Tab::Inspect; s.modref = mock_modref(); s.modref_open = true; }),
                    ("craft", |s| { s.poe2 = true; s.tab = Tab::Inspect; s.craft = mock_craft(); s.item.as_mut().unwrap().props.clear(); s.item.as_mut().unwrap().mods.truncate(2); }),
                    ("craft-tiers", |s| { s.poe2 = true; s.tab = Tab::Inspect; s.craft = mock_craft(); s.modref_open = true; s.item.as_mut().unwrap().props.clear(); s.item.as_mut().unwrap().mods.truncate(2); }),
                    ("craft-essence", |s| { s.poe2 = true; s.tab = Tab::Inspect; s.craft = mock_craft_essence(); s.item.as_mut().unwrap().props.clear(); s.item.as_mut().unwrap().mods.truncate(2); }),
                    ("craft-none", |s| { s.poe2 = true; s.tab = Tab::Inspect; s.craft = CraftView { chosen: None, ..mock_craft() }; s.modref = mock_modref(); }),
                    ("compare", |s| { s.tab = Tab::Inspect; s.compare = mock_compare(); }),
                    ("compare-pob", |s| { s.tab = Tab::Inspect; s.compare = mock_compare(); s.compare.slots[0].character = Some(mock_character()); }),
                    ("compare-flask", |s| { s.tab = Tab::Inspect; s.compare = CompareView { build: "Level 92 Juggernaut".into(), note: String::new(), slots: vec![CompareSlotView { slot: "Flask 1".into(), name: "Seething Divine Life Flask of Sealing".into(), rarity: Rarity::Magic, mods: vec!["66% reduced Amount Recovered".into(), "Instant Recovery".into(), "Grants Immunity to Bleeding for 4 seconds if used while Bleeding".into()], ..Default::default() }] }; }),
                    ("history", |s| { s.tab = Tab::Trends; s.trends = mock_trends(); }),
                    ("history-starred", |s| { s.tab = Tab::Trends; s.trends = TrendsView { starred: true, sort: TrendSort::Rising, rows: mock_trends().rows.into_iter().filter(|r| r.starred).collect(), ..mock_trends() }; }),
                    ("history-no-stars", |s| { s.tab = Tab::Trends; s.trends = TrendsView { starred: true, stars: 0, rows: Vec::new(), ..mock_trends() }; }),
                    ("stash", |s| { s.tab = Tab::Stash; s.stash = mock_stash(); }),
                    ("scaled", |_| super::theme::set_scale(130)),
                    ("stash-open", |s| { s.tab = Tab::Stash; s.stash = mock_stash(); s.local.stash_tabs_open = true; s.local.stash_compare_open = true; s.local.unvalued_open = s.stash.unvalued_groups.first().map(|g| g.reason.clone()); }),
                    ("stash-partial", |s| { s.tab = Tab::Stash; s.stash = mock_stash_partial(); }),
                    ("stash-expired", |s| { s.tab = Tab::Stash; s.stash = StashView { expired: true, error: "The stored session has expired. Sign in again under Settings → General.".into(), auto: "Timer every 30 min · paused: the session has expired".into(), ..mock_stash() }; }),
                    ("stash-filter", |s| { s.tab = Tab::Stash; s.stash = StashView { filter: StashFilter { text: "orb".into(), kind: "Currency".into(), minimum: 1 }, items_value: "18.4 div".into(), items_total: 2, items: mock_stash().items.into_iter().filter(|r| r.name.contains("Orb")).collect(), ..mock_stash() }; s.local.stash_filter = rune::TextEdit::new("orb"); }),
                    ("stash-first", |s| { s.tab = Tab::Stash; s.stash = StashView { history: vec![7142.0], delta: String::new(), changes: Vec::new(), changes_title: String::new(), changes_note: "This is the first reading; the next one shows what changed.".into(), compare: Vec::new(), history_note: String::new(), auto: "Reads only when you press Refresh (a timer can be set under Settings → Widgets → Stash).".into(), ..mock_stash() }; }),
                    ("stash-signed-out", |s| { s.tab = Tab::Stash; s.stash = StashView { supported: true, ..Default::default() }; }),
                    ("poe2", |s| { s.switch_game(true); s.tab = Tab::Trends; s.trends = mock_trends(); s.leagues = ["Covens".into(), "Runes of Aldur".into()]; }),
                    ("single", |s| { s.single = true; }),
                    ("saved", |s| { s.tab = Tab::Market; s.saved = mock_saved(); s.saved_open = Some(4); }),
                    ("saved-none", |s| s.tab = Tab::Market),
                    ("empty", |s| { *s = PanelState::new(Bus::dead()); s.game = "PoE 2".into(); s.league = "Standard".into(); }),
                    ("recent", |s| { s.recent = mock_recent(); s.recent[0].current = true; s.recent_open = true; }),
                    ("recent-empty", |s| { *s = PanelState::new(Bus::dead()); s.game = "PoE 1".into(); s.league = "Covens".into(); s.recent = mock_recent(); }),
                    ("notice", |s| s.set_notice(3, "Nothing was copied. Hover an item in the game and press the hotkey again.", Tone::Warn)),
                    ("loading", |s| { s.search = SearchView { status: SearchStatus::Loading, ..Default::default() }; }),
                    ("editor", |s| *s = mock_panel_editor()),
                    ("listing-open", |s| { s.search = mock_search_detailed(); s.open_rows[0] = Some(1); }),
                    ("travel-confirm", |s| { s.search = mock_search_detailed(); s.search.listings[0].confirm = true; }),
                    ("partial", |s| { s.search.notes = vec![("Loading the listings stopped early: Rate limited by the trade site: wait 8s. Use “Load more” for the rest.".into(), Tone::Warn), ("The trade site relaxed this search: not every listing matches every filter.".into(), Tone::Warn)]; s.search.status = SearchStatus::RateLimited(8); }),
                    ("stale-prices", |s| mock_price_trouble(s)),
                    ("no-session", |s| { s.league = "Covens (PL12345)".into(); s.search = SearchView { status: SearchStatus::Error("Covens (PL12345) is a private league: the trade site only shows it to a signed-in member. Sign in under Settings → General.".into()), ..Default::default() }; s.estimates.clear(); s.set_note("league", "Covens (PL12345) is a private league: the trade site only shows it to a signed-in member. Sign in under Settings → General.".into(), Tone::Warn); s.price_footer = ("poe.ninja has no prices for private leagues (Covens (PL12345)). Estimates come from the trade search only.".into(), Tone::Warn); }),
                    ("bulk", |s| *s = mock_panel_bulk()),
                    ("exchange", |s| { s.tab = Tab::Market; s.market = mock_exchange(); s.market_title = "40 × Divine Orb for Chaos Orb".into(); s.open_rows[1] = Some(0); }),
                ],
                ..AppSpec::new("Sextant panel preview", (panel::PANEL_WIDTH + 48.0, 900.0), mock_panel_rare, panel_host)
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "trades" => {
            let spec = AppSpec {
                scenes: &[
                    ("default", |_: &mut trades::TradesState| {}),
                    ("compact", |s: &mut trades::TradesState| s.compact = true),
                    ("dnd", |s: &mut trades::TradesState| s.away = vec![("Do Not Disturb is on: whispers do not reach you, so no trade request will arrive. Type /dnd in game to turn it off.".into(), Tone::Bad)]),
                    ("afk-only", |s: &mut trades::TradesState| { s.cards.clear(); s.overflow = 0; s.away = vec![("AFK mode is on: buyers get the auto-reply and may not wait. Auto-reply: “This player is AFK.”".into(), Tone::Warn)]; }),
                    ("done", |s: &mut trades::TradesState| { s.overflow = 0; s.cards[0].stage = TradeStage::Done; s.cards[2].stage = TradeStage::Thanked; }),
                    ("foreign", |s: &mut trades::TradesState| { s.overflow = 0; s.cards.truncate(2); s.cards[0].language = "Korean".into(); s.cards[0].joined_at = "14:02".into(); s.cards[1].language = "Russian".into(); s.cards.push(TradeCard { resend: false, ..s.cards[1].clone() }); s.cards[2].id = 9; s.cards[2].incoming = false; }),
                ],
                ..AppSpec::new("Sextant trades preview", (trades::TRADES_WIDTH + 48.0, 520.0), mock_trades, |s, cx| backdrop().child(trades::view(s, cx)))
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "settings" => {
            let spec = AppSpec {
                scenes: &[
                    ("poe2", |s: &mut SettingsState| s.set_games(false, true)),
                    ("poe2-general", |s: &mut SettingsState| { s.set_games(false, true); s.preview_page("General"); }),
                    ("poe2-widgets", |s: &mut SettingsState| { s.set_games(false, true); s.preview_page("Widgets"); }),
                    ("poe1-price", |s: &mut SettingsState| { s.set_games(true, false); s.preview_page("Price check"); }),
                    ("poe2-hotkeys", |s: &mut SettingsState| { s.set_games(false, true); s.preview_page("Hotkeys"); }),
                    ("general", |s: &mut SettingsState| s.preview_page("General")),
                    ("trade", |s: &mut SettingsState| s.preview_page("Trade")),
                    ("both", |s: &mut SettingsState| s.set_games(true, true)),
                ],
                ..AppSpec::new("Sextant settings preview", (900.0, 700.0), || SettingsState::new(Bus::dead(), crate::config::Config::default()), super::settings::view)
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "hud" => {
            let spec = AppSpec {
                scenes: &[
                    ("default", |_: &mut hud::HudState| {}),
                    ("mapping", |s: &mut hud::HudState| {
                        let v = &mut s.view;
                        v.show_guide = false;
                        v.area = "Mesa · level 83".into();
                        v.area_kind = "Map".into();
                        v.area_time = "03:12".into();
                        v.away = vec![Tag::new("AFK", Tone::Warn), Tag::new("Do Not Disturb", Tone::Bad)];
                        v.map = Some(("T16 Mesa".into(), "04:40".into()));
                        v.monsters = "More than 50 monsters remain".into();
                        v.level = "Level 94 Deadeye · Covens · 1h 12m at this level".into();
                        v.xp_note = String::new();
                        v.splits.clear();
                        v.stats = vec![("Session".into(), "2h 31m".into()), ("Maps".into(), "23".into()), ("Maps / hour".into(), "9.1".into()), ("Average map".into(), "4m 02s".into()), ("Deaths".into(), "1 (+2 party)".into()), ("Levels".into(), "+1".into())];
                    }),
                    ("paused", |s: &mut hud::HudState| { s.view.show_guide = false; s.view.paused = true; s.view.timer = None; }),
                    ("bare", |s: &mut hud::HudState| { let v = &mut s.view; v.show_guide = false; v.area.clear(); v.area_kind.clear(); v.area_time.clear(); v.level.clear(); v.xp_note.clear(); v.splits.clear(); v.stats.clear(); v.timer = None; }),
                    ("guide-only", |s: &mut hud::HudState| s.view.show_session = false),
                ],
                ..AppSpec::new("Sextant HUD preview", (hud::HUD_WIDTH + 48.0, 520.0), mock_hud, |s, cx| backdrop().child(hud::view(s, cx)))
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "grid" => {
            let spec = AppSpec {
                scenes: &[
                    ("default", |_: &mut grid::GridState| {}),
                    // A quad tab: 24 cells a side, the frame as large as the item.
                    ("quad", |s: &mut grid::GridState| { s.view.cells = 24; s.view.cell = Some([17, 9, 2, 4]); s.view.note = "Quad tab".into(); }),
                    // A currency tab: the slot comes from the tab's own layout, and no grid is drawn.
                    ("slot", |s: &mut grid::GridState| { s.view.cell = None; s.view.slot = Some([0.184, 0.018, 0.083, 0.083]); s.view.note = "Currency tab".into(); s.view.label = "$ · Chaos Orb → ExileOfWraeclast".into(); }),
                    ("slot-unknown", |s: &mut grid::GridState| { s.view.cell = None; s.view.note = "Fragment tab: its slots have no grid, and this slot's place is not known; look for the item by name".into(); }),
                    ("marks", |s: &mut grid::GridState| mock_marks(s, 12)),
                    ("marks-quad", |s: &mut grid::GridState| mock_marks(s, 24)),
                    ("calibrated", |s: &mut grid::GridState| s.calibration = [6.0, -4.0, 104.0]),
                ],
                ..AppSpec::new("Sextant grid preview", (960.0, 540.0), mock_grid, |s, cx| backdrop().padding(0.0).child(grid::view(s, cx)))
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "tree" => {
            let spec = AppSpec {
                scenes: &[
                    ("default", |_: &mut tree::TreeState| {}),
                    ("whole", |s: &mut tree::TreeState| { s.cam = [0.0, 0.0]; s.zoom = 0.062; }),
                    ("close", |s: &mut tree::TreeState| { s.cam = [1500.0, -1900.0]; s.zoom = 0.3; s.hover = s.view.nodes.iter().position(|n| n.taken && n.kind == NodeKind::Notable); }),
                    ("poe2", |s: &mut tree::TreeState| { let mut v = (*s.view).clone(); v.poe2 = true; s.set(v); }),
                    ("real", |s: &mut tree::TreeState| s.set(real_tree(sextant_core::Game::Poe1))),
                    ("real-whole", |s: &mut tree::TreeState| { s.set(real_tree(sextant_core::Game::Poe1)); s.cam = [0.0, 0.0]; s.zoom = 0.034; }),
                    ("real-poe2", |s: &mut tree::TreeState| s.set(real_tree(sextant_core::Game::Poe2))),
                    ("stages", |s: &mut tree::TreeState| s.menu = tree::Menu::Specs),
                    ("compare", |s: &mut tree::TreeState| { let mut v = (*s.view).clone(); v.compare = Some(1); for (i, n) in v.nodes.iter_mut().enumerate() { n.diff = if n.taken && i % 7 == 0 { 1 } else if !n.taken && i % 11 == 0 { -1 } else { 0 }; } s.set(v); s.menu = tree::Menu::Compare; }),
                    ("search", |s: &mut tree::TreeState| { s.find = rune::TextEdit::new("projectile"); s.side = false; }),
                    ("no-lists", |s: &mut tree::TreeState| s.side = false),
                    ("real-clusters", |s: &mut tree::TreeState| s.set(real_cluster_tree())),
                    ("empty", |s: &mut tree::TreeState| s.set(TreeView { note: "The passive tree for this game version has not been downloaded yet.".into(), ..Default::default() })),
                ],
                ..AppSpec::new("Sextant tree preview", (1280.0, 800.0), mock_tree, tree::view)
            };
            App::new(spec).args(argv).run();
            Ok(())
        }
        "toast" => {
            let spec = AppSpec::new("Sextant toast preview", (560.0, 80.0), || hud::ToastState { text: "Rate limited by the trade site · retry in 12s".into(), tone: Tone::Warn, busy: false }, |s, cx| backdrop().child(hud::toast_view(s, cx)));
            App::new(spec).args(argv).run();
            Ok(())
        }
        other => Err(format!("unknown preview “{other}” (try: panel, trades, settings, hud, grid, tree, toast)")),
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

fn mock_recent() -> Vec<RecentCheck> {
    [("Doom Loop", Rarity::Rare, "≈ 40 chaos"), ("Headhunter", Rarity::Unique, "≈ 75 div"), ("Divine Orb", Rarity::Currency, "≈ 210 chaos"), ("Vaal Regalia", Rarity::Normal, ""), ("Awakened Multistrike Support", Rarity::Gem, "≈ 3.4 div")]
        .into_iter()
        .enumerate()
        .map(|(i, (name, rarity, worth))| RecentCheck { id: i as u64 + 1, name: name.into(), rarity, worth: worth.into(), current: false })
        .collect()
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
        ..Default::default()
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
        histogram: [("45", 1), ("50", 3), ("55", 1), ("60", 1), ("65", 2), ("70", 0), ("75", 1), ("80+", 1)].iter().map(|(l, n)| PriceBar { label: (*l).into(), help: format!("{n} {} at {l} chaos", if *n == 1 { "listing" } else { "listings" }), count: *n }).collect(),
        histogram_title: "Asking prices in chaos · 10 listings".into(),
        can_load_more: true,
        remaining: 90,
        not_returned: 37,
        ..Default::default()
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
        have: fmt_amount(value),
        reason: if searchable { String::new() } else { "The trade site has no stat for this modifier yet.".into() },
        ..Default::default()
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
        map: None,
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
        ..Default::default()
    };
    s.set_item(1, item, query);
    s.search = mock_search();
    s.estimates = vec![
        Estimate { source: "Trade".into(), value: "≈ 55 chaos".into(), detail: "median of 20 · 45–80".into(), tone: Tone::Accent, note: "~b/o 55 chaos".into(), ..Estimate::default() },
        Estimate { source: "poeprices.info".into(), value: "48–62 c".into(), detail: "confidence 81%".into(), tone: Tone::Neutral, trend: vec![], parts: vec![("+# total maximum Life".into(), 0.46), ("+#% total Elemental Resistance".into(), 0.31)], notes: vec![], note: String::new() },
    ];
    let mark = |level: u8, why: &str| Mark { level, why: why.into(), measured: false };
    s.value = ValueView {
        stats: vec![mark(3, "Life is wanted on every character; a high total"), mark(2, "Elemental resistance is needed on every character"), mark(1, "Already counted in the item's defences"), mark(1, "Already counted in “total Elemental Resistance”"), mark(3, "Skill levels are among the best-paid modifiers"), mark(1, "A bench craft, which anyone can add"), Mark::default()],
        ranges: vec![mark(1, "Rarely matters"), mark(3, "Six links are worth a lot on their own")],
        certainty: Some(Certainty::Medium),
        reasons: vec!["Few of the listings have “+1 to Level of Socketed Support Gems”, which yours has. Tick it for a closer price.".into(), "Sellers disagree: even the cheaper half asks from 45 to 85 chaos.".into()],
        how: vec![
            "Searched the trade site for Astral Plate with the 5 ticked boxes, listings sold by instant buyout or by sellers who are online.".into(),
            "83 match. The cheapest 20 were looked at.".into(),
            "Prices counted: 45, 50, 52, 55, 55, 60, 62, 70, 72, 75, … chaos.".into(),
            "The estimate is the middle of the cheapest 8, since buyers start from the bottom.".into(),
            "Left out: 3 more by sellers already counted, 1 far below the rest, likely bait.".into(),
        ],
        drivers: vec![
            Driver { label: "Linked sockets 6".into(), share: 0.9, note: String::new(), why: String::new() },
            Driver { label: "+1 to Level of Socketed Support Gems".into(), share: 0.8, note: "not ticked".into(), why: String::new() },
            Driver { label: "+124 total to maximum Life".into(), share: 0.8, note: String::new(), why: String::new() },
            Driver { label: "+117% total Elemental Resistance".into(), share: 0.52, note: String::new(), why: String::new() },
        ],
        test: TestView { possible: true, ..Default::default() },
    };
    s
}

/// The rare after its price was tested on the market.
fn mock_tested(s: &mut PanelState) {
    s.value_open = true;
    s.value.certainty = Some(Certainty::High);
    s.value.reasons = vec!["14 prices close together.".into()];
    s.value.test.measured = true;
    let d = |label: &str, share: f32, note: &str| Driver { label: label.into(), share, note: note.into(), why: "312 listings match without it".into() };
    s.value.drivers = vec![d("Linked sockets 6", 0.78, "−78% · ≈ 12 chaos without"), d("+1 to Level of Socketed Support Gems", 0.44, "−44% · ≈ 31 chaos without"), d("+124 total to maximum Life", 0.11, "−11% · ≈ 49 chaos without"), d("+117% total Elemental Resistance", 0.0, "no difference")];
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
        Estimate { source: "poe.ninja".into(), value: "38.5 div".into(), detail: "214 listed · 7-day −6%".into(), tone: Tone::Accent, trend: vec![44.0, 43.5, 42.0, 41.0, 41.5, 40.0, 38.5], parts: vec![], notes: vec![], note: String::new() },
        Estimate { source: "Trade".into(), value: "≈ 37 div".into(), detail: "median of 20 · 35–45".into(), tone: Tone::Neutral, note: "~b/o 37 divine".into(), ..Estimate::default() },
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
        map: Some(mock_map_check()),
    };
    s.set_item(4, item, QueryView::default());
    s
}

/// A whole map check: deadly, warning and wanted lines, a line nothing recognises, harmless
/// ones, and a rule of the player's that was left out.
pub fn mock_map_check() -> MapCheckView {
    let line = |text: &str, label: &str, note: &str, tone: Tone, rule: &str| MapLineView { text: text.into(), label: label.into(), note: note.into(), tone, rule: rule.into() };
    MapCheckView {
        headline: "1 deadly modifier, and 1 warning · 1 you want · 1 not checked".into(),
        tone: Tone::Bad,
        dangers: vec![
            line("Monsters reflect 18% of Elemental Damage", "Elemental reflect", "Your own hits kill you unless the build is reflect-immune", Tone::Bad, "reflect-elemental"),
            line("Players cannot Regenerate Life, Mana or Energy Shield", "No regen", "", Tone::Warn, "no-regen"),
        ],
        good: vec![line("Area contains two Unique Bosses", "Twinned", "", Tone::Good, "twinned")],
        recognised: vec!["+40% Monster Elemental Resistances".into()],
        unknown: vec!["Players have 3% reduced Recovery Rate per nearby Echo of the Verdant".into()],
        profile: "Rated with the map profile of Ice Shot Deadeye".into(),
        broken_rules: vec!["Rule 2 (/(unclosed/): invalid regular expression: unclosed group".into()],
    }
}

pub fn mock_trades() -> trades::TradesState {
    let mut s = trades::TradesState::new(Bus::dead());
    s.quick = vec!["1 min".into()];
    s.overflow = 2;
    s.cards = vec![
        TradeCard {
            id: 1, stage: TradeStage::Open, incoming: true, player: "ExileOfWraeclast".into(), item: "Havoc Shell Astral Plate".into(),
            price: Some(Money { amount: 55.0, currency: "chaos".into() }), league: "Covens".into(),
            location: "Stash tab “Sell 1” · left 3, top 5".into(), message: String::new(), age: "12s".into(),
            joined: true, repeats: 1, highlighted: true, expanded: true,
            other_league: false, guild: "KEEP".into(), left: false, cancelled: 1, chat: vec![(false, "ty, omw".into())],
            language: String::new(), resend: true, joined_at: "14:02".into(), worth: String::new(), worth_tone: Tone::Neutral, selected: true,
        },
        TradeCard {
            id: 2, stage: TradeStage::Open, incoming: true, player: "a_very_long_character_name_goes_here".into(), item: "Headhunter Leather Belt".into(),
            price: Some(Money { amount: 38.0, currency: "divine".into() }), league: "Standard".into(),
            location: "Stash tab “$$$” · left 11, top 2".into(), message: "can do 36 div right now if that works".into(), age: "1m".into(),
            joined: false, repeats: 3, highlighted: false, expanded: false,
            other_league: true, guild: String::new(), left: true, cancelled: 0, chat: vec![(false, "would you take 34?".into()), (true, "36 is fine".into())],
            language: "German".into(), resend: true, joined_at: String::new(), worth: "≈ 7068 chaos".into(), worth_tone: Tone::Neutral, selected: false,
        },
        TradeCard {
            id: 3, stage: TradeStage::Open, incoming: false, player: "Zana_Mapper".into(), item: "25 Orb of Annulment".into(),
            price: Some(Money { amount: 1.0, currency: "divine".into() }), league: "Covens".into(),
            location: String::new(), message: String::new(), age: "3m".into(),
            joined: false, repeats: 1, highlighted: false, expanded: false,
            other_league: false, guild: String::new(), left: false, cancelled: 0, chat: Vec::new(),
            language: String::new(), resend: true, joined_at: String::new(), worth: "≈ 186 chaos · 18% over poe.ninja".into(), worth_tone: Tone::Warn, selected: false,
        },
    ];
    s
}

pub fn mock_guide_edit() -> GuideEditView {
    let row = |text: &str, custom: bool, hidden: bool| GuideEditRow { text: text.into(), custom, hidden, optional: false };
    GuideEditView {
        key: "2/2_2_2/0".into(),
        zone: "The Chamber of Sins Level 1".into(),
        place: "Act 2 · step 34 of 212".into(),
        current: false,
        note: "Skip the left side: the stairs are always north".into(),
        rows: vec![row("Take the waypoint", false, false), row("Look for the trial", false, true), row("Grab the jewel from the chest", true, false), row("Go to Level 2", false, false)],
        missing: 1,
        edited: true,
    }
}

pub fn mock_guide_panel() -> GuidePanelView {
    let row = |pos: usize, zone: &str, objective: &str, level: &str, state: u8, tags: &[(&str, Tone)]| GuideRow { pos, zone: zone.into(), objective: objective.into(), level: level.into(), state, optional: false, tags: tags.iter().map(|(t, tone)| Tag::new(*t, *tone)).collect(), key: format!("2/x/{pos}"), edited: pos == 33, browsed: false };
    GuidePanelView {
        character: "Mira_the_Witch · level 12 Witch".into(),
        class: "Witch".into(),
        acts: (1..=10).map(|n| (n, format!("Act {n}"), n == 2)).collect(),
        progress: "Step 31 of 212 · 14%".into(),
        fraction: 0.14,
        finished: false,
        bandit: Some(1),
        league_start: true,
        auto_resync: true,
        here: "The Crossroads".into(),
        steps: vec![
            row(27, "The Southern Forest", "Go to the Forest Encampment", "13", 0, &[("Town", Tone::Neutral)]),
            row(28, "The Old Fields", "Find The Crossroads", "14", 0, &[]),
            row(29, "The Crossroads", "Take the waypoint, then go to The Broken Bridge", "15", 0, &[("Waypoint", Tone::Info)]),
            row(30, "The Broken Bridge", "Kill Kraityn", "16", 1, &[("Waypoint", Tone::Info), ("Boss", Tone::Bad)]),
            row(31, "The Fellshrine Ruins", "Go to The Crypt", "16", 2, &[]),
            GuideRow { optional: true, ..row(32, "The Crypt Level 1", "Find the Trial of Ascendancy", "17", 2, &[("Trial", Tone::Accent), ("Has waypoint", Tone::Neutral)]) },
            row(33, "The Chamber of Sins Level 1", "Take the waypoint and go to Level 2", "17", 2, &[("Waypoint", Tone::Info)]),
            row(34, "The Chamber of Sins Level 2", "Kill Fidelitas and take Maligaro's Spike", "18", 2, &[("Boss", Tone::Bad), ("Reward", Tone::Good)]),
            row(35, "The Riverways", "Take the waypoint, go to The Western Forest", "19", 2, &[("Waypoint", Tone::Info)]),
            row(36, "The Western Forest", "Kill Alira, open the pass", "20", 2, &[("Boss", Tone::Bad), ("Unverified", Tone::Warn)]),
            row(37, "The Weaver's Chambers", "Kill the Weaver", "21", 2, &[("Boss", Tone::Bad), ("Reward", Tone::Good)]),
            row(38, "The Wetlands", "Kill Oak", "22", 2, &[("Boss", Tone::Bad)]),
            row(39, "The Vaal Ruins", "Break the seal", "23", 2, &[]),
            row(40, "The Northern Forest", "Go to The Caverns", "24", 2, &[("Waypoint", Tone::Info)]),
        ],
        zone: "The Broken Bridge".into(),
        objective: "Kill Kraityn".into(),
        level: "Area level 16 · recommended level 16–18 · you are 2 levels below".into(),
        level_tone: Tone::Warn,
        tags: vec![Tag::new("Waypoint", Tone::Info), Tag::new("Boss", Tone::Bad)],
        side_zones: vec!["The Fellshrine Ruins".into()],
        tasks: vec![("Get the waypoint".into(), false, vec![]), ("Kill Kraityn".into(), false, vec!["He is at the far end of the bridge".into()]), ("Look for the crafting recipe".into(), true, vec![]), ("Logout to town".into(), false, vec![])],
        quests: vec![QuestRewards { quest: "Intruders in Black".into(), npc: "Greust".into(), choose: vec![("Herald of Thunder".into(), true), ("Herald of Ice".into(), true), ("Herald of Ash".into(), true), ("Skill book".into(), false)], vendor: vec!["Clarity".into(), "Wrath (Yeena)".into()], hidden: 1 }],
        recipes: vec!["+# to maximum Life (rank 1)".into()],
        start_gems: Some(("Fireball".into(), "Arcane Surge Support".into())),
        build_gems: vec!["Flame Wall (Nessa, level 4)".into()],
        images: Vec::new(),
        images_note: String::new(),
        saved: vec![("Bog_Ranger".into(), "Act 7 · The Causeway".into()), (String::new(), "Act 1 · The Twilight Strand".into())],
        note: "Kraityn's archers hit hard: bring a life flask.".into(),
        guides: vec![("a1".into(), "Speedrun".into())],
        guide: Some("a1".into()),
        rewards: crate::engine::guide_edit::REWARD_FILTERS.iter().map(|(id, label)| ((*id).into(), (*label).into(), *id != "vendor")).collect(),
        edit: None,
    }
}

pub fn mock_session_panel() -> SessionPanelView {
    let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    SessionPanelView {
        character: "Mira_the_Witch · level 94 Occultist · Covens".into(),
        character_note: "Set by you. Deaths, level-ups and the guide follow this character only.".into(),
        candidates: vec![("Mira_the_Witch".into(), "level 94 Occultist · Covens".into(), true), ("Bog_Ranger".into(), "level 71 Pathfinder".into(), false)],
        pinned: true,
        paused: false,
        area: "Mesa (level 83) · Map · 03:12".into(),
        summary: "Session 2h 31m · 23 maps (9.1 an hour, 4m 2s each) · 1 death · +1 level · Mira_the_Witch, level 94 Occultist".into(),
        earlier: vec![
            ("Dec 6 19:40".into(), "Session 3h 2m · 31 maps (10.2 an hour, 3m 51s each) · 0 deaths · +2 levels · Mira_the_Witch, level 93 Occultist".into()),
            ("Dec 5 21:15".into(), "Session 48m 10s · 6 maps (7.5 an hour, 4m 40s each) · 2 deaths · Mira_the_Witch, level 92 Occultist".into()),
        ],
        totals: vec![
            pair("Started", "Dec 7 10:02"), pair("Active time", "2h 31m"), pair("AFK time", "12m 4s"), pair("Active + AFK", "2h 43m"), pair("Areas entered", "41"), pair("Areas / hour", "16.3"), pair("Maps", "23"), pair("Maps / hour", "9.1"),
            pair("Average map", "4m 2s"), pair("In side areas", "9m 40s"), pair("Deaths", "1"), pair("Party deaths", "2"), pair("Levels gained", "1"), pair("Here", "More than 50 monsters remain"), pair("/played", "18 days 22 hours"), pair("/deaths", "263"),
            pair("/kills", "1,204,311"), pair("Passives", "3 allocated, 1 refunded"), pair("Last /whois", "Zana_Mapper: level 97 Deadeye, Covens league, in Celestial Hideout"),
        ],
        by_kind: vec![("Map".into(), "1h 33m".into(), 0.62), ("Hideout".into(), "41m 10s".into(), 0.27), ("Side area".into(), "9m 40s".into(), 0.06), ("Town".into(), "7m 2s".into(), 0.05)],
        level: vec![pair("Level", "94 Occultist"), pair("League", "Covens"), pair("At this level", "1h 12m"), pair("Last levels, each", "3h 40m"), pair("Levels since tracking", "6"), pair("Deaths since tracking", "9"), pair("Experience here", "18% at area level 83"), pair("Most experience", &sextant_log::best_areas(sextant_core::Game::Poe1, 94).to_string())],
        xp_note: sextant_log::xp_note(sextant_core::Game::Poe1, 94, 83),
        xp_penalty: true,
        levels: vec![("94 · Occultist".into(), "11:19 · Mesa".into(), "3h 51m on level 93".into())],
        maps: vec![
            MapRow { name: "Mesa".into(), tier: "T16".into(), started: "12:28".into(), duration: "03:12".into(), notes: vec![Tag::new("hideout to find", Tone::Accent)], detail: "level 83 · seed 2913554201".into() },
            MapRow { name: "Crimson Temple".into(), tier: "T16".into(), started: "12:21".into(), duration: "05:48".into(), notes: vec![Tag::new("1 death", Tone::Bad), Tag::new("412 kills", Tone::Neutral), Tag::new("entered 3×", Tone::Neutral), Tag::new("1 side area · 1m 10s", Tone::Info)], detail: "level 83 · seed 77120 · heard: The Shaper, Zana".into() },
            MapRow { name: "Strand".into(), tier: "T14".into(), started: "12:15".into(), duration: "03:31".into(), notes: Vec::new(), detail: "level 81 · seed 1900234".into() },
        ],
        maps_csv: "started,map\n".into(),
        splits: vec![("Act 1 · The Twilight Strand".into(), "00:00".into(), "41:20".into()), ("Act 2 · The Forest".into(), "41:20".into(), "38:02".into()), ("Act 3 · The City of Sarn".into(), "1:19:22".into(), "12:40".into())],
        splits_total: "1:32:02 since the first area".into(),
        feed: vec![
            ("12:31".into(), "More than 50 monsters remain".into(), Tone::Info),
            ("12:30".into(), "This map has a hideout to discover".into(), Tone::Accent),
            ("12:28".into(), "Entered Mesa · Map · level 83".into(), Tone::Neutral),
            ("12:27".into(), "Trade with ExileOfWraeclast completed: Havoc Shell Astral Plate".into(), Tone::Good),
            ("12:26".into(), "Dropped a trade whisper from Price_Fixer (ignore list)".into(), Tone::Neutral),
            ("12:25".into(), "Do Not Disturb on: whispers are not delivered".into(), Tone::Warn),
            ("12:24".into(), "Mira_the_Witch died".into(), Tone::Bad),
            ("12:22".into(), "The Shaper: You tread where the worthy fear to".into(), Tone::Accent),
            ("11:19".into(), "Mira_the_Witch is now level 94 (Occultist)".into(), Tone::Good),
            ("11:02".into(), "Passive allocated: Whispers of Doom".into(), Tone::Neutral),
            ("10:02".into(), "Connected to the login server".into(), Tone::Neutral),
        ],
        feed_all: vec![
            ("12:31".into(), "More than 50 monsters remain".into(), Tone::Info),
            ("12:30".into(), "#<KEEP> a_very_long_character_name_goes_here: WTS Mageblood, also buying every Divine Orb you have at a fair rate, whisper me".into(), Tone::Neutral),
            ("12:28".into(), "Entered Mesa · Map · level 83".into(), Tone::Neutral),
            ("12:28".into(), "Connecting to instance server 169.63.67.235:6112".into(), Tone::Neutral),
            ("12:27".into(), "Trade with ExileOfWraeclast completed: Havoc Shell Astral Plate".into(), Tone::Good),
            ("12:27".into(), "To ExileOfWraeclast: ty".into(), Tone::Neutral),
            ("12:26".into(), "From <KEEP> ExileOfWraeclast: Hi, I would like to buy your Havoc Shell Astral Plate listed for 55 chaos in Covens (stash tab \"Sell 1\"; position: left 3, top 5)".into(), Tone::Info),
            ("12:24".into(), "Mira_the_Witch died".into(), Tone::Bad),
            ("12:24".into(), "%Bog_Ranger: rip".into(), Tone::Neutral),
        ],
        chatter: 5,
        log_path: "/home/exile/.local/share/Steam/steamapps/compatdata/238960/pfx/drive_c/users/steamuser/Games/Path of Exile/logs/Client.txt".into(),
        log: vec![pair("File", "/home/exile/.local/share/Steam/steamapps/compatdata/238960/pfx/drive_c/users/steamuser/Games/Path of Exile/logs/Client.txt"), pair("State", "following"), pair("Last line", "Dec 7 12:31 · 4s ago"), pair("Read", "18402 lines, 2210 understood · 3.9 MB in"), pair("Watching by", "file notifications"), pair("At start-up", "Continued from the saved session and caught up on 14 log events written while Sextant was closed.")],
        log_warning: String::new(),
    }
}

pub fn mock_trades_panel() -> TradesPanelView {
    let s = |v: &str| v.to_owned();
    TradesPanelView {
        away: vec![("Do Not Disturb is on: whispers do not reach you, so no trade request will arrive. Type /dnd in game to turn it off.".into(), Tone::Bad), ("AFK mode is on: buyers get the auto-reply and may not wait. Auto-reply: “back in 5”".into(), Tone::Warn)],
        open: vec![[s("SELL"), s("ExileOfWraeclast"), s("Havoc Shell Astral Plate"), s("55 chaos"), s("buyer is here · cancelled 1×")], [s("BUY"), s("Zana_Mapper"), s("10 Chaos Orb"), s("1 divine"), s("waiting · asked 2×")]],
        ignored: vec![s("Price_Fixer"), s("xXScammerXx")],
        ignored_whispers: 7,
        hideout: "Celestial Hideout (the hideout you enter most; set it in settings if that is wrong)".into(),
        history: vec![
            [s("Dec 7 12:27"), s("Sold"), s("ExileOfWraeclast"), s("Havoc Shell Astral Plate"), s("55 chaos"), s("1m 12s")],
            [s("Dec 7 11:40"), s("Bought"), s("Zana_Mapper"), s("10 Chaos Orb"), s("1 divine"), s("48s")],
            [s("Dec 6 22:03"), s("Sold"), s("a_very_long_character_name_goes_here"), s("Headhunter Leather Belt"), s("38 divine"), s("4m 30s")],
        ],
        history_total: 3,
        history_stats: vec![(s("Sold"), s("2")), (s("Bought"), s("1")), (s("Earned"), s("38 divine, 55 chaos")), (s("Average time to trade"), s("2m 10s"))],
        csv: "time,direction\n".into(),
    }
}

pub fn mock_build() -> BuildView {
    let gem = |n: &str, d: &str, sup: bool| (n.to_owned(), d.to_owned(), sup);
    BuildView {
        name: "Ice Shot Deadeye".into(),
        subtitle: "Ranger · Deadeye · level 92 · from Solved Exile".into(),
        author: "exile-of-wraeclast".into(),
        link: "https://app.solvedexile.com/b/example".into(),
        summary: vec![("Life".into(), "4,812".into()), ("Energy shield".into(), "310".into()), ("DPS".into(), "12.4M".into()), ("EHP".into(), "38,200".into()), ("Resists".into(), "75 / 75 / 76".into())],
        skills: vec![
            BuildSkillView { label: "Ice Shot".into(), detail: "Body armour".into(), main: true, gems: vec![gem("Ice Shot", "21 / 20", false), gem("Elemental Damage with Attacks", "20 / 20", true), gem("Hypothermia", "20 / 20", true), gem("Chain", "20", true)], notes: vec!["Chain: swap for Pierce on bosses".into()], tags: vec!["in full DPS".into()], gem_details: vec![vec!["Metadata/Items/Gems/SkillGemIceShot · counted ×1".into()], vec!["quality variant: Default".into()], Vec::new(), vec!["switched off in the build".into()]], details: vec!["slot: Body Armour · source: none".into()], disabled: false },
            BuildSkillView { label: "Auras".into(), detail: "Helmet".into(), main: false, gems: vec![gem("Grace", "20", false), gem("Hatred", "21", false), gem("Enlighten", "4", true)], notes: Vec::new(), ..Default::default() },
        ],
        sets: vec!["Levelling".into(), "Early maps".into(), "End game".into()],
        set: 2,
        items: vec![
            BuildItemView { slot: "Weapon".into(), name: "Death's Harp".into(), base: "Death Bow".into(), rarity: Rarity::Unique, mods: vec!["(30-50)% increased Critical Strike Chance".into(), "(100-125)% increased Physical Damage".into(), "Bow Attacks fire an additional Arrow".into()], tags: vec!["G-G-G-G-G-G (6-link)".into(), "20% quality".into(), "Corrupted".into()], implicits: 1, raw: "Rarity: UNIQUE\nDeath's Harp\nDeath Bow".into(), market: "Death's Harp".into(), details: vec!["item id 3 in the build".into()] },
            BuildItemView { slot: "Body armour".into(), name: "Havoc Shell".into(), base: "Zodiac Leather".into(), rarity: Rarity::Rare, mods: vec!["+109 to maximum Life".into(), "+42% to Cold Resistance".into()], tags: vec!["item level 86".into(), "Hunter".into()], implicits: 0, raw: "Rarity: RARE\nHavoc Shell\nZodiac Leather".into(), ..Default::default() },
        ],
        trees: vec![("Level 30".into(), "28 points".into(), "Rush the bow nodes first.".into()), ("End game".into(), "118 points".into(), String::new())],
        notes: "Swap Chain for Pierce on bosses.".into(),
        stats: vec![
            ("Choices".into(), vec![("Bandits".into(), "Kill all".into()), ("Pantheon".into(), "Soul of Lunaris, Soul of Garukhan".into())]),
            ("Damage by skill".into(), vec![("Ice Shot".into(), "11,900,000".into()), ("Mirage Archer".into(), "510,000".into())]),
            ("Character".into(), vec![("Strength".into(), "112".into()), ("Dexterity".into(), "418".into()), ("Evasion".into(), "38,204".into()), ("Spell suppression chance %".into(), "100".into()), ("Critical hit chance %".into(), "78.4".into())]),
        ],
        library: vec![
            LibraryRow { id: 1, name: "Ice Shot Deadeye".into(), detail: "Deadeye · Solved Exile".into(), active: true, folder: "League start".into(), ..Default::default() },
            LibraryRow { id: 2, name: "RF Chieftain".into(), detail: "Chieftain · pobb.in".into(), can_refresh: true, refresh_note: "Checked just now: the build at the link has not changed.".into(), ..Default::default() },
        ],
        folders: vec!["League start".into()],
        id: 1,
        can_refresh: true,
        pob_code: "eNrtPWtz2ziSn5NfgfLVbiW3kS3qZSnl5MqxnYm3nNhrO5Pd-zIFkZDEMUXqSMqO5tf".into(),
        import_hint: "Path of Building codes and XML, the game's .build files, and links to pobb.in, pastebin.com, poe.ninja, maxroll.gg, mobalytics.gg, rentry.co, poedb.tw and pob.codes.".into(),
        skill_sets: vec![("Levelling".into(), "levels 1–37".into()), ("Maps".into(), "level 38 and up".into())],
        skill_set: 1,
        set_details: vec!["levels 1–37".into(), "levels 38–70".into(), "level 71 and up · second weapon set: Quill Rain".into()],
        spare: vec![BuildItemView { slot: "Not worn".into(), name: "Quill Rain".into(), base: "Short Bow".into(), rarity: Rarity::Unique, mods: vec!["100% increased Attack Speed".into(), "40% less Damage".into()], market: "Quill Rain".into(), ..Default::default() }],
        config_sets: vec![
            ConfigSetView { title: "Pinnacle boss".into(), active: true, inputs: vec![("Enemy is boss".into(), "Pinnacle".into()), ("Frenzy charges".into(), "yes".into())], placeholders: vec![("Enemy level".into(), "84".into())], custom_mods: vec!["10% more Damage".into()] },
            ConfigSetView { title: "Mapping".into(), ..Default::default() },
        ],
        spec: 1,
        level: Some(41),
        level_note: "Showing what fits your level-41 character.".into(),
        upcoming: vec!["Hypothermia (level 42)".into(), "Grace (level 43)".into()],
        tree_lists: mock_tree_lists(),
        tree_notes: vec!["A Lethal Pride is socketed in this tree. The passives it changes are only known for builds saved by Path of Building; here it is shown on its socket only.".into()],
        source: vec![("Imported from".into(), "Solved Exile".into()), ("Made for".into(), "3.30".into())],
        other: vec![("Build.viewMode".into(), "TREE".into()), ("Calcs.Input.misc_buffMode".into(), "EFFECTIVE".into())],
        ..Default::default()
    }
}

pub fn mock_tools() -> ToolsView {
    let m = |id: usize, t: &str, state: u8, dangerous: bool| RegexMod { id, text: t.into(), state, dangerous, wanted: id == 3 || id == 4 };
    ToolsView {
        regex: RegexView {
            mods: vec![
                m(0, "Monsters reflect 18% of Elemental Damage", 1, true),
                m(1, "Monsters reflect 18% of Physical Damage", 0, true),
                m(2, "Players cannot Regenerate Life, Mana or Energy Shield", 1, true),
                m(3, "Area contains two Unique Bosses", 2, false),
                m(4, "Monsters have 100% increased Area of Effect", 0, false),
                m(5, "Players are Cursed with Temporal Chains", 0, false),
            ],
            result: "\"!f el|gen\" \"two u\" \"atlas drops: \\+([5-9]\\d|[1-9]\\d\\d+)%\"".into(),
            len: 58,
            limit: 250,
            note: String::new(),
            numbers: [
                ("atlas-drops", "Atlas drops", "Atlas Drops", 50),
                ("rarity", "Rarity", "Item Rarity", 0),
                ("pack-size", "Pack size", "Monster Pack Size", 0),
                ("currency", "Currency", "More Currency", 0),
                ("maps", "Maps", "More Maps", 0),
                ("threads", "Threads", "More Threads", 0),
                ("cards", "Cards", "More Divination Cards", 0),
                ("quantity", "Quantity (old maps)", "Item Quantity", 0),
            ]
                .into_iter()
                .map(|(id, label, line, min)| RegexNumber { id: id.into(), label: label.into(), line: line.into(), old: id == "quantity", min })
                .collect(),
            numbers_rev: 0,
        },
        strings: vec![("Vendor: movement speed boots".into(), "\"nne|rint\"".into()), ("Vendor: linked sockets".into(), "\"-\\w-.-|(-\\w){4}\"".into())],
        sheets: vec!["Betrayal".into(), "Bandits".into(), "Vendor recipes".into()],
        sheet: 0,
        current: SheetView {
            title: "Betrayal".into(),
            source: "From Exile UI (MIT) · reflects 3.25".into(),
            notes: Vec::new(),
            columns: vec!["Transportation".into(), "Fortification".into(), "Research".into(), "Intervention".into()],
            rows: vec![
                ("Aisling".into(), vec!["Double-veiled items".into(), "Veiled exalt".into(), "Veiled chaos".into(), "Torment scarabs".into()]),
                ("Gravicius".into(), vec!["Divination cards (stack)".into(), "Div cards".into(), "Swap div cards".into(), "Divination scarabs".into()]),
                ("Guff".into(), vec!["Timed crafting bench".into(), "Timed essences".into(), "Timed fossils".into(), "Timed chaos".into()]),
            ],
            category: "League mechanics".into(),
            attribution: "Exile UI (MIT)".into(),
            source_url: "https://github.com/Lailloken/Exile-UI".into(),
            marks: vec![(1, "best".into()), (0, String::new()), (2, "skip".into())],
            highlight: None,
            other_game: false,
        },
        links: vec![("Today's Labyrinth layout".into(), "https://www.poelab.com".into())],
        sheet_groups: vec![("League mechanics".into(), vec![(0, "Betrayal".into())]), ("Campaign".into(), vec![(1, "Bandits".into())]), ("Crafting".into(), vec![(2, "Vendor recipes".into())])],
        sheet_query: String::new(),
        sheet_hits: Vec::new(),
        sheet_found: 0,
        profile: mock_profile(),
    }
}

/// The Tools tab after a search across the sheets led to a row.
pub fn mock_tools_search() -> ToolsView {
    let mut v = mock_tools();
    v.sheet_query = "scarab".into();
    v.sheet_found = 57;
    v.sheet_hits = vec![
        SheetHitView { sheet_id: "betrayal".into(), sheet: "Betrayal".into(), poe2: false, other_game: false, row: Some(1), label: "Gravicius".into(), column: "Intervention".into(), snippet: "Divination scarabs".into() },
        SheetHitView { sheet_id: "betrayal".into(), sheet: "Betrayal".into(), poe2: false, other_game: false, row: Some(0), label: "Aisling".into(), column: "Intervention".into(), snippet: "Torment scarabs".into() },
        SheetHitView { sheet_id: "tablets".into(), sheet: "Precursor tablets".into(), poe2: true, other_game: true, row: Some(4), label: "Ritual Tablet".into(), column: "Effect".into(), snippet: "Adds a Ritual to maps in range (no scarabs in this game)".into() },
        SheetHitView { sheet_id: "vendor-recipes".into(), sheet: "Vendor recipes".into(), poe2: false, other_game: false, row: None, label: "Vendor recipes".into(), column: String::new(), snippet: "Crafting".into() },
    ];
    v.current.highlight = Some(1);
    v
}

/// A build's map profile with ratings changed, an own rule that is broken, and suggestions
/// waiting to be accepted.
pub fn mock_profile() -> MapProfileView {
    let rule = |id: &str, label: &str, group: &str, default: &str, state: u8, example: &str, note: &str| ProfileRuleView { id: id.into(), label: label.into(), group: group.into(), default: default.into(), state, note: note.into(), example: example.into(), hidden: false };
    MapProfileView {
        build: "Ice Shot Deadeye".into(),
        exists: true,
        rules: vec![
            rule("reflect-elemental", "Elemental reflect", "Player", "deadly", 5, "Monsters reflect #% of Elemental Damage", "Your own hits kill you unless the build is reflect-immune"),
            rule("reflect-physical", "Physical reflect", "Player", "deadly", 1, "Monsters reflect #% of Physical Damage", ""),
            rule("no-regen", "No regen", "Player", "warning", 0, "Players cannot Regenerate Life, Mana or Energy Shield", ""),
            rule("no-leech", "No leech", "Player", "warning", 5, "Monsters cannot be Leeched from", ""),
            rule("twinned", "Twinned", "Boss", "info", 2, "Area contains two Unique Bosses", ""),
            rule("monster-ele-res", "Monster resistances", "Monsters", "not reported", 0, "+#% Monster Elemental Resistances", ""),
        ],
        own: vec![("avoid ailments".into(), "warning".into(), "Freeze is my defence".into(), String::new()), ("/(unclosed/".into(), "deadly".into(), "typo".into(), "invalid regular expression: unclosed group".into())],
        errors: vec!["rule 2: invalid regular expression: unclosed group".into()],
        suggestion: vec![
            ("Less recovery".into(), "warning".into(), "The build recovers through life flasks and regeneration only.".into()),
            ("Physical reflect".into(), "ignore".into(), "Under 5% of the build's damage is physical.".into()),
        ],
        suggestion_note: String::new(),
        settings_errors: vec!["“Temporal Chainz” in the list of built-in warnings to hide names no built-in rule; it is kept but hides nothing.".into()],
        summary: "2 cannot run · 1 wanted · 1 ignored · 2 own rules".into(),
    }
}

pub fn mock_sales() -> SalesView {
    let r = |item: &str, detail: &str, amount: f64, cur: &str, when: &str, rarity: Rarity| SaleRow {
        id: format!("{item}@{when}"),
        item: item.into(),
        detail: detail.into(),
        price: Some(Money { amount, currency: cur.into() }),
        when: when.into(),
        icon: String::new(),
        rarity,
        facts: vec![("Sold".into(), "2026-12-02 18:22 (UTC+1:00)".into()), ("League".into(), "Runes of Aldur".into()), ("Item level".into(), "81".into()), ("Listing note".into(), format!("~price {amount} {cur}"))],
        mods: if rarity == Rarity::Rare { vec!["+38 to maximum Mana".into(), "+29% to Cold Resistance".into(), "+17 to Intelligence".into(), "12% increased Cast Speed".into()] } else { Vec::new() },
    };
    SalesView {
        signed_in: true,
        rows: vec![r("Dusk Gyre Sapphire Ring", "Rare", 3.0, "divine", "12m ago", Rarity::Rare), r("Greater Jeweller's Orb", "×4", 60.0, "exalted", "1h ago", Rarity::Currency), r("Kalandra's Touch", "Unique", 12.0, "divine", "yesterday", Rarity::Unique)],
        totals: vec![Money { amount: 15.0, currency: "divine".into() }, Money { amount: 60.0, currency: "exalted".into() }, Money { amount: 2.0, currency: "mirror-shard".into() }],
        window: "7 days".into(),
        count: 4,
        updated: "Read 2m ago".into(),
        converted: Some(Money { amount: 15.3, currency: "divine".into() }),
        converted_note: "1 of these sales is converted at today's exchange rates, as Sextant did not see the rates at the time. Excluded from this total (no exchange rate): 2 mirror-shard (1 sale).".into(),
        days: vec![("2026-11-28".into(), 1.2, 2), ("2026-11-29".into(), 0.0, 1), ("2026-11-30".into(), 6.4, 5), ("2026-12-01".into(), 12.0, 1), ("2026-12-02".into(), 3.3, 2)],
        days_currency: "divine".into(),
        days_note: "partly at today's rates".into(),
        poll: "Checks itself every 15 min · next in 9m".into(),
        more: 0,
        ..Default::default()
    }
}

pub fn mock_compare() -> CompareView {
    let r = |label: &str, worn: &str, this: &str, change: &str, tone: Tone| CompareRow { label: label.into(), equipped: worn.into(), hovered: this.into(), change: change.into(), tone };
    CompareView {
        build: "Level 92 Juggernaut · Mapping".into(),
        note: String::new(),
        slots: vec![CompareSlotView {
            slot: "Body Armour".into(),
            name: "Kaom's Heart".into(),
            base: "Glorious Plate".into(),
            rarity: Rarity::Unique,
            rows: vec![
                r("Armour", "1,071", "1,842", "+771", Tone::Good),
                r("Life, with strength", "500", "124", "-376", Tone::Bad),
                r("Fire resistance", "0%", "55%", "+55%", Tone::Good),
                r("Cold resistance", "0%", "50%", "+50%", Tone::Good),
                r("Lightning resistance", "0%", "12%", "+12%", Tone::Good),
                r("All resistances added up", "0%", "117%", "+117%", Tone::Good),
            ],
            ..Default::default()
        }],
    }
}

pub fn mock_character() -> CharacterDeltaView {
    let r = |label: &str, worn: &str, this: &str, change: &str, tone: Tone| CompareRow { label: label.into(), equipped: worn.into(), hovered: this.into(), change: change.into(), tone };
    CharacterDeltaView {
        source: "Path of Building 2.69.1".into(),
        rows: vec![r("Total DPS", "1.24M", "1.19M", "-4%", Tone::Bad), r("Life", "7,842", "5,904", "-1,938", Tone::Bad), r("Effective hit pool", "41,210", "37,550", "-3,660", Tone::Bad)],
        note: String::new(),
    }
}

pub fn mock_modref() -> ModRefView {
    let fam = |text: &str, have: bool, tiers: &[(&str, u32, &str, bool)]| ModFamily { text: text.into(), have, have_tiers: have.then_some((1, 1)), chance: "4.2%".into(), tiers: tiers.iter().map(|t| (t.0.to_owned(), t.1, t.2.to_owned(), t.3)).collect() };
    ModRefView {
        prefixes: vec![
            fam("+(100-109) to maximum Life", true, &[("T1", 86, "+(100-109) to maximum Life", false), ("T2", 81, "+(90-99) to maximum Life", true), ("T3", 73, "+(80-89) to maximum Life", true)]),
            fam("(92-100)% increased Evasion Rating", false, &[("T1", 84, "(92-100)% increased Evasion Rating", false), ("T2", 72, "(80-91)% increased Evasion Rating", true)]),
        ],
        suffixes: vec![fam("+(46-48)% to Cold Resistance", true, &[("T1", 84, "+(46-48)% to Cold Resistance", false), ("T2", 72, "+(42-45)% to Cold Resistance", true)])],
        have: (2, 1),
        others: vec![("Gain 9% of Maximum Mana as Armour".into(), "prefix · desecrated".into())],
        note: "Game data of version 1.0.0.4 from RePoE. Greyed-out tiers need a higher item level than this item's 82.".into(),
    }
}

/// A Greater Chaos Orb on a rare crossbow.
fn mock_craft() -> CraftView {
    use sextant_core::craft::{Omen, Orb};
    let row = |span: &str, chance: &str, text: &str| CraftRow {
        text: text.into(),
        chance: chance.into(),
        span: span.into(),
        mark: String::new(),
        tiers: vec![CraftTier { label: "T2".into(), level: 75, text: text.into(), chance: "1.1%".into() }, CraftTier { label: "T3".into(), level: 60, text: text.into(), chance: "2.3%".into() }],
    };
    let omen = |omen: Omen, on: bool| CraftOmen { label: omen.label(Orb::Chaos).into(), name: omen.name(Orb::Chaos), icon: String::new(), price: Some(Money { amount: 4.0, currency: "exalted".into() }), on };
    CraftView {
        orbs: Orb::ALL
            .into_iter()
            .map(|orb| CraftOrb { label: orb.label().into(), icon: String::new(), on: orb == Orb::Chaos, blocked: if matches!(orb, Orb::Transmutation | Orb::Augmentation | Orb::Regal | Orb::Alchemy) { "Needs a Magic item.".into() } else { String::new() } })
            .collect(),
        chosen: Some(CraftChosen {
            name: "Greater Chaos Orb".into(),
            price: Some(Money { amount: 38.0, currency: "exalted".into() }),
            omens_title: "Omens".into(),
            grades: [("Normal", false), ("Greater", true), ("Perfect", false)].map(|(l, on)| CraftGrade { label: l.into(), help: String::new(), on }).into(),
            omens: vec![omen(Omen::Sinistral, false), omen(Omen::Dextral, true), omen(Omen::Whittling, false)],
            targets_title: "Can remove".into(),
            targets: vec![("Leeches 5.49% of Physical Damage as Mana".into(), "50.0%".into()), ("Gain 35 Mana per enemy killed".into(), "50.0%".into())],
            sides: vec![
                CraftSide { title: "Prefixes 2/3 · 3 can be added".into(), rows: vec![row("T2–8", "5.5%", "(155-169)% increased Physical Damage"), row("T2–8", "7.6%", "(65-74)% increased Physical Damage\n+(150-174) to Accuracy Rating"), row("T2–10", "8.4%", "Adds (77-98) to (115-148) Cold Damage")] },
                CraftSide { title: "Suffixes 2/3 · 3 can be added".into(), rows: vec![row("T1–5", "5.7%", "(17-19)% increased Attack Speed"), row("T1", "?", "(20-10)% reduced Movement Speed Penalty from using Skills while moving"), CraftRow { mark: "Ulaman".into(), ..row("T2", "0.4%", "Loads an additional bolt") }] },
            ],
            notes: vec!["Modifiers marked “?” have no published weight and are left out of the percentages.".into()],
            ..Default::default()
        }),
    }
}

fn mock_craft_essence() -> CraftView {
    let mut v = mock_craft();
    for o in &mut v.orbs {
        o.on = o.label == "Essence";
    }
    let essence = |name: &str, text: &str, blocked: &str| CraftEssence { name: name.into(), icon: String::new(), price: Some(Money { amount: 12.0, currency: "exalted".into() }), cost: String::new(), text: text.into(), side: "suffix".into(), blocked: blocked.into() };
    v.chosen = Some(CraftChosen {
        name: "Essences".into(),
        essences: vec![essence("Perfect Essence of Battle", "+3 to Level of all Attack Skills", ""), essence("Perfect Essence of Haste", "(20-25)% chance to gain Onslaught on Killing Hits with this Weapon", "no free slot")],
        notes: vec!["A random modifier is removed first, then the one shown is added.".into()],
        ..Default::default()
    });
    v
}

fn mock_saved() -> Vec<SavedRow> {
    let row = |id, name: &str, live: Option<LiveRow>| SavedRow { id, name: name.into(), exchange: name.contains("Orb"), live };
    vec![
        row(1, "Headhunter Leather Belt", Some(LiveRow { status: "Watching · newest 12s ago".into(), tone: Tone::Good, running: true, hits: 4, unseen: 2 })),
        row(2, "Divine Orb", None),
        row(3, "Mageblood Heavy Belt", Some(LiveRow { status: "the connection went silent; trying again in 10 s".into(), tone: Tone::Warn, running: true, hits: 0, unseen: 0 })),
        row(4, "Life and resistance ring with a long name", None),
    ]
}

pub fn mock_trends() -> TrendsView {
    let row = |name: &str, amount: f64, currency: &str, change: f32, detail: &str| TrendRow {
        name: name.into(),
        value: Some(Money { amount, currency: currency.into() }),
        base: (currency == "divine").then(|| Money { amount: amount * 186.0, currency: "chaos".into() }),
        change: Some(change),
        trend: (0..7).map(|i| change * i as f32 / 6.0 + if i % 2 == 0 { 1.5 } else { -1.0 }).collect(),
        icon: String::new(),
        detail: detail.into(),
        key: name.into(),
        starred: name.contains("Shard"),
    };
    TrendsView {
        sort: TrendSort::Worth,
        starred: false,
        stars: 1,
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
        note: "poe.ninja · Standard · change over 7 days, or since the league began, in the currency shown · sorted by worth in chaos · updated 4 min ago".into(),
    }
}

pub fn mock_stash() -> StashView {
    let row = |name: &str, count: u32, amount: f64, currency: &str, tab: &str| StashRow { name: name.into(), count, total: Money { amount, currency: currency.into() }, tab: tab.into(), icon: String::new(), note: if name == "The Doctor" { "few listings".into() } else { String::new() }, uncertain: name == "The Doctor" };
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
        tab_rows: vec![
            StashTabRow { name: "Currency".into(), kind: "Currency".into(), value: "21.3 div".into(), index: Some(0), shown: false },
            StashTabRow { name: "Fragments".into(), kind: "Fragment".into(), value: "6.1 div".into(), index: Some(1), shown: false },
            StashTabRow { name: "Div cards".into(), kind: "Divination Card".into(), value: "5.8 div".into(), index: Some(2), shown: false },
            StashTabRow { name: "Dump 1".into(), kind: "Quad".into(), value: "3.9 div".into(), index: Some(3), shown: true },
            StashTabRow { name: "Sell".into(), kind: "Premium".into(), value: "0 c".into(), index: Some(4), shown: false },
            StashTabRow { name: "Wander_Arrow".into(), kind: "Character · level 96 Deadeye".into(), value: "1.3 div".into(), index: None, shown: false },
        ],
        coverage: "5 tabs · 1 character".into(),
        unvalued_groups: vec![
            UnvaluedGroup { reason: "Rare, magic and unidentified gear has no market price".into(), count: 201, items: vec![("Havoc Shell".into(), "Dump 1".into(), 1), ("Dusk Gyre".into(), "on Wander_Arrow".into(), 1)], more: 199 },
            UnvaluedGroup { reason: "poe.ninja lists no price for it".into(), count: 13, items: vec![("Rogue's Marker".into(), "Currency".into(), 4210)], more: 12 },
        ],
        changes_title: "Since 2h earlier".into(),
        changes: vec![
            StashChange { name: "Divine Orb".into(), count: "+3".into(), value: "+3 div".into(), up: true },
            StashChange { name: "The Doctor".into(), count: "+1".into(), value: "+4.6 div".into(), up: true },
            StashChange { name: "Chaos Orb".into(), count: "−640".into(), value: "−3.5 div".into(), up: false },
            StashChange { name: "Awakened Sextant".into(), count: String::new(), value: "−12 c".into(), up: false },
        ],
        compare: vec![
            StashCompare { at: 3, label: "2h ago · 34.4 div".into(), selected: true, reason: String::new() },
            StashCompare { at: 2, label: "5h ago · 21 div".into(), selected: false, reason: "it is incomplete (not read: Dump 1, Sell)".into() },
            StashCompare { at: 1, label: "1d ago · 31.9 div".into(), selected: false, reason: String::new() },
        ],
        history_note: "1 earlier reading is not on the chart: 1× it is incomplete (not read: Dump 1, Sell).".into(),
        auto: "Timer every 30 min · next in 27m".into(),
        prices_note: "Priced with poe.ninja data 14m old at the time".into(),
        kinds: [("Currency", "21.3 div"), ("Fragment", "6.1 div"), ("DivinationCard", "5.8 div"), ("UniqueArmour", "2.2 div"), ("Scarab", "1.1 div"), ("Map", "240 c"), ("SkillGem", "88 c")].map(|(id, value)| StashKind { id: id.into(), label: id.into(), value: value.into() }).to_vec(),
        items_value: "38.4 div".into(),
        items_total: 86,
        items_more: 0,
        ambiguous: 2,
        ..Default::default()
    }
}

/// A reading that could not cover everything: tabs the rate limit cut off, tabs the site never
/// returns, a character that failed, and a missing price list.
pub fn mock_stash_partial() -> StashView {
    StashView {
        partial: true,
        gaps: vec![
            ("Dump 1".into(), "the site's rate limit ran out; it is read on the next refresh".into()),
            ("Maps".into(), "the site does not return the items of Map tabs; its value is unknown, not zero".into()),
            ("Character: Wander_Arrow".into(), "HTTP 500: the character request was refused".into()),
        ],
        delta: String::new(),
        history: vec![4100.0],
        changes: Vec::new(),
        changes_title: String::new(),
        changes_note: "Not compared with the reading from 2h earlier: the newest reading is incomplete (not read: Dump 1, Character: Wander_Arrow).".into(),
        history_note: "5 earlier readings are not on the chart: 5× the newest reading is incomplete (not read: Dump 1, Character: Wander_Arrow).".into(),
        missing_price_types: vec!["Scarab".into(), "Tattoo".into()],
        coverage: "3 tabs".into(),
        ..mock_stash()
    }
}

pub fn mock_hud() -> hud::HudState {
    let mut s = hud::HudState::new(Bus::dead());
    s.view = HudView {
        poe2: false,
        show_game: false,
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
                note: "Bring a life flask".into(),
                rewards: vec!["Intruders in Black: Herald of Ice, Herald of Ash".into()],
                ..Default::default()
            },
            GuideStep { text: "Find the Trial of Ascendancy in The Crypt Level 1".into(), zone: "The Crypt Level 1".into(), optional: true, tags: vec![Tag::new("trial", Tone::Info)], ..Default::default() },
            GuideStep { text: "Head through The Chamber of Sins to Level 2".into(), zone: "The Chamber of Sins Level 1".into(), ..Default::default() },
        ],
        area: "The Broken Bridge".into(),
        area_time: "02:41".into(),
        level: "Level 23 Witch · 6m at this level".into(),
        xp_note: sextant_log::xp_note(sextant_core::Game::Poe1, 23, 16),
        xp_penalty: true,
        timer: Some(("12:41".into(), true)),
        gems: vec!["Flame Wall (Nessa, level 4)".into(), "Arcane Surge Support".into()],
        stats: vec![("Session".into(), "1h 12m".into()), ("Areas/h".into(), "14.2".into()), ("Avg".into(), "3m 50s".into()), ("Deaths".into(), "2".into()), ("Levels".into(), "+6".into())],
        area_kind: "Campaign".into(),
        away: Vec::new(),
        map: None,
        monsters: String::new(),
        splits: vec![("Act 2".into(), "38:02".into()), ("Campaign".into(), "1:19:22".into())],
        paused: false,
        progress: "31 / 212".into(),
        step_level: "Area level 16 · recommended level 16–18 · you are 2 levels below".into(),
        step_level_tone: Tone::Warn,
    };
    s
}

/// A made-up tree with the shape of a real one: rings of clusters joined by spokes.
pub fn mock_tree() -> tree::TreeState {
    let mut nodes: Vec<TreeNodeView> = Vec::new();
    let mut edges: Vec<(Vec<[f32; 2]>, bool)> = Vec::new();
    let notable_names = ["Heart of Oak", "Master Fletcher", "King of the Hill", "Survivalist", "Acuity", "Herbalism", "Winter Spirit", "Fangs of Frost"];
    let spokes = 14;
    let mut hubs: Vec<Vec<usize>> = Vec::new();
    for ring in 0..4 {
        let dist = 1300.0 + ring as f32 * 1450.0;
        let mut row = Vec::new();
        for k in 0..spokes {
            let a = (k as f32 + if ring % 2 == 1 { 0.5 } else { 0.0 }) / spokes as f32 * std::f32::consts::TAU;
            let centre = [a.cos() * dist, a.sin() * dist];
            // The build takes a wedge of the tree, as real ones do.
            let taken = (10..=12).contains(&k) && ring < 3;
            let first = nodes.len();
            let count = 6;
            for j in 0..count {
                let b = j as f32 / count as f32 * std::f32::consts::TAU;
                let kind = if j == 0 && ring == 3 && k % 3 == 0 { NodeKind::Keystone } else if j == 0 { NodeKind::Notable } else if j == 3 && ring == 2 && k % 4 == 0 { NodeKind::Socket } else { NodeKind::Small };
                let name = match kind {
                    NodeKind::Notable => notable_names[(k + ring) % notable_names.len()].to_owned(),
                    NodeKind::Keystone => "Point Blank".to_owned(),
                    NodeKind::Socket => "Basic Jewel Socket".to_owned(),
                    _ => "Projectile Damage".to_owned(),
                };
                let stats = match kind {
                    NodeKind::Notable => vec!["20% increased Projectile Damage".to_owned(), "+30 to Dexterity".to_owned()],
                    NodeKind::Keystone => vec!["Projectile Attack Hits deal up to 30% more Damage to targets at the start of their movement, dealing less Damage to targets as the projectile travels farther".to_owned()],
                    NodeKind::Socket => Vec::new(),
                    _ => vec!["10% increased Projectile Damage".to_owned()],
                };
                nodes.push(TreeNodeView { pos: [centre[0] + b.cos() * 330.0, centre[1] + b.sin() * 330.0], kind, taken: taken && j != 4, ascendancy: false, name, stats, ..Default::default() });
            }
            for j in 0..count {
                let (a, b) = (first + j, first + (j + 1) % count);
                // Connections inside a cluster follow its orbit.
                let arc: Vec<[f32; 2]> = (0..=6).map(|t| {
                    let ang = (j as f32 + t as f32 / 6.0) / count as f32 * std::f32::consts::TAU;
                    [centre[0] + ang.cos() * 330.0, centre[1] + ang.sin() * 330.0]
                }).collect();
                edges.push((arc, nodes[a].taken && nodes[b].taken));
            }
            row.push(first);
        }
        hubs.push(row);
    }
    for ring in 0..3 {
        for k in 0..spokes {
            let (a, b) = (hubs[ring][k] + 3, hubs[ring + 1][k]);
            edges.push((vec![nodes[a].pos, nodes[b].pos], nodes[a].taken && nodes[b].taken));
        }
    }
    let start = nodes.len();
    nodes.push(TreeNodeView { pos: [0.0, 0.0], kind: NodeKind::Start, taken: true, ascendancy: false, name: "Ranger".into(), stats: Vec::new(), ..Default::default() });
    for hub in hubs[0].iter().take(spokes) {
        let a = hub + 3;
        edges.push((vec![nodes[start].pos, nodes[a].pos], nodes[a].taken));
    }
    let bounds = nodes.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, n| [b[0].min(n.pos[0]), b[1].min(n.pos[1]), b[2].max(n.pos[0]), b[3].max(n.pos[1])]);
    let mut s = tree::TreeState::new(Bus::dead());
    s.set(TreeView { build: "Ice Shot Deadeye".into(), nodes, edges, bounds, focus: None, specs: vec!["Level 30".into(), "Level 70".into(), "End game".into()], spec: 2, points: "118 of 123 points · Deadeye".into(), note: String::new(), poe2: false, spec_details: vec!["28 points · levels 1–30".into(), "92 points · levels 31–70".into(), "118 points · level 71 and up".into()], lists: mock_tree_lists(), notes: vec!["A Lethal Pride is socketed in this tree. The passives it changes are only known for builds saved by Path of Building; here it is shown on its socket only.".into()], ..Default::default() });
    s
}

fn mock_tree_lists() -> Vec<TreeList> {
    let r = |name: &str, detail: &str, id: u32, tone: Tone| TreeListRow { name: name.into(), detail: detail.into(), pos: Some([id as f32 * 40.0, -600.0]), id, tone };
    vec![
        TreeList { title: "Next passives".into(), rows: vec![r("Projectile Damage", "10% increased Projectile Damage", 11, Tone::Neutral), r("Heavy Draw", "20% increased Projectile Damage · +30 to Dexterity", 12, Tone::Accent), r("Dexterity", "+10 to Dexterity", 13, Tone::Neutral)], note: "A level-41 character has about 53 points; this stage spends 118. These come next in the order the build takes them.".into() },
        TreeList { title: "Keystones".into(), rows: vec![r("Point Blank", "Projectile Attack Hits deal up to 30% more Damage to targets at the start of their movement", 21, Tone::Neutral)], note: String::new() },
        TreeList { title: "Notables".into(), rows: vec![r("Heavy Draw", "20% increased Projectile Damage", 12, Tone::Neutral), r("King of the Hill", "Knocks Back Enemies if you get a Critical Strike", 31, Tone::Neutral), r("Acuity", "+10% to Critical Strike Multiplier", 32, Tone::Neutral)], note: String::new() },
        TreeList { title: "Jewels".into(), rows: vec![r("Lethal Pride", "Timeless Jewel · Commanded leadership over 12,345 warriors under Kaom", 41, Tone::Info)], note: String::new() },
        TreeList { title: "Not in this tree".into(), rows: vec![TreeListRow { name: "Passive 99187".into(), detail: "not in tree 3.30".into(), ..Default::default() }], note: "The build lists these passives, but the tree data does not have them.".into() },
    ]
}

/// The library with everything it can show: folders, undo, the account's characters, the game's
/// planner folder.
fn mock_library() -> BuildView {
    BuildView {
        undo: Some("Old Totem build".into()),
        can_characters: true,
        characters: Some(CharactersView { loading: false, rows: vec![("Kaoms_Heir".into(), "Titan · level 87 · Runes of Aldur".into()), ("QuickSilver_Lass".into(), "Deadeye · level 34 · Standard".into())], error: String::new() }),
        planner: PlannerView {
            loading: false,
            dirs: vec![("Steam (Proton)".into(), "…/compatdata/2694490/pfx/drive_c/users/steamuser/Documents/My Games/Path of Exile 2/BuildPlanner".into(), true)],
            files: vec![
                PlannerFile { path: "a".into(), name: "Titan Warrior".into(), detail: "Titan Warrior.build · 61 passives".into(), error: String::new(), in_library: true },
                PlannerFile { path: "b".into(), name: "Stormweaver".into(), detail: "Stormweaver.build · 48 passives".into(), ..Default::default() },
                PlannerFile { path: "c".into(), name: "broken.build".into(), detail: "broken.build".into(), error: "expected value at line 1 column 1".into(), in_library: false },
            ],
        },
        notice: "Updated “RF Chieftain” from its link.".into(),
        ..mock_build()
    }
}

fn mock_export() -> ExportView {
    ExportView {
        ok: true,
        headline: "Wrote Ice Shot Deadeye.build to the game's BuildPlanner folder".into(),
        counts: vec![("Passives written".into(), "112".into()), ("Skills written".into(), "5".into()), ("Passives left out".into(), "6".into()), ("Supports left out".into(), "2".into())],
        assumed: vec!["Passive ids are written as the tree's own ids; the planner's file format does not say which ids it expects".into()],
        omitted: vec!["Gear: the planner file has no place for items".into(), "6 passives of cluster jewels: the planner knows no cluster jewels".into()],
    }
}

/// A real build with cluster jewels on the trimmed 3.13 tree, with the lists beside it.
fn real_cluster() -> Result<(sextant_core::build::Build, sextant_core::tree::PassiveTree), String> {
    let read = |p: &str| std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(p)).map_err(|e| e.to_string());
    let build = sextant_core::build::parse_pob_xml(&read("builds/pob_real_cospri_coc_clusters_3_13.xml")?).map_err(|e| e.to_string())?;
    let tree = sextant_core::tree::PassiveTree::from_json(sextant_core::Game::Poe1, &read("tree/poe1_3.13.0_clusters_trimmed.json")?).map_err(|e| e.to_string())?;
    Ok((build, tree))
}

pub(super) fn real_cluster_tree() -> TreeView {
    match real_cluster() {
        Ok((build, tree)) => crate::engine::tree_view(&build, 0, &tree, "3.13.0"),
        Err(e) => TreeView { note: e, ..Default::default() },
    }
}

fn real_cluster_build() -> BuildView {
    match real_cluster() {
        Ok((build, tree)) => {
            let mut v = crate::engine::build_view(&build, None);
            let t = crate::engine::tree_view(&build, 0, &tree, "3.13.0");
            v.tree_lists = t.lists;
            v.tree_notes = t.notes;
            v
        }
        Err(e) => BuildView { error: e, ..Default::default() },
    }
}

/// The newest real tree (downloaded, then cached) with a plausible path allocated from the
/// first class start, to judge the viewer on real data.
fn real_tree(game: sextant_core::Game) -> TreeView {
    use sextant_core::build::TreeSpec;
    let fail = |e: String| TreeView { note: e, poe2: game == sextant_core::Game::Poe2, ..Default::default() };
    let cache = sextant_net::DataCache::new(crate::config::Config::cache_dir());
    let fetched = sextant_net::treedata::TreeClient::new(&sextant_net::trade::ClientConfig::default()).and_then(|c| c.fetch(game, None, &cache));
    let (tree, label) = match fetched {
        Ok(t) => t,
        Err(e) => return fail(e.to_string()),
    };
    let Some(class) = tree.classes().first().map(|c| c.name.clone()) else { return fail("the tree names no classes".into()) };
    let Some(start) = tree.nodes().iter().find(|n| n.class_starts.contains(&class)) else { return fail("no class start".into()) };
    // Breadth-first from the class start: a compact blob like an early-game tree.
    let (mut taken, mut queue) = (vec![start.id], std::collections::VecDeque::from([start.id]));
    while let Some(id) = queue.pop_front() {
        if taken.len() >= 110 {
            break;
        }
        let Some(n) = tree.node(id) else { continue };
        for next in n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied()) {
            let ok = tree.node(next).is_some_and(|m| !m.is_ascendancy() && m.class_starts.is_empty() && !m.proxy && m.kind != sextant_core::tree::NodeKind::Mastery);
            if ok && !taken.contains(&next) {
                taken.push(next);
                queue.push_back(next);
            }
        }
    }
    let Ok(mut build) = sextant_core::build::parse_build_file(r#"{"name":"Preview build"}"#) else { return fail("no build".into()) };
    build.game = game;
    build.class = class;
    build.trees = vec![TreeSpec { title: "End game".into(), version: label.clone(), active: true, node_count: taken.len(), nodes: taken.iter().map(|i| i.to_string()).collect(), notes: String::new(), ..Default::default() }];
    crate::engine::tree_view(&build, 0, &tree, &label)
}

/// One of Path of Building's own test builds, shown as the Build tab shows an import.
fn real_build() -> BuildView {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds/pob_real_occultist_vortex_3_13.xml");
    match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|x| sextant_core::build::parse_pob_xml(&x).map_err(|e| e.to_string())) {
        Ok(b) => crate::engine::build_view(&b, None),
        Err(e) => BuildView { error: e, ..Default::default() },
    }
}

fn mock_marks(s: &mut grid::GridState, cells: u32) {
    let item = |x: u32, y: u32, w: u32, h: u32, text: &str, strong: bool| GridMark { cell: Some([x, y, w, h]), slot: None, text: text.into(), strong };
    s.view = GridView {
        cells,
        cell: None,
        show_grid: false,
        label: "Dump 1 · 9.4 div in 8 items of 1 c or more".into(),
        note: "read 12m ago".into(),
        marks: vec![item(2, 1, 2, 4, "5.2d", true), item(6, 3, 1, 1, "2.8d", true), item(9, 9, 2, 2, "160", false), item(1, 10, 1, 1, "45", false), item(5, 8, 1, 1, "12", false), item(8, 2, 1, 1, "3.5", false), item(11, 5, 2, 3, "88", false), item(4, 12, 1, 1, "1.2", false)],
        ..s.view.clone()
    };
}

pub fn mock_grid() -> grid::GridState {
    let game = [0.0, 0.0, 960.0, 540.0];
    grid::GridState {
        view: GridView { game, grid: grid::stash_rect(960.0, 540.0, false), poe2: false, cells: 12, cell: Some([3, 5, 2, 3]), label: "Havoc Shell → ExileOfWraeclast".into(), show_grid: true, slot: None, note: String::new(), marks: Vec::new() },
        ..Default::default()
    }
}

/// The search editor with everything open: groups, weights, filters of each kind, the pickers.
pub fn mock_panel_editor() -> PanelState {
    let mut s = mock_panel_rare();
    let mut q = s.query.clone();
    q.stats[0].roll = "100–129".into();
    q.stats[2].roll = "92–119".into();
    q.stats[1].group = 1;
    q.stats[1].weight = Some(2.0);
    q.stats[2].group = 1;
    q.stats[2].weight = Some(1.0);
    q.stats.push(StatRow { text: "#% increased Movement Speed".into(), kind: "explicit".into(), enabled: true, min: Some(25.0), searchable: true, custom: true, group: 2, ..Default::default() });
    q.group_kinds = ["And", "Not", "Count", "If", "Weighted Sum", "Weighted Sum v2"].map(String::from).to_vec();
    q.groups = vec![
        StatGroupRow { label: "And".into(), enabled: true, ..Default::default() },
        StatGroupRow { kind: 4, label: "Weighted Sum".into(), has_value: true, weighted: true, min: Some(300.0), enabled: true, ..Default::default() },
        StatGroupRow { kind: 2, label: "Count".into(), has_value: true, min: Some(1.0), enabled: true, ..Default::default() },
    ];
    q.choices.push(Choice { id: "currency".into(), label: "Price in".into(), options: ["Any", "Chaos Orb", "Divine Orb", "Chaos Orb Equivalent", "Exalted Orb", "Mirror of Kalandra"].map(String::from).to_vec(), selected: 1 });
    q.filters = vec![
        FilterRow { group: "socket_filters".into(), id: "sockets".into(), label: "Sockets".into(), editor: FilterEditor::Sockets, enabled: true, min: Some(6.0), sockets: [Some(3), None, Some(1), None], ..Default::default() },
        FilterRow { group: "armour_filters".into(), id: "ar".into(), label: "Armour".into(), editor: FilterEditor::Range, enabled: true, min: Some(1500.0), item_value: Some(1873.0), ..Default::default() },
        FilterRow { group: "misc_filters".into(), id: "enchanted".into(), label: "Enchanted".into(), tip: "Items with an enchantment".into(), editor: FilterEditor::Option, options: vec![(String::new(), "Any".into()), ("true".into(), "Yes".into()), ("false".into(), "No".into())], enabled: true, option: "false".into(), ..Default::default() },
        FilterRow { group: "trade_filters".into(), id: "account".into(), label: "Seller Account".into(), editor: FilterEditor::Input, enabled: false, text: "SomeSeller#1234".into(), ..Default::default() },
    ];
    q.price_max = Some(80.0);
    s.set_query(q);
    s.show_more = true;
    s.show_all_stats = true;
    s.stat_hits = vec![
        StatHit { id: "explicit.stat_3299347043".into(), option: None, text: "+# to maximum Life".into(), kind: "explicit".into() },
        StatHit { id: "pseudo.pseudo_total_life".into(), option: None, text: "+# total maximum Life".into(), kind: "pseudo".into() },
        StatHit { id: "crafted.stat_3299347043".into(), option: None, text: "+# to maximum Life".into(), kind: "crafted".into() },
    ];
    s.filter_catalog = vec![
        FilterChoice { group: "heist_filters".into(), id: "heist_wings".into(), label: "Wings Revealed".into(), section: "Heist Filters".into() },
        FilterChoice { group: "misc_filters".into(), id: "stored_experience".into(), label: "Stored Experience".into(), section: "Miscellaneous".into() },
    ];
    s
}

/// Listings as the trade site really describes them: different items, modifier lines, fees,
/// one that is gone, and every kind of row button.
pub fn mock_search_detailed() -> SearchView {
    let mut v = mock_search();
    let lines = |ilvl: &str| -> Vec<(String, String)> {
        vec![
            ("prop".into(), format!("Item level {ilvl} · Quality 20% · 6 linked sockets (R-R-R-G-B-B) · Requires level 62")),
            ("implicit".into(), "+12% to all Elemental Resistances".into()),
            ("fractured".into(), "+1 to Level of Socketed Support Gems".into()),
            ("explicit".into(), "+124 to maximum Life (T2 Rapturous, 115–129)".into()),
            ("explicit".into(), "112% increased Armour (T2 Girded, 92–119)".into()),
            ("crafted".into(), "10% of Physical Damage from Hits taken as Fire Damage".into()),
            ("info".into(), "Seller Zana_Mapper#1234 · speaks English · online in Covens · stash “Sell 1” (3, 7)".into()),
            ("info".into(), "Listed 12 minutes ago · bought by travelling to the hideout · merchant fee 1,250 gold".into()),
        ]
    };
    for (i, l) in v.listings.iter_mut().enumerate() {
        l.lines = lines(&(84 + i % 3).to_string());
        l.name = ["Havoc Shell Astral Plate", "Dragon Carapace Astral Plate", "Kraken Coat Astral Plate"][i % 3].into();
        l.rarity = Rarity::Rare;
        l.action = match i % 4 {
            0 => RowAction::Travel,
            1 => RowAction::DirectWhisper,
            2 => RowAction::Whisper,
            _ => RowAction::Site,
        };
        l.fee = (i % 4 == 0).then_some(1250);
        l.gone = i == 3;
    }
    v.notes = vec![("1 listing was sold or removed since the search; not counted in the estimate.".into(), Tone::Neutral), ("Estimate: 2 prices in other currencies were left out (no rate for mirror).".into(), Tone::Neutral)];
    v
}

/// Price data that is old, incomplete and unsure of itself.
fn mock_price_trouble(s: &mut PanelState) {
    s.estimates = vec![
        Estimate { source: "poe.ninja".into(), value: "≈ 55 chaos".into(), detail: "2-socket variant · 31 listed · low confidence".into(), tone: Tone::Warn, trend: vec![60.0, 58.0, 57.0, 55.0], parts: vec![], notes: vec!["poe.ninja lists several variants of this item at different prices and nothing here tells them apart: this is a guess.".into(), "These prices are 5h 10m old; refreshing them failed.".into()], note: String::new() },
        Estimate { source: "poeprices.info".into(), value: "48–62 c".into(), detail: "confidence 41% · unreliable".into(), tone: Tone::Warn, trend: vec![], parts: vec![], notes: vec!["poeprices.info warns: Low confidence score, the price may be inaccurate".into(), "Driven by: 46% (pseudo) +# total maximum Life · 31% (pseudo) +#% total Elemental Resistance".into()], note: String::new() },
    ];
    s.price_footer = ("poe.ninja · Covens · prices 5h 10m old · out of date: refreshing failed (poe.ninja is unreachable) · failed to download: SkillGem (HTTP 500) · no data for: Memory".into(), Tone::Warn);
}

/// A currency item on the price tab: the bulk exchange options instead of stat filters.
pub fn mock_panel_bulk() -> PanelState {
    let mut s = base_panel();
    let item = ItemView { name: "Divine Orb".into(), rarity: Rarity::Currency, tags: vec![Tag::new("Stack 12 / 20", Tone::Neutral)], ..Default::default() };
    let query = QueryView {
        bulk: true,
        choices: vec![Choice { id: "status".into(), label: "Sellers".into(), options: ["Instant Buyout and In Person", "Instant Buyout", "In Person (Online in League)", "In Person (Online)", "Any"].map(String::from).to_vec(), selected: 0 }],
        exchange: Some(ExchangeOptions { have: "chaos".into(), quantity: Some(12), include_unfulfillable: false, collapse: true }),
        ..Default::default()
    };
    s.set_item(4, item, query);
    s.search = mock_exchange();
    s.estimates = vec![Estimate { source: "poe.ninja".into(), value: "≈ 152 chaos".into(), detail: "stack of 12 ≈ 1824 chaos · 4,120 listed".into(), tone: Tone::Good, trend: vec![148.0, 149.0, 151.0, 150.0, 152.0], parts: vec![], notes: vec![], note: String::new() }];
    s.price_footer = ("poe.ninja · Covens · prices 12m old".into(), Tone::Neutral);
    s
}

/// Bulk exchange sellers with their lots worked out for a wanted quantity of 40.
pub fn mock_exchange() -> SearchView {
    let offer = |index: usize, pay: f64, get: f64, stock: u64, lots: u32| OfferRow {
        index,
        unit: Money { amount: pay / get, currency: "chaos".into() },
        ratio: format!("{} : {}", fmt_amount(pay), fmt_amount(get)),
        stock: Some(stock),
        lots,
        receive: get * f64::from(lots),
        pay: pay * f64::from(lots),
        pay_currency: "chaos".into(),
        get_currency: "divine".into(),
        covers: get * f64::from(lots) >= 40.0,
    };
    let seller = |who: &str, offers: Vec<OfferRow>, presence: Presence| ListingRow {
        price: offers.first().map(|o| o.unit.clone()),
        count: 1,
        seller: format!("{who}#4321"),
        character: who.into(),
        presence,
        age: "3m".into(),
        detail: offers.first().and_then(|o| o.stock).map(|n| format!("stock {n}")).unwrap_or_default(),
        can_whisper: true,
        lines: vec![("info".into(), format!("Seller {who}#4321 · speaks English · online in Covens"))],
        offers,
        ..Default::default()
    };
    SearchView {
        status: SearchStatus::Done,
        total: 3,
        listings: vec![
            seller("BulkBaron", vec![offer(0, 151.0, 1.0, 212, 40), offer(1, 1500.0, 10.0, 212, 4)], Presence::Online),
            seller("TenAtATime", vec![offer(0, 1520.0, 10.0, 60, 4)], Presence::Online),
            seller("AlmostOut", vec![offer(0, 153.0, 1.0, 17, 17)], Presence::Afk),
        ],
        notes: vec![("1 seller cannot fill the whole quantity; the lots shown are what their stock allows.".into(), Tone::Neutral)],
        ..Default::default()
    }
}
