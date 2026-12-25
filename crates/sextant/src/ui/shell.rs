//! The engine's handle on every surface. Overlays are destroyed while hidden and re-created on
//! `show()`, so visibility is tracked here and each call is made only on a real change.

use rune::{Align, AppHandle, OverlayHandle, DisplayTarget, OverlayPlacement, ScreenEdge};

use super::grid::GridState;
use super::hud::{HudState, ToastState};
use super::model::Tone;
use super::panel::PanelState;
use super::settings::{SettingsState, Sound};
use super::trades::TradesState;
use super::tree::TreeState;

/// Layer-shell namespaces, for compositor layer rules (`sextant-.*`).
pub const NS_PANEL: &str = "sextant-panel";
pub const NS_TRADES: &str = "sextant-trades";
pub const NS_HUD: &str = "sextant-hud";
pub const NS_GRID: &str = "sextant-grid";
pub const NS_TOAST: &str = "sextant-toast";
pub const NS_TREE: &str = "sextant-tree";

/// Splits a corner name such as `top-right` into the screen edge and the alignment along it.
pub fn corner(name: &str) -> (ScreenEdge, Align) {
    let edge = if name.starts_with("bottom") { ScreenEdge::Bottom } else { ScreenEdge::Top };
    let align = if name.ends_with("left") {
        Align::Start
    } else if name.ends_with("right") {
        Align::End
    } else {
        Align::Center
    };
    (edge, align)
}

/// Whether the HUD steps aside for the stash highlight. The stash panel fills the left of the
/// game window, so a HUD in a left corner would sit on the very cells the frame points at (and
/// the frame on the guide); the highlight is short-lived and the HUD comes back when it goes.
pub fn hud_yields_to_grid(hud_position: &str, highlight_shown: bool) -> bool {
    highlight_shown && matches!(corner(hud_position).1, Align::Start)
}

/// The top and bottom gaps of a panel stretched along a left or right screen edge: as wide as
/// its gap from that edge. A panel placed over the game window (a rect) keeps its own height.
pub fn panel_span(placement: &OverlayPlacement) -> Option<(f32, f32)> {
    match *placement {
        OverlayPlacement::Edge { edge: ScreenEdge::Left | ScreenEdge::Right, margin, .. } => Some((margin, margin)),
        _ => None,
    }
}

#[derive(Default)]
struct Shown {
    panel: bool,
    trades: bool,
    hud: bool,
    grid: bool,
    toast: bool,
    tree: bool,
}

pub struct Ui {
    /// When the panel was last shown or moved to new content: a click before that was not one
    /// away from what it shows now.
    pub panel_shown_at: Option<std::time::Instant>,
    pub panel: OverlayHandle<PanelState>,
    pub trades: OverlayHandle<TradesState>,
    pub hud: OverlayHandle<HudState>,
    pub grid: OverlayHandle<GridState>,
    pub toast: OverlayHandle<ToastState>,
    pub tree: OverlayHandle<TreeState>,
    pub app: AppHandle<SettingsState>,
    shown: Shown,
    output: std::sync::Arc<std::sync::Mutex<Outputs>>,
}

/// Where the overlays should be and where they are.
#[derive(Default)]
struct Outputs {
    /// The output the game was last seen on.
    requested: Option<String>,
    /// The output the overlays were moved to; set once the UI thread found it, so an output
    /// not listed yet (just plugged in, or at start) is looked up again next time.
    applied: Option<String>,
}

impl Ui {
    pub fn new(
        panel: OverlayHandle<PanelState>,
        trades: OverlayHandle<TradesState>,
        hud: OverlayHandle<HudState>,
        grid: OverlayHandle<GridState>,
        toast: OverlayHandle<ToastState>,
        tree: OverlayHandle<TreeState>,
        app: AppHandle<SettingsState>,
    ) -> Ui {
        Ui { panel_shown_at: None, panel, trades, hud, grid, toast, tree, app, shown: Shown::default(), output: Default::default() }
    }

    pub fn update_panel(&self, f: impl FnOnce(&mut PanelState) + Send + 'static) {
        self.panel.update(move |s, _| f(s));
    }

    pub fn panel_shown(&self) -> bool {
        self.shown.panel
    }

