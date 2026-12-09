//! Colours, type styles and the small widgets every overlay shares.

use std::sync::OnceLock;

use rune::{Color, El, Icon, TextStyle, el, icon, row, text};

use super::model::{Money, Rarity, Tag, Tone, currency_short, fmt_amount};

/// The overlay palette. One dark theme: the overlays sit on top of a game, never on a desktop.
#[derive(Clone)]
pub struct Pal {
    /// Panel background.
    pub bg: Color,
    /// Slightly lifted rows and inputs.
    pub surface: Color,
    /// Hovered rows, active chips.
    pub raised: Color,
    pub border: Color,
    pub border_strong: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    /// Warm gold used for the selected state and primary actions.
    pub accent: Color,
    pub accent_dim: Color,
    pub on_accent: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub info: Color,
    pub shadow: Color,
}

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::WHITE)
}

/// Which palette `pal()` hands out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skin {
    /// The settings window and anything that belongs to neither game.
    Neutral,
    Poe1,
    Poe2,
}

static ACTIVE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

thread_local! {
    static SCOPED: std::cell::Cell<Option<Skin>> = const { std::cell::Cell::new(None) };
}

/// The overlays take the active game's skin: every one of them changes together.
pub fn set_game(poe2: bool) {
    ACTIVE.store(if poe2 { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
}

/// Builds `f` with a fixed skin, whatever game is active.
pub fn with_skin<T>(skin: Skin, f: impl FnOnce() -> T) -> T {
    let before = SCOPED.replace(Some(skin));
    let out = f();
    SCOPED.set(before);
    out
}

fn skin() -> Skin {
    SCOPED.get().unwrap_or(match ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        2 => Skin::Poe2,
        _ => Skin::Poe1,
    })
}

/// The colour that stands for a game, taken from its logo: gold for Path of Exile, crimson for
/// Path of Exile 2.
pub fn game_color(poe2: bool) -> Color {
    hex(if poe2 { "#de3f4a" } else { "#d9b25f" })
}

struct Skinned {
    bg: &'static str,
    surface: &'static str,
    raised: &'static str,
    border: &'static str,
    border_strong: &'static str,
    accent: &'static str,
    on_accent: &'static str,
    bad: &'static str,
}

/// Whether the palette avoids telling things apart by red against green.
static COLOR_BLIND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_color_blind(on: bool) {
    COLOR_BLIND.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The Okabe–Ito colours, which stay distinct under every common colour-vision deficiency:
/// blue for good, yellow for caution, vermilion for bad.
fn color_blind(mut p: Pal) -> Pal {
    p.good = hex("#56b4e9");
    p.warn = hex("#f0e442");
    p.bad = hex("#e8743b");
    p.info = hex("#cc79a7");
    p
}

fn build(k: Skinned) -> Pal {
    Pal {
        bg: hex(k.bg),
        surface: hex(k.surface),
        raised: hex(k.raised),
        border: hex(k.border),
        border_strong: hex(k.border_strong),
        text: hex("#ebe7dc"),
        muted: hex("#a09c91"),
        faint: hex("#6d6a63"),
        accent: hex(k.accent),
        accent_dim: hex(k.accent).alpha(0.16),
        on_accent: hex(k.on_accent),
        good: hex("#6fcf8a"),
        warn: hex("#f0a94a"),
        bad: hex(k.bad),
        info: hex("#6fb3e8"),
        shadow: Color::BLACK.alpha(0.55),
    }
}

/// Path of Exile is gold on warm black, Path of Exile 2 crimson on red-black, after their logos,
/// so a glance at any overlay says which game it is speaking for. Settings belong to neither
/// and are bone on slate.
pub fn pal() -> &'static Pal {
    static PALS: OnceLock<[Pal; 6]> = OnceLock::new();
    let pals = PALS.get_or_init(|| {
        let base = [
            build(Skinned { bg: "#12131a", surface: "#1a1c25", raised: "#242733", border: "#2c2f3d", border_strong: "#434859", accent: "#cfc9ba", on_accent: "#15151a", bad: "#ef6a5e" }),
            build(Skinned { bg: "#14130f", surface: "#1d1b16", raised: "#29261f", border: "#353127", border_strong: "#51493a", accent: "#d9b25f", on_accent: "#17130a", bad: "#ef6a5e" }),
            // Errors are a pale coral here so they are not mistaken for the crimson chrome.
            build(Skinned { bg: "#150f10", surface: "#1f1618", raised: "#2b1f21", border: "#3a2a2d", border_strong: "#584044", accent: "#de3f4a", on_accent: "#fff3f0", bad: "#ff9d8c" }),
        ];
        let [a, b, c] = base.clone();
        let [d, e, f] = base.map(color_blind);
        [a, b, c, d, e, f]
    });
    let set = if COLOR_BLIND.load(std::sync::atomic::Ordering::Relaxed) { 3 } else { 0 };
    &pals[set
        + match skin() {
            Skin::Neutral => 0,
            Skin::Poe1 => 1,
            Skin::Poe2 => 2,
        }]
}

pub const TITLE: TextStyle = TextStyle::new(15.0, 650.0).lh(19.0);
pub const BODY: TextStyle = TextStyle::new(12.5, 400.0).lh(17.0);
pub const BODY_STRONG: TextStyle = TextStyle::new(12.5, 600.0).lh(17.0);
pub const SMALL: TextStyle = TextStyle::new(11.0, 450.0).lh(14.0);
pub const SMALL_STRONG: TextStyle = TextStyle::new(11.0, 650.0).lh(14.0);
pub const CAPTION: TextStyle = TextStyle::new(10.0, 650.0).lh(13.0).tracking(0.5);
pub const NUM: TextStyle = TextStyle::new(12.5, 550.0).lh(17.0).features("tnum");
pub const BIG_NUM: TextStyle = TextStyle::new(20.0, 700.0).lh(24.0).features("tnum");

pub fn rarity_color(r: Rarity) -> Color {
    match r {
        Rarity::Normal => hex("#d6d6d6"),
        Rarity::Magic => hex("#8f95ff"),
        Rarity::Rare => hex("#f5ee6b"),
        Rarity::Unique => hex("#d77a3a"),
        Rarity::Gem => hex("#2fc4bb"),
        Rarity::Currency => hex("#c9bb96"),
        Rarity::Card => hex("#4fc3f7"),
        Rarity::Quest => hex("#5fe06a"),
    }
}

pub fn tone_color(t: Tone) -> Color {
    let p = pal();
    match t {
        Tone::Neutral => p.muted,
        Tone::Accent => p.accent,
        Tone::Good => p.good,
        Tone::Warn => p.warn,
        Tone::Bad => p.bad,
        Tone::Info => p.info,
    }
}

/// Colour for a modifier kind label.
pub fn kind_color(kind: &str) -> Color {
    let p = pal();
    match kind {
        "pseudo" => hex("#c5a3ff"),
        "implicit" => hex("#7fc4ff"),
        "crafted" => hex("#b4b4ff"),
        "fractured" => hex("#d0b070"),
        "enchant" => hex("#9fe3ff"),
        "rune" => hex("#8fe0c0"),
        "desecrated" => hex("#7fd66a"),
        "prefix" | "suffix" | "explicit" => p.muted,
        _ => p.muted,
    }
}

pub fn currency_color(id: &str) -> Color {
    match id {
        "divine" => hex("#f2d98c"),
        "chaos" => hex("#d9c06a"),
        "exalted" => hex("#e8e0c8"),
        "mirror" => hex("#9fd8ff"),
        _ => pal().text,
    }
}

/// The floating card every overlay panel is drawn in.
pub fn card() -> El {
    let p = pal();
    rune::col()
        .hit()
        .fill(p.bg)
        .radius(12.0)
        .border(1.0, p.border)
        .shadow(8.0, 28.0, p.shadow)
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.5))
}

