//! The main panel: price check, item inspection and market search.

use rune::{Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text, text_input};
use rune_kit::glyphs;

use super::model::*;
use super::panel_query::{FilterFields, Kept, Picker, field_submitting, query_section, results};
use super::theme::{self, Framed, Btn, pal};
use crate::bus::{Bus, Cmd};

pub const PANEL_WIDTH: f32 = 448.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Price,
    Inspect,
    Market,
    Trends,
    Stash,
    Build,
    Tools,
    /// Path of Exile 2 merchant sales.
    Sales,
}

pub struct PanelState {
    pub bus: Bus,
    /// Bumped by the engine for every new item, so late answers for an old item are dropped.
    pub generation: u64,
    pub tab: Tab,
    pub item: Option<ItemView>,
    pub query: QueryView,
    pub(super) stat_edits: Vec<(TextEdit, TextEdit)>,
    pub(super) range_edits: Vec<(TextEdit, TextEdit)>,
    /// Weight of each stat, for stats in a weighted group.
    pub(super) weight_edits: Vec<TextEdit>,
    /// Min and max of each stat group.
    pub(super) group_edits: Vec<(TextEdit, TextEdit)>,
    pub(super) filter_edits: Vec<FilterFields>,
    pub(super) price_edits: (TextEdit, TextEdit),
    pub(super) account_edit: TextEdit,
    /// Bulk exchange item on the price tab: what is paid with, how many are wanted.
    pub(super) bulk_have: TextEdit,
    pub(super) bulk_qty: TextEdit,
    /// The quantity field was changed since the search was shown.
    pub(super) bulk_qty_typed: bool,
    /// The option list open under the editor.
    pub(super) picker: Option<Picker>,
    /// The "add a stat, a group or a filter" part of the editor is open.
    pub show_more: bool,
    pub(super) stat_search: TextEdit,
    /// Stats found for what was typed into the "add a stat" box.
    pub stat_hits: Vec<StatHit>,
    /// The text `stat_hits` were found for: they come back a moment after it is typed.
    pub stat_hits_for: String,
    /// Enter was pressed before the stats for the text came back: the first is added then.
    pub(super) stat_enter: bool,
    /// Every filter of the trade site that can be added to a search.
    pub filter_catalog: Vec<FilterChoice>,
    pub(super) filter_search: TextEdit,
    pub search: SearchView,
    pub estimates: Vec<Estimate>,
    /// What an unidentified unique can turn out to be, dearest first.
    pub candidates: Vec<Candidate>,
    /// Why the item is worth that.
    pub value: ValueView,
    /// "Why this price?" is unfolded. Stays as it is from one item to the next.
    pub value_open: bool,
    /// Items checked lately, newest first, and whether the list is unfolded.
    pub recent: Vec<RecentCheck>,
    pub recent_open: bool,
    /// What the price sources said instead of a price: key, text, tone.
    pub est_notes: Vec<(String, String, Tone)>,
    /// Where the prices come from and how old they are.
    pub price_footer: (String, Tone),
    /// The listing whose details are open: price tab, market tab.
    pub open_rows: [Option<usize>; 2],
    /// Market tab bulk exchange: quantity and options.
    pub exchange_qty: TextEdit,
    pub exchange_short: bool,
    pub exchange_collapse: bool,
    /// A one-line message in place of the item (nothing under the cursor, parse failure...).
    pub notice: Option<(String, Tone)>,
    pub league: String,
    pub game: String,
    pub market_query: TextEdit,
    pub exchange_have: TextEdit,
    pub exchange_want: TextEdit,
    pub market: SearchView,
    pub market_title: String,
    /// Every row of the query is shown, also those that are rarely searched by. Stays as it is
    /// from one item to the next.
    pub show_all_stats: bool,
    /// Which rows of the query show without that.
    pub(super) kept: Kept,
    /// The active game is Path of Exile 2.
    pub poe2: bool,
    pub trends: TrendsView,
    pub trends_filter: TextEdit,
    /// Saved searches of the active game.
    pub saved: Vec<SavedRow>,
    /// The saved search whose other buttons are shown.
    pub saved_open: Option<u64>,
    /// Name of the saved search deleted last, while it can be put back.
    pub saved_undo: Option<String>,
    /// The saved search being renamed.
    pub saved_edit: Option<(u64, TextEdit)>,
    /// What the rename field edits for the moment between its rename ending (Enter, Save) and
    /// the field leaving the screen, when it may still be asked for its text.
    pub saved_scratch: TextEdit,
    /// The regex builder's minimum fields, one per number of the map, and what they were
    /// filled from (the numbers' ids and the view's clear count).
    pub regex_mins: Vec<TextEdit>,
    pub regex_mins_key: (Vec<String>, u64),
    pub stash: StashView,
    /// The panel holds the keyboard; the game gets no keys until it is released.
    pub keys: bool,
    pub build: BuildView,
    pub build_import: TextEdit,
    pub build_section: usize,
    /// Build tab state that never leaves the panel: what is being renamed, which details are open.
    pub build_ui: super::panel_tools::BuildUi,
    pub tools: ToolsView,
    pub tools_section: usize,
    /// Tools → Guide, Session and Trades.
    pub logs: super::panel_log::LogPanel,
    pub regex_filter: TextEdit,
    pub sales: SalesView,
    pub sales_filter: TextEdit,
    /// What the Stash, Sales and Tools tabs have typed in and unfolded.
    pub local: super::panel_stash::LocalUi,
    pub modref: ModRefView,
    pub modref_open: bool,
    /// The inspected item beside the active build's.
    pub compare: CompareView,
    pub craft: CraftView,
    /// Each game's league, for the game bar.
    pub leagues: [String; 2],
    /// Only one game is in use: there is nothing to switch to.
    pub single: bool,
    /// The other game's panel, exactly as it was left.
    parked: Option<Box<PanelState>>,
}

impl PanelState {
    pub fn new(bus: Bus) -> PanelState {
        PanelState {
            bus,
            generation: 0,
            tab: Tab::Price,
            item: None,
            query: QueryView::default(),
            stat_edits: Vec::new(),
            range_edits: Vec::new(),
            weight_edits: Vec::new(),
            group_edits: Vec::new(),
            filter_edits: Vec::new(),
            price_edits: (TextEdit::new(""), TextEdit::new("")),
            account_edit: TextEdit::new(""),
            bulk_have: TextEdit::new(""),
            bulk_qty: TextEdit::new(""),
            bulk_qty_typed: false,
            picker: None,
            show_more: false,
            stat_search: TextEdit::new(""),
            stat_hits: Vec::new(),
            stat_hits_for: String::new(),
            stat_enter: false,
            filter_catalog: Vec::new(),
            filter_search: TextEdit::new(""),
            search: SearchView::default(),
            estimates: Vec::new(),
            candidates: Vec::new(),
            value: ValueView::default(),
            value_open: false,
            recent: Vec::new(),
            recent_open: false,
            est_notes: Vec::new(),
            price_footer: (String::new(), Tone::Neutral),
            open_rows: [None, None],
            exchange_qty: TextEdit::new(""),
            exchange_short: false,
            exchange_collapse: false,
            notice: None,
            league: String::new(),
            game: String::new(),
            market_query: TextEdit::new(""),
            exchange_have: TextEdit::new(""),
            exchange_want: TextEdit::new(""),
            market: SearchView::default(),
            market_title: String::new(),
            show_all_stats: false,
            kept: Kept::default(),
            poe2: false,
            trends: TrendsView::default(),
            trends_filter: TextEdit::new(""),
            saved: Vec::new(),
            saved_open: None,
            saved_undo: None,
            saved_edit: None,
            saved_scratch: TextEdit::new(""),
            regex_mins: Vec::new(),
            regex_mins_key: (Vec::new(), 0),
            stash: StashView::default(),
            keys: false,
            build: BuildView::default(),
            build_import: TextEdit::new(""),
            build_section: 0,
            build_ui: Default::default(),
            tools: ToolsView::default(),
            tools_section: 0,
            logs: super::panel_log::LogPanel::default(),
            regex_filter: TextEdit::new(""),
            sales: SalesView::default(),
            sales_filter: TextEdit::new(""),
            local: Default::default(),
            modref: ModRefView::default(),
            compare: CompareView::default(),
            modref_open: false,
            craft: CraftView::default(),
            leagues: [String::new(), String::new()],
            single: false,
            parked: None,
        }
    }

