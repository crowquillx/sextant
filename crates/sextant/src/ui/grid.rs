//! Stash highlight: a click-through frame over the stash cell a trade request points at.

use rune::{Color, Cx, El, col, el, text};

use super::model::GridView;
use super::theme;

pub struct GridState {
    pub view: GridView,
    pub color: Color,
    /// The player's correction of the measured grid: shift right and down in pixels of a
    /// 1080-pixel-high game window, and size in percent.
    pub calibration: [f32; 3],
}

impl Default for GridState {
    fn default() -> Self {
        GridState { view: GridView::default(), color: rune::color::hex("#ffb347").unwrap_or(Color::WHITE), calibration: [0.0, 0.0, 100.0] }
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

/// The grid as drawn on the output, after the player's calibration: left, top, side.
pub fn placed(game: [f32; 4], grid: [f32; 4], calibration: [f32; 3]) -> [f32; 3] {
    let [dx, dy, percent] = calibration;
    let k = game[3] / 1080.0;
    let percent = if percent.is_finite() && percent > 0.0 { percent } else { 100.0 };
    [game[0] + grid[0] + dx * k, game[1] + grid[1] + dy * k, grid[2] * percent / 100.0]
}

/// The frame around the highlighted item: x, y, width, height on the output. A special tab's
/// slot (fractions of the grid's side) takes the place of a cell; `None` when the place is
/// not known.
pub fn frame(v: &GridView, [ox, oy, side]: [f32; 3]) -> Option<[f32; 4]> {
    if let Some([x, y, w, h]) = v.slot {
        return Some([ox + x * side, oy + y * side, w * side, h * side]);
    }
    let cell = side / v.cells.max(1) as f32;
    v.cell.map(|[col_, row_, w, h]| [ox + col_.saturating_sub(1) as f32 * cell, oy + row_.saturating_sub(1) as f32 * cell, w.max(1) as f32 * cell, h.max(1) as f32 * cell])
}

pub fn view(s: &GridState, cx: &mut Cx<GridState>) -> El {
    theme::apply_motion(cx);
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
    let at = placed(game, grid, s.calibration);
    let [ox, oy, side] = at;
    let cell = side / v.cells as f32;
    // A special tab has slots, not a grid, and without a cell there is nothing the lines would
    // help to find; lines there would only mislead.
    if v.show_grid && v.slot.is_none() && v.cell.is_some() {
        let line = s.color.alpha(0.18);
        for i in 0..=v.cells {
            let t = i as f32 * cell;
            root = root.child(el().w(1.0).h(side).fill(line).pin(Some(ox + t), Some(oy), None, None));
            root = root.child(el().w(side).h(1.0).fill(line).pin(Some(ox), Some(oy + t), None, None));
        }
    }
    for (i, m) in v.marks.iter().enumerate() {
        let Some([x, y, w, h]) = frame(&GridView { cells: v.cells, cell: m.cell, slot: m.slot, ..GridView::default() }, at) else { continue };
        let border = if m.strong { s.color } else { s.color.alpha(0.45) };
        let mut mark = col().key(format!("stash-mark-{i}")).size(w, h).justify_end().items_center().radius(2.0).border(if m.strong { 2.0 } else { 1.0 }, border);
        // In a quad tab the cells are too small for every number; the frames still show.
        if m.strong || w >= 34.0 {
            mark = mark.child(el().px(2.0).h(13.0).center().radius(2.0).fill(Color::BLACK.alpha(0.78)).child(text(m.text.clone()).font(theme::MARK).color(if m.strong { s.color } else { theme::pal().text })));
        }
        root = root.child(mark.pin(Some(x), Some(y), None, None));
    }
    let found = frame(v, at);
    if let Some([x, y, w, h]) = found {
        root = root.child(
            el().key("stash-cell").size(w + 6.0, h + 6.0).radius(theme::R).border(3.0, s.color).fill(s.color.alpha(0.14))
                .shadow(0.0, 14.0, s.color.alpha(0.55))
                .pin(Some(x - 3.0), Some(y - 3.0), None, None),
        );
    }
    // The label is shown even when the place is not known: the tab's name and the item still help.
    let mut label = v.label.clone();
    if !v.note.is_empty() {
        label = if label.is_empty() { v.note.clone() } else { format!("{label} · {}", v.note) };
    }
    if !label.is_empty() && (found.is_some() || !v.note.is_empty() || !v.marks.is_empty()) {
        root = root.child(
            col().pin(Some(ox), Some((oy - 30.0).max(0.0)), None, None).child(
                el().key("stash-label").px(8.0).h(24.0).center().radius(theme::R).fill(theme::pal().bg).border(1.0, s.color.alpha(0.6))
                    .child(text(label).font(theme::SMALL_STRONG).color(s.color)),
            ),
        );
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

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 0.01)
    }

    #[test]
    fn frames_follow_the_tab_type_item_size_and_slot() {
        let game = [100.0, 50.0, 1920.0, 1080.0];
        let grid = stash_rect(1920.0, 1080.0, false);
        let at = placed(game, grid, [0.0, 0.0, 100.0]);
        assert!((at[0] - 117.0).abs() < 0.01 && (at[1] - 212.0).abs() < 0.01 && (at[2] - 632.0).abs() < 0.01, "{at:?}");
        // A 2×3 item at column 3, row 5 of an ordinary tab.
        let normal = GridView { cells: 12, cell: Some([3, 5, 2, 3]), ..GridView::default() };
        let c = 632.0 / 12.0;
        assert!(close(frame(&normal, at).unwrap(), [117.0 + 2.0 * c, 212.0 + 4.0 * c, 2.0 * c, 3.0 * c]));
        // The same position in a quad tab is half the size and nearer the corner.
        let quad = GridView { cells: 24, ..normal.clone() };
        assert!(close(frame(&quad, at).unwrap(), [117.0 + c, 212.0 + 2.0 * c, c, 1.5 * c]));
        // A currency tab's slot is placed by the layout, whatever the cell says.
        let slot = GridView { cells: 12, cell: Some([4, 1, 1, 1]), slot: Some([0.5, 0.25, 0.1, 0.1]), ..GridView::default() };
        assert!(close(frame(&slot, at).unwrap(), [117.0 + 316.0, 212.0 + 158.0, 63.2, 63.2]));
        // No position, no frame.
        assert_eq!(frame(&GridView { cells: 12, ..GridView::default() }, at), None);
    }

    #[test]
    fn calibration_shifts_and_resizes_with_the_window() {
        let grid = stash_rect(3840.0, 2160.0, false);
        // 4 px right and 2 px up at 1080p are 8 and 4 at 2160p; 110% widens the grid.
        let at = placed([0.0, 0.0, 3840.0, 2160.0], grid, [4.0, -2.0, 110.0]);
        assert!((at[0] - (34.0 + 8.0)).abs() < 0.01 && (at[1] - (324.0 - 4.0)).abs() < 0.01 && (at[2] - 1264.0 * 1.1).abs() < 0.01, "{at:?}");
        // Nonsense in the file never moves the frame off the screen.
        assert!((placed([0.0, 0.0, 1920.0, 1080.0], stash_rect(1920.0, 1080.0, false), [0.0, 0.0, f32::NAN])[2] - 632.0).abs() < 0.01);
    }
}
