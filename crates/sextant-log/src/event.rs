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
    /// `Connecting to instance server at 1.2.3.4:6112`, or a login-server connection
    /// (`Async connecting to fra.login.pathofexile.com:20481`,
    /// `Connected to fra01.login.pathofexile.com in 16ms.`).
    Connecting {
        /// Server kind.
        server: ServerKind,
        /// Host/address as logged.
        address: String,
    },
    /// `[SCENE] Set Source [Clearfell]`: the display name of the scene just loaded, in the
    /// client's language. Also logged with placeholders such as `(null)` or `Act 1`.
    SceneSource {
        /// Name between the brackets.
        name: String,
    },
    /// `Closing game gracefully`: the client was closed.
    ClientExit,
    /// `: Name has committed suicide.` (a death by the character's own damage).
    Suicide {
        /// Character name.
        character: String,
    },
    /// Reply to `/whois Name`:
    /// `: Name is a level 12 Witch in the Standard league and is currently playing in The Coast.`
    Whois {
        /// Character name.
        character: String,
        /// Level.
        level: u32,
        /// Class or ascendancy.
        class: String,
        /// League.
        league: String,
        /// Area the character is in, when the reply says so.
        area: Option<String>,
    },
    /// Reply to `/played`: `: You have played for 1 hour, 11 minutes, and 42 seconds.`
    PlayedTime {
        /// Total play time of the character in seconds.
        secs: u64,
    },
    /// Reply to `/age`: `: Your character was created 18 days, 22 hours, … ago.`
    CharacterAge {
        /// Age of the character in seconds.
        secs: u64,
    },
    /// Reply to `/deaths`: `: You have died 263 times.`
    DeathCount {
        /// Deaths of the character.
        deaths: u32,
    },
    /// Reply to `/kills`: `: You have killed 1234 monsters.`
    KillCount {
        /// Monsters killed by the character.
        kills: u64,
    },
    /// Reply to `/remaining`: `: 1 monster remains.` / `: More than 50 monsters remain.`
    MonstersRemaining {
        /// Monsters left in the area.
        count: u32,
        /// The reply said "more than".
        more_than: bool,
    },
    /// A line spoken by an NPC or boss: `Einhar, Beastmaster: Haha! You are captured, stupid beast.`
    NpcDialogue {
        /// Speaker as logged.
        speaker: String,
        /// What was said.
        text: String,
    },
    /// `Successfully allocated passive skill id: AscendancyMercenary3Small1, name: …`
    /// (or `unallocated`).
    PassiveAllocated {
        /// Internal passive id.
        id: String,
        /// Display name (client language).
        name: String,
        /// `false` for an unallocation (refund).
        allocated: bool,
    },
    /// PoE2: `: You have received 2 Passive Skill Points.` / `… 2 Weapon Set Passive Skill Points.`
    PassivePointsReceived {
        /// Points received.
        count: u32,
        /// Weapon-set points.
        weapon_set: bool,
    },
    /// `Spawning discoverable Hideout`: the current map contains an undiscovered hideout.
    HideoutDiscoverable,
}

