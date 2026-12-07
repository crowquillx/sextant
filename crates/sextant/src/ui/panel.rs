//! The main panel: price check, item inspection and market search.

use rune::{Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, edit_access, el, icon, row, spacer, text, text_input};
use rune_kit::glyphs;

use super::model::*;
use super::theme::{self, Btn, pal};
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
}

pub struct PanelState {
    pub bus: Bus,
    /// Bumped by the engine for every new item, so late answers for an old item are dropped.
    pub generation: u64,
    pub tab: Tab,
    pub item: Option<ItemView>,
    pub query: QueryView,
    stat_edits: Vec<(TextEdit, TextEdit)>,
    range_edits: Vec<(TextEdit, TextEdit)>,
    pub search: SearchView,
    pub estimates: Vec<Estimate>,
    /// A one-line message in place of the item (nothing under the cursor, parse failure...).
    pub notice: Option<(String, Tone)>,
    pub league: String,
    pub game: String,
    pub opacity: f32,
    pub market_query: TextEdit,
    pub exchange_have: TextEdit,
    pub exchange_want: TextEdit,
    pub market: SearchView,
    pub market_title: String,
    /// Which of the two result lists the whisper buttons refer to.
    pub show_all_stats: bool,
    /// The active game is Path of Exile 2.
    pub poe2: bool,
    pub trends: TrendsView,
    pub trends_filter: TextEdit,
    /// Saved searches of the active game and league: id, name.
    pub saved: Vec<(u64, String)>,
    pub stash: StashView,
    /// The panel holds the keyboard; the game gets no keys until it is released.
    pub keys: bool,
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
            search: SearchView::default(),
            estimates: Vec::new(),
            notice: None,
            league: String::new(),
            game: String::new(),
            opacity: 0.96,
            market_query: TextEdit::new(""),
            exchange_have: TextEdit::new(""),
            exchange_want: TextEdit::new(""),
            market: SearchView::default(),
            market_title: String::new(),
            show_all_stats: false,
            poe2: false,
            trends: TrendsView::default(),
            trends_filter: TextEdit::new(""),
            saved: Vec::new(),
            stash: StashView::default(),
            keys: false,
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
        next.opacity = self.opacity;
        next.keys = self.keys;
        next.leagues = self.leagues.clone();
        next.single = self.single;
        let mut old = std::mem::replace(self, next);
        // Answers for a parked search are dropped, so it must not look as if it were still running.
        for view in [&mut old.search, &mut old.market] {
            if view.status == SearchStatus::Loading {
                view.status = SearchStatus::Error("Interrupted by switching games. Search again.".into());
            }
        }
        old.keys = false;
        self.parked = Some(Box::new(old));
    }

    /// A text field got focus: take the keyboard from the game.
    pub(super) fn take_keys(&mut self) {
        if !self.keys {
            self.keys = true;
            self.bus.send(Cmd::PanelKeys(true));
        }
    }

    /// Typing is over (pointer left, search submitted): the game gets its keyboard back.
    fn give_keys_back(&mut self, tx: &mut Tx) {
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
        self.notice = None;
        self.search = SearchView::default();
        self.estimates.clear();
        self.show_all_stats = false;
        self.set_query(query);
    }

    /// Replace the editable query (new item or a profile switch).
    pub fn set_query(&mut self, query: QueryView) {
        self.stat_edits = query.stats.iter().map(|r| (num_edit(r.min), num_edit(r.max))).collect();
        self.range_edits = query.ranges.iter().map(|r| (num_edit(r.min), num_edit(r.max))).collect();
        self.query = query;
    }

    pub fn set_notice(&mut self, generation: u64, text: impl Into<String>, tone: Tone) {
        self.generation = generation;
        self.item = None;
        self.query = QueryView::default();
        self.stat_edits.clear();
        self.range_edits.clear();
        self.search = SearchView::default();
        self.estimates.clear();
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
        }
    }

    fn search_now(&mut self) {
        if self.item.is_none() {
            return;
        }
        self.search.status = SearchStatus::Loading;
        self.bus.send(Cmd::Search { generation: self.generation, edits: self.edits() });
    }
}

