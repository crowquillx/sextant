//! The engine's handle on every surface. Overlays are destroyed while hidden and re-created on
//! `show()`, so visibility is tracked here and each call is made only on a real change.

use rune::{Align, AppHandle, OverlayHandle, DisplayTarget, OverlayPlacement, ScreenEdge};

use super::grid::GridState;
use super::hud::{HudState, ToastState};
use super::model::Tone;
use super::panel::PanelState;
use super::settings::{SettingsState, Sound};
use super::trades::TradesState;

/// Layer-shell namespaces, for compositor layer rules (`sextant-.*`).
pub const NS_PANEL: &str = "sextant-panel";
pub const NS_TRADES: &str = "sextant-trades";
pub const NS_HUD: &str = "sextant-hud";
pub const NS_GRID: &str = "sextant-grid";
pub const NS_TOAST: &str = "sextant-toast";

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

#[derive(Default)]
struct Shown {
    panel: bool,
    trades: bool,
    hud: bool,
    grid: bool,
    toast: bool,
}

pub struct Ui {
    pub panel: OverlayHandle<PanelState>,
    pub trades: OverlayHandle<TradesState>,
    pub hud: OverlayHandle<HudState>,
    pub grid: OverlayHandle<GridState>,
    pub toast: OverlayHandle<ToastState>,
    pub app: AppHandle<SettingsState>,
    shown: Shown,
    output: Option<String>,
}

impl Ui {
    pub fn new(
        panel: OverlayHandle<PanelState>,
        trades: OverlayHandle<TradesState>,
        hud: OverlayHandle<HudState>,
        grid: OverlayHandle<GridState>,
        toast: OverlayHandle<ToastState>,
        app: AppHandle<SettingsState>,
    ) -> Ui {
        Ui { panel, trades, hud, grid, toast, app, shown: Shown::default(), output: None }
    }

    pub fn update_panel(&self, f: impl FnOnce(&mut PanelState) + Send + 'static) {
        self.panel.update(move |s, _| f(s));
    }

    pub fn panel_shown(&self) -> bool {
        self.shown.panel
    }

    /// Shows the price panel at `placement`. `keys` also gives it the keyboard (market search).
    pub fn show_panel(&mut self, placement: OverlayPlacement, keys: bool) {
        self.panel.set_placement(Some(placement));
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
        self.trades.update(move |s, _| f(s));
    }

    pub fn set_trades_visible(&mut self, on: bool) {
        toggle(&self.trades, &mut self.shown.trades, on);
    }

    pub fn place_trades(&self, position: &str) {
        let (edge, align) = corner(position);
        self.trades.set_edge(edge);
        self.trades.set_align(align, 12.0);
    }

    pub fn update_hud(&self, f: impl FnOnce(&mut HudState) + Send + 'static) {
        self.hud.update(move |s, _| f(s));
    }

    pub fn set_hud_visible(&mut self, on: bool) {
        toggle(&self.hud, &mut self.shown.hud, on);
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

    pub fn hide_toast(&mut self) {
        toggle(&self.toast, &mut self.shown.toast, false);
    }

    /// Moves every overlay to the output the game is on. `None` leaves them where they are.
    pub fn target_output(&mut self, name: Option<&str>) {
        let Some(name) = name else { return };
        if self.output.as_deref() == Some(name) {
            return;
        }
        self.output = Some(name.to_owned());
        let name = name.to_owned();
        let (panel, trades, hud, grid, toast) = (self.panel.clone(), self.trades.clone(), self.hud.clone(), self.grid.clone(), self.toast.clone());
        // Display handles only exist on the UI thread.
        self.app.update_if(move |_, _| {
            if let Some(id) = rune::displays().into_iter().find(|d| d.name.as_deref() == Some(name.as_str())).and_then(|d| d.id) {
                panel.set_display(DisplayTarget::Id(id.clone()));
                trades.set_display(DisplayTarget::Id(id.clone()));
                hud.set_display(DisplayTarget::Id(id.clone()));
                grid.set_display(DisplayTarget::Id(id.clone()));
                toast.set_display(DisplayTarget::Id(id));
            }
            false
        });
    }

    pub fn open_url(&self, url: String) {
        self.app.update_if(move |_, tx| {
            if let Err(e) = tx.open_url(&url) {
                eprintln!("sextant: cannot open {url}: {e:?}");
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
}
