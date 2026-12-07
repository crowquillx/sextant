//! Stash highlight: a click-through frame over the stash cell a trade request points at.

use rune::{Color, Cx, El, col, el, text};

use super::model::GridView;
use super::theme;

pub struct GridState {
    pub view: GridView,
    pub color: Color,
}

impl Default for GridState {
    fn default() -> Self {
        GridState { view: GridView::default(), color: rune::color::hex("#ffb347").unwrap_or(Color::WHITE) }
    }
}

/// Where the stash grid sits inside a game window of the given size, as (x, y, side).
///
/// Both games lay the stash panel out relative to the window height: the 12×12 grid is a square
/// whose side is a fixed fraction of the height, anchored to the left edge.
pub fn stash_rect(game_w: f32, game_h: f32, poe2: bool) -> [f32; 4] {
    let _ = game_w;
    // Measured at 1920×1080: PoE1 grid starts at (17, 162) and is 632 px wide; PoE2 at (15, 118), 634 px.
    let (x, y, side) = if poe2 { (15.0 / 1080.0, 118.0 / 1080.0, 634.0 / 1080.0) } else { (17.0 / 1080.0, 162.0 / 1080.0, 632.0 / 1080.0) };
    [x * game_h, y * game_h, side * game_h, side * game_h]
}

pub fn view(s: &GridState, cx: &mut Cx<GridState>) -> El {
    let v = &s.view;
    let mut root = el().w_full().h_full();
    if v.cells == 0 {
        return root;
    }
    // Without window geometry from the compositor, the game is taken to fill this output.
    let (game, grid) = if v.game[2] <= 0.0 {
        let (w, h) = cx.window_size();
        ([0.0, 0.0, w, h], stash_rect(w, h, v.poe2))
    } else {
        (v.game, v.grid)
    };
    let [gx, gy, gw, gh] = grid;
    let (ox, oy) = (game[0] + gx, game[1] + gy);
    let cell = gw / v.cells as f32;
    if v.show_grid {
        let line = s.color.alpha(0.18);
        for i in 0..=v.cells {
            let t = i as f32 * cell;
            root = root.child(el().w(1.0).h(gh).fill(line).pin(Some(ox + t), Some(oy), None, None));
            root = root.child(el().w(gw).h(1.0).fill(line).pin(Some(ox), Some(oy + t), None, None));
        }
    }
    if let Some([col_, row_, w, h]) = v.cell {
        let x = ox + (col_.saturating_sub(1)) as f32 * cell;
        let y = oy + (row_.saturating_sub(1)) as f32 * cell;
        let (w, h) = (w.max(1) as f32 * cell, h.max(1) as f32 * cell);
        root = root.child(
            el().key("stash-cell").size(w + 6.0, h + 6.0).radius(5.0).border(3.0, s.color).fill(s.color.alpha(0.14))
                .shadow(0.0, 14.0, s.color.alpha(0.55))
                .pin(Some(x - 3.0), Some(y - 3.0), None, None),
        );
        if !v.label.is_empty() {
            root = root.child(
                col().pin(Some(ox), Some((oy - 30.0).max(0.0)), None, None).child(
                    el().px(8.0).h(24.0).center().radius(6.0).fill(theme::pal().bg).border(1.0, s.color.alpha(0.6))
                        .child(text(v.label.clone()).font(theme::SMALL_STRONG).color(s.color)),
                ),
            );
        }
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stash_rect_scales_with_height() {
        let a = stash_rect(1920.0, 1080.0, false);
        let b = stash_rect(3840.0, 2160.0, false);
        assert!((b[2] - a[2] * 2.0).abs() < 0.01);
        assert!((a[0] - 17.0).abs() < 0.01 && (a[1] - 162.0).abs() < 0.01 && (a[2] - 632.0).abs() < 0.01);
    }
}