impl EventKind {
    /// The character that died, for [`EventKind::Death`] and [`EventKind::Suicide`].
    pub fn death_of(&self) -> Option<&str> {
        match self {
            EventKind::Death { character } | EventKind::Suicide { character } => Some(character),
            _ => None,
        }
    }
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

/// The client-language dependent strings the parser looks for.
///
/// "Frames" are `(text before, text after)` a value; a trailing full stop is ignored on both
/// sides. The tables for the eight client languages are in [`LOCALES`]; they follow the
/// per-language patterns of [poe-log-events](https://github.com/moepmoep12/poe-log-events)
/// (MIT) and are tested against its real log lines (`testdata/log/poe1_locales.tsv`).
#[derive(Clone, Copy, Debug)]
pub struct LogLocale {
    /// Language code as the game uses it (`en`, `de`, `fr`, `pt-BR`, `es`, `ru`, `th`, `ko-KR`).
    pub code: &'static str,
    /// Prefix of a received whisper, including the trailing space.
    pub whisper_from: &'static str,
    /// Prefix of a sent whisper, including the trailing space.
    pub whisper_to: &'static str,
    /// Frame around the area name.
    pub entered: (&'static str, &'static str),
    /// Suffix after the player name.
    pub joined: &'static str,
    /// Suffix after the player name.
    pub left: &'static str,
    /// Whole message.
    pub trade_accepted: &'static str,
    /// Whole message.
    pub trade_cancelled: &'static str,
    /// `(before the name, between "Name (Class)" and the level, after the level)`.
    pub level_up: (&'static str, &'static str, &'static str),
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
    /// Frame around the count of the `/deaths` reply.
    pub deaths: (&'static str, &'static str),
    /// Frame around the duration of the `/played` reply.
    pub played: (&'static str, &'static str),
    /// Frame around the duration of the `/age` reply.
    pub created: (&'static str, &'static str),
    /// Unit words (prefixes) of durations: day, hour, minute, second.
    pub units: [&'static str; 4],
    /// `/remaining` replies: `(before the count, after the count, "more than")`.
    pub remaining: &'static [(&'static str, &'static str, bool)],
}

/// English client strings.
pub const ENGLISH: LogLocale = LogLocale {
    code: "en",
    whisper_from: "@From ",
    whisper_to: "@To ",
    entered: ("You have entered ", ""),
    joined: " has joined the area",
    left: " has left the area",
    trade_accepted: "Trade accepted",
    trade_cancelled: "Trade cancelled",
    level_up: ("", " is now level ", ""),
    slain: " has been slain",
    afk_on: "AFK mode is now ON.",
    afk_off: "AFK mode is now OFF",
    dnd_on: "DND mode is now ON.",
    dnd_off: "DND mode is now OFF",
    deaths: ("You have died ", " times"),
    played: ("You have played for ", ""),
    created: ("Your character was created ", " ago"),
    units: ["day", "hour", "minute", "second"],
    remaining: &[("More than ", " monsters remain", true), ("", " monsters remain", false), ("", " monster remains", false)],
};

/// German client strings.
pub const GERMAN: LogLocale = LogLocale {
    code: "de",
    whisper_from: "@Von ",
    whisper_to: "@An ",
    entered: ("Ihr habt '", "' betreten"),
    joined: " hat das Gebiet betreten",
    left: " hat das Gebiet verlassen",
    trade_accepted: "Handel angenommen",
    trade_cancelled: "Handel abgebrochen",
    level_up: ("", " hat Stufe ", " erreicht"),
    slain: " wurde getötet",
    afk_on: "AFK-Modus ist nun AN.",
    afk_off: "AFK-Modus ist nun AUS",
    dnd_on: "Nicht-Stören-Modus ist nun AN.",
    dnd_off: "Nicht-Stören-Modus ist nun AUS",
    deaths: ("Ihr seid ", "-mal gestorben"),
    played: ("Du hast ", " lang gespielt"),
    created: ("Dein Charakter ist vor ", " erstellt worden"),
    units: ["Tag", "Stunde", "Minute", "Sekunde"],
    remaining: &[("Mehr als ", " Monster übrig", true), ("", " Monster übrig", false)],
};

/// French client strings.
pub const FRENCH: LogLocale = LogLocale {
    code: "fr",
    whisper_from: "@De ",
    whisper_to: "@À ",
    entered: ("Vous êtes à présent dans : ", ""),
    joined: " a rejoint la zone",
    left: " a quitté la zone",
    trade_accepted: "Échange accepté",
    trade_cancelled: "Échange annulé",
    level_up: ("", " a atteint le niveau ", ""),
    slain: " vient de mourir",
    afk_on: "Le mode Absent (AFK) est désormais activé.",
    afk_off: "Le mode Absent (AFK) est désactivé",
    dnd_on: "Le mode Ne Pas Déranger (DND) est désormais activé.",
    dnd_off: "Le mode Ne Pas Déranger (DND) est désactivé",
    deaths: ("Votre personnage est mort ", " fois"),
    played: ("Vous avez joué pendant ", ""),
    created: ("Vous avez créé votre personnage il y a ", ""),
    units: ["jour", "heure", "minute", "seconde"],
    remaining: &[("Il reste plus de ", " monstres", true), ("Il reste ", " monstres", false), ("Il reste ", " monstre", false)],
};

/// Brazilian Portuguese client strings.
pub const PORTUGUESE: LogLocale = LogLocale {
    code: "pt-BR",
    whisper_from: "@De ",
    whisper_to: "@Para ",
    entered: ("Você entrou em: ", ""),
    joined: " entrou na área",
    left: " saiu da área",
    trade_accepted: "Negociação aceita",
    trade_cancelled: "Negociação cancelada",
    level_up: ("", " chegou no nível ", ""),
    slain: " foi morto",
    afk_on: "Modo LDT Ativado.",
    afk_off: "Modo LDT Desativado",
    dnd_on: "Modo NP Ativado.",
    dnd_off: "Modo NP Desativado",
    deaths: ("Você morreu ", " vezes"),
    played: ("Você jogou por ", ""),
    created: ("Seu personagem foi criado há ", ""),
    units: ["dia", "hora", "minuto", "segundo"],
    remaining: &[("Mais de ", " monstros restantes", true), ("", " monstros restantes", false), ("", " monstro restante", false)],
};

/// Spanish client strings.
pub const SPANISH: LogLocale = LogLocale {
    code: "es",
    whisper_from: "@De ",
    whisper_to: "@Para ",
    entered: ("Has entrado a ", ""),
    joined: " se unió al área",
    left: " abandonó el área",
    trade_accepted: "Intercambio aceptado",
    trade_cancelled: "Intercambio cancelado",
    level_up: ("", " es ahora nivel ", ""),
    slain: " ha muerto",
    afk_on: "El modo Ausente está habilitado.",
    afk_off: "El modo Ausente está deshabilitado",
    dnd_on: "El modo No Molestar está habilitado.",
    dnd_off: "El modo No Molestar está deshabilitado",
    deaths: ("Has muerto ", " veces"),
    played: ("Has jugado ", ""),
    created: ("Tu personaje fue creado hace ", ""),
    units: ["día", "hora", "minuto", "segundo"],
    remaining: &[("Quedan más de ", " monstruos", true), ("Quedan ", " monstruos", false), ("Queda ", " monstruo", false)],
};

/// Russian client strings.
pub const RUSSIAN: LogLocale = LogLocale {
    code: "ru",
    whisper_from: "@От кого ",
    whisper_to: "@Кому ",
    entered: ("Вы вошли в область ", ""),
    joined: " присоединился",
    left: " покинул область",
    trade_accepted: "Сделка совершена",
    trade_cancelled: "Сделка отклонена",
    level_up: ("", " достигает ", " уровня"),
    slain: " был повержен",
    afk_on: "Режим \"отошёл\" включён.",
    afk_off: "Режим \"отошёл\" выключен",
    dnd_on: "Режим \"недоступен\" включён.",
    dnd_off: "Режим \"недоступен\" выключен",
    deaths: ("Вы погибли ", " раз"),
    played: ("Время игры на этом персонаже: ", ""),
    created: ("Ваш персонаж был создан ", " назад"),
    units: ["дн", "час", "мин", "сек"],
    remaining: &[("Осталось более ", " монстров", true), ("Осталось монстров: ", "", false)],
};

/// Thai client strings.
pub const THAI: LogLocale = LogLocale {
    code: "th",
    whisper_from: "@จาก ",
    whisper_to: "@ถึง ",
    entered: ("คุณเข้าสู่ ", ""),
    joined: " เข้าสู่พื้นที่",
    left: " ออกจากพื้นที่",
    trade_accepted: "ยอมรับการแลกเปลี่ยนแล้ว",
    trade_cancelled: "การแลกเปลี่ยนถูกยกเลิก",
    level_up: ("ตอนนี้ ", " เข้าสู่เลเวล ", " แล้ว"),
    slain: " ถูกสังหาร",
    afk_on: "เปิดโหมด AFK แล้ว",
    afk_off: "ปิดโหมด AFK แล้ว",
    dnd_on: "เปิดโหมด DND แล้ว",
    dnd_off: "ปิดโหมด DND แล้ว",
    deaths: ("คุณตายมาทั้งหมด ", " ครั้ง"),
    played: ("คุณเล่นไป ", " แล้ว"),
    created: ("ตัวละครของคุณสร้างขึ้นเมื่อ ", " ก่อน"),
    units: ["วัน", "ชั่วโมง", "นาที", "วินาที"],
    remaining: &[("เหลือมอนสเตอร์มากกว่า ", " ตัว", true), ("เหลือมอนสเตอร์อีก ", " ตัว", false)],
};

/// Korean client strings.
pub const KOREAN: LogLocale = LogLocale {
    code: "ko-KR",
    whisper_from: "@수신 ",
    whisper_to: "@발신 ",
    entered: ("", "에 진입했습니다"),
    joined: " 님이 지역에 들어왔습니다",
    left: " 님이 지역에서 나갔습니다",
    trade_accepted: "거래를 수락했습니다",
    trade_cancelled: "거래를 취소했습니다",
    level_up: ("", " 님이 ", "레벨이 되었습니다"),
    slain: " 님이 사망했습니다",
    afk_on: "자리 비움 모드를 설정했습니다.",
    afk_off: "자리 비움 모드를 해제했습니다",
    dnd_on: "방해 금지 모드를 설정했습니다.",
    dnd_off: "방해 금지 모드를 해제했습니다",
    deaths: ("", "회 죽었습니다"),
    played: ("", " 동안 플레이했습니다"),
    created: ("", " 전에 캐릭터를 만들었습니다"),
    units: ["일", "시", "분", "초"],
    remaining: &[("몬스터가 ", "개체 이상 남아있습니다", true), ("몬스터 ", "개체 이상 남아있습니다", true), ("몬스터 ", "개체가 남아있습니다", false), ("몬스터가 ", "개체가 남아있습니다", false)],
};

/// Every client language the parser knows, English first.
pub const LOCALES: &[&LogLocale] = &[&ENGLISH, &GERMAN, &FRENCH, &PORTUGUESE, &SPANISH, &RUSSIAN, &THAI, &KOREAN];

/// The locale table of a language code (`en`, `de`, `fr`, `pt-BR`/`pt`, `es`, `ru`, `th`, `ko-KR`/`ko`).
pub fn locale(code: &str) -> Option<&'static LogLocale> {
    let short = code.split(['-', '_']).next().unwrap_or(code);
    LOCALES.iter().copied().find(|l| l.code.eq_ignore_ascii_case(code) || l.code.split('-').next().is_some_and(|c| c.eq_ignore_ascii_case(short)))
}

/// Parses one line of a client log in any of the [`LOCALES`]. Returns `None` for lines that
/// carry no event of interest (the vast majority).
pub fn parse_line(line: &str, game: Game) -> Option<LogEvent> {
    let (time, payload) = split_line(line)?;
    let kind = parse_payload(payload, LOCALES)?;
    Some(LogEvent { time, game, kind })
}

/// Parses one line using a single locale table.
pub fn parse_line_with(line: &str, game: Game, locale: &LogLocale) -> Option<LogEvent> {
    let (time, payload) = split_line(line)?;
    let kind = parse_payload(payload, &[locale])?;
    Some(LogEvent { time, game, kind })
}

/// The timestamp of a log line, whatever it says (for "last line written" displays).
pub fn line_time(line: &str) -> Option<LogTime> {
    LogTime::parse(line)
}

/// Splits `<date> <time> <ticks> <hash> [LEVEL Client pid] payload`.
fn split_line(line: &str) -> Option<(LogTime, &str)> {
    let line = line.trim_end_matches(['\r', '\n']);
    let time = LogTime::parse(line)?;
    let open = line[19..].find('[')? + 19;
    let close = line[open..].find("] ")? + open;
    Some((time, &line[close + 2..]))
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

/// Character names are one token. Real logs have names in every script, including Thai
/// with combining marks (`TH๛ยมทูตตัวน้อย๛TH`), so only separators are ruled out.
fn is_character_name(name: &str) -> bool {
    let len = name.chars().count();
    (1..=64).contains(&len) && name.chars().all(|c| !c.is_whitespace() && !c.is_control() && !":,;'\"()[]<>@#$%&".contains(c))
}

/// NPCs that speak under a one-word name (which could also be a player in local chat).
const ONE_WORD_NPCS: &[&str] = &["Rog", "Oshabi", "Tujen", "Gwennen", "Dannig", "Sin", "Innocence", "Kirac", "Zana", "Helena", "Navali", "Renly", "Una", "Finn"];

/// Words that may be lower case inside a speaker's name (`Beira of the Rotten Pack`).
const NAME_LINKS: &[&str] = &["of", "the", "and", "a", "an", "in", "on", "at", "from", "to", "de"];

/// Whether `speaker` looks like the name of an NPC rather than an engine diagnostic
/// (`Tile hash`, `Abnormal disconnect`, `Queue file to download`).
fn is_npc_speaker(speaker: &str) -> bool {
    let len = speaker.chars().count();
    if !(2..=48).contains(&len) || speaker.chars().any(|c| c.is_ascii_digit() || "[]()<>{}@#$%&=/\\:;_".contains(c)) {
        return false;
    }
    if !speaker.contains([' ', ',', '\'', '"']) {
        return ONE_WORD_NPCS.contains(&speaker);
    }
    speaker.split([' ', ',']).filter(|w| !w.is_empty()).all(|w| {
        let w = w.trim_matches(['"', '\'']);
        NAME_LINKS.contains(&w) || w.chars().next().is_some_and(|c| c.is_uppercase() || !c.is_ascii())
    })
}

fn autoreply(rest: &str) -> Option<String> {
    let start = rest.char_indices().find(|(_, c)| "\"'«".contains(*c)).map(|(i, c)| i + c.len_utf8())?;
    let end = rest.char_indices().rev().find(|(_, c)| "\"'»".contains(*c)).map(|(i, _)| i)?;
    (end >= start).then(|| rest[start..end].trim().to_string())
}

fn undot(s: &str) -> &str {
    s.trim_end().trim_end_matches('.')
}

/// A count as the game writes it, with or without thousands separators (`1,263`, `1.263`,
/// `1 263`).
fn count<T: std::str::FromStr>(n: &str) -> Option<T> {
    let n = n.trim();
    if !n.starts_with(|c: char| c.is_ascii_digit()) || !n.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | ' ' | '\u{a0}' | '\u{202f}')) {
        return None;
    }
    n.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok()
}

/// The text between a frame's prefix and suffix.
fn framed<'a>(msg: &'a str, frame: (&str, &str)) -> Option<&'a str> {
    let inner = undot(msg).strip_prefix(frame.0)?;
    if frame.1.is_empty() { Some(inner) } else { undot(inner).strip_suffix(undot(frame.1)) }
}

