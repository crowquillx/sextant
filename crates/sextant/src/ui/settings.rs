//! The settings window. It is the app's primary (and only ordinary) window; its state also holds
//! what must live on the UI thread: the hotkey slot table and the sound players.

use std::path::PathBuf;

use rune::{AppHandle, AudioClip, AudioClipPlayer, Cx, El, ScrollSpec, TextEdit, Tx, col, edit_access, el, row, spacer, text, text_input};

use super::model::AccountView;
use super::theme::{self, Btn, pal};
use crate::action::Action;
use crate::bus::{Bus, Cmd};
use crate::config::{Config, GameChoice, HotkeyBackend};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// A buyer whispered.
    Request,
    /// The trade partner arrived.
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Game1,
    Game2,
    General,
    Hotkeys,
    Price,
    Trade,
    Widgets,
    System,
}

/// The two games first, each with a page of its own; then what they share.
const GAMES: &[(Section, &str)] = &[(Section::Game1, "Path of Exile"), (Section::Game2, "Path of Exile 2")];

const SECTIONS: &[(Section, &str)] = &[
    (Section::General, "General"),
    (Section::Hotkeys, "Hotkeys"),
    (Section::Price, "Price check"),
    (Section::Trade, "Trade"),
    (Section::Widgets, "Widgets"),
    (Section::System, "System"),
];

/// Settings edited as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum F {
    League1,
    League2,
    Log1,
    Log2,
    Proxy,
    Opacity,
    Timeout,
    MinRoll,
    FetchCount,
    MaxVisible,
    AutoDismiss,
    Thanks,
    Still,
    Busy,
    Sold,
    TgToken,
    TgChat,
    Quad,
    Color,
}

const FIELDS: &[F] = &[
    F::League1, F::League2, F::Log1, F::Log2, F::Proxy, F::Opacity, F::Timeout, F::MinRoll, F::FetchCount, F::MaxVisible, F::AutoDismiss, F::Thanks, F::Still, F::Busy,
    F::Sold, F::TgToken, F::TgChat, F::Quad, F::Color,
];

fn path_text(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.display().to_string()).unwrap_or_default()
}

fn read(cfg: &Config, f: F) -> String {
    match f {
        F::League1 => cfg.leagues.poe1.clone(),
        F::League2 => cfg.leagues.poe2.clone(),
        F::Log1 => path_text(&cfg.general.poe1_log),
        F::Log2 => path_text(&cfg.general.poe2_log),
        F::Proxy => cfg.general.proxy.clone().unwrap_or_default(),
        F::Opacity => format!("{:.0}", cfg.general.opacity * 100.0),
        F::Timeout => cfg.price_check.clipboard_timeout_ms.to_string(),
        F::MinRoll => cfg.price_check.min_roll_percent.to_string(),
        F::FetchCount => cfg.price_check.fetch_count.to_string(),
        F::MaxVisible => cfg.trade.max_visible.to_string(),
        F::AutoDismiss => cfg.trade.auto_dismiss_secs.to_string(),
        F::Thanks => cfg.trade.msg_thanks.clone(),
        F::Still => cfg.trade.msg_still_interested.clone(),
        F::Busy => cfg.trade.msg_busy.clone(),
        F::Sold => cfg.trade.msg_sold.clone(),
        F::TgToken => cfg.trade.telegram_bot_token.clone().unwrap_or_default(),
        F::TgChat => cfg.trade.telegram_chat_id.clone().unwrap_or_default(),
        F::Quad => cfg.stash.quad_tabs.join(", "),
        F::Color => cfg.stash.highlight_color.clone(),
    }
}

fn write(cfg: &mut Config, f: F, text: &str) -> Result<(), String> {
    let t = text.trim();
    let opt = || (!t.is_empty()).then(|| t.to_owned());
    fn num<T: std::str::FromStr>(t: &str, what: &str) -> Result<T, String> {
        t.parse::<T>().map_err(|_| format!("{what}: “{t}” is not a valid number"))
    }
    match f {
        F::League1 => cfg.leagues.poe1 = opt().ok_or("The PoE 1 league cannot be empty")?,
        F::League2 => cfg.leagues.poe2 = opt().ok_or("The PoE 2 league cannot be empty")?,
        F::Log1 => cfg.general.poe1_log = opt().map(PathBuf::from),
        F::Log2 => cfg.general.poe2_log = opt().map(PathBuf::from),
        F::Proxy => cfg.general.proxy = opt(),
        F::Opacity => cfg.general.opacity = num::<f32>(t, "Opacity")? / 100.0,
        F::Timeout => cfg.price_check.clipboard_timeout_ms = num(t, "Clipboard wait")?,
        F::MinRoll => cfg.price_check.min_roll_percent = num(t, "Minimum roll")?,
        F::FetchCount => cfg.price_check.fetch_count = num(t, "Listings to load")?,
        F::MaxVisible => cfg.trade.max_visible = num(t, "Visible notifications")?,
        F::AutoDismiss => cfg.trade.auto_dismiss_secs = num(t, "Auto-dismiss")?,
        F::Thanks => cfg.trade.msg_thanks = t.to_owned(),
        F::Still => cfg.trade.msg_still_interested = t.to_owned(),
        F::Busy => cfg.trade.msg_busy = t.to_owned(),
        F::Sold => cfg.trade.msg_sold = t.to_owned(),
        F::TgToken => cfg.trade.telegram_bot_token = opt(),
        F::TgChat => cfg.trade.telegram_chat_id = opt(),
        F::Quad => cfg.stash.quad_tabs = t.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        F::Color => {
            rune::color::hex(t).ok_or_else(|| format!("Highlight colour: “{t}” is not a hex colour like #ffb347"))?;
            cfg.stash.highlight_color = t.to_owned();
        }
    }
    Ok(())
}