    /// Puts this game's panel aside and brings back the other game's, as it was left: its tab,
    /// its searches and its results. Nothing of one game is ever shown under the other's name.
    pub fn switch_game(&mut self, poe2: bool) {
        if self.poe2 == poe2 {
            return;
        }
        let mut next = self.parked.take().map(|b| *b).unwrap_or_else(|| {
            let mut fresh = PanelState::new(self.bus.clone());
            fresh.tab = Tab::Market;
            fresh
        });
        next.poe2 = poe2;
        next.keys = self.keys;
        next.leagues = self.leagues.clone();
        next.single = self.single;
        let mut old = std::mem::replace(self, next);
        // Answers for a parked search are dropped, so it must not look as if it were still running.
        for view in [&mut old.search, &mut old.market] {
            if view.status == SearchStatus::Loading {
                view.status = SearchStatus::Error("Stopped when you switched games. Search again.".into());
            }
        }
        if old.value.test.progress.take().is_some() {
            old.value.test.note = "Stopped when you switched games. Run the test again.".into();
        }
        old.keys = false;
        self.parked = Some(Box::new(old));
    }

    /// This panel if it shows that game, or the one put aside while the other game is played.
    pub fn of_game(&mut self, poe2: bool) -> Option<&mut PanelState> {
        if self.poe2 == poe2 { Some(self) } else { self.parked.as_deref_mut().filter(|p| p.poe2 == poe2) }
    }

    /// Takes a new Tools view. The regex builder's minimum fields are filled again only when
    /// their numbers or a clear changed them, so what is being typed is never overwritten.
    pub fn adopt_tools(&mut self, view: ToolsView) {
        let key = (view.regex.numbers.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), view.regex.numbers_rev);
        if key != self.regex_mins_key {
            self.regex_mins = view.regex.numbers.iter().map(|n| TextEdit::new(if n.min > 0 { n.min.to_string() } else { String::new() })).collect();
            self.regex_mins_key = key;
        }
        self.tools = view;
    }

    /// A text field got focus: take the keyboard from the game.
    pub(super) fn take_keys(&mut self) {
        if !self.keys {
            self.keys = true;
            self.bus.send(Cmd::PanelKeys(true));
        }
    }

    /// Typing is over (pointer left, search submitted): the game gets its keyboard back.
    pub(super) fn give_keys_back(&mut self, tx: &mut Tx) {
        if self.keys {
            self.keys = false;
            tx.blur();
            self.bus.send(Cmd::PanelKeys(false));
        }
    }

    /// A new item arrived: replace everything about the previous one.
    pub fn set_item(&mut self, generation: u64, item: ItemView, query: QueryView) {
        self.generation = generation;
        self.item = Some(item);
        self.compare = CompareView::default();
        self.notice = None;
        self.search = SearchView::default();
        self.estimates.clear();
        self.candidates.clear();
        self.est_notes.clear();
        self.value = ValueView::default();
        self.show_more = false;
        self.open_rows[0] = None;
        self.clear_stat_search();
        self.filter_search = TextEdit::new("");
        self.set_query(query);
    }

    /// Says something in place of (or beside) a price estimate; a later note with the same key
    /// replaces the earlier one.
    pub fn set_note(&mut self, key: &str, text: String, tone: Tone) {
        match self.est_notes.iter_mut().find(|(k, _, _)| k == key) {
            Some(slot) => (slot.1, slot.2) = (text, tone),
            None => self.est_notes.push((key.to_owned(), text, tone)),
        }
    }

    pub fn clear_stat_search(&mut self) {
        self.stat_search = TextEdit::new("");
        self.stat_hits.clear();
        self.stat_hits_for.clear();
        self.stat_enter = false;
    }

    /// Stats found for `text`. Enter pressed while they were on their way adds the first.
    pub fn set_stat_hits(&mut self, text: String, hits: Vec<StatHit>) {
        self.stat_hits = hits;
        self.stat_hits_for = text;
        if std::mem::take(&mut self.stat_enter) {
            self.add_first_stat();
        }
    }

    /// Enter in the "add a stat" box: the first stat found for what is typed, once it is known.
    pub(super) fn add_first_stat(&mut self) {
        if self.stat_search.text.trim() != self.stat_hits_for {
            self.stat_enter = true;
        } else if let Some((id, option)) = self.stat_hits.first().map(|h| (h.id.clone(), h.option)) {
            self.op(QueryOp::AddStat(id, option));
        }
    }

    /// New results: the row that was open is another listing now.
    pub fn clear_open_row(&mut self, market: bool) {
        self.open_rows[usize::from(market)] = None;
    }

    /// Asks the engine to change the shape of the search, taking the typed values along.
    pub(super) fn op(&mut self, op: QueryOp) {
        self.picker = None;
        self.bus.send(Cmd::QueryOp { generation: self.generation, edits: self.edits(), op });
    }

    /// Replace the editable query (new item or a profile switch).
    pub fn set_query(&mut self, query: QueryView) {
        self.stat_edits = query.stats.iter().map(|r| (num_edit(r.min), num_edit(r.max))).collect();
        self.range_edits = query.ranges.iter().map(|r| (num_edit(r.min), num_edit(r.max))).collect();
        self.weight_edits = query.stats.iter().map(|r| num_edit(r.weight)).collect();
        self.group_edits = query.groups.iter().map(|g| (num_edit(g.min), num_edit(g.max))).collect();
        self.filter_edits = query.filters.iter().map(FilterFields::of).collect();
        self.price_edits = (num_edit(query.price_min), num_edit(query.price_max));
        self.account_edit = TextEdit::new(query.account.clone());
        if let Some(ex) = &query.exchange {
            self.bulk_have = TextEdit::new(ex.have.clone());
            self.bulk_qty = TextEdit::new(ex.quantity.map(|n| n.to_string()).unwrap_or_default());
        }
        self.bulk_qty_typed = false;
        self.picker = None;
        self.kept = Kept::of(&query);
        self.query = query;
    }

    /// Takes a fresh view of the *same* search (the trade site's filter list arrived, so the
    /// option lists grew) without losing what the user has changed and not yet sent: ticks,
    /// typed bounds, chosen options, an open picker.
    pub fn refresh_query(&mut self, query: QueryView) {
        let old = std::mem::take(&mut self.query);
        let stat_edits = std::mem::take(&mut self.stat_edits);
        let weight_edits = std::mem::take(&mut self.weight_edits);
        let range_edits = std::mem::take(&mut self.range_edits);
        let group_edits = std::mem::take(&mut self.group_edits);
        let filter_edits = std::mem::take(&mut self.filter_edits);
        let price_edits = std::mem::take(&mut self.price_edits);
        let account_edit = std::mem::take(&mut self.account_edit);
        let (bulk_have, bulk_qty, bulk_qty_typed) = (std::mem::take(&mut self.bulk_have), std::mem::take(&mut self.bulk_qty), self.bulk_qty_typed);
        let picker = self.picker.take();
        self.set_query(query);
        self.picker = picker;
        // Rows are matched by what they are, not only by position: a view of another shape
        // (which a refresh never is, but a late message could be) keeps the engine's values.
        let same = |a: &StatRow, b: &StatRow| a.text == b.text && a.kind == b.kind && a.searchable == b.searchable;
        if old.stats.len() == self.query.stats.len() && old.stats.iter().zip(&self.query.stats).all(|(a, b)| same(a, b)) {
            for (new, was) in self.query.stats.iter_mut().zip(&old.stats) {
                new.enabled = was.enabled;
            }
            self.stat_edits = stat_edits;
            self.weight_edits = weight_edits;
        }
        for t in &mut self.query.toggles {
            if let Some(was) = old.toggles.iter().find(|o| o.id == t.id) {
                t.state = was.state;
            }
        }
        if old.ranges.len() == self.query.ranges.len() && old.ranges.iter().zip(&self.query.ranges).all(|(a, b)| a.id == b.id) {
            for (new, was) in self.query.ranges.iter_mut().zip(&old.ranges) {
                new.enabled = was.enabled;
            }
            self.range_edits = range_edits;
        }
        for c in &mut self.query.choices {
            // The option lists are what changed, so the choice is carried over by its text.
            let chosen = old.choices.iter().find(|o| o.id == c.id).and_then(|o| o.options.get(o.selected));
            if let Some(at) = chosen.and_then(|text| c.options.iter().position(|o| o == text)) {
                c.selected = at;
            }
        }
        if old.groups.len() == self.query.groups.len() && old.groups.iter().zip(&self.query.groups).all(|(a, b)| a.kind == b.kind) {
            for (new, was) in self.query.groups.iter_mut().zip(&old.groups) {
                new.enabled = was.enabled;
            }
            self.group_edits = group_edits;
        }
        if old.filters.len() == self.query.filters.len() && old.filters.iter().zip(&self.query.filters).all(|(a, b)| a.group == b.group && a.id == b.id) {
            for (i, ((new, was), typed)) in self.query.filters.iter_mut().zip(&old.filters).zip(filter_edits).enumerate() {
                new.enabled = was.enabled;
                if new.editor != was.editor {
                    // The site's list told what kind of value this is: an item name to type
                    // rather than an option to pick. The other kind's boxes hold nothing to
                    // keep, but the value picked is the name.
                    if new.editor == FilterEditor::KnownItem && !was.option.is_empty() {
                        new.text = was.option.clone();
                        self.filter_edits[i] = FilterFields::of(new);
                    }
                    continue;
                }
                if new.options.is_empty() || new.options.iter().any(|(id, _)| *id == was.option) || was.option.is_empty() {
                    new.option = was.option.clone();
                }
                self.filter_edits[i] = typed;
            }
        }
        self.price_edits = price_edits;
        self.account_edit = account_edit;
        if let (Some(new), Some(was)) = (self.query.exchange.as_mut(), old.exchange.as_ref()) {
            new.include_unfulfillable = was.include_unfulfillable;
            new.collapse = was.collapse;
            self.bulk_have = bulk_have;
            self.bulk_qty = bulk_qty;
            self.bulk_qty_typed = bulk_qty_typed;
        }
    }

    pub fn set_notice(&mut self, generation: u64, text: impl Into<String>, tone: Tone) {
        self.generation = generation;
        self.item = None;
        self.query = QueryView::default();
        self.set_query(QueryView::default());
        self.search = SearchView::default();
        self.estimates.clear();
        self.candidates.clear();
        self.est_notes.clear();
        self.open_rows[0] = None;
        self.notice = Some((text.into(), tone));
    }

    /// The user's current filter state, in `QueryView` index order.
    pub fn edits(&self) -> QueryEdits {
        QueryEdits {
            stats: self
                .query
                .stats
                .iter()
                .zip(&self.stat_edits)
                .map(|(r, (min, max))| (r.enabled && r.searchable, parse_num(&min.text), parse_num(&max.text)))
                .collect(),
            toggles: self.query.toggles.iter().map(|t| t.state).collect(),
            ranges: self
                .query
                .ranges
                .iter()
                .zip(&self.range_edits)
                .map(|(r, (min, max))| (r.enabled, parse_num(&min.text), parse_num(&max.text)))
                .collect(),
            choices: self.query.choices.iter().map(|c| c.selected).collect(),
            weights: self.weight_edits.iter().map(|w| parse_num(&w.text)).collect(),
            groups: self.query.groups.iter().zip(&self.group_edits).map(|(g, (min, max))| (g.enabled, parse_num(&min.text), parse_num(&max.text))).collect(),
            filters: self.query.filters.iter().zip(&self.filter_edits).map(|(row, fields)| fields.edit(row)).collect(),
            price_min: parse_num(&self.price_edits.0.text),
            price_max: parse_num(&self.price_edits.1.text),
            account: self.account_edit.text.trim().to_owned(),
            exchange: self.query.exchange.as_ref().map(|ex| ExchangeOptions {
                have: self.bulk_have.text.trim().to_owned(),
                quantity: parse_count(&self.bulk_qty.text),
                include_unfulfillable: ex.include_unfulfillable,
                collapse: ex.collapse,
            }),
            quantity_typed: self.bulk_qty_typed,
        }
    }

    pub(super) fn search_now(&mut self) {
        if self.item.is_none() {
            return;
        }
        self.picker = None;
        self.open_rows[0] = None;
        self.search.status = SearchStatus::Loading;
        self.bus.send(Cmd::Search { generation: self.generation, edits: self.edits() });
    }
}