fn name_before<'a>(msg: &'a str, suffix: &str) -> Option<&'a str> {
    undot(msg).strip_suffix(suffix).filter(|n| is_character_name(n))
}

/// Sums `1 hour, 11 minutes, and 42 seconds` (or `14시, 23분`) using the locale's unit words.
fn parse_duration(text: &str, units: &[&str; 4]) -> Option<u64> {
    const SECS: [u64; 4] = [86_400, 3600, 60, 1];
    let mut total = 0u64;
    let mut found = false;
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let after = &rest[start..];
        let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
        let n: u64 = after[..digits].parse().ok()?;
        let unit = after[digits..].trim_start();
        // Longest unit word first: Thai "นาที" (minute) is a suffix-free prefix of nothing, but
        // "วัน" (day) must not shadow "วินาที" (second).
        let mut best: Option<(usize, usize)> = None;
        for (i, u) in units.iter().enumerate() {
            if unit.starts_with(u) && best.is_none_or(|(_, len)| u.len() > len) {
                best = Some((i, u.len()));
            }
        }
        let (i, _) = best?;
        total += n * SECS[i];
        found = true;
        rest = &after[digits..];
    }
    found.then_some(total)
}

/// Drops the grammar markup some languages prepend (`<<set:M>><<set:S>>`).
fn strip_markup(mut msg: &str) -> &str {
    while let Some(rest) = msg.strip_prefix("<<")
        && let Some(end) = rest.find(">>")
    {
        msg = &rest[end + 2..];
    }
    msg
}