pub struct SettingsState {
    pub bus: Bus,
    /// The configuration in effect.
    pub cfg: Config,
    /// The copy being edited; toggles write here, text fields are merged in on Save.
    draft: Config,
    section: Section,
    fields: Vec<(F, TextEdit)>,
    /// Action id, description, chord text.
    hotkeys: Vec<(String, String, TextEdit)>,
    /// Hotkey bindings the running process registered at startup.
    started_with: std::collections::BTreeMap<String, String>,
    /// Portal shortcut slots: slot index → action.
    pub slots: Vec<Action>,
    pub doctor: String,
    pub umbriel: String,
    /// League names offered by the trade site, per game.
    pub leagues: [Vec<String>; 2],
    status: Option<(String, bool)>,
    players: Option<[AudioClipPlayer; 2]>,
    audio_failed: bool,
    pub app: Option<AppHandle<SettingsState>>,
    pub account: AccountView,
    acct_name: TextEdit,
    /// The session cookie while it is being typed; wiped as soon as it is handed over.
    acct_session: TextEdit,
}

fn tone(freqs: &[(f32, f32)], secs: f32) -> Vec<f32> {
    const RATE: f32 = 48_000.0;
    let n = (RATE * secs) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE;
            let mut v = 0.0;
            for (f, start) in freqs {
                if t >= *start {
                    let lt = t - start;
                    let env = (1.0 - (-lt * 400.0).exp()) * (-lt * 9.0).exp();
                    v += (lt * f * std::f32::consts::TAU).sin() * env + 0.3 * (lt * f * 2.0 * std::f32::consts::TAU).sin() * env * (-lt * 14.0).exp();
                }
            }
            v * 0.22
        })
        .collect()
}

impl SettingsState {
    pub fn new(bus: Bus, cfg: Config) -> SettingsState {
        let mut s = SettingsState {
            bus,
            started_with: cfg.hotkeys.bindings.clone(),
            draft: cfg.clone(),
            cfg,
            section: Section::Game1,
            fields: Vec::new(),
            hotkeys: Vec::new(),
            slots: Vec::new(),
            doctor: String::new(),
            umbriel: String::new(),
            leagues: [Vec::new(), Vec::new()],
            status: None,
            players: None,
            audio_failed: false,
            app: None,
            account: AccountView::default(),
            acct_name: TextEdit::new(""),
            acct_session: TextEdit::new(""),
        };
        s.rebuild();
        s
    }

    fn rebuild(&mut self) {
        self.fields = FIELDS.iter().map(|f| (*f, TextEdit::new(read(&self.draft, *f)))).collect();
        let mut actions: Vec<Action> = Action::BUILTIN.to_vec();
        actions.extend(self.draft.commands.iter().map(|c| Action::Command(c.id.clone())));
        self.hotkeys = actions
            .into_iter()
            .map(|a| {
                let chord = self.draft.hotkeys.bindings.get(&a.id()).cloned().unwrap_or_default();
                let describe = match &a {
                    Action::Command(id) => self.draft.command(id).map(|c| format!("{} ({})", c.label, c.text)).unwrap_or_else(|| a.describe()),
                    _ => a.describe(),
                };
                (a.id(), describe, TextEdit::new(chord))
            })
            .collect();
    }

    /// The engine applied (or changed) the configuration.
    pub fn set_config(&mut self, cfg: Config) {
        self.draft = cfg.clone();
        self.cfg = cfg;
        self.rebuild();
    }

    fn field_mut(&mut self, f: F) -> &mut TextEdit {
        let i = self.fields.iter().position(|(k, _)| *k == f).expect("every field is registered");
        &mut self.fields[i].1
    }

    fn field(&self, f: F) -> &TextEdit {
        &self.fields.iter().find(|(k, _)| *k == f).expect("every field is registered").1
    }