fn num_edit(v: Option<f64>) -> TextEdit {
    TextEdit::new(v.map(fmt_amount).unwrap_or_default())
}

/// Parses a user-typed bound. Accepts `12`, `12.5`, `12,5`, `-3`; anything else is "no bound".
pub fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim().replace(',', ".");
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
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
    theme::with_skin(if s.poe2 { theme::Skin::Poe2 } else { theme::Skin::Poe1 }, || view_in(s, cx))
}

fn view_in(s: &PanelState, cx: &mut Cx<PanelState>) -> El {
    let (_, window_h) = cx.window_size();
    // The keyboard follows the pointer out: leaving the panel returns it to the game.
    let mut card = theme::card().key("panel").w(PANEL_WIDTH).max_h(window_h).opacity(s.opacity).clip_rounded(12.0).on_hover_change(|s: &mut PanelState, inside, tx| {
        if !inside {
            s.give_keys_back(tx);
        }
    });
    card = card.child(super::panel_extra::game_bar(s));
    card = card.child(header(s));
    card = card.child(tabs(s));
    let body = match s.tab {
        Tab::Price => price_tab(s),
        Tab::Inspect => inspect_tab(s),
        Tab::Market => market_tab(s),
        Tab::Trends => super::panel_extra::trends_tab(s),
        Tab::Stash => super::panel_extra::stash_tab(s),
    };
    let body_key = match s.tab {
        Tab::Price => "panel-body-price",
        Tab::Inspect => "panel-body-inspect",
        Tab::Market => "panel-body-market",
        Tab::Trends => "panel-body-trends",
        Tab::Stash => "panel-body-stash",
    };
    card = card.child(body.key(body_key).w_full().shrink().min_h(0.0).scroll(ScrollSpec::default()));
    col().w_full().h_full().child(card)
}