fn num_edit(v: Option<f64>) -> TextEdit {
    TextEdit::new(v.map(fmt_edit).unwrap_or_default())
}

/// Parses a user-typed bound. Accepts `12`, `12.5`, `12,5`, `-3`, `1,000`, `1 000`, `5k` and
/// `90%`; anything else is "no bound", and its field says so ([`is_unread`]).
pub fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim();
    let t = t.strip_suffix('%').unwrap_or(t);
    let (t, unit) = t.strip_suffix(['k', 'K']).map_or((t, 1.0), |t| (t, 1000.0));
    let t = t.trim();
    // A comma or a space before exactly three digits parts thousands; any other comma is a
    // decimal one.
    let whole = t.split('.').next().unwrap_or(t).trim_start_matches('-');
    let mut groups = whole.split([',', ' ']);
    let first = groups.next().unwrap_or_default();
    let digits = |g: &str| g.bytes().all(|b| b.is_ascii_digit());
    let thousands = (1..=3).contains(&first.len()) && !first.starts_with('0') && digits(first) && groups.all(|g| g.len() == 3 && digits(g));
    let plain = if thousands { t.replace([',', ' '], "") } else { t.replace(',', ".") };
    let v = plain.parse::<f64>().ok()?;
    // 1.15 times a thousand is not quite 1150 in binary.
    Some(if unit == 1.0 { v } else { (v * unit).round() }).filter(|v| v.is_finite())
}

/// A wanted quantity: a whole number above zero, or nothing.
pub fn parse_count(s: &str) -> Option<u32> {
    parse_num(s).filter(|n| *n >= 1.0 && *n <= f64::from(u32::MAX) && n.fract() == 0.0).map(|n| n as u32)
}

/// Something is typed that could not be read, so it has no effect: its field turns red.
pub(super) fn is_unread<T>(typed: &str, read: fn(&str) -> Option<T>) -> bool {
    !typed.trim().is_empty() && read(typed).is_none()
}

/// Overlay-wide keys: Escape closes; Enter searches when no field has the focus.
pub fn on_key(s: &mut PanelState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape => {
            s.bus.send(Cmd::PanelClosed);
            true
        }
        Key::Enter if !tx.text_focused() && s.tab == Tab::Price => {
            s.search_now();
            true
        }
        _ => false,
    }
}

pub fn view(s: &PanelState, cx: &mut Cx<PanelState>) -> El {
    theme::apply_motion(cx);
    super::pointer::track(super::pointer::Surface::Panel, theme::with_skin(if s.poe2 { theme::Skin::Poe2 } else { theme::Skin::Poe1 }, || view_in(s, cx)))
}

