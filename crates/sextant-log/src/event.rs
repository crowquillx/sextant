//! Parsing of single `Client.txt` lines into [`LogEvent`]s.
//!
//! Line shape (both games):
//! `2024/12/07 12:34:56 123456789 cff945b9 [INFO Client 1234] <payload>`

use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::fmt;

/// Wall-clock timestamp of a log line (local time of the machine running the game).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LogTime {
    /// Year.
    pub year: u16,
    /// Month 1–12.
    pub month: u8,
    /// Day 1–31.
    pub day: u8,
    /// Hour 0–23.
    pub hour: u8,
    /// Minute.
    pub minute: u8,
    /// Second.
    pub second: u8,
}

impl LogTime {
    /// Builds a timestamp.
    pub fn new(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Self {
        Self { year, month, day, hour, minute, second }
    }

    /// Parses `YYYY/MM/DD HH:MM:SS`.
    pub fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() < 19 || b[4] != b'/' || b[7] != b'/' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
            return None;
        }
        let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<u16>().ok();
        let t = Self {
            year: n(0..4)?,
            month: n(5..7)? as u8,
            day: n(8..10)? as u8,
            hour: n(11..13)? as u8,
            minute: n(14..16)? as u8,
            second: n(17..19)? as u8,
        };
        ((1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.hour < 24 && t.minute < 60 && t.second < 61).then_some(t)
    }

    /// Seconds since 1970-01-01 treating the timestamp as UTC. Only differences
    /// between two values are meaningful.
    pub fn unix_secs(&self) -> i64 {
        // Days-from-civil (proleptic Gregorian).
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = (i64::from(self.month) + 9) % 12;
        let doy = (153 * mp + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 86_400 + i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second)
    }

    /// Seconds elapsed from `earlier` to `self` (negative if `earlier` is later).
    pub fn secs_since(&self, earlier: LogTime) -> i64 {
        self.unix_secs() - earlier.unix_secs()
    }
}

impl fmt::Display for LogTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}/{:02}/{:02} {:02}:{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }
}

/// Chat channel of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatChannel {
    /// `#` global chat.
    Global,
    /// `$` trade chat.
    Trade,
    /// `%` party chat.
    Party,
    /// `&` guild chat.
    Guild,
    /// Local (area) chat, no prefix.
    Local,
}

/// Which server a connection line refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerKind {
    /// Login server (game start / character select).
    Login,
    /// Instance (zone) server.
    Instance,
}

/// What a log line means.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    /// `@From <Guild> Name: text`
    WhisperFrom {
        /// Sender character.
        player: String,
        /// Sender's guild tag.
        guild: Option<String>,
        /// Message text.
        text: String,
    },
    /// `@To Name: text`
    WhisperTo {
        /// Recipient character.
        player: String,
        /// Message text.
        text: String,
    },
    /// A public chat message.
    Chat {
        /// Channel.
        channel: ChatChannel,
        /// Sender character.
        player: String,
        /// Sender's guild tag.
        guild: Option<String>,
        /// Message text.
        text: String,
    },
    /// `: You have entered The Coast.`
    AreaEntered {
        /// Display name of the area.
        area: String,
    },
    /// `Generating level 68 area "MapWorldsBeach" with seed 123` (logged just before the area is entered).
    AreaGenerated {
        /// Monster level.
        level: u32,
        /// Internal area id.
        area_id: String,
        /// Instance seed (1 for towns/hideouts).
        seed: u64,
    },
    /// `: Name has joined the area.`
    PlayerJoined {
        /// Character name.
        player: String,
    },
    /// `: Name has left the area.`
    PlayerLeft {
        /// Character name.
        player: String,
    },
    /// `: Trade accepted.`
    TradeAccepted,
    /// `: Trade cancelled.`
    TradeCancelled,
    /// `: Name (Witch) is now level 12`
    LevelUp {
        /// Character name.
        character: String,
        /// Class or ascendancy.
        class: String,
        /// New level.
        level: u32,
    },
    /// `: Name has been slain.`
    Death {
        /// Character name.
        character: String,
    },
    /// `: AFK mode is now ON. Autoreply "…"` / `OFF.`
    AfkMode {
        /// New state.
        on: bool,
        /// Autoreply text when turned on.
        autoreply: Option<String>,
    },
    /// `: DND mode is now ON. Autoreply "…"` / `OFF.`
    DndMode {
        /// New state.
        on: bool,
        /// Autoreply text when turned on.
        autoreply: Option<String>,
    },
    /// `Connecting to instance server at 1.2.3.4:6112` or a login-server connection.
    Connecting {
        /// Server kind.
        server: ServerKind,
        /// Host/address as logged.
        address: String,
    },
}