fn header(s: &PanelState) -> El {
    let p = pal();
    let mut titles = col().grow(1.0).shrink().gap(1.0);
    match (&s.item, s.tab) {
        (Some(item), Tab::Price | Tab::Inspect) => {
            titles = titles.child(text(item.name.clone()).font(theme::TITLE).color(theme::rarity_color(item.rarity)).truncate());
            if !item.base.is_empty() {
                titles = titles.child(text(item.base.clone()).font(theme::SMALL).color(p.muted).truncate());
            }
        }
        (_, Tab::Market) => {
            titles = titles.child(text("Market").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Trends) => {
            titles = titles.child(text("Market history").font(theme::TITLE).color(p.text));
        }
        (_, Tab::Stash) => {
            titles = titles.child(text("Stash").font(theme::TITLE).color(p.text));
        }
        _ => {
            titles = titles.child(text("Sextant").font(theme::TITLE).color(p.text));
        }
    }
    let mut head = col().w_full().px(14.0).pt(12.0).pb(8.0).gap(8.0).child(
        row()
            .w_full()
            .gap(8.0)
            .items_start()
            .child(titles)
            .child(
                theme::icon_button(&glyphs::CLOSE, "Close (Esc)")
                    .key("panel-close")
                    .on_press(|s: &mut PanelState| s.bus.send(Cmd::PanelClosed)),
            ),
    );
    if let (Some(item), Tab::Price | Tab::Inspect) = (&s.item, s.tab)
        && !item.tags.is_empty()
    {
        head = head.child(row().w_full().gap(4.0).flex_wrap().children(item.tags.iter().map(theme::tag)));
    }
    head
}

fn tabs(s: &PanelState) -> El {
    let p = pal();
    let tab = |label: &'static str, t: Tab| {
        let on = s.tab == t;
        col()
            .key(format!("tab-{label}"))
            .px(10.0)
            .h(30.0)
            .justify_center()
            .cursor(rune::Cursor::Pointer)
            .role("tab")
            .label(label)
            .checked(on)
            .on_press(move |s: &mut PanelState| {
                s.tab = t;
                match t {
                    Tab::Trends => s.bus.send(Cmd::Trends { category: s.trends.category, filter: s.trends_filter.text.trim().to_owned() }),
                    Tab::Stash => s.bus.send(Cmd::StashOpen),
                    _ => {}
                }
            })
            .child(text(label).font(theme::BODY_STRONG).color(if on { p.text } else { p.muted }).a11y_hidden())
            .child(el().h(2.0).w_full().radius(1.0).fill(if on { p.accent } else { rune::Color::TRANSPARENT }).pin(Some(8.0), None, Some(8.0), Some(0.0)))
    };
    let mut tabs = row()
        .w_full()
        .px(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .child(tab("Price", Tab::Price))
        .child(tab("Inspect", Tab::Inspect))
        .child(tab("Market", Tab::Market))
        .child(tab("History", Tab::Trends));
    // Path of Exile 2 has no stash API, so its panel has no stash tab.
    if !s.poe2 {
        tabs = tabs.child(tab("Stash", Tab::Stash));
    }
    tabs
}

fn notice(s: &PanelState) -> Option<El> {
    let (msg, tone) = s.notice.as_ref()?;
    let c = theme::tone_color(*tone);
    Some(
        row()
            .w_full()
            .padding(10.0)
            .radius(8.0)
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
        body = body.child(n);
    }
    if s.item.is_none() {
        if s.notice.is_none() {
            body = body.child(empty_hint(&["No item yet", "Hover an item in game and press the price check hotkey."]));
        }
        return body;
    }
    if !s.estimates.is_empty() {
        body = body.child(estimates(s));
    }
    body = body.child(query_section(s));
    body = body.child(actions(s));
    body.child(results(&s.search, false))
}

fn estimates(s: &PanelState) -> El {
    let p = pal();
    let mut r = row().w_full().gap(8.0);
    for e in &s.estimates {
        let c = theme::tone_color(e.tone);
        let mut card = col()
            .grow(1.0)
            .shrink()
            .padding(10.0)
            .gap(3.0)
            .radius(9.0)
            .fill(p.surface)
            .border(1.0, p.border)
            .child(theme::caption(&e.source));
        let mut line = row().w_full().gap(8.0).items_end().child(text(e.value.clone()).font(theme::BIG_NUM).color(if e.tone == Tone::Neutral { p.text } else { c }));
        if e.trend.len() > 2 {
            line = line.child(spacer()).child(theme::sparkline(&e.trend, c));
        }
        card = card.child(line);
        if !e.detail.is_empty() {
            card = card.child(text(e.detail.clone()).font(theme::SMALL).color(p.muted).truncate());
        }
        r = r.child(card);
    }
    r
}

fn query_section(s: &PanelState) -> El {
    let p = pal();
    let q = &s.query;
    let mut sec = col().w_full().gap(8.0);

    if q.profiles.len() > 1 {
        let mut seg = row().w_full().padding(2.0).gap(2.0).radius(8.0).fill(p.surface);
        for (i, name) in q.profiles.iter().enumerate() {
            let on = i == q.profile;
            seg = seg.child(
                el().key(format!("profile-{i}"))
                    .grow(1.0)
                    .h(24.0)
                    .center()
                    .radius(6.0)
                    .fill(if on { p.raised } else { rune::Color::TRANSPARENT })
                    .hover_fill(p.raised)
                    .cursor(rune::Cursor::Pointer)
                    .role("tab")
                    .label(name.clone())
                    .checked(on)
                    .on_press(move |s: &mut PanelState| {
                        if s.query.profile != i {
                            s.query.profile = i;
                            s.bus.send(Cmd::Profile { generation: s.generation, profile: i });
                        }
                    })
                    .child(text(name.clone()).font(theme::SMALL_STRONG).color(if on { p.text } else { p.muted }).a11y_hidden()),
            );
        }
        sec = sec.child(seg);
    }

    if !q.stats.is_empty() {
        const COLLAPSED: usize = 12;
        let limit = if s.show_all_stats { q.stats.len() } else { COLLAPSED.min(q.stats.len()) };
        let mut list = col().w_full().gap(1.0);
        for i in 0..limit {
            list = list.child(stat_row(s, i));
        }
        if q.stats.len() > COLLAPSED {
            let more = q.stats.len() - COLLAPSED;
            let label = if s.show_all_stats { "Show fewer".to_owned() } else { format!("Show {more} more") };
            list = list.child(
                row().key("stats-more").h(22.0).px(6.0).center_y().cursor(rune::Cursor::Pointer)
                    .on_press(|s: &mut PanelState| s.show_all_stats = !s.show_all_stats)
                    .child(text(label).font(theme::SMALL_STRONG).color(p.accent)),
            );
        }
        sec = sec.child(list);
    }

    if !q.ranges.is_empty() {
        let mut list = col().w_full().gap(1.0);
        for i in 0..q.ranges.len() {
            list = list.child(range_row(s, i));
        }
        sec = sec.child(list);
    }

    if !q.toggles.is_empty() || !q.choices.is_empty() {
        let mut chips = row().w_full().gap(5.0).flex_wrap();
        for (i, t) in q.toggles.iter().enumerate() {
            chips = chips.child(theme::chip(&t.label, t.state).key(format!("toggle-{}", t.id)).on_press(move |s: &mut PanelState| {
                // any → yes → no → any
                let t = &mut s.query.toggles[i];
                t.state = match t.state {
                    None => Some(true),
                    Some(true) => Some(false),
                    Some(false) => None,
                };
            }));
        }
        for (i, c) in q.choices.iter().enumerate() {
            let label = format!("{}: {}", c.label, c.options.get(c.selected).map(String::as_str).unwrap_or("—"));
            chips = chips.child(
                theme::chip(&label, if c.selected == 0 { None } else { Some(true) })
                    .key(format!("choice-{}", c.id))
                    .help("Click to cycle")
                    .on_press(move |s: &mut PanelState| {
                        let c = &mut s.query.choices[i];
                        if !c.options.is_empty() {
                            c.selected = (c.selected + 1) % c.options.len();
                        }
                    }),
            );
        }
        sec = sec.child(chips);
    }
    sec
}

fn num_field(edit: &TextEdit, key: String, placeholder: &'static str, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static) -> El {
    let p = pal();
    el().w(48.0)
        .h(22.0)
        .px(6.0)
        .radius(5.0)
        .fill(p.surface)
        .border(1.0, p.border)
        .center_y()
        .opacity(if dim { 0.45 } else { 1.0 })
        .child(
            text_input(edit, theme::NUM)
                .key(key)
                .label(placeholder)
                .single_line()
                .w_full()
                .color(p.text)
                .placeholder(placeholder, p.faint)
                .max_len(9)
                .on_edit(access)
                .on_focus_change(|s: &mut PanelState, on, _| {
                    if on {
                        s.take_keys();
                    }
                })
                .on_submit(|s: &mut PanelState, tx| {
                    s.search_now();
                    s.give_keys_back(tx);
                }),
        )
}

fn stat_row(s: &PanelState, i: usize) -> El {
    let p = pal();
    let r = &s.query.stats[i];
    let (min, max) = &s.stat_edits[i];
    let on = r.enabled && r.searchable;
    let text_color = if !r.searchable {
        p.faint
    } else if on {
        p.text
    } else {
        p.muted
    };
    let mut label = row().grow(1.0).shrink().gap(6.0).center_y();
    label = label.child(theme::checkbox(on, r.searchable));
    label = label.child(el().w(3.0).h(14.0).radius(1.5).fill(theme::kind_color(&r.kind).alpha(if r.searchable { 0.9 } else { 0.3 })).help(r.kind.clone()));
    label = label.child(text(r.text.clone()).font(theme::BODY).color(text_color).truncate().grow(1.0).help_when_truncated(r.text.clone()));
    if !r.tier.is_empty() {
        label = label.child(text(r.tier.clone()).font(theme::SMALL_STRONG).color(if r.tier == "T1" { p.accent } else { p.faint }));
    }
    let mut line = row()
        .key(format!("stat-{i}"))
        .w_full()
        .h(26.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover_fill(p.surface);
    if r.searchable {
        label = label.cursor(rune::Cursor::Pointer).on_press(move |s: &mut PanelState| {
            let r = &mut s.query.stats[i];
            r.enabled = !r.enabled;
        });
    } else {
        label = label.help("No matching trade filter for this modifier");
    }
    line = line.child(label);
    if r.searchable {
        line = line
            .child(num_field(min, format!("stat-{i}-min"), "min", !on, edit_access(move |s: &mut PanelState| &mut s.stat_edits[i].0)))
            .child(num_field(max, format!("stat-{i}-max"), "max", !on, edit_access(move |s: &mut PanelState| &mut s.stat_edits[i].1)));
    }
    line
}

fn range_row(s: &PanelState, i: usize) -> El {
    let p = pal();
    let r = &s.query.ranges[i];
    let (min, max) = &s.range_edits[i];
    let label = row()
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut PanelState| {
            let r = &mut s.query.ranges[i];
            r.enabled = !r.enabled;
        })
        .child(theme::checkbox(r.enabled, true))
        .child(el().w(3.0).h(14.0))
        .child(text(r.label.clone()).font(theme::BODY).color(if r.enabled { p.text } else { p.muted }).truncate().grow(1.0));
    row()
        .key(format!("range-{}", r.id))
        .w_full()
        .h(26.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover_fill(p.surface)
        .child(label)
        .child(num_field(min, format!("range-{i}-min"), "min", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.range_edits[i].0)))
        .child(num_field(max, format!("range-{i}-max"), "max", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.range_edits[i].1)))
}