    /// Shows the price panel at `placement`. `keys` also gives it the keyboard (market search).
    pub fn show_panel(&mut self, placement: OverlayPlacement, keys: bool) {
        // Without a game window the panel stands at a screen edge: it then takes the screen's
        // height (Wayland), not the spec's fixed one, and its body scrolls past that.
        let span = panel_span(&placement);
        self.panel.set_span_edge(span.is_some());
        if span.is_some() {
            self.panel.set_span_insets(span);
        }
        // A panel at a screen edge takes its own width; one over the game has it in the rect.
        self.panel.resize((super::panel::PANEL_WIDTH * super::theme::scale(), 860.0));
        self.panel.set_placement(Some(placement));
        self.panel_shown_at = Some(std::time::Instant::now());
        if !self.shown.panel {
            self.panel.show();
            self.shown.panel = true;
        }
        if keys {
            self.panel.request_keys();
            self.panel.update(|s, _| s.keys = true);
        }
    }

    pub fn hide_panel(&mut self) {
        if self.shown.panel {
            self.panel.hide();
            self.panel.update(|s, _| s.keys = false);
            self.shown.panel = false;
            super::pointer::forget(super::pointer::Surface::Panel);
        }
    }

    /// Gives the panel the keyboard, or hands it back to the game.
    pub fn set_panel_keys(&self, on: bool) {
        if !self.shown.panel {
            return;
        }
        if on {
            self.panel.request_keys();
        } else {
            self.panel.release_keys();
            self.panel.update(|s, _| s.keys = false);
        }
    }

    pub fn update_trades(&self, f: impl FnOnce(&mut TradesState) + Send + 'static) {
        self.trades.update(move |s, tx| {
            f(s);
            if std::env::var_os("SX_INSTANT").is_some() { tx.instant(); }
        });
    }

    pub fn set_trades_visible(&mut self, on: bool) {
        toggle(&self.trades, &mut self.shown.trades, on);
        if !on {
            super::pointer::forget(super::pointer::Surface::Trades);
        }
    }

    pub fn place_trades(&self, position: &str) {
        let (edge, align) = corner(position);
        self.trades.set_edge(edge);
        self.trades.set_align(align, 12.0);
    }

    pub fn update_hud(&self, f: impl FnOnce(&mut HudState) + Send + 'static) {
        self.hud.update_if(move |s, tx| {
            let on = |k: &str| std::env::var_os(k).is_some();
            let before = s.view.clone();
            f(s);
            if on("SX_INSTANT") { tx.instant(); }
            !on("SX_SAME") || before != s.view
        });
    }

    pub fn hud_shown(&self) -> bool {
        self.shown.hud
    }

    pub fn set_hud_visible(&mut self, on: bool) {
        toggle(&self.hud, &mut self.shown.hud, on);
        if !on {
            super::pointer::forget(super::pointer::Surface::Hud);
        }
    }

    pub fn place_hud(&self, position: &str) {
        let (edge, align) = corner(position);
        self.hud.set_edge(edge);
        self.hud.set_align(align, 12.0);
    }

    pub fn update_grid(&self, f: impl FnOnce(&mut GridState) + Send + 'static) {
        self.grid.update(move |s, _| f(s));
    }

    pub fn set_grid_visible(&mut self, on: bool) {
        toggle(&self.grid, &mut self.shown.grid, on);
    }

    pub fn show_toast(&mut self, text: String, tone: Tone, busy: bool) {
        self.toast.update(move |s, _| {
            s.text = text;
            s.tone = tone;
            s.busy = busy;
        });
        toggle(&self.toast, &mut self.shown.toast, true);
    }

    pub fn update_tree(&self, f: impl FnOnce(&mut TreeState) + Send + 'static) {
        self.tree.update(move |s, _| f(s));
    }

    pub fn tree_shown(&self) -> bool {
        self.shown.tree
    }

    /// The tree viewer takes the keyboard while it is up, so Escape closes it and search works.
    pub fn set_tree_visible(&mut self, on: bool) {
        toggle(&self.tree, &mut self.shown.tree, on);
        if on {
            self.tree.request_keys();
        } else {
            super::pointer::forget(super::pointer::Surface::Tree);
        }
    }

    pub fn hide_toast(&mut self) {
        toggle(&self.toast, &mut self.shown.toast, false);
    }