/// A parsed log line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEvent {
    /// When the line was written.
    pub time: LogTime,
    /// Which game's log it came from.
    pub game: Game,
    /// What happened.
    pub kind: EventKind,
}

/// The client-language dependent strings the parser looks for. Add another
/// constant of this type to support a non-English client.
#[derive(Clone, Copy, Debug)]
pub struct LogLocale {
    /// Prefix of a received whisper, including the trailing space.
    pub whisper_from: &'static str,
    /// Prefix of a sent whisper, including the trailing space.
    pub whisper_to: &'static str,
    /// Text before and after the area name.
    pub entered: (&'static str, &'static str),
    /// Suffix after the player name.
    pub joined: &'static str,
    /// Suffix after the player name.
    pub left: &'static str,
    /// Whole message.
    pub trade_accepted: &'static str,
    /// Whole message.
    pub trade_cancelled: &'static str,
    /// Text between `Name (Class)` and the level number.
    pub level_up: &'static str,
    /// Suffix after the character name.
    pub slain: &'static str,
    /// Prefix of the AFK-on message.
    pub afk_on: &'static str,
    /// Prefix of the AFK-off message.
    pub afk_off: &'static str,
    /// Prefix of the DND-on message.
    pub dnd_on: &'static str,
    /// Prefix of the DND-off message.
    pub dnd_off: &'static str,
}

/// English client strings.
pub const ENGLISH: LogLocale = LogLocale {
    whisper_from: "@From ",
    whisper_to: "@To ",
    entered: ("You have entered ", "."),
    joined: " has joined the area.",
    left: " has left the area.",
    trade_accepted: "Trade accepted.",
    trade_cancelled: "Trade cancelled.",
    level_up: " is now level ",
    slain: " has been slain.",
    afk_on: "AFK mode is now ON.",
    afk_off: "AFK mode is now OFF.",
    dnd_on: "DND mode is now ON.",
    dnd_off: "DND mode is now OFF.",
};

/// Parses one line of an English client's log. Returns `None` for lines that carry
/// no event of interest (the vast majority).
pub fn parse_line(line: &str, game: Game) -> Option<LogEvent> {
    parse_line_with(line, game, &ENGLISH)
}

/// Parses one line using the given locale table.
pub fn parse_line_with(line: &str, game: Game, locale: &LogLocale) -> Option<LogEvent> {
    let line = line.trim_end_matches(['\r', '\n']);
    let time = LogTime::parse(line)?;
    let open = line[19..].find('[')? + 19;
    let close = line[open..].find("] ")? + open;
    let payload = &line[close + 2..];
    let kind = parse_payload(payload, locale)?;
    Some(LogEvent { time, game, kind })
}

fn split_guild(s: &str) -> (Option<String>, &str) {
    if let Some(rest) = s.strip_prefix('<')
        && let Some(end) = rest.find("> ")
    {
        return (Some(rest[..end].to_string()), &rest[end + 2..]);
    }
    (None, s)
}

/// Splits `<Guild> Name: text` into its parts.
fn split_speaker(s: &str) -> Option<(Option<String>, &str, &str)> {
    let (guild, rest) = split_guild(s);
    let colon = rest.find(": ")?;
    let name = &rest[..colon];
    is_character_name(name).then_some((guild, name, &rest[colon + 2..]))
}

