//! Which game a piece of data belongs to. Shared by every crate; keep this file dependency-free.

/// Path of Exile 1 or Path of Exile 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    Poe1,
    Poe2,
}

impl Game {
    pub const ALL: [Game; 2] = [Game::Poe1, Game::Poe2];

    /// Path segment of the official trade API: `https://www.pathofexile.com/api/{segment}/...`.
    pub fn trade_api_segment(self) -> &'static str {
        match self {
            Game::Poe1 => "trade",
            Game::Poe2 => "trade2",
        }
    }

    /// Path segment of the trade website: `https://www.pathofexile.com/{segment}/search/...`.
    pub fn trade_site_segment(self) -> &'static str {
        self.trade_api_segment()
    }

    pub fn label(self) -> &'static str {
        match self {
            Game::Poe1 => "Path of Exile",
            Game::Poe2 => "Path of Exile 2",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Game::Poe1 => "poe1",
            Game::Poe2 => "poe2",
        }
    }
}