fn view_in(s: &PanelState, cx: &mut Cx<PanelState>) -> El {
    cx.zoom(theme::scale());
    let (_, window_h) = cx.window_size();
    // The keyboard follows the pointer out: leaving the panel returns it to the game.
    // Opaque whatever the overlay opacity: what the game draws behind must never show through text.
    let mut card = theme::card().key("panel").w(PANEL_WIDTH).max_h(window_h).clip_rounded(theme::R + 1.0).on_hover_change(|s: &mut PanelState, inside, tx| {
        if !inside {
            s.give_keys_back(tx);
        }
    });
    card = card.child(super::panel_extra::game_bar(s).key("panel-games"));
    card = card.child(header(s).key("panel-head"));
    card = card.child(tabs(s).key("panel-tabs"));
    let body = match s.tab {
        Tab::Price => price_tab(s),
        Tab::Inspect => inspect_tab(s),
        Tab::Market => market_tab(s),
        Tab::Trends => super::panel_extra::trends_tab(s),
        Tab::Stash => super::panel_stash::stash_tab(s),
        Tab::Build => super::panel_tools::build_tab(s),
        Tab::Tools => super::panel_tools::tools_tab(s),
        Tab::Sales => super::panel_tools::sales_tab(s),
    };
    let body_key = match s.tab {
        Tab::Price => "panel-body-price",
        Tab::Inspect => "panel-body-inspect",
        Tab::Market => "panel-body-market",
        Tab::Trends => "panel-body-trends",
        Tab::Stash => "panel-body-stash",
        Tab::Build => "panel-body-build",
        Tab::Tools => "panel-body-tools",
        Tab::Sales => "panel-body-sales",
    };
    // The cut-off row fades out, so the body reads as "more below" rather than as clipped.
    card = card.child(body.key(body_key).w_full().shrink().min_h(0.0).scroll(ScrollSpec::default()).scroll_edge_fade(28.0));
    col().w_full().h_full().child(card)
}