fn is_character_name(name: &str) -> bool {
    let len = name.chars().count();
    (1..=32).contains(&len) && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn autoreply(rest: &str) -> Option<String> {
    let start = rest.find('"')? + 1;
    let end = rest.rfind('"')?;
    (end >= start).then(|| rest[start..end].to_string())
}

fn parse_system(msg: &str, l: &LogLocale) -> Option<EventKind> {
    if let Some(rest) = msg.strip_prefix(l.entered.0) {
        let area = rest.strip_suffix(l.entered.1).unwrap_or(rest);
        return Some(EventKind::AreaEntered { area: area.to_string() });
    }
    if msg == l.trade_accepted {
        return Some(EventKind::TradeAccepted);
    }
    if msg == l.trade_cancelled {
        return Some(EventKind::TradeCancelled);
    }
    if let Some(rest) = msg.strip_prefix(l.afk_on) {
        return Some(EventKind::AfkMode { on: true, autoreply: autoreply(rest) });
    }
    if msg.starts_with(l.afk_off) {
        return Some(EventKind::AfkMode { on: false, autoreply: None });
    }
    if let Some(rest) = msg.strip_prefix(l.dnd_on) {
        return Some(EventKind::DndMode { on: true, autoreply: autoreply(rest) });
    }
    if msg.starts_with(l.dnd_off) {
        return Some(EventKind::DndMode { on: false, autoreply: None });
    }
    if let Some(player) = msg.strip_suffix(l.joined) {
        return is_character_name(player).then(|| EventKind::PlayerJoined { player: player.to_string() });
    }
    if let Some(player) = msg.strip_suffix(l.left) {
        return is_character_name(player).then(|| EventKind::PlayerLeft { player: player.to_string() });
    }
    if let Some(character) = msg.strip_suffix(l.slain) {
        return is_character_name(character).then(|| EventKind::Death { character: character.to_string() });
    }
    if let Some(pos) = msg.find(l.level_up) {
        let who = &msg[..pos];
        let level: u32 = msg[pos + l.level_up.len()..].trim_end_matches('.').trim().parse().ok()?;
        let open = who.rfind(" (")?;
        let class = who[open + 2..].strip_suffix(')')?;
        let character = &who[..open];
        return is_character_name(character).then(|| EventKind::LevelUp {
            character: character.to_string(),
            class: class.to_string(),
            level,
        });
    }
    None
}

fn parse_payload(payload: &str, l: &LogLocale) -> Option<EventKind> {
    if let Some(msg) = payload.strip_prefix(": ") {
        return parse_system(msg, l);
    }
    if let Some(rest) = payload.strip_prefix("Generating level ") {
        // Generating level 68 area "MapWorldsBeach" with seed 123
        let (level, rest) = rest.split_once(' ')?;
        let rest = rest.strip_prefix("area \"")?;
        let (area_id, rest) = rest.split_once('"')?;
        let seed = rest.trim().strip_prefix("with seed ")?.trim().parse().ok()?;
        return Some(EventKind::AreaGenerated { level: level.parse().ok()?, area_id: area_id.to_string(), seed });
    }
    if let Some(addr) = payload.strip_prefix("Connecting to instance server at ") {
        return Some(EventKind::Connecting { server: ServerKind::Instance, address: addr.trim().to_string() });
    }
    if let Some(rest) = payload.strip_prefix("Async connecting to ").or_else(|| payload.strip_prefix("Connecting to "))
        && rest.contains("login")
    {
        let address = rest.split_whitespace().next().unwrap_or(rest).trim_end_matches('.');
        return Some(EventKind::Connecting { server: ServerKind::Login, address: address.to_string() });
    }
    if let Some(rest) = payload.strip_prefix(l.whisper_from) {
        let (guild, player, text) = split_speaker(rest)?;
        return Some(EventKind::WhisperFrom { player: player.to_string(), guild, text: text.to_string() });
    }
    if let Some(rest) = payload.strip_prefix(l.whisper_to) {
        let (_, player, text) = split_speaker(rest)?;
        return Some(EventKind::WhisperTo { player: player.to_string(), text: text.to_string() });
    }
    let (channel, rest) = match payload.as_bytes().first()? {
        b'#' => (ChatChannel::Global, &payload[1..]),
        b'$' => (ChatChannel::Trade, &payload[1..]),
        b'%' => (ChatChannel::Party, &payload[1..]),
        b'&' => (ChatChannel::Guild, &payload[1..]),
        _ => (ChatChannel::Local, payload),
    };
    let (guild, player, text) = split_speaker(rest)?;
    // Local chat has no marker, so be strict: engine lines such as `Tile hash: 1`
    // contain spaces before the colon and are rejected by `split_speaker`; single-word
    // diagnostics are filtered by requiring a plausible character name.
    if channel == ChatChannel::Local && guild.is_none() && (player.chars().count() < 3 || player.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(EventKind::Chat { channel, player: player.to_string(), guild, text: text.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(payload: &str) -> Option<EventKind> {
        parse_line(&format!("2024/12/07 12:34:56 123456789 cff945b9 [INFO Client 1234] {payload}"), Game::Poe1).map(|e| e.kind)
    }

    #[test]
    fn parses_timestamp_and_game() {
        let e = parse_line("2026/03/01 00:00:05 51234 cff945b9 [INFO Client 31337] : You have entered The Coast.\r", Game::Poe2).unwrap();
        assert_eq!(e.time, LogTime::new(2026, 3, 1, 0, 0, 5));
        assert_eq!(e.game, Game::Poe2);
        assert_eq!(e.kind, EventKind::AreaEntered { area: "The Coast".into() });
        assert_eq!(e.time.to_string(), "2026/03/01 00:00:05");
    }

    #[test]
    fn time_arithmetic_crosses_midnight_and_leap_days() {
        let a = LogTime::new(2024, 2, 28, 23, 59, 50);
        let b = LogTime::new(2024, 3, 1, 0, 0, 10);
        assert_eq!(b.secs_since(a), 86_400 + 20);
        assert_eq!(LogTime::new(1970, 1, 1, 0, 0, 0).unix_secs(), 0);
        assert_eq!(LogTime::new(2024, 12, 7, 12, 34, 56).unix_secs(), 1_733_574_896);
        assert!(a < b);
        assert!(LogTime::parse("2024/13/07 12:34:56").is_none());
        assert!(LogTime::parse("garbage").is_none());
    }

    #[test]
    fn whispers() {
        assert_eq!(
            p("@From <ÆON> Buyer_One: Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard"),
            Some(EventKind::WhisperFrom {
                player: "Buyer_One".into(),
                guild: Some("ÆON".into()),
                text: "Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard".into()
            })
        );
        assert_eq!(
            p("@From ПШОД_подпишись: hello: there"),
            Some(EventKind::WhisperFrom { player: "ПШОД_подпишись".into(), guild: None, text: "hello: there".into() })
        );
        assert_eq!(p("@To SellerGuy: ty"), Some(EventKind::WhisperTo { player: "SellerGuy".into(), text: "ty".into() }));
    }

    #[test]
    fn chat_channels() {
        let chat = |channel, guild: Option<&str>| EventKind::Chat { channel, player: "Name".into(), guild: guild.map(str::to_string), text: "wts stuff: cheap".into() };
        assert_eq!(p("#Name: wts stuff: cheap"), Some(chat(ChatChannel::Global, None)));
        assert_eq!(p("$<TAG> Name: wts stuff: cheap"), Some(chat(ChatChannel::Trade, Some("TAG"))));
        assert_eq!(p("%Name: wts stuff: cheap"), Some(chat(ChatChannel::Party, None)));
        assert_eq!(p("&Name: wts stuff: cheap"), Some(chat(ChatChannel::Guild, None)));
        assert_eq!(p("Name: wts stuff: cheap"), Some(chat(ChatChannel::Local, None)));
        assert_eq!(p("<TAG> Name: wts stuff: cheap"), Some(chat(ChatChannel::Local, Some("TAG"))));
    }

    #[test]
    fn engine_noise_is_ignored() {
        for noise in [
            "Tile hash: 1234567",
            "Doodad hash: 99",
            "[SHADER] Delay: OFF",
            "[SCENE] Set Source [Clearfell]",
            "Send patching protocol version 6",
            "Got Instance Details from login server",
            "Connect time to instance server was 16ms",
            ": 3 Items identified",
            ": Hillock, the Blacksmith has been slain.",
            "",
        ] {
            assert_eq!(p(noise), None, "{noise}");
        }
        assert!(parse_line("not a log line", Game::Poe1).is_none());
        assert!(parse_line("2024/12/07 12:34:56 no bracket here", Game::Poe1).is_none());
    }

    #[test]
    fn areas() {
        assert_eq!(p(": You have entered Lioneye's Watch."), Some(EventKind::AreaEntered { area: "Lioneye's Watch".into() }));
        let e = parse_line(
            "2024/12/07 12:34:50 123456000 1186a0e0 [DEBUG Client 1234] Generating level 68 area \"MapWorldsBeach\" with seed 3141592653",
            Game::Poe1,
        )
        .unwrap();
        assert_eq!(e.kind, EventKind::AreaGenerated { level: 68, area_id: "MapWorldsBeach".into(), seed: 3_141_592_653 });
        assert_eq!(p("Generating level 1 area \"G1_town\" with seed 1"), Some(EventKind::AreaGenerated { level: 1, area_id: "G1_town".into(), seed: 1 }));
    }

    #[test]
    fn players_trades_levels_deaths() {
        assert_eq!(p(": Buyer_One has joined the area."), Some(EventKind::PlayerJoined { player: "Buyer_One".into() }));
        assert_eq!(p(": Buyer_One has left the area."), Some(EventKind::PlayerLeft { player: "Buyer_One".into() }));
        assert_eq!(p(": Trade accepted."), Some(EventKind::TradeAccepted));
        assert_eq!(p(": Trade cancelled."), Some(EventKind::TradeCancelled));
        assert_eq!(
            p(": MyWitch (Witch) is now level 12"),
            Some(EventKind::LevelUp { character: "MyWitch".into(), class: "Witch".into(), level: 12 })
        );
        assert_eq!(
            p(": Stormy (Blood Mage) is now level 90"),
            Some(EventKind::LevelUp { character: "Stormy".into(), class: "Blood Mage".into(), level: 90 })
        );
        assert_eq!(p(": MyWitch has been slain."), Some(EventKind::Death { character: "MyWitch".into() }));
    }

    #[test]
    fn afk_dnd_and_connections() {
        assert_eq!(
            p(": AFK mode is now ON. Autoreply \"This player is AFK.\""),
            Some(EventKind::AfkMode { on: true, autoreply: Some("This player is AFK.".into()) })
        );
        assert_eq!(p(": AFK mode is now OFF."), Some(EventKind::AfkMode { on: false, autoreply: None }));
        assert_eq!(
            p(": DND mode is now ON. Autoreply \"This player has DND mode enabled.\""),
            Some(EventKind::DndMode { on: true, autoreply: Some("This player has DND mode enabled.".into()) })
        );
        assert_eq!(p(": DND mode is now OFF."), Some(EventKind::DndMode { on: false, autoreply: None }));
        assert_eq!(
            p("Connecting to instance server at 169.63.67.235:6112"),
            Some(EventKind::Connecting { server: ServerKind::Instance, address: "169.63.67.235:6112".into() })
        );
        assert_eq!(
            p("Async connecting to fra.login.pathofexile.com:20481"),
            Some(EventKind::Connecting { server: ServerKind::Login, address: "fra.login.pathofexile.com:20481".into() })
        );
    }
}