fn parse_level_up(msg: &str, l: &LogLocale) -> Option<EventKind> {
    let (pre, mid, post) = l.level_up;
    let body = undot(msg).strip_prefix(pre)?;
    let pos = body.find(mid)?;
    let tail = undot(&body[pos + mid.len()..]);
    let tail = if post.is_empty() { tail } else { tail.strip_suffix(post)? };
    let level: u32 = tail.trim().parse().ok()?;
    let who = body[..pos].trim_end();
    let open = who.rfind('(')?;
    let class = who[open + 1..].strip_suffix(')')?;
    let character = who[..open].trim_end();
    is_character_name(character).then(|| EventKind::LevelUp { character: character.to_string(), class: class.to_string(), level })
}

/// Messages that only exist in English in the samples available (see `testdata/log/README.md`).
fn parse_english_only(msg: &str) -> Option<EventKind> {
    if let Some(character) = name_before(msg, " has committed suicide") {
        return Some(EventKind::Suicide { character: character.to_string() });
    }
    if let Some(pos) = msg.find(" is a level ") {
        // `Name is a level 12 Witch in the Standard league[ and is currently playing in The Coast].`
        let character = &msg[..pos];
        let rest = &msg[pos + " is a level ".len()..];
        let (level, rest) = rest.split_once(' ')?;
        let (class, rest) = rest.split_once(" in the ")?;
        let (league, rest) = rest.split_once(" league")?;
        let area = rest.split_once(" playing in ").map(|(_, a)| undot(a).to_string()).filter(|a| !a.is_empty());
        return is_character_name(character).then(|| EventKind::Whois {
            character: character.to_string(),
            level: level.parse().unwrap_or(0),
            class: class.to_string(),
            league: league.to_string(),
            area,
        });
    }
    if let Some(n) = framed(msg, ("You have killed ", " monsters")).or_else(|| framed(msg, ("You have killed ", " monster"))) {
        return count(n).map(|kills| EventKind::KillCount { kills });
    }
    if let Some(rest) = msg.strip_prefix("You have received ")
        && let Some(pos) = rest.find("Passive Skill Point")
    {
        let head = rest[..pos].trim();
        let (count, weapon_set) = match head.strip_suffix("Weapon Set") {
            Some(n) => (n.trim(), true),
            None => (head, false),
        };
        let count = if count.eq_ignore_ascii_case("a") { 1 } else { count.parse().ok()? };
        return Some(EventKind::PassivePointsReceived { count, weapon_set });
    }
    None
}

