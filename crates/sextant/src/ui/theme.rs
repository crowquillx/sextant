//! Colours, type styles and the small widgets every overlay shares.

use std::sync::OnceLock;

use rune::{Color, El, Family, Icon, Shape, TextStyle, el, icon, row, text};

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

/// The colour that stands for a game, taken from its logo: gold for Path of Exile, a dark blood
/// red for Path of Exile 2.
pub fn game_color(poe2: bool) -> Color {
    hex(if poe2 { "#b35a4c" } else { "#d9b25f" })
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

/// The size of the overlays in percent.
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

pub fn set_scale(percent: u32) {
    SCALE.store(percent.clamp(60, 200), std::sync::atomic::Ordering::Relaxed);
}

/// What the overlays' views zoom by and their windows are made wider by.
pub fn scale() -> f32 {
    SCALE.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0
}

/// Whether the palette avoids telling things apart by red against green.
static COLOR_BLIND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_color_blind(on: bool) {
    COLOR_BLIND.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the views turn off their animations (General → Turn off animations).
static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Called at the top of every view. Only ever turns reduced motion on: left alone, Rune follows
/// the system's own reduce-motion preference, which the setting being off must not override.
pub fn apply_motion<S>(cx: &mut rune::Cx<S>) {
    if REDUCE_MOTION.load(std::sync::atomic::Ordering::Relaxed) {
        cx.reduced_motion(true);
    }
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
        text: hex("#e8dfca"),
        muted: hex("#baad95"),
        faint: hex("#938671"),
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

/// Every overlay is cut the way the games cut their windows, in the colour of the game's logo:
/// gold on warm black for Path of Exile; for Path of Exile 2, as its own menus are, bone lettering
/// on near-black stone with iron edges and the logo's blood red kept to the accents. A glance says
/// which game it is speaking for. Settings belong to neither and are gold on stone.
pub fn pal() -> &'static Pal {
    static PALS: OnceLock<[Pal; 6]> = OnceLock::new();
    let pals = PALS.get_or_init(|| {
        let base = [
            build(Skinned { bg: "#141311", surface: "#1d1b18", raised: "#29261f", border: "#3a342a", border_strong: "#6a5a3e", accent: "#d2ae6a", on_accent: "#1a1308", bad: "#ef6a5e" }),
            build(Skinned { bg: "#100d09", surface: "#1a1610", raised: "#272017", border: "#3b3122", border_strong: "#6b5634", accent: "#cfa75e", on_accent: "#1a1308", bad: "#ef6a5e" }),
            // Errors are a pale coral here so they are not mistaken for the red accents.
            build(Skinned { bg: "#0f0e0e", surface: "#191716", raised: "#24201f", border: "#36302d", border_strong: "#5c4b44", accent: "#b35a4c", on_accent: "#f7ecdd", bad: "#f59584" }),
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

/// The engraved capitals both games letter their menus, titles and item names in. Cinzel's lower
/// case is drawn as small capitals, as the games' Fontin SmallCaps is.
pub const DISPLAY: Family = Family::Named("Cinzel");

/// Registers the bundled display face. Call once, before any window opens.
pub fn load_fonts() {
    let families = rune::text::add_font(&include_bytes!("../../assets/fonts/Cinzel.ttf")[..]);
    debug_assert!(families.iter().any(|f| f == "Cinzel"), "the bundled Cinzel did not load: {families:?}");
}

pub const TITLE: TextStyle = TextStyle::new(16.0, 650.0).lh(20.0).family(DISPLAY).tracking(0.3);
pub const BODY: TextStyle = TextStyle::new(12.5, 400.0).lh(17.0);
pub const BODY_STRONG: TextStyle = TextStyle::new(12.5, 600.0).lh(17.0);
/// A number over one cell of the stash.
pub const MARK: TextStyle = TextStyle::new(11.0, 700.0).lh(13.0).features("tnum");
pub const SMALL: TextStyle = TextStyle::new(11.0, 450.0).lh(14.0);
pub const SMALL_STRONG: TextStyle = TextStyle::new(11.0, 650.0).lh(14.0);
pub const CAPTION: TextStyle = TextStyle::new(10.5, 700.0).lh(13.0).family(DISPLAY).tracking(0.8);
/// Tabs, buttons and other labels set in the display face.
pub const LABEL: TextStyle = TextStyle::new(12.5, 650.0).lh(16.0).family(DISPLAY).tracking(0.3);
pub const LABEL_SMALL: TextStyle = TextStyle::new(11.0, 700.0).lh(14.0).family(DISPLAY).tracking(0.4);
pub const NUM: TextStyle = TextStyle::new(12.5, 550.0).lh(17.0).features("tnum");
pub const BIG_NUM: TextStyle = TextStyle::new(20.0, 700.0).lh(24.0).features("tnum");

/// Menu lettering: the accent a step brighter, as it has to be read against a dark plate.
pub fn lettering() -> Color {
    match skin() {
        // The bone of the game's own menu lettering, not a lighter red.
        Skin::Poe2 => hex("#e4cfa6"),
        _ => pal().accent.brightness(1.12),
    }
}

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

/// Display label for a modifier kind.
pub fn kind_label(kind: &str) -> &str {
    match kind {
        "pseudo" => "Total",
        "implicit" => "Implicit",
        "crafted" => "Crafted",
        "fractured" => "Fractured",
        "enchant" => "Enchant",
        "rune" => "Rune",
        "desecrated" => "Desecrated",
        "prefix" => "Prefix",
        "suffix" => "Suffix",
        "explicit" => "Explicit",
        "scourge" => "Scourge",
        "crucible" => "Crucible",
        "sanctum" => "Sanctum",
        "ultimatum" => "Ultimatum",
        "monster" => "Monster",
        "delve" => "Delve",
        "veiled" => "Veiled",
        "mutated" => "Mutated",
        "skill" => "Skill",
        other => other,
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

/// The radius of everything boxed: the games' frames are cut square, softened only at the corner.
pub const R: f32 = 2.0;

/// The floating card every overlay panel is drawn in: a near-black plate in a bronze frame lit
/// from above, with a second hairline inside it and a gold stud at each corner, as the games
/// frame their windows.
pub fn card() -> El {
    let p = pal();
    let lit = p.accent.alpha(0.55);
    let dark = p.border_strong.alpha(0.7);
    let inner = p.accent.alpha(0.14);
    let stud = p.accent.alpha(0.85);
    rune::col()
        .hit()
        .fill(p.bg)
        .gradient(p.surface.alpha(0.6), p.bg.alpha(0.0))
        .radius(R + 1.0)
        .border_gradient(1.0, lit, dark)
        .shape_with(move |[w, h], _| frame(w, h, inner, stud))
        .shadow(8.0, 28.0, p.shadow)
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.6))
}

/// The inner hairline of a [`card`] and its corner studs.
fn frame(w: f32, h: f32, line: Color, stud: Color) -> Shape {
    let i = 3.5;
    let mut s = Shape::new().stroke_with(vec![[i, i], [w - i, i], [w - i, h - i], [i, h - i]], true, 1.0, rune::LineCap::Butt, line);
    for [x, y] in [[i, i], [w - i, i], [w - i, h - i], [i, h - i]] {
        let d = 3.0;
        s = s.fill(vec![[x, y - d], [x + d, y], [x, y + d], [x - d, y]], stud);
    }
    s
}

/// A gold rule that fades out at both ends, under headings and between sections.
pub fn rule() -> El {
    let c = pal().accent;
    el().w_full().h(1.0).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, c.alpha(0.0)), (0.2, c.alpha(0.45)), (0.8, c.alpha(0.45)), (1.0, c.alpha(0.0))])
}

/// A small label.
pub fn tag(t: &Tag) -> El {
    let c = tone_color(t.tone);
    el().px(6.0)
        .h(18.0)
        .center()
        .radius(R)
        .fill(c.alpha(0.1))
        .border(1.0, c.alpha(0.28))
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

/// A compact text button, drawn as the games draw their menu buttons: a dark bevelled plate in a
/// bronze rim with gold lettering. The primary one is the gilded plaque the games put their
/// window titles on. The caller adds `.key(..)` and `.on_press(..)`.
pub fn button(label: &str, kind: Btn) -> El {
    let p = pal();
    let b = el().h(26.0)
        .px(11.0)
        .center()
        .radius(R)
        .press_scale(0.97)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label);
    let (b, fg) = match kind {
        Btn::Primary => (
            b.fill(p.accent)
                .gradient(p.accent.brightness(1.3), p.accent.brightness(0.78))
                .border_gradient(1.0, p.accent.brightness(1.5), p.accent.brightness(0.5))
                .hover_fill(p.accent.brightness(1.15))
                .shadow(0.0, 6.0, p.accent.alpha(0.18)),
            p.on_accent,
        ),
        Btn::Normal => (
            b.fill(p.raised)
                .gradient(p.raised.brightness(1.25), p.bg)
                .border_gradient(1.0, p.border_strong.brightness(1.2), p.border)
                .hover_fill(p.border_strong)
                .hover_border(p.accent.alpha(0.7)),
            lettering(),
        ),
        Btn::Ghost => (b.hover_fill(p.raised).hover_border(p.border), p.muted),
    };
    b.child(text(label).font(LABEL).color(fg).a11y_hidden())
}

/// A square icon button.
pub fn icon_button(i: &'static Icon, label: &str) -> El {
    let p = pal();
    el().size(24.0, 24.0)
        .center()
        .radius(R)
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
    let mut b = el().size(15.0, 15.0).radius(R).center();
    if on {
        b = b.fill(p.accent).gradient(p.accent.brightness(1.25), p.accent.brightness(0.8)).border(1.0, p.accent.brightness(0.6)).child(icon(&rune_kit::glyphs::CHECK_SMALL, 11.0).color(p.on_accent));
    } else {
        b = b.fill(Color::BLACK.alpha(0.3)).border(1.0, if enabled { p.border_strong } else { p.border });
    }
    b
}

/// The colour of the importance marks. Gold in both games: crimson marks would read as warnings.
pub fn mark_color() -> Color {
    hex("#e2bd72")
}

/// Width of [`pips`], for rows that have none to line up with those that do.
pub const PIPS: f32 = 24.0;

/// How much a row matters, as up to three lozenges. The width is the same for every level.
pub fn pips(level: u8) -> El {
    let c = mark_color();
    el().size(PIPS, 15.0).shape_with(move |[_, h], _| {
        let mut s = Shape::new();
        if level == 0 {
            return s;
        }
        for i in 0..3u8 {
            let (x, y, d) = (4.0 + 8.0 * f32::from(i), h / 2.0, 3.4);
            s = s.fill(vec![[x, y - d], [x + d, y], [x, y + d], [x - d, y]], if i < level { c } else { c.alpha(0.16) });
        }
        s
    })
}

/// A selectable pill. Three visual states: off, on, and "no" (explicitly excluded).
pub fn chip(label: &str, state: Option<bool>) -> El {
    let p = pal();
    let (fill, fg, border) = match state {
        Some(true) => (p.accent_dim, lettering(), p.accent.alpha(0.55)),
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
        .radius(R)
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

/// What marks the chosen tab along the top of a panel: a gold rule fading at its ends, with a
/// faint glow rising from it. It pins itself to the bottom of the tab, under the label.
pub fn tab_marker(on: bool) -> El {
    let c = pal().accent;
    let m = el().h(14.0).pin(Some(2.0), None, Some(2.0), Some(0.0));
    if !on {
        return m;
    }
    m.linear_gradient(0.0, [(0.0, c.alpha(0.18)), (1.0, c.alpha(0.0))]).child(
        el().h(1.5).w_full().pin(Some(0.0), None, Some(0.0), Some(0.0)).linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, c.alpha(0.0)), (0.15, c), (0.85, c), (1.0, c.alpha(0.0))]),
    )
}

/// Keep the plot width stable even when a price history has missing days.
pub fn sparkline(points: &[f32], color: Color) -> El {
    let (lo, hi) = points.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    let points = points.to_vec();
    el().size(54.0, 20.0).shape_with(move |[w, h], _| {
        let mut shape = Shape::new();
        if points.len() < 2 {
            return shape;
        }
        let dx = (w - 4.0) / (points.len() - 1) as f32;
        let path: Vec<_> = points.iter().enumerate().map(|(i, v)| {
            let t = if hi > lo { (v - lo) / (hi - lo) } else { 0.5 };
            [2.0 + i as f32 * dx, h - 3.0 - t * (h - 6.0)]
        }).collect();
        let [x, y] = path[path.len() - 1];
        let mut area = path.clone();
        area.extend([[x, h], [2.0, h]]);
        shape = shape.fill(area, color.alpha(0.12));
        shape.stroke_with(path, false, 1.4, rune::LineCap::Butt, color)
            .fill(vec![[x, y - 2.2], [x + 2.2, y], [x, y + 2.2], [x - 2.2, y]], color)
    })
}

/// Compass rose on the league selector.
pub static COMPASS: Icon = Icon {
    name: "sx-compass",
    view: 32.0,
    body: r#"<g stroke="currentColor" fill="none">
        <circle cx="16" cy="16" r="11.5"/>
        <circle cx="16" cy="16" r="9.5" stroke-width=".6"/>
        <path d="M7 7L25 25M7 25L25 7M16 1L19 13L31 16L19 19L16 31L13 19L1 16L13 13Z"/>
        <path fill="currentColor" stroke="none" d="M16 1V16L13 13ZM31 16H16L19 13ZM16 31V16L19 19ZM1 16H16L13 19Z"/>
    </g>"#,
};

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

pub static ICON_GEAR: Icon = Icon {
    name: "sx-gear",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"><path d="M6.57 3.00L6.66 1.13L9.34 1.13L9.43 3.00L10.52 3.45L11.91 2.20L13.80 4.09L12.55 5.48L13.00 6.57L14.87 6.66L14.87 9.34L13.00 9.43L12.55 10.52L13.80 11.91L11.91 13.80L10.52 12.55L9.43 13.00L9.34 14.87L6.66 14.87L6.57 13.00L5.48 12.55L4.09 13.80L2.20 11.91L3.45 10.52L3.00 9.43L1.13 9.34L1.13 6.66L3.00 6.57L3.45 5.48L2.20 4.09L4.09 2.20L5.48 3.45Z"/><circle cx="8" cy="8" r="2.2"/></g>"#,
};

pub static ICON_SWAP: Icon = Icon {
    name: "sx-swap",
    view: 16.0,
    body: r#"<path d="M3 5.5H13M10.5 3L13 5.5L10.5 8M13 10.5H3M5.5 8L3 10.5L5.5 13" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};


/// The games' box styles, applied to any element.
pub trait Framed {
    /// A sunken well for fields and grouped rows: darker than what it sits on, its edge shaded at
    /// the top, like the games' item slots and text boxes.
    fn well(self) -> El;
    /// One choice of a segmented control: the chosen one a raised bronze plate.
    fn segment(self, on: bool) -> El;
}

impl Framed for El {
    fn well(self) -> El {
        let p = pal();
        self.radius(R).fill(Color::BLACK.alpha(0.32)).border_gradient(1.0, Color::BLACK.alpha(0.6), p.border)
    }

    fn segment(self, on: bool) -> El {
        let p = pal();
        let e = self.radius(R).hover_fill(p.raised);
        if on {
            e.fill(p.raised).gradient(p.raised.brightness(1.3), p.bg).border_gradient(1.0, p.accent.alpha(0.6), p.border_strong)
        } else {
            e.fill(Color::TRANSPARENT)
        }
    }
}

/// The lettering of a [`Framed::segment`].
pub fn segment_text(label: &str, on: bool) -> El {
    let p = pal();
    text(label).font(LABEL_SMALL).color(if on { lettering() } else { p.muted }).a11y_hidden()
}

/// The track a row of [`Framed::segment`]s sits in.
pub fn segments_track() -> El {
    row().padding(2.0).gap(2.0).well()
}