fn actions(s: &PanelState) -> El {
    let p = pal();
    let loading = s.search.status == SearchStatus::Loading;
    let status = match &s.search.status {
        SearchStatus::Idle => String::new(),
        SearchStatus::Loading => "Searching…".into(),
        SearchStatus::Done => match s.search.total {
            0 => "No listings match".into(),
            1 => "1 listing".into(),
            n => format!("{n} listings"),
        },
        SearchStatus::RateLimited(secs) => format!("Rate limited · retry in {secs}s"),
        SearchStatus::Error(e) => e.clone(),
    };
    let status_color = match &s.search.status {
        SearchStatus::Error(_) => p.bad,
        SearchStatus::RateLimited(_) => p.warn,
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
        .child(text(status).font(theme::SMALL).color(status_color).grow(1.0).shrink().wrap().max_lines(2))
        .child(theme::button("Save", Btn::Ghost).key("save-search").help("Save this search to the Market tab").on_press(|s: &mut PanelState| s.bus.send(Cmd::SaveSearch { market: false })))
        .child(
            theme::icon_button(&theme::ICON_EXTERNAL, "Open on the trade site")
                .key("open-trade")
                .on_press(|s: &mut PanelState| s.bus.send(Cmd::OpenTradeSite { generation: s.generation })),
        )
}

fn results(v: &SearchView, market: bool) -> El {
    let p = pal();
    let mut c = col().w_full().gap(6.0);
    if v.histogram.iter().filter(|(_, n)| *n > 0).count() > 1 {
        c = c.child(histogram(v));
    }
    if !v.listings.is_empty() {
        let mut list = col().w_full().radius(8.0).border(1.0, p.border).clip_rounded(8.0);
        for (i, l) in v.listings.iter().enumerate() {
            list = list.child(listing_row(l, i, market));
        }
        c = c.child(list);
    }
    if v.can_load_more && !market {
        c = c.child(
            theme::button("Load more", Btn::Ghost)
                .key("load-more")
                .self_center()
                .on_press(|s: &mut PanelState| s.bus.send(Cmd::LoadMore { generation: s.generation })),
        );
    }
    c
}

fn histogram(v: &SearchView) -> El {
    let p = pal();
    let max = v.histogram.iter().map(|(_, n)| *n).max().unwrap_or(1).max(1) as f32;
    let mut bars = row().w_full().h(44.0).gap(3.0).items_end();
    for (label, n) in &v.histogram {
        let t = *n as f32 / max;
        bars = bars.child(
            col().grow(1.0).shrink().gap(2.0).items_center().justify_end().h_full()
                .help(format!("{label}: {n}"))
                .child(el().w_full().h((2.0 + t * 26.0).round()).radius(2.0).fill(p.accent.alpha(0.25 + 0.6 * t)))
                .child(text(label.clone()).font(theme::CAPTION).color(p.faint).truncate()),
        );
    }
    bars
}

fn listing_row(l: &ListingRow, i: usize, market: bool) -> El {
    let p = pal();
    let dot = match l.presence {
        Presence::Online => p.good,
        Presence::Afk => p.warn,
        Presence::Offline => p.faint,
    };
    let mut price = row().w(104.0).gap(5.0).justify_end().items_end();
    if l.count > 1 {
        price = price.child(text(format!("×{}", l.count)).font(theme::SMALL).color(p.faint).mb(1.0));
    }
    price = match &l.price {
        Some(m) => price.child(theme::money(m, false)),
        None => price.child(text("no price").font(theme::SMALL).color(p.faint)),
    };
    let mut r = row()
        .key(format!("{}-{i}", if market { "mlisting" } else { "listing" }))
        .w_full()
        .h(27.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .fill(if i % 2 == 1 { p.surface.alpha(0.55) } else { rune::Color::TRANSPARENT })
        .hover_fill(p.raised)
        .child(price)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot).help(match l.presence {
            Presence::Online => "Online",
            Presence::Afk => "AFK",
            Presence::Offline => "Offline",
        }));
    if l.instant {
        r = r.child(icon(&theme::ICON_BOLT, 11.0).color(p.accent).help("Instant buyout"));
    }
    let who = if l.character.is_empty() { l.seller.clone() } else { l.character.clone() };
    r = r.child(text(who).font(theme::BODY).color(p.text).truncate().grow(1.0).help_when_truncated(l.seller.clone()));
    if !l.detail.is_empty() {
        r = r.child(text(l.detail.clone()).font(theme::SMALL).color(p.muted).truncate().max_w(120.0));
    }
    r = r.child(text(l.age.clone()).font(theme::SMALL).color(p.faint).w(26.0).align(rune::Align::End));
    if l.can_whisper {
        r = r.child(
            theme::icon_button(&theme::ICON_CHAT, "Whisper the seller")
                .key(format!("whisper-{i}"))
                .on_press(move |s: &mut PanelState| s.bus.send(Cmd::Whisper { generation: if market { u64::MAX } else { s.generation }, listing: i })),
        );
    } else {
        r = r.child(el().w(24.0));
    }
    r
}