    fn save(&mut self) {
        let mut cfg = self.draft.clone();
        for (f, edit) in &self.fields {
            if let Err(e) = write(&mut cfg, *f, &edit.text) {
                self.status = Some((e, false));
                return;
            }
        }
        cfg.hotkeys.bindings.clear();
        for (id, _, edit) in &self.hotkeys {
            let chord = edit.text.trim().to_lowercase();
            if chord.is_empty() {
                continue;
            }
            if let Err(e) = sextant_platform::Chord::parse(&chord) {
                self.status = Some((format!("Hotkey “{chord}” for {id}: {e}"), false));
                return;
            }
            if let Some((other, _)) = cfg.hotkeys.bindings.iter().find(|(_, c)| **c == chord) {
                self.status = Some((format!("“{chord}” is bound to both {other} and {id}"), false));
                return;
            }
            cfg.hotkeys.bindings.insert(id.clone(), chord);
        }
        cfg.sanitize();
        self.draft = cfg.clone();
        self.cfg = cfg.clone();
        self.rebuild();
        self.status = Some(("Saved".into(), true));
        self.bus.send(Cmd::ConfigChanged(Box::new(cfg)));
    }

    pub fn show_account(&mut self) {
        self.section = Section::Game1;
    }

    /// The engine's view of the account changed.
    pub fn set_account(&mut self, view: AccountView) {
        if !self.acct_name.focused && (self.acct_name.text.is_empty() || view.signed_in) {
            self.acct_name = TextEdit::new(view.name.clone());
        }
        self.account = view;
    }

    fn sign_in(&mut self) {
        let name = self.acct_name.text.trim().to_owned();
        let session = self.acct_session.text.trim().to_owned();
        wipe(&mut self.acct_session);
        if name.is_empty() {
            self.account.error = "Enter your account name, as shown on your pathofexile.com profile.".into();
            return;
        }
        if !sextant_net::secrets::valid_poesessid(&session) {
            self.account.error = "That is not a POESESSID: it is 32 characters, digits and a–f only.".into();
            return;
        }
        self.account.error.clear();
        self.account.busy = true;
        self.bus.send(Cmd::SignIn { account: name, session: Some(session.into()) });
    }

    fn needs_restart(&self) -> bool {
        self.cfg.hotkeys.bindings != self.started_with
    }

    pub fn play(&mut self, sound: Sound) {
        if self.players.is_none() && !self.audio_failed {
            let open = |samples: Vec<f32>| -> Result<AudioClipPlayer, String> {
                let clip = AudioClip::from_pcm_f32(48_000, 1, samples).map_err(|e| format!("{e:?}"))?;
                AudioClipPlayer::open(clip).map_err(|e| format!("{e:?}"))
            };
            match (open(tone(&[(880.0, 0.0), (1318.5, 0.11)], 0.7)), open(tone(&[(659.3, 0.0)], 0.45))) {
                (Ok(a), Ok(b)) => self.players = Some([a, b]),
                (Err(e), _) | (_, Err(e)) => {
                    eprintln!("sextant: sound unavailable: {e}");
                    self.audio_failed = true;
                }
            }
        }
        if let Some(players) = &self.players {
            let p = &players[if sound == Sound::Request { 0 } else { 1 }];
            p.stop();
            p.play();
        }
    }
}

// ------------------------------------------------------------------------------------- view

fn section_title(title: &str, hint: &str) -> El {
    let p = pal();
    let mut c = col().w_full().gap(3.0).pt(6.0).child(text(title).font(theme::TITLE).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.muted).wrap());
    }
    c
}

fn label_col(label: &str, hint: &str) -> El {
    let p = pal();
    let mut c = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(label).font(theme::BODY).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.faint).wrap());
    }
    c
}

fn line() -> El {
    row().w_full().min_h(34.0).gap(12.0).center_y()
}

fn toggle(label: &str, hint: &str, cfg: &Config, get: fn(&mut Config) -> &mut bool) -> El {
    let p = pal();
    let mut probe = cfg.clone();
    let on = *get(&mut probe);
    let knob = el().size(14.0, 14.0).radius(7.0).fill(if on { p.on_accent } else { p.muted });
    let track = row().size(34.0, 20.0).radius(10.0).px(3.0).center_y().fill(if on { p.accent } else { p.raised }).border(1.0, if on { p.accent } else { p.border_strong });
    let track = if on { track.justify_end() } else { track };
    line()
        .key(format!("toggle-{label}"))
        .cursor(rune::Cursor::Pointer)
        .role("switch")
        .label(label)
        .checked(on)
        .focusable(true)
        .on_press(move |s: &mut SettingsState| {
            let v = get(&mut s.draft);
            *v = !*v;
            s.status = None;
        })
        .child(label_col(label, hint))
        .child(track.child(knob))
}

fn input(s: &SettingsState, f: F, width: f32, placeholder: &'static str) -> El {
    let p = pal();
    let field = text_input(s.field(f), theme::BODY)
        .key(format!("field-{f:?}"))
        .label(placeholder)
        .single_line()
        .w_full()
        .color(p.text)
        .placeholder(placeholder, p.faint)
        .on_edit(edit_access(move |s: &mut SettingsState| s.field_mut(f)))
        .on_submit(|s: &mut SettingsState, _| s.save());
    let field = if f == F::TgToken { field.secure() } else { field };
    let mut wrap = el().h(28.0).px(9.0).radius(7.0).fill(p.surface).border(1.0, p.border).center_y().child(field);
    wrap = if width > 0.0 { wrap.w(width) } else { wrap.grow(1.0).shrink().min_w(0.0) };
    wrap
}

