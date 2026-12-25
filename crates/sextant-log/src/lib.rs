//! Reading and understanding the game's `Client.txt` log for Sextant.
//!
//! ```no_run
//! use sextant_log::*;
//!
//! // The install being played: an override if configured, else the log written most recently.
//! let found = locate_logs();
//! let location = most_recent_log(&found).expect("no Path of Exile log found");
//! let game = location.game;
//!
//! let mut trades = TradeTracker::new();
//! let mut session = SessionTracker::new(game);
//! let mut levels = LevelTracker::new(game);
//! let mut guide = CampaignProgress::new(game);
//!
//! // Rebuild today's state from the end of the log, then follow it live.
//! let past = read_events(&location.path, game, StartAt::LastBytes(4 << 20))?;
//! session.replay(&past, ReplayScope::SinceLastLogin);
//! levels.replay(&past);
//! guide.replay(&past);
//!
//! let (tailer, messages) = LogTailer::spawn_with(&location.path, game, TailerOptions::default())?;
//! for message in messages {
//!     match message {
//!         TailMessage::Event(event) => {
//!             for change in trades.feed_all(&event) {
//!                 println!("trade update: {change:?}");
//!             }
//!             session.feed(&event);
//!             levels.feed(&event);
//!             guide.feed(&event);
//!         }
//!         TailMessage::Error(error) => eprintln!("cannot read {}: {error}", tailer.path().display()),
//!         // `Backlog`: events up to the next `CaughtUp` are an old log's that turned up late.
//!         TailMessage::Rotated | TailMessage::Backlog | TailMessage::CaughtUp => {}
//!     }
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

pub mod area;
pub mod campaign;
pub mod character;
pub mod event;
pub mod locate;
pub mod progress;
pub mod session;
pub mod tailer;
pub mod tracker;
pub mod whisper;

pub use campaign::{
    Bandit, CLASSES, CampaignAct, CampaignProgress, CampaignStep, CampaignTask, Gem, GemAttribute, GuideState, GuideStore, Quest, Reward, RewardOffer, RouteOptions, StepRef,
    area_recipes, class_bit, class_start_gems, gem, gems, kill_waypoints, layout_images, quest, quests, route, steps_for,
};
pub use event::{
    ChatChannel, ENGLISH, EventKind, FRENCH, GERMAN, KOREAN, LOCALES, LogEvent, LogLocale, LogTime, PORTUGUESE, RUSSIAN, SPANISH, ServerKind, THAI, line_time, locale, parse_line,
    parse_line_with,
};
pub use locate::{
    CLIENT_LOG, EpicInstall, KAKAO_CLIENT_LOG, LocationSource, LogLocation, WindowsHints, guess_game, locate_logs, locate_logs_in, locate_logs_windows, locate_logs_with,
    most_recent_log, parse_app_manifest_installdir, parse_epic_manifest, parse_library_folders, pick_log, steam_app_id, windows_hints,
};
pub use progress::{
    BestAreas, CharacterInfo, Countdown, LevelRecord, LevelTracker, ManualClock, MonotonicClock, Split, Splits, Stopwatch, TimeSource, TrackedArea,
    best_areas, effective_monster_level, format_duration, high_level_multiplier, level_difference_multiplier, level_excess, safe_zone, xp_multiplier,
    xp_note,
};
pub use area::{AreaInfo, AreaKind, AreaTracker, AreaUpdate, AreaVisit, all_areas, area_info, area_name, classify_area, is_campaign_area, normalize_area_id};
pub use character::{CharacterIdentity, KnownCharacter};
pub use session::{CurrentArea, DEFAULT_IDLE_GAP_SECS, DEFAULT_STALE_SECS, MapRun, ReplayScope, SessionLevel, SessionSummary, SessionTracker};
pub use sextant_core::game::Game;
pub use tailer::{LogTailer, StartAt, TailMessage, TailReader, TailStatus, TailerOptions, read_events};
pub use tracker::{AwayState, CompletedTrade, TradeChange, TradeDirection, TradeMessage, TradeRequest, TradeTracker, to_csv};
pub use whisper::{OfferKind, OfferPrice, TradeOffer, parse_trade_whisper};