fn parse_system(msg: &str, l: &LogLocale) -> Option<EventKind> {
    let plain = undot(msg);
    if plain == l.trade_accepted {
        return Some(EventKind::TradeAccepted);
    }
    if plain == l.trade_cancelled {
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
    if let Some(player) = name_before(msg, l.joined) {
        return Some(EventKind::PlayerJoined { player: player.to_string() });
    }
    if let Some(player) = name_before(msg, l.left) {
        return Some(EventKind::PlayerLeft { player: player.to_string() });
    }
    if let Some(character) = name_before(msg, l.slain) {
        return Some(EventKind::Death { character: character.to_string() });
    }
    if let Some(ev) = parse_level_up(msg, l) {
        return Some(ev);
    }
    // "You have died 1 time": the wording for exactly one, in the languages that have another.
    let once = match l.deaths.1 {
        " times" => " time",
        " vezes" | " veces" => " vez",
        other => other,
    };
    if let Some(n) = framed(msg, l.deaths).or_else(|| framed(msg, (l.deaths.0, once)))
        && let Some(deaths) = count(n)
    {
        return Some(EventKind::DeathCount { deaths });
    }
    for (frame, age) in [(l.played, false), (l.created, true)] {
        // An empty prefix (Korean) is only a match together with the suffix.
        if (frame.0.is_empty() && frame.1.is_empty()) || !undot(msg).starts_with(frame.0) {
            continue;
        }
        if let Some(text) = framed(msg, frame)
            && let Some(secs) = parse_duration(text, &l.units)
        {
            return Some(if age { EventKind::CharacterAge { secs } } else { EventKind::PlayedTime { secs } });
        }
    }
    for (before, after, more_than) in l.remaining {
        if let Some(rest) = plain.strip_prefix(before) {
            let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            if digits > 0
                && rest[digits..].starts_with(undot(after))
                && let Ok(count) = rest[..digits].parse()
            {
                return Some(EventKind::MonstersRemaining { count, more_than: *more_than });
            }
        }
    }
    // Last: the English frame has no suffix, and the Korean one no prefix.
    if !(l.entered.0.is_empty() && l.entered.1.is_empty())
        && let Some(area) = framed(msg, l.entered)
        && !area.is_empty()
        && (!l.entered.0.is_empty() || !area.contains(": "))
    {
        return Some(EventKind::AreaEntered { area: area.to_string() });
    }
    None
}

fn parse_whisper(payload: &str) -> Option<EventKind> {
    if !payload.starts_with('@') {
        return None;
    }
    for l in LOCALES {
        if let Some(rest) = payload.strip_prefix(l.whisper_from) {
            let (guild, player, text) = split_speaker(rest)?;
            return Some(EventKind::WhisperFrom { player: player.to_string(), guild, text: text.to_string() });
        }
    }
    for l in LOCALES {
        if let Some(rest) = payload.strip_prefix(l.whisper_to) {
            let (_, player, text) = split_speaker(rest)?;
            return Some(EventKind::WhisperTo { player: player.to_string(), text: text.to_string() });
        }
    }
    None
}

fn parse_payload(payload: &str, locales: &[&LogLocale]) -> Option<EventKind> {
    if let Some(msg) = payload.strip_prefix(": ") {
        let msg = strip_markup(msg);
        return locales.iter().find_map(|l| parse_system(msg, l)).or_else(|| parse_english_only(msg));
    }
    if let Some(rest) = payload.strip_prefix("Generating level ") {
        // Generating level 68 area "MapWorldsBeach" with seed 123
        let (level, rest) = rest.split_once(' ')?;
        let rest = rest.strip_prefix("area \"")?;
        let (area_id, rest) = rest.split_once('"')?;
        let seed = rest.trim().strip_prefix("with seed ")?.trim().parse().ok()?;
        return Some(EventKind::AreaGenerated { level: level.parse().ok()?, area_id: area_id.to_string(), seed });
    }
    if let Some(rest) = payload.strip_prefix("[SCENE] Set Source [") {
        let name = rest.trim_end().strip_suffix(']')?;
        return (!name.is_empty()).then(|| EventKind::SceneSource { name: name.to_string() });
    }
    if payload.starts_with('[') {
        return None; // other engine channels: [SHADER], [WINDOW], [ENGINE], …
    }
    if let Some(addr) = payload.strip_prefix("Connecting to instance server at ") {
        return Some(EventKind::Connecting { server: ServerKind::Instance, address: addr.trim().to_string() });
    }
    if let Some(rest) = payload.strip_prefix("Async connecting to ").or_else(|| payload.strip_prefix("Connecting to ")).or_else(|| payload.strip_prefix("Connected to "))
        && rest.contains("login")
    {
        let address = rest.split_whitespace().next().unwrap_or(rest).trim_end_matches('.');
        return Some(EventKind::Connecting { server: ServerKind::Login, address: address.to_string() });
    }
    if payload.starts_with("Closing game") {
        return Some(EventKind::ClientExit);
    }
    if payload.starts_with("Spawning discoverable Hideout") {
        return Some(EventKind::HideoutDiscoverable);
    }
    if let Some(rest) = payload.strip_prefix("Successfully ")
        && let Some((verb, rest)) = rest.split_once(" passive skill id: ")
        && matches!(verb, "allocated" | "unallocated")
    {
        let (id, name) = rest.split_once(", name: ").unwrap_or((rest, ""));
        return Some(EventKind::PassiveAllocated { id: id.trim().to_string(), name: name.trim().to_string(), allocated: verb == "allocated" });
    }
    if let Some(ev) = parse_whisper(payload) {
        return Some(ev);
    }
    if payload.starts_with('@') {
        // `@To PatrickRn:` etc. are covered above; an unknown language's whisper prefix is
        // two tokens at most before the name.
        return None;
    }
    let (channel, rest) = match payload.as_bytes().first()? {
        b'#' => (ChatChannel::Global, &payload[1..]),
        b'$' => (ChatChannel::Trade, &payload[1..]),
        b'%' => (ChatChannel::Party, &payload[1..]),
        b'&' => (ChatChannel::Guild, &payload[1..]),
        _ => (ChatChannel::Local, payload),
    };
    if let Some((guild, player, text)) = split_speaker(rest) {
        // Local chat has no marker, so be strict: engine lines such as `Tile hash: 1` contain
        // spaces before the colon and are rejected by `split_speaker`; single-word
        // diagnostics are filtered by requiring a plausible character name.
        if channel == ChatChannel::Local && guild.is_none() {
            if ONE_WORD_NPCS.contains(&player) {
                return Some(EventKind::NpcDialogue { speaker: player.to_string(), text: text.to_string() });
            }
            if player.chars().count() < 3 || player.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        return Some(EventKind::Chat { channel, player: player.to_string(), guild, text: text.to_string() });
    }
    if channel == ChatChannel::Local
        && let Some((speaker, text)) = payload.split_once(": ")
        && is_npc_speaker(speaker)
        && !text.trim().is_empty()
    {
        return Some(EventKind::NpcDialogue { speaker: speaker.to_string(), text: text.to_string() });
    }
    None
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
            p("@From Тест_Персонаж: hello: there"),
            Some(EventKind::WhisperFrom { player: "Тест_Персонаж".into(), guild: None, text: "hello: there".into() })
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
            "[SCENE] Set Source []",
            "Abnormal disconnect: An unexpected disconnection occurred.",
            "Queue file to download: x",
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
        assert_eq!(p(": You have died 263 times."), Some(EventKind::DeathCount { deaths: 263 }));
        assert_eq!(p(": You have died 1 time."), Some(EventKind::DeathCount { deaths: 1 }));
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