    /// Moves every overlay to the output the game is on. `None` leaves them where they are.
    pub fn target_output(&mut self, name: Option<&str>) {
        let Some(name) = name else { return };
        {
            let Ok(mut o) = self.output.lock() else { return };
            if o.requested.as_deref() == Some(name) && o.applied.as_deref() == Some(name) {
                return;
            }
            o.requested = Some(name.to_owned());
        }
        let moved = self.output.clone();
        let (panel, trades, hud, grid, toast, tree) = (self.panel.clone(), self.trades.clone(), self.hud.clone(), self.grid.clone(), self.toast.clone(), self.tree.clone());
        // Display handles only exist on the UI thread. The move goes to the output asked for
        // last, so a quick A, B, A does not end on B.
        self.app.update_if(move |_, _| {
            let Some(name) = moved.lock().ok().and_then(|o| o.requested.clone()) else { return false };
            if let Some(id) = rune::displays().into_iter().find(|d| d.name.as_deref() == Some(name.as_str())).and_then(|d| d.id) {
                panel.set_display(DisplayTarget::Id(id.clone()));
                trades.set_display(DisplayTarget::Id(id.clone()));
                hud.set_display(DisplayTarget::Id(id.clone()));
                grid.set_display(DisplayTarget::Id(id.clone()));
                tree.set_display(DisplayTarget::Id(id.clone()));
                toast.set_display(DisplayTarget::Id(id));
                if let Ok(mut o) = moved.lock() {
                    o.applied = Some(name);
                }
            }
            false
        });
    }

    pub fn open_url(&self, url: String) {
        self.app.update_if(move |_, tx| {
            if let Err(e) = tx.open_url(&url) {
                let remedy = if cfg!(windows) {
                    "Set a default web browser in Windows settings."
                } else {
                    "Set a default web browser in your desktop settings (or with xdg-settings)."
                };
                crate::status::warn("browser", "Opening links", format!("Could not open {url}: {e}"), remedy);
            }
            false
        });
    }

    pub fn play(&self, sound: Sound) {
        self.app.update_if(move |s, _| {
            s.play(sound);
            false
        });
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut SettingsState) + Send + 'static) {
        self.app.update(move |s, _| f(s));
    }

    pub fn open_settings(&self) {
        self.app.open();
    }

    pub fn quit(&self) {
        self.app.quit();
    }
}

fn toggle<T: 'static>(handle: &OverlayHandle<T>, shown: &mut bool, on: bool) {
    if on && !*shown {
        handle.show();
    } else if !on && *shown {
        handle.hide();
    }
    *shown = on;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners() {
        assert!(matches!(corner("top-right"), (ScreenEdge::Top, Align::End)));
        assert!(matches!(corner("bottom-left"), (ScreenEdge::Bottom, Align::Start)));
        assert!(matches!(corner("top"), (ScreenEdge::Top, Align::Center)));
    }

    #[test]
    fn a_panel_at_a_side_edge_takes_the_screen_height() {
        let edge = OverlayPlacement::Edge { edge: ScreenEdge::Right, margin: 24.0, align: Align::Center, inset: 0.0 };
        assert_eq!(panel_span(&edge), Some((24.0, 24.0)), "as far from the top and bottom as from the side");
        let over_game = OverlayPlacement::Rect { x: 100.0, y: 30.0, width: 448.0, height: 980.0 };
        assert_eq!(panel_span(&over_game), None, "over the game window the panel keeps the height it was given");
        let top = OverlayPlacement::Edge { edge: ScreenEdge::Top, margin: 24.0, align: Align::Center, inset: 0.0 };
        assert_eq!(panel_span(&top), None, "a top edge would stretch the width, not the height");
    }

    #[test]
    fn a_hud_on_the_left_steps_aside_for_the_stash_highlight() {
        for left in ["top-left", "bottom-left"] {
            assert!(hud_yields_to_grid(left, true), "{left}");
            assert!(!hud_yields_to_grid(left, false), "{left}: back as soon as the highlight is gone");
        }
        for elsewhere in ["top-right", "bottom-right", "top", "bottom"] {
            assert!(!hud_yields_to_grid(elsewhere, true), "{elsewhere} is clear of the stash");
        }
    }
}