/// A small rounded label.
pub fn tag(t: &Tag) -> El {
    let c = tone_color(t.tone);
    el().px(6.0)
        .h(18.0)
        .center()
        .radius(5.0)
        .fill(c.alpha(0.13))
        .child(text(t.text.clone()).font(SMALL_STRONG).color(c))
}

pub fn caption(s: &str) -> El {
    text(s.to_uppercase()).font(CAPTION).color(pal().faint)
}

/// A price like `12.5 chaos`, the number in the strong numeric face.
pub fn money(m: &Money, big: bool) -> El {
    let c = currency_color(&m.currency);
    let amount = text(fmt_amount(m.amount)).font(if big { BIG_NUM } else { NUM }).color(c);
    // The currency's own art when we have it, its short name until then.
    match super::icons::currency(&m.currency, if big { 24.0 } else { 17.0 }) {
        Some(icon) => row().gap(4.0).center_y().child(amount).child(icon.help(m.currency.clone())),
        None => row().gap(4.0).items_end().child(amount).child(text(currency_short(&m.currency).to_owned()).font(SMALL).color(c.alpha(0.75)).mb(if big { 3.0 } else { 1.0 })),
    }
}

/// [`money`] with the currency's short name always written out, beside its art once loaded: for
/// lists where rows are quoted in different currencies.
pub fn money_labeled(m: &Money) -> El {
    let c = currency_color(&m.currency);
    let mut r = row().gap(4.0).center_y().child(text(fmt_amount(m.amount)).font(NUM).color(c));
    if let Some(icon) = super::icons::currency(&m.currency, 17.0) {
        r = r.child(icon.help(m.currency.clone()));
    }
    r.child(text(currency_short(&m.currency).to_owned()).font(SMALL).color(c.alpha(0.75)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Primary,
    Normal,
    Ghost,
}

/// A compact text button. The caller adds `.key(..)` and `.on_press(..)`.
pub fn button(label: &str, kind: Btn) -> El {
    let p = pal();
    let (fill, fg, hover) = match kind {
        Btn::Primary => (p.accent, p.on_accent, p.accent.brightness(1.12)),
        Btn::Normal => (p.raised, p.text, p.border_strong),
        Btn::Ghost => (Color::TRANSPARENT, p.muted, p.raised),
    };
    el().h(26.0)
        .px(10.0)
        .center()
        .radius(7.0)
        .fill(fill)
        .hover_fill(hover)
        .press_scale(0.97)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .child(text(label).font(BODY_STRONG).color(fg).a11y_hidden())
}

/// A square icon button.
pub fn icon_button(i: &'static Icon, label: &str) -> El {
    let p = pal();
    el().size(24.0, 24.0)
        .center()
        .radius(6.0)
        .hover_fill(p.raised)
        .press_scale(0.94)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(label)
        .help(label)
        .child(icon(i, 14.0).color(p.muted))
}

/// The tick box used by stat rows. `on` draws the accent fill and a check mark.
pub fn checkbox(on: bool, enabled: bool) -> El {
    let p = pal();
    let mut b = el().size(15.0, 15.0).radius(4.0).center();
    if on {
        b = b.fill(p.accent).child(icon(&rune_kit::glyphs::CHECK_SMALL, 11.0).color(p.on_accent));
    } else {
        b = b.border(1.2, if enabled { p.border_strong } else { p.border });
    }
    b
}

/// A selectable pill. Three visual states: off, on, and "no" (explicitly excluded).
pub fn chip(label: &str, state: Option<bool>) -> El {
    let p = pal();
    let (fill, fg, border) = match state {
        Some(true) => (p.accent_dim, p.accent, p.accent.alpha(0.45)),
        Some(false) => (p.bad.alpha(0.12), p.bad, p.bad.alpha(0.4)),
        None => (Color::TRANSPARENT, p.muted, p.border),
    };
    let prefix = match state {
        Some(false) => "not ",
        _ => "",
    };
    el().h(22.0)
        .px(8.0)
        .center()
        .radius(11.0)
        .fill(fill)
        .border(1.0, border)
        .hover_border(p.border_strong)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(label)
        .child(text(format!("{prefix}{label}")).font(SMALL_STRONG).color(fg).a11y_hidden())
}

/// A one-pixel separator across the panel.
pub fn divider() -> El {
    el().w_full().h(1.0).fill(pal().border)
}

/// A tiny sparkline from points (oldest first), drawn as bars so it needs no path geometry.
pub fn sparkline(points: &[f32], color: Color) -> El {
    let (lo, hi) = points.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    let span = (hi - lo).max(f32::EPSILON);
    let mut r = row().h(18.0).gap(1.0).items_end();
    for v in points {
        let t = ((v - lo) / span).clamp(0.0, 1.0);
        r = r.child(el().w(3.0).h(3.0 + t * 15.0).radius(1.0).fill(color.alpha(0.35 + 0.65 * t)));
    }
    r
}

pub static ICON_EXTERNAL: Icon = Icon {
    name: "sx-external",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5M6 3.5H3.5V12.5H12.5V10" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_CHAT: Icon = Icon {
    name: "sx-chat",
    view: 16.0,
    body: r#"<path d="M2.5 3.5H13.5V10.5H7L4 13V10.5H2.5Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>"#,
};

pub static ICON_BOLT: Icon = Icon {
    name: "sx-bolt",
    view: 16.0,
    body: r#"<path d="M9 1.5L3.5 9H7.5L6.5 14.5L12.5 6.5H8.5Z" fill="currentColor"/>"#,
};

pub static ICON_HOME: Icon = Icon {
    name: "sx-home",
    view: 16.0,
    body: r#"<path d="M2.5 7.5L8 2.5L13.5 7.5M4 6.5V13H12V6.5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ICON_SWAP: Icon = Icon {
    name: "sx-swap",
    view: 16.0,
    body: r#"<path d="M3 5.5H13M10.5 3L13 5.5L10.5 8M13 10.5H3M5.5 8L3 10.5L5.5 13" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

