//! Decoded item and currency icons, shared by every view. The engine downloads PNGs (through
//! the disk cache) and registers them here; views look them up by key while building.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use rune::{El, Pixels, el};

static ICONS: OnceLock<RwLock<HashMap<String, Pixels>>> = OnceLock::new();
static POE2: AtomicBool = AtomicBool::new(false);

fn registry() -> &'static RwLock<HashMap<String, Pixels>> {
    ICONS.get_or_init(Default::default)
}

/// Which game's currency art `currency()` returns: both games have a "chaos", drawn differently.
pub fn set_game(poe2: bool) {
    POE2.store(poe2, Ordering::Relaxed);
}

/// The registry key of a currency icon.
pub fn currency_key(poe2: bool, id: &str) -> String {
    format!("{}:{}", if poe2 { "poe2" } else { "poe1" }, normalize(id))
}

/// Whispers and listings name currencies loosely ("Chaos Orb", "chaos", "div").
fn normalize(id: &str) -> String {
    let id = id.trim().to_lowercase();
    match id.as_str() {
        "chaos orb" => "chaos".into(),
        "divine orb" | "div" => "divine".into(),
        "exalted orb" | "ex" | "exa" => "exalted".into(),
        "mirror of kalandra" => "mirror".into(),
        "orb of alchemy" => "alch".into(),
        "vaal orb" => "vaal".into(),
        "regal orb" => "regal".into(),
        "orb of fusing" => "fusing".into(),
        "orb of chance" => "chance".into(),
        "orb of annulment" => "annul".into(),
        _ => id,
    }
}

pub fn has(key: &str) -> bool {
    registry().read().map(|m| m.contains_key(key)).unwrap_or(false)
}

/// Decodes and registers a PNG. Returns false when the bytes are not a usable image.
pub fn put(key: &str, png: &[u8]) -> bool {
    let Some((w, h, rgba)) = rune::image::png_rgba_bytes(png) else { return false };
    if w == 0 || h == 0 || w > 512 || h > 512 {
        return false;
    }
    if let Ok(mut m) = registry().write() {
        m.insert(key.to_owned(), Pixels::from_rgba(w, h, rgba));
    }
    true
}

/// The icon registered under `key`, drawn in a `size`-point square.
pub fn icon(key: &str, size: f32) -> Option<El> {
    if key.is_empty() {
        return None;
    }
    let pixels = registry().read().ok()?.get(key).cloned()?;
    Some(el().size(size, size).pixels_fit(&pixels, rune::SurfaceFit::Fit))
}

/// The active game's icon for a currency id.
pub fn currency(id: &str, size: f32) -> Option<El> {
    icon(&currency_key(POE2.load(Ordering::Relaxed), id), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn currency_names_are_normalised() {
        assert_eq!(currency_key(false, "Chaos Orb"), "poe1:chaos");
        assert_eq!(currency_key(true, " divine "), "poe2:divine");
        assert_eq!(currency_key(false, "some-new-thing"), "poe1:some-new-thing");
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(!put("x", b"not a png"));
        assert!(!has("x"));
        assert!(icon("", 16.0).is_none());
    }
}
