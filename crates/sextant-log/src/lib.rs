//! Reading and understanding the game's `Client.txt` log for Sextant.
//!
//! ```no_run
//! use sextant_log::{locate_logs, LogTailer, TailerOptions, TradeTracker, SessionTracker, CampaignProgress};
//!
//! let location = locate_logs().into_iter().next().expect("no Path of Exile install found");
//! let (_tailer, events) = LogTailer::spawn(&location.path, location.game, TailerOptions::default())?;
//! let mut trades = TradeTracker::new();
//! let mut session = SessionTracker::new(location.game);
//! let mut campaign = CampaignProgress::new(location.game);
//! for event in events {
//!     if let Some(change) = trades.feed(&event) {
//!         println!("trade update: {change:?}");
//!     }
//!     session.feed(&event);
//!     campaign.feed(&event);
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

pub mod campaign;
pub mod event;
pub mod locate;
pub mod session;
pub mod tailer;
pub mod tracker;
pub mod whisper;

pub use campaign::{CampaignAct, CampaignProgress, CampaignStep, CampaignTask, StepRef, route};
pub use event::{ChatChannel, ENGLISH, EventKind, LogEvent, LogLocale, LogTime, ServerKind, parse_line, parse_line_with};
pub use locate::{LocationSource, LogLocation, guess_game, locate_logs, locate_logs_in, locate_logs_with, parse_library_folders};
pub use session::{AreaKind, CurrentArea, MapRun, SessionSummary, SessionTracker, classify_area};
pub use sextant_core::game::Game;
pub use tailer::{LogTailer, StartAt, TailReader, TailerOptions};
pub use tracker::{CompletedTrade, TradeChange, TradeDirection, TradeRequest, TradeTracker, to_csv};
pub use whisper::{OfferKind, OfferPrice, TradeOffer, parse_trade_whisper};
