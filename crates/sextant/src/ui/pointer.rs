//! Whether the pointer is over one of Sextant's overlays.
//!
//! The input devices report every press wherever it lands (see `sextant_platform::clicks`), so
//! a press on the panel itself would close it. Each overlay that takes clicks says when the
//! pointer enters and leaves it, and a press made meanwhile is not one away from the panel.
//! The compositor sends the pointer's enter before any press it makes there, so the flag is
//! set by the time the press is read.

use std::sync::atomic::{AtomicU8, Ordering};

use rune::El;

/// The overlays that take clicks; the grid and the toast let them through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Surface {
    Panel = 1,
    Trades = 2,
    Hud = 4,
    Tree = 8,
}

/// One bit per [`Surface`] the pointer is over.
static OVER: AtomicU8 = AtomicU8::new(0);

/// `root`, telling [`over_any`] while the pointer is over it.
pub fn track(surface: Surface, root: El) -> El {
    root.on_hover_change_any(move |inside, _| set(surface, inside))
}

fn set(surface: Surface, inside: bool) {
    if inside {
        OVER.fetch_or(surface as u8, Ordering::Relaxed);
    } else {
        OVER.fetch_and(!(surface as u8), Ordering::Relaxed);
    }
}

/// Forgets that the pointer was over `surface`: it is hidden, and a surface destroyed under
/// the pointer is not told that the pointer left.
pub fn forget(surface: Surface) {
    set(surface, false);
}

/// Whether the pointer is over any of Sextant's overlays now.
pub fn over_any() -> bool {
    OVER.load(Ordering::Relaxed) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_surface_is_tracked_on_its_own() {
        // The flag is global: this is the only test that touches it.
        set(Surface::Panel, true);
        set(Surface::Trades, true);
        assert!(over_any());
        set(Surface::Panel, false);
        assert!(over_any(), "still over the trade cards");
        forget(Surface::Trades);
        assert!(!over_any());
        set(Surface::Tree, false);
        assert!(!over_any(), "leaving what was never entered changes nothing");
    }
}