fn header(s: &PanelState) -> El {
    let p = pal();
    let mut titles = col().grow(1.0).shrink().gap(1.0);
    match (&s.item, s.tab) {
        (Some(item), Tab::Price | Tab::Inspect) => {
            titles = titles.child(text(item.name.clone()).font(theme::TITLE).color(theme::rarity_color(item.rarity)).truncate().key("panel-title"));
            if !item.base.is_empty() {
                titles = titles.child(text(item.base.clone()).key("panel-title-base").font(theme::SMALL).color(p.muted).truncate());
            }
        }
        (_, Tab::Market) => {
            titles = titles.child(text("Market").key("panel-title").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Trends) => {
            titles = titles.child(text("Market history").key("panel-title").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Stash) => {
            titles = titles.child(text("Stash").key("panel-title").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Build) => {
            titles = titles.child(text("Build").key("panel-title").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Tools) => {
            titles = titles.child(text("Tools").key("panel-title").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Sales) => {
            titles = titles.child(text("Merchant sales").key("panel-title").font(theme::TITLE).color(p.text));
        }
        _ => {
            titles = titles.child(text("Sextant").key("panel-title").font(theme::TITLE).color(p.text));
        }
    }
    let mut buttons = row().gap(2.0);
    // Items checked before, to go back to; with no item shown they are listed anyway.
    if s.tab == Tab::Price && s.item.is_some() && has_recent(s) {
        let help = if s.recent_open { "Hide recent checks" } else { "Show recent checks" };
        buttons = buttons.child(theme::icon_button(&glyphs::CLOCK, help).key("panel-recent").checked(s.recent_open).on_press(|s: &mut PanelState| s.recent_open = !s.recent_open));
    }
    buttons = buttons.child(theme::icon_button(&theme::ICON_GEAR, "Settings").key("panel-settings").on_press(|s: &mut PanelState| s.bus.send(Cmd::Action(crate::action::Action::Settings))));
    buttons = buttons.child(theme::icon_button(&glyphs::CLOSE, "Close (Esc)").key("panel-close").on_press(|s: &mut PanelState| s.bus.send(Cmd::PanelClosed)));
    let mut head = col().w_full().px(14.0).pt(12.0).pb(8.0).gap(8.0).child(row().key("panel-head-titles").w_full().gap(8.0).items_start().child(titles).child(buttons));
    if let (Some(item), Tab::Price | Tab::Inspect) = (&s.item, s.tab)
        && !item.tags.is_empty()
    {
        head = head.child(row().key("panel-head-tags").w_full().gap(4.0).flex_wrap().children(item.tags.iter().map(theme::tag)));
    }
    head
}

fn tabs(s: &PanelState) -> El {
    let p = pal();
    let tab = |label: &'static str, t: Tab| {
        // The market's history is a view inside the Market tab.
        let on = s.tab == t || (t == Tab::Market && s.tab == Tab::Trends);
        col()
            .key(format!("tab-{label}"))
            .px(8.0)
            .grow(1.0)
            .center()
            .hover_fill(p.raised)
            .h(30.0)
            .cursor(rune::Cursor::Pointer)
            .role("tab")
            .label(label)
            .checked(on)
            .on_press(move |s: &mut PanelState| {
                s.tab = t;
                match t {
                    Tab::Stash => s.bus.send(Cmd::StashOpen),
                    Tab::Build => s.bus.send(Cmd::BuildOpen),
                    Tab::Tools => s.bus.send(Cmd::ToolsOpen),
                    Tab::Inspect => s.bus.send(Cmd::InspectOpen { generation: s.generation }),
                    // The range chosen before stays.
                    Tab::Sales => s.bus.send(Cmd::Sales { window: super::panel_tools::sale_window(s), filter: s.sales_filter.text.trim().to_owned() }),
                    _ => {}
                }
            })
            .child(theme::tab_marker(on))
            .child(text(label).font(theme::LABEL).color(if on { theme::lettering() } else { p.muted }).a11y_hidden())
    };
    let tabs = row()
        .w_full()
        .px(4.0)
        .child(tab("Price", Tab::Price))
        .child(tab("Inspect", Tab::Inspect))
        .child(tab("Market", Tab::Market))
        .child(tab("Build", Tab::Build))
        .child(tab("Tools", Tab::Tools));
    // Merchant sales are both games'; the stash tracker needs the stash API only Path of Exile has.
    let tabs = tabs.child(tab("Sales", Tab::Sales));
    let tabs = if s.poe2 { tabs } else { tabs.child(tab("Stash", Tab::Stash)) };
    col().w_full().child(tabs).child(theme::rule())
}

/// Search and History are the two views of the Market tab.
pub(super) fn market_views(s: &PanelState) -> El {
    super::panel_tools::segments("market-view", &["Search", "History"], usize::from(s.tab == Tab::Trends), |s, i| {
        if i == 1 {
            s.tab = Tab::Trends;
            super::panel_extra::refresh_trends(s);
        } else {
            s.tab = Tab::Market;
        }
    })
}

fn notice(s: &PanelState) -> Option<El> {
    let (msg, tone) = s.notice.as_ref()?;
    let c = theme::tone_color(*tone);
    Some(
        row()
            .w_full()
            .padding(10.0)
            .radius(theme::R)
            .fill(c.alpha(0.1))
            .border(1.0, c.alpha(0.3))
            .child(text(msg.clone()).font(theme::BODY).color(pal().text).wrap().grow(1.0).shrink()),
    )
}

pub(super) fn empty_hint(lines: &[&str]) -> El {
    let p = pal();
    let mut c = col().w_full().py(18.0).gap(4.0).items_center();
    for (i, l) in lines.iter().enumerate() {
        c = c.child(text(*l).font(if i == 0 { theme::BODY_STRONG } else { theme::BODY }).color(if i == 0 { p.text } else { p.muted }).wrap());
    }
    c
}

// ---------------------------------------------------------------- price tab

fn price_tab(s: &PanelState) -> El {
    let mut body = col().padding(14.0).gap(12.0);
    if let Some(n) = notice(s) {
        body = body.child(n.key("price-notice"));
    }
    if s.item.is_none() {
        if s.notice.is_none() {
            body = body.child(empty_hint(&["No item yet", "Hover over an item in game and press the price check hotkey."]).key("price-empty"));
        }
        if !s.recent.is_empty() {
            body = body.child(col().w_full().gap(1.0).child(theme::caption("Recent checks")).child(recent_rows(s)).key("price-recent"));
        }
        return body;
    }
    if s.recent_open && has_recent(s) {
        body = body.child(col().w_full().gap(1.0).padding(6.0).well().child(theme::caption("Recent checks")).child(recent_rows(s)).key("price-recent"));
    }
    if !s.estimates.is_empty() {
        body = body.child(estimates(s).key("price-estimates"));
    }
    // What each source says about its number, and why a source has none.
    let p = pal();
    let mut notes = col().w_full().gap(3.0);
    let mut any = false;
    for e in &s.estimates {
        for (i, n) in e.notes.iter().enumerate() {
            any = true;
            notes = notes.child(text(sourced_note(&e.source, n)).key(format!("src-note-{}-{i}", e.source)).font(theme::SMALL).color(if e.tone == Tone::Warn { p.warn } else { p.muted }).wrap());
        }
    }
    for (key, note, tone) in &s.est_notes {
        any = true;
        notes = notes.child(text(note.clone()).key(format!("est-note-{key}")).font(theme::SMALL).color(if *tone == Tone::Neutral { p.muted } else { theme::tone_color(*tone) }).wrap());
    }
    if any {
        body = body.child(notes.key("price-notes"));
    }
    if !s.candidates.is_empty() {
        body = body.child(candidates(s).key("price-candidates"));
    }
    if let Some(why) = why_section(s) {
        body = body.child(why.key("price-why"));
    }
    body = body.child(query_section(s).key("price-query"));
    body = body.child(actions(s).key("price-actions"));
    body = body.child(results(s, false).key("price-results"));
    if !s.price_footer.0.is_empty() {
        let (note, tone) = &s.price_footer;
        body = body.child(text(note.clone()).key("price-footer").font(theme::SMALL).color(if *tone == Tone::Warn { p.warn } else { p.faint }).wrap());
    }
    body
}

/// Whether there are items checked before the one shown, for the header's Recent button.
fn has_recent(s: &PanelState) -> bool {
    s.recent.iter().any(|r| !r.current || s.item.is_none())
}

/// One line per item checked lately (but the one shown): its name and what it was worth. A press
/// checks it again, as it was copied.
fn recent_rows(s: &PanelState) -> El {
    let p = pal();
    let mut list = col().w_full().gap(1.0);
    for r in s.recent.iter().filter(|r| !r.current || s.item.is_none()) {
        let id = r.id;
        list = list.child(
            row().key(format!("recent-{id}")).w_full().h(26.0).px(6.0).gap(8.0).center_y().radius(theme::R).hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(r.name.clone()).help("Check this item again")
                .on_press(move |s: &mut PanelState| {
                    s.recent_open = false;
                    s.bus.send(Cmd::Recheck(id));
                })
                .child(text(r.name.clone()).font(theme::BODY).color(theme::rarity_color(r.rarity)).truncate().grow(1.0).shrink().a11y_hidden())
                .child(text(r.worth.clone()).font(theme::BODY).color(p.muted).a11y_hidden()),
        );
    }
    list
}

/// A source's remark with the source in front, unless the remark already opens with it.
fn sourced_note(source: &str, note: &str) -> String {
    let opens_with_source = note.get(..source.len()).is_some_and(|head| head.eq_ignore_ascii_case(source));
    if opens_with_source { note.to_owned() } else { format!("{source}: {note}") }
}

/// What an unidentified unique can be and what each is worth; a press looks one up.
fn candidates(s: &PanelState) -> El {
    const SHOWN: usize = 8;
    let p = pal();
    let mut list = col().w_full().gap(1.0).child(theme::caption("Possible uniques"));
    for (i, c) in s.candidates.iter().take(SHOWN).enumerate() {
        let name = c.name.clone();
        list = list.child(
            row().key(format!("candidate-{i}")).w_full().h(26.0).px(6.0).gap(8.0).center_y().radius(theme::R).hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(c.name.clone()).help("Search the market for this unique")
                .on_press(move |s: &mut PanelState| {
                    s.tab = Tab::Market;
                    s.market_query = TextEdit::new(name.clone());
                    market_search(s);
                })
                .child(text(c.name.clone()).font(theme::BODY).color(theme::rarity_color(Rarity::Unique)).truncate().grow(1.0).shrink().a11y_hidden())
                .child(text(c.price.clone()).font(theme::BODY).color(if c.unsure { p.muted } else { p.text }).a11y_hidden()),
        );
    }
    if let Some(more) = s.candidates.len().checked_sub(SHOWN).filter(|n| *n > 0) {
        list = list.child(text(format!("and {more} cheaper")).font(theme::SMALL).color(p.faint).pl(6.0));
    }
    list
}

/// Four cards do not fit side by side.
fn estimates(s: &PanelState) -> El {
    let per_row = if s.estimates.len() > 3 { 2 } else { 3 };
    let mut c = col().w_full().gap(8.0);
    for cards in s.estimates.chunks(per_row) {
        c = c.child(estimate_cards(cards));
    }
    c
}

/// "Why this price?": a line saying how sure the estimate is, which unfolds into what the price
/// comes from and how it was worked out.
fn why_section(s: &PanelState) -> Option<El> {
    let p = pal();
    let v = &s.value;
    if s.search.status == SearchStatus::Loading && v.certainty.is_none() && v.drivers.is_empty() {
        return None;
    }
    if v.reasons.is_empty() && v.drivers.is_empty() && s.estimates.is_empty() {
        return None;
    }
    let open = s.value_open;
    let (word, tone) = match v.certainty {
        Some(Certainty::High) => ("Good estimate", Tone::Good),
        Some(Certainty::Medium) => ("Fair estimate", Tone::Warn),
        Some(Certainty::Low) => ("Rough guess", Tone::Bad),
        None => ("", Tone::Neutral),
    };
    let mut head = row().key("why-toggle").w_full().h(24.0).gap(6.0).center_y().cursor(rune::Cursor::Pointer).role("button").focusable(true).label("Why this price?").checked(open)
        .on_press(|s: &mut PanelState| s.value_open = !s.value_open)
        .child(icon(if open { &glyphs::CHEVRON_DOWN } else { &glyphs::CHEVRON_RIGHT }, 12.0).color(p.muted))
        .child(text("Why this price?").font(theme::LABEL).color(theme::lettering()).a11y_hidden())
        .child(spacer());
    if !word.is_empty() {
        head = head.child(theme::tag(&Tag::new(word, tone)));
    }
    let mut card = col().w_full().px(10.0).py(6.0).gap(4.0).well().child(head);
    let small = |t: &str, c: rune::Color| text(t.to_owned()).font(theme::SMALL).color(c).wrap();
    if !open {
        // Folded, only what would change the user's mind about the number.
        if v.certainty != Some(Certainty::High)
            && let Some(why) = v.reasons.first()
        {
            card = card.child(small(why, p.muted).pl(18.0).pb(2.0));
        }
        return Some(card);
    }
    let mut body = col().w_full().gap(10.0).pl(18.0).pb(6.0);
    let mut section = |title: &str, key: &'static str, lines: Vec<El>| {
        let mut sec = col().key(key).w_full().gap(4.0).child(theme::caption(title));
        for l in lines {
            sec = sec.child(l);
        }
        body = std::mem::replace(&mut body, col()).child(sec);
    };
    if !v.reasons.is_empty() {
        section("How sure is it?", "why-sure", v.reasons.iter().map(|r| small(r, p.muted)).collect());
    }
    if !v.drivers.is_empty() || v.test.possible {
        let mut lines: Vec<El> = Vec::new();
        for (i, d) in v.drivers.iter().enumerate() {
            lines.push(driver_row(&d.label, d.share, &d.note, &d.why).key(format!("driver-{i}")));
        }
        if !v.test.measured {
            lines.push(small("Estimated from what buyers usually value. “Test on the market” searches again without each ticked filter in turn to see how the price changes.", p.faint));
        }
        lines.push(test_line(s).key("why-test"));
        section(if v.test.measured { "What each filter adds" } else { "What drives the price" }, "why-drivers", lines);
    }
    if let Some(e) = s.estimates.iter().find(|e| !e.parts.is_empty()) {
        let rows = e.parts.iter().enumerate().map(|(i, (stat, share))| driver_row(stat, *share, &format!("{:.0}%", share * 100.0), "").key(format!("part-{i}"))).collect();
        section(&format!("What {} says", e.source), "why-parts", rows);
    }
    let mut how: Vec<El> = v.how.iter().map(|h| small(h, p.muted)).collect();
    for e in &s.estimates {
        match e.source.as_str() {
            "poe.ninja" => how.push(small("poe.ninja: the league-wide going rate, refreshed every 15 minutes.", p.muted)),
            "poeprices.info" => how.push(small("poeprices.info: an automated estimate from similar rare listings.", p.muted)),
            _ => {}
        }
    }
    if !how.is_empty() {
        section("How it was worked out", "why-how", how);
    }
    Some(card.child(body))
}

/// A thing the price comes from, with how much of it as a bar.
fn driver_row(label: &str, share: f32, note: &str, why: &str) -> El {
    let p = pal();
    let mut top = row().w_full().gap(8.0).center_y().child(text(label.to_owned()).font(theme::BODY).color(p.text).truncate().grow(1.0).shrink().help_when_truncated(label.to_owned()));
    if !note.is_empty() {
        top = top.child(text(note.to_owned()).font(theme::SMALL_STRONG).color(p.muted));
    }
    let bar = el().w_full().h(3.0).radius(1.5).fill(p.raised).child(el().h(3.0).w_frac(share.clamp(0.01, 1.0)).radius(1.5).fill(theme::mark_color()));
    let mut r = col().w_full().gap(3.0).pb(2.0).child(top).child(bar);
    if !why.is_empty() {
        r = r.help(why.to_owned());
    }
    r
}

/// The button of the market test, and what it is doing.
fn test_line(s: &PanelState) -> El {
    let p = pal();
    let t = &s.value.test;
    let says = match t.progress {
        Some((done, of)) => format!("Testing {} of {of}…", (done + 1).min(of)),
        None => t.note.clone(),
    };
    let mut line = row().w_full().gap(8.0).center_y();
    if t.possible && t.progress.is_none() && s.search.status != SearchStatus::Loading {
        line = line.child(
            theme::button(if t.measured { "Test again" } else { "Test on the market" }, Btn::Normal)
                .key("test-value")
                .help("Runs up to 5 searches (about 20 seconds)")
                .on_press(|s: &mut PanelState| s.bus.send(Cmd::TestValue { generation: s.generation, edits: s.edits() })),
        );
    }
    line.child(text(says).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink())
}

fn estimate_cards(cards: &[Estimate]) -> El {
    let p = pal();
    let mut r = row().w_full().gap(8.0);
    for e in cards {
        let c = theme::tone_color(e.tone);
        let mut card = col()
            .grow(1.0)
            .shrink()
            .padding(10.0)
            .gap(3.0)
            .well()
            .child(theme::caption(&e.source));
        let mut line = row().w_full().gap(8.0).items_end().child(text(e.value.clone()).font(theme::BIG_NUM).color(if e.tone == Tone::Neutral { p.text } else { c }));
        if e.trend.len() > 2 {
            line = line.child(spacer()).child(theme::sparkline(&e.trend, c).w(32.0));
        }
        card = card.child(line);
        if !e.detail.is_empty() {
            card = card.child(text(e.detail.clone()).font(theme::SMALL).color(p.muted).truncate());
        }
        if !e.note.is_empty() {
            // A ghost button's lettering lines up with the text above it.
            card = card.child(
                row().ml(-11.0).child(
                    super::panel_tools::copy_button(format!("copy-note-{}", e.source), e.note.clone(), "Copy price note")
                        .help(format!("Copies “{}”: paste it as the item's note in a stash tab to list it at this price", e.note)),
                ),
            );
        }
        r = r.child(card);
    }
    r
}

fn actions(s: &PanelState) -> El {
    let p = pal();
    let loading = s.search.status == SearchStatus::Loading;
    let status = match &s.search.status {
        SearchStatus::Idle | SearchStatus::Loading => String::new(),
        SearchStatus::Done => match s.search.total {
            0 => "No listings match".into(),
            1 => "1 listing".into(),
            n => format!("{n} listings"),
        },
        SearchStatus::RateLimited(secs) => format!("Rate limited · retry in {secs}s"),
        SearchStatus::Waiting(secs) => format!("Rate limited · searching in {secs}s"),
        SearchStatus::Error(e) => e.clone(),
    };
    let status_color = match &s.search.status {
        SearchStatus::Error(_) => p.bad,
        SearchStatus::RateLimited(_) | SearchStatus::Waiting(_) => p.warn,
        _ => p.muted,
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            theme::button(if loading { "Searching…" } else { "Search" }, Btn::Primary)
                .key("search")
                .w(96.0)
                .default_button()
                .on_press(|s: &mut PanelState| s.search_now()),
        )
        .child(if s.search.listings.is_empty() || loading {
            text(status).font(theme::SMALL).color(status_color).grow(1.0).shrink().wrap().max_lines(2)
        } else {
            // The listings sit under the editor: one press brings them up.
            text(format!("{status} ↓"))
                .key("jump-results")
                .font(theme::SMALL)
                .color(p.accent)
                .grow(1.0)
                .shrink()
                .wrap()
                .max_lines(2)
                .cursor(rune::Cursor::Pointer)
                .role("link")
                .help("Scroll down to the listings")
                .on_press_tx(|_: &mut PanelState, tx: &mut Tx| tx.scroll_key_to("price-results", 8.0))
        })
        .child(theme::button("Save", Btn::Ghost).key("save-search").help("Save this search to the Market tab").on_press(|s: &mut PanelState| s.bus.send(Cmd::SaveSearch { market: false, edits: Some((s.generation, s.edits())) })))
        .child(
            theme::icon_button(&theme::ICON_EXTERNAL, "Open on the trade site")
                .key("open-trade")
                .on_press(|s: &mut PanelState| s.bus.send(Cmd::OpenTradeSite { generation: s.generation })),
        )
}

// -------------------------------------------------------------- inspect tab

fn inspect_tab(s: &PanelState) -> El {
    let p = pal();
    let mut body = col().padding(14.0).gap(12.0);
    if let Some(n) = notice(s) {
        body = body.child(n.key("inspect-notice"));
    }
    let Some(item) = &s.item else {
        if s.notice.is_none() {
            body = body.child(empty_hint(&["No item yet", "Hover over an item in game and press the inspect hotkey."]).key("inspect-empty"));
        }
        return body;
    };
    // A map or waystone gets the whole check; the short list is for views without one.
    if let Some(check) = super::panel_tools::map_check(item) {
        body = body.child(check.key("inspect-map-check"));
    } else if !item.warnings.is_empty() {
        let mut list = col().w_full().gap(4.0);
        for w in &item.warnings {
            let c = theme::tone_color(w.tone);
            let mut line = col().w_full().px(10.0).py(7.0).gap(2.0).radius(theme::R).fill(c.alpha(0.1)).border_sides([0.0, 0.0, 0.0, 3.0], c)
                .child(text(w.text.clone()).font(theme::BODY_STRONG).color(p.text).wrap());
            if !w.note.is_empty() {
                line = line.child(text(w.note.clone()).font(theme::SMALL).color(c).wrap());
            }
            list = list.child(line);
        }
        body = body.child(col().key("inspect-warnings").w_full().gap(6.0).child(theme::caption("Modifier warnings")).child(list));
    }
    if !item.props.is_empty() {
        let mut grid = col().w_full().radius(theme::R).border(1.0, p.border).clip_rounded(theme::R);
        for (i, (k, v)) in item.props.iter().enumerate() {
            grid = grid.child(
                row().w_full().h(25.0).px(10.0).center_y().fill(if i % 2 == 1 { p.surface.alpha(0.55) } else { rune::Color::TRANSPARENT })
                    .child(text(k.clone()).font(theme::BODY).color(p.muted).grow(1.0).shrink().truncate())
                    .child(text(v.clone()).font(theme::NUM).color(p.text)),
            );
        }
        body = body.child(grid.key("inspect-props"));
    }
    if !item.mods.is_empty() {
        let mut list = col().w_full().gap(5.0);
        for m in &item.mods {
            list = list.child(mod_row(m));
        }
        body = body.child(col().key("inspect-mods").w_full().gap(6.0).child(theme::caption("Modifiers")).child(list));
    }
    if let Some(compare) = super::panel_compare::compare(&s.compare) {
        body = body.child(compare.key("inspect-compare"));
    }
    if let Some(craft) = super::panel_craft::craft(s) {
        body = body.child(craft.key("inspect-craft"));
    }
    // A picked currency answers the same question more narrowly.
    if let Some(reference) = super::panel_tools::modref(s).filter(|_| s.craft.chosen.is_none()) {
        body = body.child(reference.key("inspect-modref"));
    }
    if !item.links.is_empty() {
        let mut links = row().w_full().gap(6.0).flex_wrap();
        for (i, (label, url)) in item.links.iter().enumerate() {
            let url = url.clone();
            links = links.child(theme::button(label, Btn::Normal).key(format!("link-{i}")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(url.clone()))));
        }
        body = body.child(links.key("inspect-links"));
    }
    body
}

fn mod_row(m: &ModView) -> El {
    let p = pal();
    let kc = theme::kind_color(&m.kind);
    let mut head = row().w_full().gap(6.0).items_start()
        .child(el().w(3.0).h(15.0).radius(1.5).fill(kc).mt(1.0))
        .child(text(m.text.clone()).font(theme::BODY).color(p.text).wrap().grow(1.0).shrink());
    if !m.tier.is_empty() {
        head = head.child(text(m.tier.clone()).font(theme::SMALL_STRONG).color(if m.tier == "T1" { p.accent } else { p.muted }));
    }
    let mut c = col().w_full().gap(3.0).child(head);
    let mut meta = row().w_full().gap(8.0).center_y().pl(9.0);
    meta = meta.child(text(theme::kind_label(&m.kind).to_owned()).font(theme::CAPTION).color(kc.alpha(0.85)).w(62.0));
    if let Some(roll) = m.roll {
        let roll = roll.clamp(0.0, 1.0);
        let c = if roll >= 0.9 { p.good } else if roll >= 0.5 { p.accent } else { p.muted };
        meta = meta.child(
            el().grow(1.0).h(4.0).radius(2.0).fill(p.surface).child(el().h(4.0).w_frac(roll.max(0.02)).radius(2.0).fill(c)),
        );
        meta = meta.child(text(format!("{}%", (roll * 100.0).round() as i32)).font(theme::SMALL).color(c).w(30.0).align(rune::Align::End));
    } else {
        meta = meta.child(spacer());
    }
    if !m.range.is_empty() {
        meta = meta.child(text(m.range.clone()).font(theme::SMALL).color(p.faint));
    }
    c = c.child(meta);
    c
}

// --------------------------------------------------------------- market tab

fn market_field(edit: &TextEdit, key: &'static str, placeholder: &'static str, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static, submit: fn(&mut PanelState)) -> El {
    let p = pal();
    el().grow(1.0)
        .shrink()
        .h(28.0)
        .px(9.0)
        .well()
        .center_y()
        .child(text_input(edit, theme::BODY).key(key).label(placeholder).single_line().w_full().color(p.text).placeholder(placeholder, p.faint).on_edit(access)
            .on_focus_change(|s: &mut PanelState, on, _| {
                if on {
                    s.take_keys();
                }
            })
            .on_submit(move |s: &mut PanelState, _| submit(s)))
}

fn market_tab(s: &PanelState) -> El {
    let p = pal();
    let mut body = col().padding(14.0).gap(12.0).child(market_views(s));
    let search = row().w_full().gap(8.0)
        .child(
            market_field(&s.market_query, "market-query", "Item name, base type or trade site link", |s: &mut PanelState| &mut s.market_query, market_search),
        )
        .child(theme::button("Search", Btn::Primary).key("market-search").on_press(market_search));
    let exchange = row().w_full().gap(8.0).center_y()
        .child(market_field(&s.exchange_have, "exchange-have", "I have (e.g. chaos)", |s: &mut PanelState| &mut s.exchange_have, market_exchange))
        .child(icon(&theme::ICON_SWAP, 14.0).color(p.faint))
        .child(market_field(&s.exchange_want, "exchange-want", "I want (e.g. divine)", |s: &mut PanelState| &mut s.exchange_want, market_exchange))
        .child(theme::button("Rates", Btn::Normal).key("exchange-search").help("Search bulk exchange rates").on_press(market_exchange));
    let exchange_options = row().w_full().gap(5.0).center_y().flex_wrap()
        .child(text("Quantity").font(theme::SMALL).color(p.muted))
        .child(super::panel_query::typed_number(field_submitting(&s.exchange_qty, "exchange-qty".into(), "1 lot", 60.0, 7, false, |s: &mut PanelState| &mut s.exchange_qty, market_exchange), is_unread(&s.exchange_qty.text, parse_count)))
        .child(theme::chip("Include low stock", s.exchange_short.then_some(true)).key("exchange-short").help("Also list sellers who cannot fill a whole lot").on_press(|s: &mut PanelState| s.exchange_short = !s.exchange_short))
        .child(theme::chip("One offer per seller", s.exchange_collapse.then_some(true)).key("exchange-collapse").help("Show only the best offer from each seller").on_press(|s: &mut PanelState| s.exchange_collapse = !s.exchange_collapse));
    body = body
        .child(col().w_full().gap(6.0).child(theme::caption("Search listings")).child(search))
        .child(col().w_full().gap(6.0).child(theme::caption("Bulk exchange")).child(exchange).child(exchange_options));
    body = body.child(super::panel_extra::saved_searches(s));
    match &s.market.status {
        SearchStatus::Idle => {
            body = body.child(empty_hint(&["Search the trade site without leaving the game", "Names are matched against the game's item list; currency uses the bulk exchange. A search link copied from the trade site works too."]));
        }
        SearchStatus::Loading => body = body.child(text("Searching…").font(theme::SMALL).color(p.muted)),
        SearchStatus::RateLimited(secs) => body = body.child(text(format!("Rate limited · retry in {secs}s")).font(theme::SMALL).color(p.warn)),
        SearchStatus::Waiting(secs) => body = body.child(text(format!("Rate limited · searching in {secs}s")).font(theme::SMALL).color(p.warn)),
        SearchStatus::Error(e) => body = body.child(text(e.clone()).font(theme::SMALL).color(p.bad).wrap()),
        SearchStatus::Done => {
            let summary = match s.market.total {
                0 => format!("{} · no listings. Offline sellers are only shown with Sellers set to Any (Settings → Price check).", s.market_title),
                1 => format!("{} · 1 listing", s.market_title),
                n => format!("{} · {n} listings", s.market_title),
            };
            body = body.child(
                row().w_full().gap(8.0).center_y()
                    .child(text(summary).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink())
                    .child(theme::button("Save", Btn::Ghost).key("save-market").help("Save this search").on_press(|s: &mut PanelState| s.bus.send(Cmd::SaveSearch { market: true, edits: None })))
                    .child(theme::icon_button(&theme::ICON_EXTERNAL, "Open these results on the trade site").key("market-open-trade").on_press(|s: &mut PanelState| s.bus.send(Cmd::OpenMarketSite))),
            );
        }
    }
    body.child(results(s, true))
}

fn market_search(s: &mut PanelState) {
    let text = s.market_query.text.trim().to_owned();
    if text.is_empty() {
        return;
    }
    // A shared search code is saved, not searched: the results stay as they are.
    if !crate::engine::share::is_code(&text) {
        s.market.status = SearchStatus::Loading;
        s.open_rows[1] = None;
    }
    s.bus.send(Cmd::MarketSearch { text });
}

fn market_exchange(s: &mut PanelState) {
    let have = s.exchange_have.text.trim().to_owned();
    let want = s.exchange_want.text.trim().to_owned();
    if want.is_empty() && have.is_empty() {
        return;
    }
    s.market.status = SearchStatus::Loading;
    s.open_rows[1] = None;
    let options = ExchangeOptions { have, quantity: parse_count(&s.exchange_qty.text), include_unfulfillable: s.exchange_short, collapse: s.exchange_collapse };
    s.bus.send(Cmd::ExchangeWith { want, options });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bounds() {
        assert_eq!(parse_num(" 12 "), Some(12.0));
        assert_eq!(parse_num("12,5"), Some(12.5));
        assert_eq!(parse_num("-3"), Some(-3.0));
        assert_eq!(parse_num(""), None);
        assert_eq!(parse_num("abc"), None);
        assert_eq!(parse_num("inf"), None);
        for (typed, number) in [("1,000", 1000.0), ("12,500.5", 12_500.5), ("-1,000", -1000.0), ("1 000 000", 1_000_000.0), ("0,125", 0.125), ("1,25", 1.25), ("1,0000", 1.0), ("1.000", 1.0), ("5k", 5000.0), ("1.15k", 1150.0), ("1,5 K", 1500.0), ("90%", 90.0), (".5", 0.5)] {
            assert_eq!(parse_num(typed), Some(number), "{typed}");
        }
        for typed in [">=5", "5 6", "1,000,00", "k", "%", "-"] {
            assert_eq!(parse_num(typed), None, "{typed}");
            assert!(is_unread(typed, parse_num), "{typed}");
        }
        assert!(!is_unread("  ", parse_num) && !is_unread("1,000", parse_num));
        assert_eq!((parse_count("1,000"), parse_count("2k"), parse_count("1.5"), parse_count("0"), parse_count("-4")), (Some(1000), Some(2000), None, None, None));
    }

    #[test]
    fn a_note_names_its_source_once() {
        assert_eq!(sourced_note("poe.ninja", "poe.ninja lists several variants of this item."), "poe.ninja lists several variants of this item.");
        assert_eq!(sourced_note("poeprices.info", "Driven by: life"), "poeprices.info: Driven by: life");
        assert_eq!(sourced_note("poe.ninja", "né"), "poe.ninja: né");
    }

    #[test]
    fn a_refreshed_view_keeps_unsent_edits() {
        let mut s = PanelState::new(Bus::dead());
        let view = |currencies: &[&str]| QueryView {
            stats: vec![
                StatRow { text: "+# to maximum Life".into(), enabled: true, min: Some(90.0), searchable: true, ..Default::default() },
                StatRow { text: "+#% to Fire Resistance".into(), enabled: false, min: Some(30.0), searchable: true, ..Default::default() },
            ],
            toggles: vec![Toggle { id: "corrupted".into(), label: "Corrupted".into(), state: None }],
            ranges: vec![RangeFilter { id: "ilvl".into(), label: "Item level".into(), enabled: false, min: Some(84.0), max: None }],
            choices: vec![Choice { id: "currency".into(), label: "Price in".into(), options: currencies.iter().map(|c| (*c).to_owned()).collect(), selected: 0 }],
            filters: vec![FilterRow { group: "misc_filters".into(), id: "quality".into(), min: Some(10.0), ..Default::default() }],
            ..Default::default()
        };
        s.set_item(7, ItemView::default(), view(&["Any", "Chaos Orb", "Divine Orb"]));
        // The user edits without searching: unticks a stat, types bounds, picks an option.
        s.query.stats[0].enabled = false;
        s.query.stats[1].enabled = true;
        s.stat_edits[1].0 = TextEdit::new("41");
        s.query.toggles[0].state = Some(false);
        s.query.ranges[0].enabled = true;
        s.range_edits[0].1 = TextEdit::new("86");
        s.query.choices[0].selected = 2;
        s.filter_edits[0].min = TextEdit::new("18");
        s.price_edits.1 = TextEdit::new("150");
        s.account_edit = TextEdit::new("SomeSeller#1234");
        let before = s.edits();

        // The filter list arrives: the same search, with a longer currency list in another order.
        s.refresh_query(view(&["Any", "Chaos Orb", "Exalted Orb", "Mirror of Kalandra", "Divine Orb"]));
        let after = s.edits();
        assert_eq!(after.stats, before.stats);
        assert_eq!(after.stats[1], (true, Some(41.0), None));
        assert_eq!(after.toggles, before.toggles);
        assert_eq!(after.ranges, vec![(true, Some(84.0), Some(86.0))]);
        assert_eq!(after.filters, before.filters);
        assert_eq!((after.price_max, after.account.as_str()), (Some(150.0), "SomeSeller#1234"));
        assert_eq!(s.query.choices[0].options[after.choices[0]], "Divine Orb", "the choice follows its text, not its old position");
        assert_eq!(s.query.choices[0].options.len(), 5, "the new option list is taken over");

        // Before the list arrived, an item-name filter could only show the name as an option;
        // with the list it is a name to type, and the name is what the box holds.
        let named = |editor: FilterEditor| {
            let mut v = view(&["Any"]);
            v.filters.push(FilterRow { group: "type_filters".into(), id: "name".into(), editor, enabled: true, option: "Mageblood".into(), options: vec![("Mageblood".into(), "Mageblood".into())], ..Default::default() });
            if editor == FilterEditor::KnownItem {
                v.filters[1].text = "Mageblood".into();
                (v.filters[1].option, v.filters[1].options) = (String::new(), Vec::new());
            }
            v
        };
        s.set_item(8, ItemView::default(), named(FilterEditor::Option));
        s.filter_edits[0].min = TextEdit::new("19");
        s.refresh_query(named(FilterEditor::KnownItem));
        let after = s.edits();
        assert_eq!(after.filters[1].text, "Mageblood", "the name is not emptied");
        assert_eq!(after.filters[0].min, Some(19.0), "the other rows keep what was typed");

        // A view of another shape is not the same search: the engine's values stand.
        let mut other = view(&["Any"]);
        other.stats.remove(0);
        s.refresh_query(other);
        assert_eq!(s.edits().stats, vec![(false, Some(30.0), None)]);
    }

    #[test]
    fn edits_follow_the_query() {
        let mut s = PanelState::new(Bus::dead());
        let q = QueryView {
            stats: vec![
                StatRow { text: "+# to maximum Life".into(), enabled: true, min: Some(90.0), searchable: true, ..Default::default() },
                StatRow { text: "unknown".into(), enabled: true, searchable: false, ..Default::default() },
            ],
            toggles: vec![Toggle { id: "corrupted".into(), label: "Corrupted".into(), state: Some(false) }],
            ..Default::default()
        };
        s.set_item(7, ItemView::default(), q);
        let e = s.edits();
        assert_eq!(e.stats, vec![(true, Some(90.0), None), (false, None, None)]);
        assert_eq!(e.toggles, vec![Some(false)]);
    }
}

#[cfg(test)]
mod game_tests {
    use super::*;

    #[test]
    fn each_game_keeps_its_own_panel() {
        let mut s = PanelState::new(Bus::dead());
        s.tab = Tab::Trends;
        s.market_title = "Headhunter".into();
        s.search.status = SearchStatus::Loading;
        s.value.test.progress = Some((1, 4));
        s.leagues = ["Covens".into(), "Runes".into()];

        s.switch_game(true);
        assert!(s.poe2);
        assert_eq!(s.tab, Tab::Market);
        assert!(s.market_title.is_empty(), "nothing of the other game is carried over");
        assert_eq!(s.leagues[1], "Runes");
        s.market_title = "Divine Orb".into();

        s.switch_game(false);
        assert!(!s.poe2);
        assert_eq!((s.tab, s.market_title.as_str()), (Tab::Trends, "Headhunter"));
        assert!(matches!(s.search.status, SearchStatus::Error(_)), "an interrupted search does not spin forever");
        let shown = s.poe2;
        assert!(s.of_game(shown).is_some_and(|p| p.poe2 == shown) && s.of_game(!shown).is_some_and(|p| p.poe2 != shown), "each game's panel is found, shown or not");
        assert!(s.value.test.progress.is_none() && s.value.test.note.contains("switched games"), "nor does an interrupted market test");

        s.switch_game(true);
        assert_eq!(s.market_title, "Divine Orb");
    }
}