// -------------------------------------------------------------- inspect tab

fn inspect_tab(s: &PanelState) -> El {
    let p = pal();
    let mut body = col().padding(14.0).gap(12.0);
    if let Some(n) = notice(s) {
        body = body.child(n);
    }
    let Some(item) = &s.item else {
        if s.notice.is_none() {
            body = body.child(empty_hint(&["No item yet", "Hover an item in game and press the inspect hotkey."]));
        }
        return body;
    };
    if !item.warnings.is_empty() {
        let mut list = col().w_full().gap(4.0);
        for w in &item.warnings {
            let c = theme::tone_color(w.tone);
            let mut line = col().w_full().px(10.0).py(7.0).gap(2.0).radius(7.0).fill(c.alpha(0.1)).border_sides([0.0, 0.0, 0.0, 3.0], c)
                .child(text(w.text.clone()).font(theme::BODY_STRONG).color(p.text).wrap());
            if !w.note.is_empty() {
                line = line.child(text(w.note.clone()).font(theme::SMALL).color(c).wrap());
            }
            list = list.child(line);
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("Modifier warnings")).child(list));
    }
    if !item.props.is_empty() {
        let mut grid = col().w_full().radius(8.0).border(1.0, p.border).clip_rounded(8.0);
        for (i, (k, v)) in item.props.iter().enumerate() {
            grid = grid.child(
                row().w_full().h(25.0).px(10.0).center_y().fill(if i % 2 == 1 { p.surface.alpha(0.55) } else { rune::Color::TRANSPARENT })
                    .child(text(k.clone()).font(theme::BODY).color(p.muted).grow(1.0).shrink().truncate())
                    .child(text(v.clone()).font(theme::NUM).color(p.text)),
            );
        }
        body = body.child(grid);
    }
    if !item.mods.is_empty() {
        let mut list = col().w_full().gap(5.0);
        for m in &item.mods {
            list = list.child(mod_row(m));
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("Modifiers")).child(list));
    }
    if !item.links.is_empty() {
        let mut links = row().w_full().gap(6.0).flex_wrap();
        for (i, (label, url)) in item.links.iter().enumerate() {
            let url = url.clone();
            links = links.child(theme::button(label, Btn::Normal).key(format!("link-{i}")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(url.clone()))));
        }
        body = body.child(links);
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
    meta = meta.child(text(m.kind.clone()).font(theme::CAPTION).color(kc.alpha(0.85)).w(62.0));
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
        .radius(7.0)
        .fill(p.surface)
        .border(1.0, p.border)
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
    let mut body = col().padding(14.0).gap(12.0);
    let search = row().w_full().gap(8.0)
        .child(
            market_field(&s.market_query, "market-query", "Item name or base type", |s: &mut PanelState| &mut s.market_query, market_search),
        )
        .child(theme::button("Search", Btn::Primary).key("market-search").on_press(market_search));
    let exchange = row().w_full().gap(8.0).center_y()
        .child(market_field(&s.exchange_have, "exchange-have", "I have (chaos)", |s: &mut PanelState| &mut s.exchange_have, market_exchange))
        .child(icon(&theme::ICON_SWAP, 14.0).color(p.faint))
        .child(market_field(&s.exchange_want, "exchange-want", "I want (divine)", |s: &mut PanelState| &mut s.exchange_want, market_exchange))
        .child(theme::button("Rates", Btn::Normal).key("exchange-search").on_press(market_exchange));
    body = body
        .child(col().w_full().gap(6.0).child(theme::caption("Search listings")).child(search))
        .child(col().w_full().gap(6.0).child(theme::caption("Bulk exchange")).child(exchange));
    if !s.saved.is_empty() {
        body = body.child(super::panel_extra::saved_searches(s));
    }
    match &s.market.status {
        SearchStatus::Idle => {
            body = body.child(empty_hint(&["Search the trade site without leaving the game", "Names are matched against the game's item list; currency uses the bulk exchange."]));
        }
        SearchStatus::Loading => body = body.child(text("Searching…").font(theme::SMALL).color(p.muted)),
        SearchStatus::RateLimited(secs) => body = body.child(text(format!("Rate limited · retry in {secs}s")).font(theme::SMALL).color(p.warn)),
        SearchStatus::Error(e) => body = body.child(text(e.clone()).font(theme::SMALL).color(p.bad).wrap()),
        SearchStatus::Done => {
            let summary = match s.market.total {
                0 => format!("{} · no listings", s.market_title),
                n => format!("{} · {n} listings", s.market_title),
            };
            body = body.child(
                row().w_full().gap(8.0).center_y()
                    .child(text(summary).font(theme::SMALL).color(p.muted).truncate().grow(1.0).shrink())
                    .child(theme::button("Save", Btn::Ghost).key("save-market").help("Keep this search for later").on_press(|s: &mut PanelState| s.bus.send(Cmd::SaveSearch { market: true }))),
            );
        }
    }
    body.child(results(&s.market, true))
}

fn market_search(s: &mut PanelState) {
    let text = s.market_query.text.trim().to_owned();
    if text.is_empty() {
        return;
    }
    s.market.status = SearchStatus::Loading;
    s.bus.send(Cmd::MarketSearch { text });
}

fn market_exchange(s: &mut PanelState) {
    let have = s.exchange_have.text.trim().to_owned();
    let want = s.exchange_want.text.trim().to_owned();
    if want.is_empty() && have.is_empty() {
        return;
    }
    s.market.status = SearchStatus::Loading;
    s.bus.send(Cmd::Exchange { have, want });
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

        s.switch_game(true);
        assert_eq!(s.market_title, "Divine Orb");
    }
}