fn field_row(s: &SettingsState, label: &str, hint: &str, f: F, width: f32, placeholder: &'static str) -> El {
    line().child(label_col(label, hint)).child(input(s, f, width, placeholder))
}

fn wide_field(s: &SettingsState, label: &str, hint: &str, f: F, placeholder: &'static str) -> El {
    let p = pal();
    let mut c = col().w_full().gap(4.0).py(4.0).child(text(label).font(theme::BODY).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.faint).wrap());
    }
    c.child(row().w_full().child(input(s, f, 0.0, placeholder)))
}

fn segmented(key: &str, options: &[(&'static str, &'static str)], current: &str, set: fn(&mut Config, &'static str)) -> El {
    let p = pal();
    let mut seg = row().padding(2.0).gap(2.0).radius(8.0).fill(p.surface).border(1.0, p.border);
    for (value, label) in options.iter().copied() {
        let on = value == current;
        seg = seg.child(
            el().key(format!("{key}-{value}"))
                .h(24.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .fill(if on { p.raised } else { rune::Color::TRANSPARENT })
                .hover_fill(p.raised)
                .cursor(rune::Cursor::Pointer)
                .role("radio")
                .label(label)
                .checked(on)
                .on_press(move |s: &mut SettingsState| {
                    set(&mut s.draft, value);
                    s.status = None;
                })
                .child(text(label).font(theme::SMALL_STRONG).color(if on { p.text } else { p.muted }).a11y_hidden()),
        );
    }
    seg
}

fn choice_row(label: &str, hint: &str, seg: El) -> El {
    line().child(label_col(label, hint)).child(seg)
}

const CORNERS: &[(&str, &str)] = &[("top-left", "Top left"), ("top", "Top"), ("top-right", "Top right"), ("bottom-left", "Bottom left"), ("bottom", "Bottom"), ("bottom-right", "Bottom right")];

fn league_chips(s: &SettingsState, game: usize, f: F) -> Option<El> {
    let names = &s.leagues[game];
    if names.is_empty() {
        return None;
    }
    let current = s.field(f).text.trim().to_owned();
    let mut chips = row().w_full().flex_wrap().gaps(6.0, 6.0).pb(4.0);
    for (i, name) in names.iter().enumerate().take(12) {
        let value = name.clone();
        chips = chips.child(theme::chip(name, (current == *name).then_some(true)).key(format!("league-{game}-{i}")).on_press(move |s: &mut SettingsState| {
            s.field_mut(f).replace_text(value.clone());
            s.status = None;
        }));
    }
    Some(chips)
}

fn general(s: &SettingsState) -> El {
    let d = &s.draft;
    let game = match d.general.game {
        GameChoice::Auto => "auto",
        GameChoice::Poe1 => "poe1",
        GameChoice::Poe2 => "poe2",
    };
    col().w_full().gap(4.0)
        .child(section_title("General", "What both games share. Each game's league, log and account are on its own page."))
        .child(choice_row(
            "Games",
            "Both: Sextant follows whichever game is focused. Choose one and the other disappears from the overlay altogether.",
            segmented("game", &[("auto", "Both"), ("poe1", "Path of Exile only"), ("poe2", "Path of Exile 2 only")], game, |c, v| {
                c.general.game = match v {
                    "poe1" => GameChoice::Poe1,
                    "poe2" => GameChoice::Poe2,
                    _ => GameChoice::Auto,
                }
            }),
        ))
        .child(toggle("Only react while the game is focused", "Hotkeys do nothing and overlays hide in other windows.", d, |c| &mut c.general.require_game_focus))
        .child(field_row(s, "Overlay opacity", "Percent, 30–100.", F::Opacity, 80.0, "96"))
        .child(theme::divider())
        .child(wide_field(s, "HTTP proxy", "Optional, for example http://127.0.0.1:8080.", F::Proxy, "None"))
}

/// Everything that belongs to one game and not the other.
fn game_page(s: &SettingsState, poe2: bool) -> El {
    let p = pal();
    let c = theme::game_color(poe2);
    let (name, league, log) = if poe2 { ("Path of Exile 2", F::League2, F::Log2) } else { ("Path of Exile", F::League1, F::Log1) };
    let unused = matches!((s.draft.general.game, poe2), (GameChoice::Poe1, true) | (GameChoice::Poe2, false));
    let mut page = col().w_full().gap(4.0).child(
        row().w_full().gap(10.0).center_y().pb(6.0)
            .child(el().size(10.0, 10.0).radius(5.0).fill(c))
            .child(text(name).font(theme::TITLE).color(c))
            .child(spacer())
            .child(text(if unused { "Not in use" } else { "In use" }).font(theme::SMALL_STRONG).color(if unused { p.faint } else { p.good })),
    );
    if unused {
        page = page.child(text("This game is turned off under General → Games. Its settings are kept.").font(theme::SMALL).color(p.warn).wrap());
    }
    page = page.child(field_row(s, "League", "Exactly as the trade site names it.", league, 220.0, "Standard"));
    if let Some(chips) = league_chips(s, usize::from(poe2), league) {
        page = page.child(chips);
    }
    page = page.child(wide_field(
        s,
        "Client.txt",
        "Found automatically in Steam, Flatpak Steam and common Wine prefixes. Set a path only if yours is elsewhere.",
        log,
        "Found automatically",
    ));
    if poe2 {
        page.child(theme::divider()).child(text("Path of Exile 2 has no stash API, so there is no account to sign in to and no stash tracker here.").font(theme::SMALL).color(p.muted).wrap())
    } else {
        page.child(theme::divider()).child(account(s))
    }
}

fn hotkeys(s: &SettingsState) -> El {
    let p = pal();
    let d = &s.draft;
    let backend = match d.hotkeys.backend {
        HotkeyBackend::Auto => "auto",
        HotkeyBackend::Portal => "portal",
        HotkeyBackend::Evdev => "evdev",
        HotkeyBackend::None => "none",
    };
    let mut c = col().w_full().gap(4.0)
        .child(section_title("Hotkeys", "Write chords like alt+d, ctrl+shift+f or f5. Leave a field empty to unbind. On Umbriel, KDE and GNOME the compositor owns the final binding and can change it in its own shortcut settings."))
        .child(choice_row(
            "Backend",
            "Automatic uses the GlobalShortcuts portal and falls back to reading input devices. “Off” leaves binding to compositor keybinds that run `sextant trigger <action>`.",
            segmented("backend", &[("auto", "Automatic"), ("portal", "Portal"), ("evdev", "Devices"), ("none", "Off")], backend, |c, v| {
                c.hotkeys.backend = match v {
                    "portal" => HotkeyBackend::Portal,
                    "evdev" => HotkeyBackend::Evdev,
                    "none" => HotkeyBackend::None,
                    _ => HotkeyBackend::Auto,
                }
            }),
        ))
        .child(toggle("Ctrl + wheel switches stash tabs", "Needs read access to input devices (the `input` group).", d, |c| &mut c.hotkeys.stash_scroll))
        .child(theme::divider());
    for (i, (id, describe, edit)) in s.hotkeys.iter().enumerate() {
        let field = text_input(edit, theme::NUM)
            .key(format!("hotkey-{id}"))
            .label(describe.clone())
            .single_line()
            .w_full()
            .color(p.text)
            .placeholder("unbound", p.faint)
            .on_edit(edit_access(move |s: &mut SettingsState| &mut s.hotkeys[i].2))
            .on_submit(|s: &mut SettingsState, _| s.save());
        c = c.child(
            line()
                .child(label_col(describe, id))
                .child(el().w(150.0).h(28.0).px(9.0).radius(7.0).fill(p.surface).border(1.0, p.border).center_y().child(field)),
        );
    }
    c
}

fn price(s: &SettingsState) -> El {
    let d = &s.draft;
    let profile: &str = match d.price_check.default_profile.as_str() {
        "exact" => "exact",
        "broad" => "broad",
        "base" | "crafting" => "base",
        _ => "quick",
    };
    let side: &str = match d.price_check.panel_side.as_str() {
        "left" => "left",
        "right" => "right",
        _ => "auto",
    };
    col().w_full().gap(4.0)
        .child(section_title("Price check", ""))
        .child(toggle("Search as soon as the panel opens", "Off: review the filters first, then press Search. Easier on the trade site's rate limit.", d, |c| &mut c.price_check.auto_search))
        .child(choice_row(
            "Default filters",
            "Quick price picks the mods that matter; Exact matches every roll.",
            segmented("profile", &[("quick", "Quick price"), ("exact", "Exact"), ("broad", "Broad"), ("base", "Crafting base")], profile, |c, v| c.price_check.default_profile = v.into()),
        ))
        .child(field_row(s, "Minimum roll", "Percent of the item's own roll used as the search minimum.", F::MinRoll, 80.0, "90"))
        .child(field_row(s, "Listings to load", "10–40. Each ten is one request.", F::FetchCount, 80.0, "20"))
        .child(toggle("Online sellers only", "", d, |c| &mut c.price_check.online_only))
        .child(toggle("Instant buyout only", "Listings you can buy without waiting for the seller.", d, |c| &mut c.price_check.instant_buyout_only))
        .child(toggle("Exclude corrupted items", "", d, |c| &mut c.price_check.exclude_corrupted))
        .child(toggle("Filter by item level", "", d, |c| &mut c.price_check.include_item_level))
        .child(theme::divider())
        .child(section_title("Estimates", ""))
        .child(toggle("poe.ninja", "Market value for uniques, currency, gems, maps and more.", d, |c| &mut c.price_check.ninja))
        .child(toggle("poeprices.info", "Machine-learned estimate for rare items (Path of Exile 1). Sends the item text to poeprices.info.", d, |c| &mut c.price_check.poeprices))
        .child(theme::divider())
        .child(section_title("Copying the item", ""))
        .child(toggle("Advanced copy (Ctrl+Alt+C)", "Includes mod tiers and roll ranges.", d, |c| &mut c.price_check.advanced_copy))
        .child(toggle("Restore the clipboard afterwards", "", d, |c| &mut c.price_check.restore_clipboard))
        .child(field_row(s, "Clipboard wait", "Milliseconds to wait for the game to copy the item.", F::Timeout, 80.0, "350"))
        .child(choice_row(
            "Panel position",
            "Automatic sits left of the inventory.",
            segmented("side", &[("auto", "Automatic"), ("left", "Left"), ("right", "Right")], side, |c, v| c.price_check.panel_side = v.into()),
        ))
}

fn trade(s: &SettingsState) -> El {
    let d = &s.draft;
    let pos = CORNERS.iter().find(|(v, _)| *v == d.trade.position).map(|(v, _)| *v).unwrap_or("top-right");
    col().w_full().gap(4.0)
        .child(section_title("Trade notifications", "Built from whispers in the game's log. English game client only for now."))
        .child(toggle("Show notifications", "", d, |c| &mut c.trade.notifications))
        .child(toggle("Incoming (people buying from you)", "", d, |c| &mut c.trade.incoming))
        .child(toggle("Outgoing (your own whispers)", "", d, |c| &mut c.trade.outgoing))
        .child(toggle("Compact cards", "Only the selected card shows its buttons.", d, |c| &mut c.trade.compact))
        .child(choice_row("Position", "", segmented("trade-pos", CORNERS, pos, |c, v| c.trade.position = v.into())))
        .child(field_row(s, "Visible at once", "", F::MaxVisible, 80.0, "5"))
        .child(field_row(s, "Auto-dismiss", "Seconds; 0 keeps requests until you act.", F::AutoDismiss, 80.0, "0"))
        .child(toggle("Sound on a new request", "", d, |c| &mut c.trade.sound_on_request))
        .child(toggle("Sound when the buyer arrives", "", d, |c| &mut c.trade.sound_on_join))
        .child(toggle("Highlight the item in the stash", "Frames the stash cell named in the whisper when the buyer arrives.", d, |c| &mut c.trade.highlight_stash))
        .child(toggle("Thank automatically after a trade", "", d, |c| &mut c.trade.auto_thanks))
        .child(theme::divider())
        .child(section_title("Messages", "Placeholders: {item}, {price}, {player}, {league}."))
        .child(wide_field(s, "Thanks", "", F::Thanks, ""))
        .child(wide_field(s, "Still interested?", "", F::Still, ""))
        .child(wide_field(s, "Busy", "", F::Busy, ""))
        .child(wide_field(s, "Sold", "", F::Sold, ""))
        .child(theme::divider())
        .child(section_title("Telegram", "Forward new requests to a Telegram chat through your own bot. Leave empty to disable."))
        .child(wide_field(
            s,
            "Bot token",
            if s.account.telegram_stored {
                "A token is stored in the system keyring. Type a new one to replace it."
            } else if s.account.persistent {
                "Moved into the system keyring when you save."
            } else {
                "No system keyring is available, so the token is kept in the settings file (readable only by you)."
            },
            F::TgToken,
            if s.account.telegram_stored { "•••••• stored" } else { "123456:ABC…" },
        ))
        .child(wide_field(s, "Chat id", "", F::TgChat, ""))
        .children(s.account.telegram_stored.then(|| {
            row().child(theme::button("Forget the stored token", Btn::Ghost).key("tg-forget").on_press(|s: &mut SettingsState| s.bus.send(Cmd::ForgetTelegram)))
        }))
}

fn widgets(s: &SettingsState) -> El {
    let d = &s.draft;
    let pos = CORNERS.iter().find(|(v, _)| *v == d.hud.position).map(|(v, _)| *v).unwrap_or("top-left");
    col().w_full().gap(4.0)
        .child(section_title("Guide and session", ""))
        .child(toggle("Campaign guide", "The next steps of the campaign route, advanced as you enter zones.", d, |c| &mut c.hud.guide))
        .child(toggle("Show optional steps", "", d, |c| &mut c.hud.optional_steps))
        .child(toggle("Session statistics", "Time in the current area, maps per hour, deaths.", d, |c| &mut c.hud.session))
        .child(choice_row("Position", "", segmented("hud-pos", CORNERS, pos, |c, v| c.hud.position = v.into())))
        .child(theme::divider())
        .child(section_title("Stash", ""))
        .child(wide_field(s, "Quad tabs", "Names of your quad stash tabs, separated by commas, so highlights land on the right cell.", F::Quad, "Dump, Maps"))
        .child(field_row(s, "Highlight colour", "", F::Color, 110.0, "#ffb347"))
        .child(toggle("Draw the whole grid", "Useful to check that the highlight lines up with your stash.", d, |c| &mut c.stash.show_grid))
        .child(theme::divider())
        .child(section_title("Map check", "Dangerous map and waystone mods are flagged on the Inspect tab. Custom rules live in config.toml under [[map_check.rules]]."))
        .child(toggle("Warn about dangerous map mods", "", d, |c| &mut c.map_check.enabled))
}

fn mono_block(key: &str, content: &str) -> El {
    let p = pal();
    el().key(key.to_owned()).w_full().padding(10.0).radius(8.0).fill(p.surface).border(1.0, p.border).child(
        text(content.to_owned()).font(theme::SMALL.mono()).color(p.muted).wrap().selectable(true),
    )
}

/// Overwrites a text field's contents before dropping them.
fn wipe(edit: &mut TextEdit) {
    let mut old = std::mem::replace(edit, TextEdit::new(""));
    let len = old.text.len();
    old.text.clear();
    old.text.extend(std::iter::repeat_n('\0', len));
}

fn plain_input(key: &'static str, edit: &TextEdit, placeholder: &'static str, secure: bool, access: fn(&mut SettingsState) -> &mut TextEdit) -> El {
    let p = pal();
    let field = text_input(edit, theme::BODY)
        .key(key)
        .label(placeholder)
        .single_line()
        .w_full()
        .color(p.text)
        .placeholder(placeholder, p.faint)
        .on_edit(edit_access(access))
        .on_submit(|s: &mut SettingsState, _| s.sign_in());
    let field = if secure { field.secure() } else { field };
    el().h(28.0).px(9.0).radius(7.0).fill(p.surface).border(1.0, p.border).center_y().grow(1.0).shrink().min_w(0.0).child(field)
}

fn account(s: &SettingsState) -> El {
    let p = pal();
    let a = &s.account;
    let mut c = col().w_full().gap(8.0).child(section_title(
        "Account",
        "Only the stash tracker needs this. Price checks, the market, trade notifications and the guide all work signed out.",
    ));
    let (status, color) = if !a.ready {
        ("Opening the secret store…".to_owned(), p.muted)
    } else if a.busy {
        ("Checking with pathofexile.com…".to_owned(), p.muted)
    } else if a.signed_in {
        (format!("Signed in as {}", a.name), p.good)
    } else {
        ("Signed out".to_owned(), p.muted)
    };
    let mut head = row().w_full().gap(10.0).center_y().child(text(status).font(theme::BODY_STRONG).color(color)).child(spacer());
    if a.signed_in {
        head = head.child(theme::button("Sign out", Btn::Normal).key("sign-out").on_press(|s: &mut SettingsState| {
            s.account.busy = true;
            s.bus.send(Cmd::SignOut);
        }));
    }
    c = c.child(head);
    let storage = if !a.ready {
        String::new()
    } else if a.persistent {
        "Your session is kept in the system keyring (Secret Service), encrypted with your login. It is never written to Sextant's files or logs.".to_owned()
    } else {
        format!("No system keyring is available ({}), so your session is held in memory only and you will be asked again after a restart. It is never written to disk.", a.reason)
    };
    if !storage.is_empty() {
        c = c.child(text(storage).font(theme::SMALL).color(if a.persistent { p.muted } else { p.warn }).wrap());
    }
    if !a.error.is_empty() {
        c = c.child(text(a.error.clone()).font(theme::SMALL_STRONG).color(p.bad).wrap());
    }
    c = c
        .child(theme::divider())
        .child(col().w_full().gap(4.0).child(text("Account name").font(theme::BODY).color(p.text)).child(row().w_full().child(plain_input("acct-name", &s.acct_name, "Name#1234", false, |s| &mut s.acct_name))))
        .child(
            col().w_full().gap(4.0)
                .child(text("POESESSID").font(theme::BODY).color(p.text))
                .child(row().w_full().gap(8.0).child(plain_input("acct-session", &s.acct_session, "32 characters", true, |s| &mut s.acct_session)).child(
                    theme::button(if a.signed_in { "Replace" } else { "Sign in" }, Btn::Primary).key("sign-in").on_press(|s: &mut SettingsState| s.sign_in()),
                )),
        )
        .child(theme::divider())
        .child(section_title("What this is, plainly", ""));
    for line in [
        "Grinding Gear Games offers proper sign-in (OAuth) only to registered applications, which Sextant is not. Like other community tools it therefore uses your website session cookie.",
        "To find it: log in at pathofexile.com in a browser, open the developer tools (F12), go to Storage or Application → Cookies → www.pathofexile.com, and copy the value of POESESSID.",
        "Treat it like a password: anyone holding it can act as you on the website until it expires. Never paste it into chat or a screenshot.",
        "Sextant sends it only to https://www.pathofexile.com, only to read your stash tabs, and never follows a redirect elsewhere with it.",
        "Sign out removes it from this computer. To invalidate it everywhere, log out on the website.",
    ] {
        c = c.child(row().w_full().gap(8.0).child(text("•").font(theme::SMALL).color(p.faint)).child(text(line).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink()));
    }
    c
}

fn system(s: &SettingsState) -> El {
    let mut c = col().w_full().gap(8.0)
        .child(section_title("This system", "What Sextant can use on this compositor. The same report is printed by `sextant doctor`."))
        .child(mono_block("doctor", if s.doctor.is_empty() { "Collecting…" } else { &s.doctor }));
    if !s.umbriel.is_empty() {
        c = c
            .child(section_title("Umbriel", "Optional additions to your Umbriel configuration: shortcut overrides, layer rules and fallback keybinds."))
            .child(row().child(theme::button("Copy to clipboard", Btn::Normal).key("copy-umbriel").on_press_tx(|s: &mut SettingsState, tx: &mut Tx| {
                tx.copy(s.umbriel.clone());
                s.status = Some(("Copied".into(), true));
            })))
            .child(mono_block("umbriel", &s.umbriel));
    }
    c.child(section_title("Files", ""))
        .child(mono_block("paths", &format!("config   {}\ncache    {}\nhistory  {}", Config::path().display(), Config::cache_dir().display(), Config::state_dir().display())))
}

pub fn view(s: &SettingsState, cx: &mut Cx<SettingsState>) -> El {
    theme::with_skin(theme::Skin::Neutral, || view_in(s, cx))
}

fn view_in(s: &SettingsState, _: &mut Cx<SettingsState>) -> El {
    let p = pal();
    let mut nav = col().w(150.0).h_full().padding(10.0).gap(2.0).fill(p.surface).border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .child(text("Sextant").font(theme::TITLE).color(p.accent).px(8.0).pb(10.0).pt(4.0));
    let entries = GAMES.iter().map(|e| (*e, true)).chain(SECTIONS.iter().map(|e| (*e, false)));
    for (n, ((section, label), is_game)) in entries.enumerate() {
        let on = s.section == section;
        if n == 0 {
            nav = nav.child(theme::caption("Games").px(8.0).pb(2.0));
        } else if n == GAMES.len() {
            nav = nav.child(theme::caption("Both games").px(8.0).pt(12.0).pb(2.0));
        }
        let dot = is_game.then(|| el().size(7.0, 7.0).radius(3.5).fill(theme::game_color(section == Section::Game2)));
        nav = nav.child(
            row().key(format!("nav-{label}"))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(7.0)
                .center_y()
                .radius(6.0)
                .fill(if on { p.raised } else { rune::Color::TRANSPARENT })
                .hover_fill(p.raised)
                .cursor(rune::Cursor::Pointer)
                .role("tab")
                .label(label)
                .checked(on)
                .on_press(move |s: &mut SettingsState| s.section = section)
                .children(dot)
                .child(text(label).font(if on { theme::BODY_STRONG } else { theme::BODY }).color(if on { p.text } else { p.muted }).a11y_hidden()),
        );
    }
    let body = match s.section {
        Section::Game1 => game_page(s, false),
        Section::Game2 => game_page(s, true),
        Section::General => general(s),
        Section::Hotkeys => hotkeys(s),
        Section::Price => price(s),
        Section::Trade => trade(s),
        Section::Widgets => widgets(s),
        Section::System => system(s),
    };
    let mut footer = row().w_full().h(48.0).px(16.0).gap(10.0).center_y().border_sides([1.0, 0.0, 0.0, 0.0], p.border);
    if let Some((msg, ok)) = &s.status {
        footer = footer.child(text(msg.clone()).font(theme::SMALL_STRONG).color(if *ok { p.good } else { p.bad }).shrink().truncate());
    } else if s.needs_restart() {
        footer = footer.child(text("Hotkey changes apply after a restart").font(theme::SMALL).color(p.warn));
    }
    footer = footer.child(spacer());
    if s.needs_restart() {
        footer = footer.child(theme::button("Restart Sextant", Btn::Normal).key("restart").on_press(|s: &mut SettingsState| {
            if let Some(app) = &s.app {
                app.relaunch();
            }
        }));
    }
    footer = footer
        .child(theme::button("Revert", Btn::Ghost).key("revert").on_press(|s: &mut SettingsState| {
            s.draft = s.cfg.clone();
            s.rebuild();
            s.status = None;
        }))
        .child(theme::button("Save", Btn::Primary).key("save").on_press(|s: &mut SettingsState| s.save()));
    row().w_full().h_full().fill(p.bg).child(nav).child(
        col().grow(1.0).shrink().min_w(0.0).h_full()
            .child(col().key("settings-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(col().w_full().padding(18.0).gap(4.0).child(body)))
            .child(footer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_roundtrips_through_text() {
        let cfg = Config::default();
        let mut out = cfg.clone();
        for f in FIELDS {
            write(&mut out, *f, &read(&cfg, *f)).unwrap();
        }
        out.sanitize();
        assert_eq!(out, cfg);
    }

    #[test]
    fn bad_numbers_are_reported() {
        let mut cfg = Config::default();
        assert!(write(&mut cfg, F::MinRoll, "ninety").is_err());
        assert!(write(&mut cfg, F::Color, "orange").is_err());
        assert!(write(&mut cfg, F::League1, "  ").is_err());
    }

    #[test]
    fn save_rejects_duplicate_chords() {
        let mut s = SettingsState::new(Bus::dead(), Config::default());
        let chord = s.hotkeys[0].2.text.clone();
        s.hotkeys[1].2.replace_text(chord);
        s.save();
        assert!(matches!(&s.status, Some((_, false))));
    }
}
