#![deny(unknown_lints)]
#![deny(renamed_and_removed_lints)]
#![forbid(unsafe_code)]
#![deny(deprecated)]
#![forbid(private_interfaces)]
#![forbid(private_bounds)]
#![forbid(non_fmt_panics)]
#![deny(unreachable_code)]
#![deny(unreachable_patterns)]
#![forbid(unused_doc_comments)]
#![forbid(unused_must_use)]
#![deny(while_true)]
#![deny(unused_parens)]
#![deny(redundant_semicolons)]
#![deny(non_ascii_idents)]
#![deny(confusable_idents)]
#![warn(missing_docs)]
#![warn(clippy::missing_docs_in_private_items)]
#![warn(clippy::cargo_common_metadata)]
#![warn(rustdoc::missing_crate_level_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![warn(missing_debug_implementations)]
#![deny(clippy::mod_module_files)]
//#![warn(clippy::pedantic)]
#![warn(clippy::redundant_else)]
#![warn(clippy::must_use_candidate)]
#![warn(clippy::missing_panics_doc)]
#![warn(clippy::missing_errors_doc)]
#![warn(clippy::panic)]
#![warn(clippy::unwrap_used)]
#![warn(clippy::expect_used)]
#![doc = include_str!("../../README.md")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use redb::{ReadableDatabase as _, ReadableTable as _};
use tracing::instrument;
use tracing_subscriber::{
    EnvFilter, Layer as _, Registry, filter::LevelFilter, layer::SubscriberExt as _,
    util::SubscriberInitExt as _,
};

use ariadne::{Color, Fmt as _, Label, Report, ReportKind, Source};
use chumsky::Parser as _;

/// describes the redb table to store the last seen time
/// the key string is the avatar legacy name, the other one is
/// the formatted time
const LAST_SEEN_TABLE: redb::TableDefinition<String, String> =
    redb::TableDefinition::new("last_seen");

/// format for the timestamps used in the last_seen.db
const TIME_FORMAT: &[time::format_description::BorrowedFormatItem<'_>] =
    time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");

/// Error enum for the application
#[derive(thiserror::Error, Debug)]
pub enum Error {
    /// error reading environment variable
    #[error("error when retrieving environment variable: {0}")]
    EnvVarError(#[from] std::env::VarError),
    /// error in clap
    #[error("error in CLI option parsing: {0}")]
    ClapError(#[from] clap::Error),
    /// Could not determine database dir
    #[error("Could not determine directory for database storage")]
    CouldNotDetermineDatabaseStorageDir,
    /// error parsing log filter
    #[error("error parsing log filter: {0}")]
    LogFilterParseError(#[from] tracing_subscriber::filter::ParseError),
    /// error determining current user home directory
    #[error("error determining current user home directory")]
    HomeDirError,
    /// local chat file not found
    #[error("local chat file not found: {0}")]
    LocalChatFileNotFound(std::path::PathBuf),
    /// error created MuxedLines
    #[error("error creating MuxedLines: {0}")]
    MuxedLinesError(std::io::Error),
    /// error adding file to MuxedLines
    #[error("error adding file to MuxedLines: {0}")]
    MuxedLinesAddFileError(std::io::Error),
    /// error parsing chat log line
    #[error("error parsing chat log line: {0}")]
    ChatLogLineParseError(ChumskyError<chumsky::error::Rich<'static, char>>),
    /// error joining the log reader task before shutdown
    #[error("error joining the log reader task before shutdown: {0}")]
    JoinError(#[from] tokio::task::JoinError),
    /// redb database error
    #[error("redb database error: {0}")]
    DatabaseError(#[from] redb::DatabaseError),
    /// redb transaction error
    #[error("redb transaction error: {0}")]
    TransactionError(#[from] redb::TransactionError),
    /// redb table error
    #[error("redb table error: {0}")]
    TableError(#[from] redb::TableError),
    /// redb storage error
    #[error("redb storage error: {0}")]
    StorageError(#[from] redb::StorageError),
    /// redb commit error
    #[error("redb storage error: {0}")]
    CommitError(#[from] redb::CommitError),
    /// error formatting time
    #[error("error formatting time: {0}")]
    TimeFormatError(#[from] time::error::Format),
    /// error parsing time
    #[error("error parsing time: {0}")]
    TimeParseError(#[from] time::error::Parse),
    /// error creating directory for database
    #[error("error creating directory for database: {0}")]
    CreateDbDirError(std::io::Error),
}

/// The Clap type for all the commandline parameters
#[derive(clap::Parser, Debug)]
#[clap(name = clap::crate_name!(),
       about = clap::crate_description!(),
       author = clap::crate_authors!(),
       version = clap::crate_version!(),
       )]
struct Options {
    /// name of the logged in avatar whose chat.txt log file to watch (not display name);
    /// may carry a Firestorm grid suffix (e.g. "Foo Bar.second_life_beta") to select the
    /// per-grid log directory and greeting state
    #[clap(long)]
    avatar_name: String,
}

/// a wrapped error in case parsing fails to get proper error output
/// the chumsky errors themselves lack Display and std::error::Error
/// implementations
#[derive(Debug)]
pub struct ChumskyError<E> {
    /// description of the object we were trying to parse
    pub description: String,
    /// source string for parsing
    pub source: String,
    /// errors encountered during parsing
    pub errors: Vec<E>,
}

impl std::fmt::Display for ChumskyError<chumsky::error::Rich<'static, char>> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for e in &self.errors {
            let msg = format!(
                "While parsing {}: {}{}, expected {}",
                self.description,
                if e.found().is_some() {
                    "Unexpected token"
                } else {
                    "Unexpected end of input"
                },
                format_args!(" while parsing {:?}", e.contexts().collect::<Vec<_>>()),
                if e.expected().len() == 0 {
                    "end of input".to_string()
                } else {
                    e.expected()
                        .map(|rich_pattern| rich_pattern.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                },
            );

            let report = Report::build(ReportKind::Error, e.span().start..e.span().end)
                .with_code(3)
                .with_message(msg)
                .with_label(
                    Label::new(e.span().start..e.span().end)
                        .with_message(format!(
                            "Unexpected {}",
                            e.found().map_or_else(
                                || "end of input".to_string(),
                                |c| format!("token {}", c.fg(Color::Red))
                            )
                        ))
                        .with_color(Color::Red),
                );

            let report = match e.reason() {
                chumsky::error::RichReason::ExpectedFound {
                    expected: _,
                    found: _,
                } => report,
                chumsky::error::RichReason::Custom(msg) => report.with_label(
                    Label::new(e.span().start..e.span().end)
                        .with_message(format!("{}", msg.fg(Color::Yellow)))
                        .with_color(Color::Yellow),
                ),
            };

            let mut s: Vec<u8> = Vec::new();
            report
                .finish()
                .write(Source::from(&self.source), &mut s)
                .map_err(|_err| <std::fmt::Error as std::default::Default>::default())?;
            let s = std::str::from_utf8(&s)
                .map_err(|_err| <std::fmt::Error as std::default::Default>::default())?;
            write!(f, "{s}")?;
        }
        Ok(())
    }
}

impl<E> std::error::Error for ChumskyError<E>
where
    E: std::fmt::Debug,
    Self: std::fmt::Display,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        None
    }
}

/// determine avatar log dir from avatar name
fn avatar_log_dir(avatar_name: &str) -> Result<PathBuf, crate::Error> {
    let avatar_dir_name = avatar_name.replace(' ', "_").to_lowercase();
    tracing::debug!("Avatar dir name: {}", avatar_dir_name);

    let Some(home_dir) = dirs2::home_dir() else {
        tracing::error!("Could not determine current user home directory");
        return Err(crate::Error::HomeDirError);
    };

    Ok(home_dir.join(".firestorm/").join(avatar_dir_name))
}

/// phrases which welcome somebody at the start of a message
const WELCOMES: &[&str] = &["hi", "hello", "hallo", "ahoy", "wb", "welcome back"];

/// who is welcomed by a chat message
#[derive(Debug, Clone, PartialEq, Eq)]
enum Welcome {
    /// everyone in the room, like "hello" or "hello everyone"
    Everyone,
    /// the people with these names
    Named(Vec<String>),
}

impl Welcome {
    /// check if the avatar with this name is welcomed
    fn includes(&self, avatar_name: &str) -> bool {
        match self {
            Self::Everyone => true,
            Self::Named(names) => names.iter().any(|name| is_name_of(name, avatar_name)),
        }
    }
}

/// determine who is welcomed by a chat message, if anybody
fn classify_welcome(message: &str) -> Option<Welcome> {
    // the names in "hello Lark, how are you?" are wanted too
    let tokens = tokenize(&message.replace('?', "."));
    let length = match_phrase(&tokens, WELCOMES)?;
    let greeted = tokens_from(&tokens, length)
        .split(|token| token == CLAUSE_END)
        .next()
        .unwrap_or_default();
    if greeted.is_empty() || clause_has_group(greeted, 0) {
        Some(Welcome::Everyone)
    } else {
        Some(Welcome::Named(split_names(greeted)))
    }
}

/// write last seen timestamp to redb database
fn write_last_seen_to_db(
    db: &redb::Database,
    name: &str,
    timestamp: &time::PrimitiveDateTime,
) -> Result<(), crate::Error> {
    let write_txn = db.begin_write()?;
    {
        let mut table = write_txn.open_table(LAST_SEEN_TABLE)?;
        table.insert(name.to_lowercase(), &timestamp.format(TIME_FORMAT)?)?;
    }
    write_txn.commit()?;
    Ok(())
}

/// format a duration for display with whole-second precision, for example
/// `1year 2months 3days 4h 5m 6s`
///
/// A year counts as 365.25 days and a month as 30.44 days. Units with a value
/// of zero are left out.
fn format_duration(duration: std::time::Duration) -> String {
    let total_seconds = duration.as_secs();
    let years = total_seconds / 31_557_600;
    let seconds_in_year = total_seconds % 31_557_600;
    let months = seconds_in_year / 2_630_016;
    let seconds_in_month = seconds_in_year % 2_630_016;
    let days = seconds_in_month / 86_400;
    let seconds_in_day = seconds_in_month % 86_400;
    let hours = seconds_in_day / 3_600;
    let minutes = seconds_in_day % 3_600 / 60;
    let seconds = seconds_in_day % 60;

    let parts = [
        (years, "year", "years"),
        (months, "month", "months"),
        (days, "day", "days"),
        (hours, "h", "h"),
        (minutes, "m", "m"),
        (seconds, "s", "s"),
    ]
    .into_iter()
    .filter(|(value, _, _)| *value > 0)
    .map(|(value, singular, plural)| {
        format!("{value}{}", if value == 1 { singular } else { plural })
    })
    .collect::<Vec<_>>();

    if parts.is_empty() {
        "0s".to_string()
    } else {
        parts.join(" ")
    }
}

/// the phrases of one language used to recognize that somebody is about to
/// leave or says goodbye
///
/// All phrases are written the way [`tokenize`] produces them: lowercase,
/// without accents, apostrophes or hyphens and with single spaces. The tables of
/// all languages are always active since people mix languages.
struct Language {
    /// farewells recognized anywhere in a message
    farewells: &'static [&'static str],
    /// farewells which are common words otherwise, only recognized at the start
    /// of a clause
    farewells_at_start: &'static [&'static str],
    /// farewells which are also used to say hello
    farewells_or_hello: &'static [&'static str],
    /// phrases which announce that the speaker leaves, wherever they appear
    leaving: &'static [&'static str],
    /// phrases which announce that the speaker leaves at the end of a clause
    leaving_at_end: &'static [&'static str],
    /// first half of phrases like "have to go"
    leaving_intentions: &'static [&'static str],
    /// second half of phrases like "have to go", at the end of a clause
    leaving_actions: &'static [&'static str],
    /// words which address everyone present
    groups: &'static [&'static str],
    /// words like "those" which only address a group when they are followed by a
    /// description of it
    demonstratives: &'static [&'static str],
    /// words like "who" which start the description of a group
    relatives: &'static [&'static str],
    /// words allowed between "everyone" or "everyone who" and "leaving"
    departing_fillers: &'static [&'static str],
    /// words which describe a group as the people who are leaving
    departing: &'static [&'static str],
    /// words which start a seasonal wish
    season_openers: &'static [&'static str],
    /// occasions for seasonal wishes
    seasons: &'static [&'static str],
    /// words which greet somebody who just arrived
    greetings: &'static [&'static str],
}

/// the languages in which farewells are recognized
const LANGUAGES: &[Language] = &[
    // English
    Language {
        farewells: &[
            "bye",
            "bye bye",
            "byebye",
            "byee",
            "bubye",
            "goodbye",
            "good bye",
            "good night",
            "goodnight",
            "gnight",
            "gnite",
            "good nite",
            "goodnite",
            "gn",
            "nini",
            "ni ni",
            "nite nite",
            "nitey nite",
            "night night",
            "take care",
            "tc",
            "cya",
            "sleep well",
            "sweet dreams",
            "safe travels",
            "farewell",
        ],
        farewells_at_start: &[
            "night",
            "nite",
            "later",
            "laters",
            "see you",
            "see ya",
            "see yall",
            "see u",
            "cu",
            "catch you later",
            "see you later",
            "see ya later",
            "see you soon",
            "see ya soon",
            "see you tomorrow",
            "see you next week",
            "see you next time",
            "until next time",
            "till next time",
        ],
        farewells_or_hello: &[],
        leaving: &[
            "rl calls",
            "rl calling",
            "rl is calling",
            "rl beckons",
            "real life calls",
            "real life is calling",
            "bedtime",
            "bed time",
            "time for bed",
            "off to bed",
            "bed is calling",
            "dinner time",
            "dinnertime",
            "supper time",
            "suppertime",
            "lunch time",
            "lunchtime",
            "nap time",
            "naptime",
            "sleep time",
            "time for sleep",
            "time for a nap",
            "time for dinner",
            "time for supper",
            "time for lunch",
            "time for work",
            "work calls",
            "work is calling",
            "calling it a night",
            "calling it a day",
        ],
        leaving_at_end: &[
            "im off",
            "i am off",
            "am off",
            "we are off",
            "were off",
            "off to rl",
            "off to work",
            "off to sleep",
            "off to work i go",
            "off to dinner",
            "off to lunch",
            "off to eat",
            "off to cook",
            "off to cook dinner",
            "off to get some food",
            "off to get some sleep",
            "time to work",
            "back to work for me",
            "going to bed",
            "going to work",
            "heading to work",
            "i need sleep",
            "i need some sleep",
            "heading out",
            "heading off",
            "heading home",
            "heading to bed",
            "logging off",
            "logging out",
            "im leaving",
            "i am leaving",
            "we are leaving",
            "were leaving",
            "time to go",
        ],
        leaving_intentions: &[
            "have to",
            "need to",
            "gotta",
            "got to",
            "must",
            "going to",
            "gonna",
            "should",
            "time to",
            "time for me to",
            "time for us to",
        ],
        // "work" alone is missing since "I have to work" is rarely about right now
        leaving_actions: &[
            "go",
            "go to bed",
            "go to sleep",
            "go sleep",
            "go get some sleep",
            "go to work",
            "go back to work",
            "get back to work",
            "get ready for work",
            "head to work",
            "head back to work",
            "go eat",
            "eat",
            "eat dinner",
            "go eat dinner",
            "go cook",
            "cook dinner",
            "go cook dinner",
            "get dinner",
            "get lunch",
            "get some food",
            "get some lunch",
            "get some dinner",
            "grab some food",
            "grab some lunch",
            "take a nap",
            "go take a nap",
            "take a shower",
            "get a shower",
            "shower",
            "crash",
            "go to rl",
            "run",
            "leave",
            "log",
            "log off",
            "log out",
            "head",
            "head out",
            "head off",
            "head home",
            "head to bed",
            "head to rl",
            "head back to rl",
            "get going",
            "be going",
            "get to bed",
            "get to sleep",
            "get to work",
            "get some sleep",
            "get some rest",
            "sleep",
            "lie down",
            "dash",
            "jet",
            "scoot",
            "bounce",
            "poof",
            "take off",
            "get up early",
            "call it a night",
            "call it a day",
        ],
        groups: &[
            "all",
            "everyone",
            "everybody",
            "every1",
            "yall",
            "guys",
            "folks",
            "friends",
            "peeps",
            "people",
            "lovelies",
        ],
        demonstratives: &["those", "thos", "them", "who"],
        relatives: &["who", "that", "whos", "whore", "whove"],
        departing_fillers: &[
            "of", "you", "those", "are", "is", "just", "now", "already", "also", "have", "has",
            "need", "needs", "must", "gotta", "to", "going",
        ],
        departing: &[
            "leaving",
            "leave",
            "leaves",
            "left",
            "departing",
            "going",
            "go",
            "heading out",
            "heading off",
            "heading home",
            "headed out",
            "headed off",
            "head out",
            "logging off",
            "logging out",
        ],
        season_openers: &[
            "merry",
            "happy",
            "great",
            "good",
            "nice",
            "wonderful",
            "lovely",
            "safe",
            "blessed",
            "enjoy",
            "have",
        ],
        seasons: &[
            "christmas",
            "xmas",
            "new year",
            "new years",
            "nye",
            "holiday",
            "holidays",
            "easter",
            "thanksgiving",
            "halloween",
            "valentine",
            "valentines",
            "hanukkah",
            "yule",
            "solstice",
        ],
        greetings: &[
            "hello",
            "hi",
            "hiya",
            "hey",
            "heya",
            "ahoy",
            "howdy",
            "welcome",
            "greetings",
            "good morning",
            "good afternoon",
            "good day",
            "good evening",
        ],
    },
    // German
    Language {
        farewells: &[
            "gute nacht",
            "gut nacht",
            "n8",
            "tschuss",
            "tschuess",
            "tschussi",
            "tschau",
            "auf wiedersehen",
            "bis bald",
            "bis dann",
            "bis morgen",
            "bis spater",
            "bis spaeter",
            "bis nachstes mal",
            "bis zum nachsten mal",
            "machs gut",
            "machts gut",
            "schlaf gut",
            "schlaft gut",
            "schlaf schon",
            "schonen abend",
            "schoenen abend",
            "schonen abend noch",
            "schonen tag",
            "schonen tag noch",
            "schones wochenende",
            "schoenes wochenende",
        ],
        farewells_at_start: &["servus"],
        farewells_or_hello: &[],
        leaving: &[
            "die arbeit ruft",
            "arbeit ruft",
            "das bett ruft",
            "zeit furs bett",
        ],
        leaving_at_end: &[
            "ab ins bett",
            "ab zur arbeit",
            "ich geh arbeiten",
            "ich gehe arbeiten",
            "ich geh schlafen",
            "ich gehe schlafen",
            "ich geh ins bett",
            "ich gehe ins bett",
            "ich bin weg",
            "bin dann weg",
            "bin dann mal weg",
            "bin mal weg",
            "ich bin raus",
        ],
        leaving_intentions: &[
            "ich muss",
            "wir mussen",
            "wir muessen",
            "muss jetzt",
            "muss leider",
            "ich muss jetzt",
            "ich muss leider",
            "ich muss dann",
            "ich muss mal",
            "wir mussen jetzt",
        ],
        leaving_actions: &[
            "los",
            "weg",
            "gehen",
            "ins bett",
            "schlafen",
            "off",
            "zur arbeit",
            "an die arbeit",
            "arbeiten gehen",
            "schlafen gehen",
            "essen gehen",
        ],
        groups: &["alle", "allen", "zusammen", "leute", "ihr lieben", "euch"],
        demonstratives: &["allen", "denen"],
        relatives: &["die"],
        departing_fillers: &["jetzt", "schon", "nun"],
        departing: &["gehen", "los mussen", "weg mussen", "aufbrechen"],
        season_openers: &[
            "frohe",
            "frohes",
            "schone",
            "schones",
            "guten",
            "gutes",
            "frohliche",
        ],
        seasons: &[
            "weihnachten",
            "ostern",
            "neues jahr",
            "neues",
            "rutsch",
            "feiertage",
        ],
        greetings: &[
            "hallo",
            "moin",
            "guten morgen",
            "guten tag",
            "guten abend",
            "gruss gott",
            "willkommen",
        ],
    },
    // Dutch
    Language {
        farewells: &[
            "doei",
            "doeg",
            "tot ziens",
            "tot later",
            "tot straks",
            "tot morgen",
            "tot de volgende keer",
            "welterusten",
            "slaap lekker",
            "goede nacht",
            "goedenacht",
            "fijne avond",
            "fijne avond nog",
            "fijne dag",
            "fijn weekend",
            "prettige avond",
            "prettig weekend",
        ],
        farewells_at_start: &["houdoe", "trusten"],
        farewells_or_hello: &[],
        leaving: &[],
        leaving_at_end: &[
            "ik ga slapen",
            "ik ga naar bed",
            "ik ga ervandoor",
            "ik ben weg",
            "ik ga werken",
            "ik ga naar mijn werk",
            "ik ga eten",
        ],
        leaving_intentions: &["ik moet", "ik moet nu", "we moeten", "wij moeten"],
        leaving_actions: &[
            "gaan",
            "weg",
            "slapen",
            "naar bed",
            "gaan slapen",
            "gaan werken",
            "gaan eten",
            "aan het werk",
            "naar mijn werk",
        ],
        groups: &["allemaal", "iedereen", "mensen", "jullie"],
        demonstratives: &["degenen"],
        relatives: &["die"],
        departing_fillers: &["nu"],
        departing: &[
            "gaat",
            "gaan",
            "weggaat",
            "weggaan",
            "vertrekt",
            "vertrekken",
        ],
        season_openers: &[
            "fijne", "prettige", "gelukkig", "vrolijk", "zalig", "zalige",
        ],
        seasons: &[
            "kerst",
            "kerstfeest",
            "nieuwjaar",
            "pasen",
            "feestdagen",
            "jaarwisseling",
        ],
        greetings: &[
            "goedemorgen",
            "goedemiddag",
            "goedenavond",
            "goedendag",
            "welkom",
        ],
    },
    // French
    Language {
        farewells: &[
            "au revoir",
            "bonne nuit",
            "bonne soiree",
            "bonne fin de soiree",
            "bonne journee",
            "bon weekend",
            "bon week end",
            "a bientot",
            "a la prochaine",
            "a tout a lheure",
        ],
        farewells_at_start: &["a plus", "a demain", "adieu"],
        farewells_or_hello: &["salut"],
        leaving: &[],
        leaving_at_end: &["je pars", "je file", "je me sauve"],
        leaving_intentions: &["je dois", "je vais", "il faut que"],
        leaving_actions: &[
            "y aller",
            "partir",
            "vous laisser",
            "me coucher",
            "aller me coucher",
            "dormir",
            "aller dormir",
            "aller travailler",
            "aller au travail",
            "aller manger",
            "au lit",
            "au dodo",
            "jy aille",
        ],
        groups: &["tous", "toutes", "tout le monde", "les amis"],
        demonstratives: &["ceux"],
        relatives: &["qui"],
        departing_fillers: &["ceux", "sen"],
        departing: &["partent", "part", "vont"],
        season_openers: &["joyeux", "joyeuse", "joyeuses", "bonne", "bonnes"],
        seasons: &["noel", "annee", "fetes", "paques"],
        greetings: &["bonjour", "bonsoir", "coucou", "bienvenue"],
    },
    // Spanish
    Language {
        farewells: &[
            "adios",
            "hasta luego",
            "hasta manana",
            "hasta pronto",
            "hasta la vista",
            "hasta la proxima",
            "buenas noches",
            "nos vemos",
            "que descansen",
            "que descanses",
            "feliz noche",
            "cuidense",
        ],
        farewells_at_start: &["chao"],
        farewells_or_hello: &[],
        leaving: &[],
        leaving_at_end: &[
            "me voy",
            "me voy a dormir",
            "me voy a la cama",
            "me voy a trabajar",
            "me voy al trabajo",
            "me voy a comer",
            "nos vamos",
        ],
        leaving_intentions: &["tengo que", "me tengo que", "debo", "tenemos que"],
        leaving_actions: &[
            "ir",
            "irme",
            "irnos",
            "dormir",
            "salir",
            "ir a dormir",
            "ir a trabajar",
            "ir al trabajo",
        ],
        groups: &["todos", "todas", "amigos", "amigas", "chicos", "chicas"],
        demonstratives: &["los", "las"],
        relatives: &["que"],
        departing_fillers: &["los", "las", "se", "ya"],
        departing: &["van", "vayan", "marchan"],
        season_openers: &["feliz", "felices", "prospero"],
        seasons: &[
            "navidad",
            "navidades",
            "ano",
            "ano nuevo",
            "fiestas",
            "pascua",
            "pascuas",
        ],
        greetings: &["hola", "buenos dias", "buenas tardes", "bienvenidos"],
    },
    // Italian
    Language {
        farewells: &[
            "buona notte",
            "buonanotte",
            "buona serata",
            "buona giornata",
            "arrivederci",
            "a presto",
            "a dopo",
            "a domani",
            "ci vediamo",
        ],
        farewells_at_start: &["notte"],
        farewells_or_hello: &["ciao", "ciao ciao"],
        leaving: &[],
        leaving_at_end: &["vado a letto", "vado a dormire", "me ne vado"],
        leaving_intentions: &["devo", "dobbiamo"],
        leaving_actions: &[
            "andare",
            "scappare",
            "andare a letto",
            "andare a dormire",
            "andare a lavorare",
            "andare al lavoro",
        ],
        groups: &["tutti", "tutte", "ragazzi", "ragazze", "amici"],
        demonstratives: &["quelli", "chi"],
        relatives: &["che"],
        departing_fillers: &["quelli", "se", "ne"],
        departing: &["vanno", "va", "partono"],
        season_openers: &["buon", "buona", "buone", "felice"],
        seasons: &["natale", "anno", "capodanno", "pasqua", "feste"],
        greetings: &[
            "buongiorno",
            "buon giorno",
            "buonasera",
            "buona sera",
            "benvenuti",
        ],
    },
    // Portuguese
    Language {
        farewells: &[
            "tchau",
            "boa noite",
            "ate logo",
            "ate amanha",
            "ate mais",
            "ate breve",
        ],
        farewells_at_start: &["adeus"],
        farewells_or_hello: &[],
        leaving: &[],
        leaving_at_end: &["vou dormir", "vou embora", "ja vou"],
        leaving_intentions: &["tenho que", "tenho de", "preciso"],
        leaving_actions: &[
            "ir",
            "sair",
            "dormir",
            "ir embora",
            "ir trabalhar",
            "ir dormir",
        ],
        groups: &["pessoal", "gente", "galera"],
        demonstratives: &["os", "quem"],
        relatives: &["que"],
        departing_fillers: &["os", "se", "ja"],
        departing: &["vao", "vai", "saem"],
        season_openers: &["feliz", "boas"],
        seasons: &["natal", "ano novo", "festas", "pascoa"],
        greetings: &["ola", "oi", "bom dia", "boa tarde", "bem vindos"],
    },
];

/// words which separate two names
const CONJUNCTIONS: &[&str] = &["and", "und", "en", "et", "y", "e"];

/// words between a farewell and the people it addresses
const ADDRESSEE_FILLERS: &[&str] = &[
    "for", "now", "to", "you", "u", "then", "again", "my", "dear", "x", "xx", "xxx", "xd", "d",
    "p", "a", "an", "au", "till", "today", "tonight", "tomorrow", "soon", "later", "too", "noch",
    "dann", "nog", "les", "from", "me",
];

/// words which show that a farewell is followed by something other than names
const ADDRESSEE_END: &[&str] = &[
    "thanks", "thank", "thx", "ty", "have", "had", "see", "i", "im", "ill", "we", "were", "it",
    "its", "was", "is", "hope", "until", "next", "enjoy", "great", "good", "happy", "merry",
    "sweet", "safe", "sleep", "at", "in", "on", "with", "so", "but", "be", "hugs", "kisses",
    "danke", "merci", "gracias", "grazie", "off", "time", "need", "gotta", "must", "how", "what",
    "if", "as", "when", "the", "of", "going",
];

/// words after "all" which show that it does not address everyone, for example
/// in "all the best"
const NOT_ADDRESSING_ALL: &[&str] = &[
    "the", "day", "night", "this", "that", "your", "our", "good", "in", "is", "about", "over",
    "right", "set", "ready", "i", "kinds", "week", "weekend", "evening", "time",
];

/// words before a farewell which show that it is mentioned rather than said, for
/// example in "nice to see you" or "that was a good night"
const NOT_SAYING_FAREWELL: &[&str] = &[
    "to", "a", "an", "the", "was", "is", "of", "say", "says", "said", "saying", "can", "could",
    "not", "cant", "dont", "didnt",
];

/// words which can precede a farewell that is only recognized at the start of a
/// clause
const INTERJECTIONS: &[&str] = &[
    "ok", "okay", "well", "alright", "right", "and", "so", "then", "anyway", "hugs", "ty",
    "thanks", "ill", "will", "oh", "und", "aw", "yes", "lol",
];

/// words between the subject and the verb of a leaving announcement
const AUXILIARIES: &[&str] = &[
    "will", "just", "really", "may", "might", "also", "still", "do", "are", "is", "all",
    "probably", "should", "might",
];

/// subjects and negations which show that the speaker is not the one leaving
const NOT_LEAVING: &[&str] = &[
    "you", "u", "youll", "youre", "they", "theyre", "he", "hes", "she", "shes", "dont", "didnt",
    "doesnt", "wasnt", "isnt", "not", "never", "wont", "who", "nobody",
];

/// phrases which show that the speaker intends to come back soon
const COMING_BACK: &[&str] = &["brb", "afk", "bbl", "be right back", "relog", "relogging"];

/// the speaker as the subject of a leaving announcement
const SPEAKER: &[&str] = &["i", "ill", "we", "ive", "weve", "im"];

/// words before the subject which put a leaving announcement into the future or
/// in doubt, for example in "one more song before I have to go"
const NOT_LEAVING_YET: &[&str] = &["before", "until", "till", "if", "unless", "when", "while"];

/// words which can follow a leaving announcement without changing its meaning
const AFTER_LEAVING: &[&str] = &[
    "now",
    "too",
    "also",
    "again",
    "soon",
    "here",
    "sadly",
    "sorry",
    "but",
    "so",
    "though",
    "tonight",
    "today",
    "thanks",
    "thank",
    "ty",
    "thx",
    "xx",
    "lol",
    "myself",
    "jetzt",
    "leider",
    "nu",
    "maintenant",
    "ahora",
    "ora",
    "agora",
];

/// phrases which can follow a leaving announcement without changing its meaning
const PHRASES_AFTER_LEAVING: &[&str] = &[
    "for now",
    "for today",
    "for tonight",
    "for a bit",
    "as well",
    "have a",
    "have fun",
];

/// words which start a wish like "have a great evening"
const WISH_OPENERS: &[&str] = &["have", "enjoy"];

/// words which follow "have" or "enjoy" in a wish
const WISH_QUALITIES: &[&str] = &[
    "a",
    "an",
    "the",
    "your",
    "yourselves",
    "good",
    "great",
    "nice",
    "fun",
    "wonderful",
    "lovely",
    "safe",
    "amazing",
    "awesome",
    "fantastic",
];

/// subjects which show that "have" or "enjoy" is not a wish
const NOT_WISHING: &[&str] = &["i", "we", "they", "did", "to", "will", "ill", "would"];

/// the period of time which a wish like "have a great evening" is about
const WISH_PERIODS: &[&str] = &[
    "weekend",
    "week",
    "evening",
    "eve",
    "night",
    "day",
    "afternoon",
    "morning",
    "sunday",
    "rest",
    "one",
    "time",
];

/// number of words after its start within which a wish has to name its occasion
const WISH_LENGTH: usize = 6;

/// token for the end of a clause
const CLAUSE_END: &str = ".";

/// token for a comma
const COMMA: &str = ",";

/// token which replaces descriptions like "everyone who is leaving"
const THOSE_LEAVING: &str = "<those leaving>";

/// number of words up to which something is regarded as a name
const NAME_LENGTH: usize = 4;

/// phrases with which somebody takes back that they are leaving
const RETRACTIONS: &[&str] = &[
    "jk",
    "just kidding",
    "changed my mind",
    "staying a bit",
    "staying a little",
    "staying longer",
    "staying for",
    "im staying",
    "i am staying",
    "nvm staying",
    "nevermind staying",
    "i stay",
    "ill stay",
    "will stay",
    "have to stay",
    "gotta stay",
    "need to stay",
    "stay a bit longer",
    "stay a bit more",
    "stay a little longer",
    "not leaving",
    "cant leave",
    "still here for",
    "still here a bit",
    // German
    "ich bleib noch",
    "ich bleibe noch",
    "bleib noch",
    "bleibe noch",
    "bleib doch noch",
    // Dutch
    "ik blijf nog",
    // French
    "je reste",
    // Spanish
    "me quedo",
    // Italian
    "resto ancora",
    "rimango",
];

/// words which show that a clause with one of the [`RETRACTIONS`] is not about
/// the speaker staying, for example in "wish I could stay a bit longer"
const NOT_RETRACTING: &[&str] = &[
    "wish", "would", "wouldve", "could", "can", "feel", "thought", "if", "you", "your", "he",
    "she", "they", "who", "was",
];

/// determine if somebody who announced that they are leaving takes it back
fn is_retraction(message: &str) -> bool {
    let tokens = tokenize(message);
    tokens
        .split(|token| token == CLAUSE_END)
        .filter(|clause| {
            !clause
                .iter()
                .any(|token| NOT_RETRACTING.contains(&token.as_str()))
        })
        .any(|clause| {
            (0..clause.len())
                .any(|position| match_phrase(tokens_from(clause, position), RETRACTIONS).is_some())
        })
}

/// what a chat message says about its speaker or others leaving
#[derive(Debug, Clone, PartialEq, Eq)]
enum Farewell {
    /// the speaker announces that they are leaving
    Leaving,
    /// a farewell to the people who are leaving, so the speaker stays
    ThoseLeaving,
    /// a farewell to everyone, usually said by the person who is leaving
    Group,
    /// something said to everyone which can be a farewell but also a hello, like
    /// seasonal wishes
    GroupOrHello,
    /// a farewell to specific people, usually said by somebody who stays
    Named(Vec<String>),
    /// a farewell which does not say who it addresses
    Bare,
    /// something which only is a farewell in the right context, like
    /// "have a nice day"
    Vague,
}

/// convert a character to lowercase without accents
fn fold_char(c: char) -> String {
    c.to_lowercase()
        .filter_map(|c| match c {
            // combining accents
            '\u{300}'..='\u{36f}' => None,
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => Some("a".to_string()),
            'ç' => Some("c".to_string()),
            'è' | 'é' | 'ê' | 'ë' => Some("e".to_string()),
            'ì' | 'í' | 'î' | 'ï' => Some("i".to_string()),
            'ñ' => Some("n".to_string()),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => Some("o".to_string()),
            'ù' | 'ú' | 'û' | 'ü' => Some("u".to_string()),
            'ß' => Some("ss".to_string()),
            c => Some(c.to_string()),
        })
        .collect()
}

/// shorten stretched words like "byeeee" by reducing every letter which is
/// repeated three or more times to one
fn unstretch(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    chars
        .chunk_by(|a, b| a == b)
        .flat_map(|run| {
            let length = if run.len() >= 3 && run.iter().all(|c| c.is_alphabetic()) {
                1
            } else {
                run.len()
            };
            run.iter().take(length)
        })
        .collect()
}

/// split a chat message into words without accents, apostrophes, hyphens and
/// decoration, [`COMMA`] and [`CLAUSE_END`]
///
/// Questions are left out since they never announce anything.
fn tokenize(message: &str) -> Vec<String> {
    /// append the current word, if any, to the tokens
    fn finish_word(tokens: &mut Vec<String>, word: &mut String) {
        if !word.is_empty() {
            tokens.push(unstretch(word));
            word.clear();
        }
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut chars = message.chars().peekable();
    while let Some(c) = chars.next() {
        let folded = fold_char(c);
        if folded.chars().any(char::is_alphanumeric) {
            word.push_str(&folded);
            continue;
        }
        if folded.is_empty() || matches!(c, '\'' | '’' | '‘' | '`' | '´') {
            continue;
        }
        if c == '-' && !word.is_empty() && chars.peek().is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        finish_word(&mut tokens, &mut word);
        match c {
            ',' => tokens.push(COMMA.to_string()),
            '&' | '+' => tokens.push("and".to_string()),
            '?' => {
                while tokens.last().is_some_and(|token| token != CLAUSE_END) {
                    tokens.pop();
                }
            }
            '.' | '…' | '!' | ';' | ':' | '(' | ')' | '-' | '–' | '—' | '\n'
                if tokens.last().is_some_and(|token| token != CLAUSE_END) =>
            {
                tokens.push(CLAUSE_END.to_string());
            }
            _ => (),
        }
    }
    finish_word(&mut tokens, &mut word);
    tokens
}

/// the tokens from the given position on
fn tokens_from(tokens: &[String], position: usize) -> &[String] {
    tokens.get(position..).unwrap_or_default()
}

/// the length of the longest of the phrases the tokens start with
fn match_phrase<'a>(
    tokens: &[String],
    phrases: impl IntoIterator<Item = &'a &'a str>,
) -> Option<usize> {
    phrases
        .into_iter()
        .filter_map(|phrase| {
            let mut length = 0;
            for word in phrase.split(' ') {
                if tokens.get(length)? != word {
                    return None;
                }
                length += 1;
            }
            Some(length)
        })
        .max()
}

/// the length of the longest phrase of any language the tokens start with
fn match_languages(
    tokens: &[String],
    phrases: impl Fn(&Language) -> &'static [&'static str],
) -> Option<usize> {
    LANGUAGES
        .iter()
        .filter_map(|language| match_phrase(tokens, phrases(language)))
        .max()
}

/// check if the tokens are at their end or start with a separator
fn at_boundary(tokens: &[String]) -> bool {
    tokens
        .first()
        .is_none_or(|token| token == CLAUSE_END || token == COMMA)
}

/// check if the first token is one of the words
fn starts_with_word(tokens: &[String], words: &[&str]) -> bool {
    tokens
        .first()
        .is_some_and(|token| words.contains(&token.as_str()))
}

/// the length of the word at the start of the tokens which addresses everyone
fn match_group(tokens: &[String]) -> Option<usize> {
    let length = match_languages(tokens, |language| language.groups)?;
    if starts_with_word(tokens, &["all"])
        && starts_with_word(tokens_from(tokens, 1), NOT_ADDRESSING_ALL)
    {
        return None;
    }
    Some(length)
}

/// the length of a description of the people who are leaving, like
/// "everyone who is leaving", at the start of the tokens
fn match_those_leaving(tokens: &[String]) -> Option<usize> {
    LANGUAGES
        .iter()
        .filter_map(|language| {
            // group words are shared: "alle" is used in Dutch as well, for example
            let mut position = match_languages(tokens, |language| language.groups)
                .or_else(|| match_phrase(tokens, language.demonstratives))?;
            // "everyone need to leave" is the speaker leaving while "everyone who
            // needs to leave" is not
            let mut described = starts_with_word(tokens, language.relatives);
            loop {
                let rest = tokens_from(tokens, position);
                if let Some(length) = match_phrase(rest, language.departing) {
                    let after = tokens_from(rest, length);
                    if !starts_with_word(after, &["to"]) {
                        return Some(position + length);
                    }
                }
                if starts_with_word(rest, language.relatives) {
                    described = true;
                } else {
                    let undescribed_fillers =
                        ["of", "you", "those", "them", "are", "just", "ceux", "los"];
                    let allowed = if described {
                        language.departing_fillers
                    } else {
                        &undescribed_fillers
                    };
                    if !starts_with_word(rest, allowed) {
                        return None;
                    }
                }
                position += 1;
            }
        })
        .max()
}

/// replace descriptions of the people who are leaving by [`THOSE_LEAVING`]
fn mark_those_leaving(tokens: &[String]) -> Vec<String> {
    let mut result = Vec::with_capacity(tokens.len());
    let mut position = 0;
    while let Some(token) = tokens.get(position) {
        if let Some(length) = match_those_leaving(tokens_from(tokens, position)) {
            result.push(THOSE_LEAVING.to_string());
            position += length;
        } else {
            result.push(token.clone());
            position += 1;
        }
    }
    result
}

/// check if the tokens at the position announce that the speaker leaves
fn is_leaving_at(tokens: &[String], position: usize) -> bool {
    let rest = tokens_from(tokens, position);
    let at_end = |length: usize| {
        let after = tokens_from(rest, length);
        at_boundary(after)
            || starts_with_word(after, AFTER_LEAVING)
            || match_phrase(after, PHRASES_AFTER_LEAVING).is_some()
            || match_group(after).is_some()
            || match_languages(after, |language| language.farewells).is_some()
            || match_languages(after, |language| language.farewells_at_start).is_some()
    };
    let announced = match_languages(rest, |language| language.leaving).is_some()
        || match_languages(rest, |language| language.leaving_at_end).is_some_and(at_end)
        || LANGUAGES.iter().any(|language| {
            language.leaving_intentions.iter().any(|intention| {
                match_phrase(rest, [intention]).is_some_and(|intention| {
                    language.leaving_actions.iter().any(|action| {
                        match_phrase(tokens_from(rest, intention), [action])
                            .is_some_and(|action| at_end(intention + action))
                    })
                })
            })
        });
    if !announced {
        return false;
    }
    let mut before = tokens
        .iter()
        .take(position)
        .rev()
        .map(String::as_str)
        .skip_while(|word| AUXILIARIES.contains(word))
        .peekable();
    if before.peek().is_some_and(|word| NOT_LEAVING.contains(word)) {
        return false;
    }
    // the subject can also be a part of the phrase itself
    before
        .find(|word| !SPEAKER.contains(word))
        .is_none_or(|word| !NOT_LEAVING_YET.contains(&word))
}

/// the people addressed by a farewell
#[derive(Debug, Clone, PartialEq, Eq)]
enum Addressee {
    /// everyone
    Group,
    /// specific people
    Named(Vec<String>),
    /// nobody was mentioned
    Unknown,
}

/// split words into names at commas and conjunctions
fn split_names(tokens: &[String]) -> Vec<String> {
    tokens
        .split(|token| token == COMMA || CONJUNCTIONS.contains(&token.as_str()))
        .filter(|name| !name.is_empty() && name.len() <= NAME_LENGTH)
        .map(|name| name.join(" "))
        .collect()
}

/// determine who is addressed by a farewell from the tokens following it
fn addressee(tokens: &[String]) -> Addressee {
    let mut position = 0;
    let mut names: Vec<String> = Vec::new();
    while let Some(token) = tokens.get(position) {
        let rest = tokens_from(tokens, position);
        if match_group(rest).is_some() {
            return Addressee::Group;
        }
        if token == CLAUSE_END {
            // "bye... everyone"
            let next = tokens_from(rest, 1);
            if names.is_empty()
                && match_group(next).is_some_and(|length| at_boundary(tokens_from(next, length)))
            {
                return Addressee::Group;
            }
            break;
        }
        if token == THOSE_LEAVING
            || starts_with_word(rest, ADDRESSEE_END)
            || match_languages(rest, |language| language.farewells).is_some()
        {
            break;
        }
        if !starts_with_word(rest, ADDRESSEE_FILLERS) {
            names.push(token.clone());
        }
        position += 1;
    }
    let names = split_names(&names);
    if names.is_empty() {
        Addressee::Unknown
    } else {
        Addressee::Named(names)
    }
}

/// the length of a wish like "have a great evening" at the position
fn match_wish(tokens: &[String], position: usize) -> Option<usize> {
    let rest = tokens_from(tokens, position);
    if !starts_with_word(rest, WISH_OPENERS)
        || !starts_with_word(tokens_from(rest, 1), WISH_QUALITIES)
        || position
            .checked_sub(1)
            .is_some_and(|before| starts_with_word(tokens_from(tokens, before), NOT_WISHING))
    {
        return None;
    }
    match_occasion(rest, WISH_PERIODS)
}

/// the length up to and including the first of the occasions within the next few
/// words of the same clause
fn match_occasion(tokens: &[String], occasions: &[&str]) -> Option<usize> {
    (1..=WISH_LENGTH)
        .take_while(|position| {
            tokens
                .get(*position)
                .is_some_and(|token| token != CLAUSE_END)
        })
        .find_map(|position| {
            match_phrase(tokens_from(tokens, position), occasions).map(|length| position + length)
        })
}

/// check if a message greets somebody
fn has_greeting(tokens: &[String]) -> bool {
    (0..tokens.len()).any(|position| {
        match_languages(tokens_from(tokens, position), |language| language.greetings).is_some()
            // "have a good evening"
            && !position.checked_sub(1).is_some_and(|before| {
                starts_with_word(
                    tokens_from(tokens, before),
                    &["a", "an", "very", "of", "really"],
                )
            })
    })
}

/// check if the clause around the position addresses everyone
fn clause_has_group(tokens: &[String], position: usize) -> bool {
    let start = tokens
        .iter()
        .take(position)
        .rposition(|token| token == CLAUSE_END)
        .unwrap_or(0);
    let clause_length = tokens
        .iter()
        .skip(position)
        .position(|token| token == CLAUSE_END)
        .unwrap_or(tokens.len());
    (start..position.saturating_add(clause_length))
        .any(|position| match_group(tokens_from(tokens, position)).is_some())
}

/// the length of a farewell at the position and if it can also be a hello
fn match_farewell(
    tokens: &[String],
    position: usize,
    follows_farewell: bool,
) -> Option<(usize, bool)> {
    let rest = tokens_from(tokens, position);
    let before = position
        .checked_sub(1)
        .and_then(|before| tokens.get(before))
        .map(String::as_str);
    if before.is_some_and(|word| NOT_SAYING_FAREWELL.contains(&word)) {
        return None;
    }
    let starts_clause = follows_farewell
        || before.is_none_or(|word| {
            word == CLAUSE_END || word == COMMA || INTERJECTIONS.contains(&word)
        });
    let anywhere = match_languages(rest, |language| language.farewells);
    let at_start = if starts_clause {
        match_languages(rest, |language| language.farewells_at_start)
    } else {
        None
    };
    if let Some(length) = anywhere.max(at_start) {
        // "I will take care of that"
        if starts_with_word(tokens_from(rest, length), &["of"]) {
            return None;
        }
        return Some((length, false));
    }
    if starts_clause {
        return match_languages(rest, |language| language.farewells_or_hello)
            .map(|length| (length, true));
    }
    None
}

/// determine if a chat message announces that its speaker is leaving or says
/// goodbye to somebody
fn classify_farewell(message: &str) -> Option<Farewell> {
    let tokens = mark_those_leaving(&tokenize(message));

    let coming_back = (0..tokens.len())
        .any(|position| match_phrase(tokens_from(&tokens, position), COMING_BACK).is_some());
    if !coming_back && (0..tokens.len()).any(|position| is_leaving_at(&tokens, position)) {
        return Some(Farewell::Leaving);
    }

    let greeting = has_greeting(&tokens);
    let mut group = false;
    let mut group_or_hello = false;
    let mut names: Vec<String> = Vec::new();
    let mut bare = false;
    let mut vague = false;
    // only of interest if it addresses those who are leaving
    let mut seasonal = false;

    let mut position = 0;
    let mut follows_farewell = false;
    while position < tokens.len() {
        if let Some((length, or_hello)) = match_farewell(&tokens, position, follows_farewell) {
            position += length;
            follows_farewell = true;
            match addressee(tokens_from(&tokens, position)) {
                Addressee::Group if or_hello => group_or_hello = true,
                Addressee::Group => group = true,
                Addressee::Named(mut named) => names.append(&mut named),
                Addressee::Unknown if or_hello => vague = true,
                Addressee::Unknown => bare = true,
            }
            continue;
        }
        follows_farewell = false;
        if !greeting {
            if let Some(length) = match_wish(&tokens, position) {
                if clause_has_group(&tokens, position) {
                    group = true;
                } else if let Addressee::Named(mut named) =
                    addressee(tokens_from(&tokens, position + length))
                {
                    names.append(&mut named);
                } else {
                    vague = true;
                }
                position += length;
                continue;
            }
            let rest = tokens_from(&tokens, position);
            if LANGUAGES.iter().any(|language| {
                starts_with_word(rest, language.season_openers)
                    && match_occasion(rest, language.seasons).is_some()
            }) {
                seasonal = true;
                group_or_hello |= clause_has_group(&tokens, position);
            }
        }
        position += 1;
    }

    let farewell = group || seasonal || group_or_hello || !names.is_empty() || bare || vague;
    if farewell && tokens.iter().any(|token| token == THOSE_LEAVING) {
        Some(Farewell::ThoseLeaving)
    } else if group {
        Some(Farewell::Group)
    } else if group_or_hello {
        Some(Farewell::GroupOrHello)
    } else if !names.is_empty() {
        Some(Farewell::Named(names))
    } else if bare {
        Some(Farewell::Bare)
    } else if vague {
        Some(Farewell::Vague)
    } else {
        None
    }
}

/// check if an avatar can be meant by a (part of a) name used in chat
fn is_name_of(name: &str, avatar_name: &str) -> bool {
    let avatar_name = tokenize(avatar_name);
    // short names like "T" would match nearly everybody if they could appear
    // anywhere
    if name.chars().count() < 3 {
        !name.is_empty() && avatar_name.iter().any(|word| word.starts_with(name))
    } else {
        avatar_name.join(" ").contains(name)
    }
}

/// time within which a bare farewell is regarded as a reply to the farewell of
/// somebody else
const REPLY_TIME: time::Duration = time::Duration::minutes(2);

/// time after entering chat range within which something that can be a hello or
/// a farewell is regarded as a hello
const HELLO_TIME: time::Duration = time::Duration::minutes(2);

/// time after a goodbye within which the same person does not need another one
const GOODBYE_TIME: time::Duration = time::Duration::minutes(15);

/// what to do about the goodbye notifications after a chat log line
#[derive(Debug, Clone, PartialEq, Eq)]
enum GoodbyeAction {
    /// show a notification for somebody who is about to leave
    Show {
        /// name of the avatar about to leave
        name: String,
        /// the message which announced it
        message: String,
        /// what the message was recognized as
        farewell: Farewell,
    },
    /// close the notification for the avatar with this lowercase name
    Close(String),
}

/// keeps track of who is about to leave and still needs a goodbye
///
/// All names used as keys are lowercase.
#[derive(Debug, Default)]
struct GoodbyeTracker {
    /// avatars in chat range and when they entered it, objects are never in here
    in_range: BTreeMap<String, Option<time::PrimitiveDateTime>>,
    /// avatars who are about to leave and did not get a goodbye yet
    waiting: BTreeSet<String>,
    /// avatars who did get a goodbye and when
    goodbye_said: BTreeMap<String, Option<time::PrimitiveDateTime>>,
    /// speaker and time of the last farewell
    last_farewell: Option<(String, Option<time::PrimitiveDateTime>)>,
}

/// check if less than the given duration passed between two times, false if
/// either is unknown
fn is_within(
    earlier: Option<time::PrimitiveDateTime>,
    later: Option<time::PrimitiveDateTime>,
    duration: time::Duration,
) -> bool {
    earlier
        .zip(later)
        .is_some_and(|(earlier, later)| later - earlier <= duration)
}

impl GoodbyeTracker {
    /// process a chat log line and determine what to do about the notifications
    fn handle(
        &mut self,
        line: &sl_chat_log_parser::ChatLogLine,
        own_name: &str,
    ) -> Vec<GoodbyeAction> {
        use sl_chat_log_parser::avatar_messages::AvatarMessage;

        let sl_chat_log_parser::ChatLogEvent::AvatarLine { name, message } = &line.event else {
            return Vec::new();
        };
        let key = name.to_lowercase();
        match message {
            AvatarMessage::EnteredArea {
                area: sl_types::radar::Area::ChatRange,
                ..
            } => {
                self.goodbye_said.remove(&key);
                self.in_range.insert(key, line.timestamp);
                Vec::new()
            }
            AvatarMessage::LeftArea {
                area: sl_types::radar::Area::ChatRange | sl_types::radar::Area::Region,
            }
            | AvatarMessage::WentOffline => {
                self.in_range.remove(&key);
                self.goodbye_said.remove(&key);
                if self.waiting.remove(&key) {
                    vec![GoodbyeAction::Close(key)]
                } else {
                    Vec::new()
                }
            }
            AvatarMessage::Chat { volume, message } if name == own_name => {
                // shouting goodbye is fine
                tracing::trace!("Own message at volume {volume:?}");
                self.handle_own_message(key, message, line.timestamp)
            }
            AvatarMessage::Chat { volume, message }
                if *volume <= sl_types::chat::ChatVolume::Say =>
            {
                self.handle_message(name, message, line.timestamp)
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// process something said by the user
    fn handle_own_message(
        &mut self,
        key: String,
        message: &str,
        timestamp: Option<time::PrimitiveDateTime>,
    ) -> Vec<GoodbyeAction> {
        let Some(farewell) = classify_farewell(message) else {
            return Vec::new();
        };
        tracing::debug!("Found own farewell: {farewell:?}");
        self.last_farewell = Some((key, timestamp));
        let addressed: Vec<String> = if let Farewell::Named(names) = &farewell {
            self.in_range
                .keys()
                .filter(|avatar| names.iter().any(|name| is_name_of(name, avatar)))
                .cloned()
                .collect()
        } else {
            self.waiting.iter().cloned().collect()
        };
        addressed
            .into_iter()
            .filter_map(|avatar| {
                self.goodbye_said.insert(avatar.clone(), timestamp);
                self.waiting
                    .remove(&avatar)
                    .then_some(GoodbyeAction::Close(avatar))
            })
            .collect()
    }

    /// process something said by somebody else
    fn handle_message(
        &mut self,
        name: &str,
        message: &str,
        timestamp: Option<time::PrimitiveDateTime>,
    ) -> Option<GoodbyeAction> {
        let key = name.to_lowercase();
        let entered = *self.in_range.get(&key)?;
        let farewell = classify_farewell(message);
        if !matches!(farewell, Some(Farewell::Leaving | Farewell::Group))
            && self.waiting.contains(&key)
            && is_retraction(message)
        {
            tracing::debug!("{name} is not leaving after all");
            self.waiting.remove(&key);
            return Some(GoodbyeAction::Close(key));
        }
        let farewell = farewell?;
        tracing::debug!("Found farewell by {name}: {farewell:?}");
        let is_reply = self.last_farewell.as_ref().is_some_and(|(speaker, time)| {
            *speaker != key && is_within(*time, timestamp, REPLY_TIME)
        });
        self.last_farewell = Some((key.clone(), timestamp));
        let is_leaving = match farewell {
            Farewell::Leaving | Farewell::Group => true,
            Farewell::GroupOrHello => !is_within(entered, timestamp, HELLO_TIME),
            Farewell::Bare => !is_reply,
            Farewell::ThoseLeaving | Farewell::Named(_) | Farewell::Vague => false,
        };
        let has_goodbye = self
            .goodbye_said
            .get(&key)
            .is_some_and(|said| is_within(*said, timestamp, GOODBYE_TIME));
        if !is_leaving || has_goodbye || !self.waiting.insert(key) {
            return None;
        }
        Some(GoodbyeAction::Show {
            name: name.to_string(),
            message: message.to_string(),
            farewell,
        })
    }
}

/// escape text for the body of a notification
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The main behaviour of the binary should go here
#[instrument]
async fn do_stuff() -> Result<(), crate::Error> {
    let options = <Options as clap::Parser>::parse();
    tracing::debug!("{:#?}", options);

    // The instance name passed in may carry a grid suffix (e.g. ".second_life_beta") so
    // that per-grid log directories and greeting state stay separate. An avatar's chat-log
    // name never contains a '.', so the part before the first '.' is the clean avatar name
    // used for self-greeting matching.
    let clean_avatar_name = options
        .avatar_name
        .split('.')
        .next()
        .unwrap_or(&options.avatar_name)
        .to_string();

    let Some(db_path) = dirs2::config_dir() else {
        return Err(crate::Error::CouldNotDetermineDatabaseStorageDir);
    };
    let db_path = db_path.join(clap::crate_name!());
    let db_path = db_path.join(&options.avatar_name);
    fs_err::create_dir_all(&db_path).map_err(crate::Error::CreateDbDirError)?;

    let db = redb::Database::create(db_path.join("last_seen.redb"))?;

    let avatar_dir = avatar_log_dir(&options.avatar_name)?;

    let local_chat_log_file = avatar_dir.join("chat.txt");

    if !local_chat_log_file.exists() {
        tracing::error!(
            "Local chat log {} does not exist for this avatar",
            local_chat_log_file.display()
        );
        return Err(crate::Error::LocalChatFileNotFound(local_chat_log_file));
    }

    let mut lines = linemux::MuxedLines::new().map_err(crate::Error::MuxedLinesError)?;

    lines
        .add_file(local_chat_log_file)
        .await
        .map_err(crate::Error::MuxedLinesAddFileError)?;

    let mut last_line: Option<String> = None;

    let (tx, mut rx) = tokio::sync::mpsc::channel(16);

    let join_handle = tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Err(e) = tx.send(line).await {
                tracing::error!("Error sending line: {:?}", e);
            }
        }
    });

    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);

    let join_handle2 = tokio::spawn(async move {
        loop {
            match tokio::time::timeout(std::time::Duration::from_millis(1), rx.recv()).await {
                Err(tokio::time::error::Elapsed { .. }) => {
                    if let Some(ref ll) = last_line {
                        if let Err(e) = tx2.send(ll.clone()).await {
                            tracing::error!("Error sending line (tx2): {:?}", e);
                        }
                        last_line = None;
                    }
                }
                Ok(Some(line)) => {
                    last_line = if let Some(ref ll) = last_line {
                        if line.line().starts_with(' ') || line.line() == "" {
                            Some(format!("{}\n{}", ll, line.line()))
                        } else {
                            if let Err(e) = tx2.send(ll.clone()).await {
                                tracing::error!("Error sending line (tx2): {:?}", e);
                            }
                            Some(line.line().to_string())
                        }
                    } else {
                        Some(line.line().to_string())
                    };
                }
                _ => {
                    break;
                }
            }
        }
    });

    let mut notify_handles: BTreeMap<String, notify_rust::NotificationHandle> = BTreeMap::new();
    let mut goodbye_handles: BTreeMap<String, notify_rust::NotificationHandle> = BTreeMap::new();
    let mut goodbye_tracker = GoodbyeTracker::default();
    let mut last_seen_in_chat_range: BTreeMap<String, time::PrimitiveDateTime> = BTreeMap::new();

    {
        let read_txn = db.begin_read()?;
        if let Ok(table) = read_txn.open_table(LAST_SEEN_TABLE) {
            drop(table.iter().map(|mut range| {
                for item in range.by_ref() {
                    let (key, value) = item?;
                    let name = key.value();
                    let timestamp = value.value();
                    let timestamp = time::PrimitiveDateTime::parse(&timestamp, &TIME_FORMAT)?;
                    last_seen_in_chat_range.insert(name, timestamp);
                }
                Ok::<(), crate::Error>(())
            })?);
        }
    }

    while let Some(line) = rx2.recv().await {
        println!("parsing line:\n{line}");
        let parsed_line = sl_chat_log_parser::chat_log_line_parser()
            .parse(&line)
            .into_result();
        println!("parse result:\n{parsed_line:#?}");

        if let Ok(sl_chat_log_parser::ChatLogLine {
            timestamp,
            event:
                sl_chat_log_parser::ChatLogEvent::AvatarLine {
                    ref name,
                    message:
                        sl_chat_log_parser::avatar_messages::AvatarMessage::EnteredArea {
                            area: sl_types::radar::Area::ChatRange,
                            distance: _,
                        },
                },
        }) = parsed_line
        {
            let (last_seen_description, last_seen_age) = if let Some(last_seen_timestamp) =
                last_seen_in_chat_range.get(&name.to_lowercase())
            {
                if let Some(timestamp) = timestamp {
                    let last_seen_age = timestamp - *last_seen_timestamp;
                    if let Ok(std_last_seen_age) = last_seen_age.try_into() {
                        (
                            format!(
                                "Last seen {} ago ({})",
                                format_duration(std_last_seen_age),
                                last_seen_timestamp
                            ),
                            Some(last_seen_age),
                        )
                    } else {
                        (
                            format!(
                                "Could not convert last seen age to a duration: {last_seen_age}",
                            ),
                            Some(last_seen_age),
                        )
                    }
                } else {
                    (
                        "Unable to determine timestamp for current message".to_string(),
                        None,
                    )
                }
            } else {
                ("Not seen recently".to_string(), None)
            };
            if last_seen_age.is_none()
                || last_seen_age
                    .is_some_and(|last_seen_age| last_seen_age > std::time::Duration::from_secs(5))
            {
                match notify_rust::Notification::new()
                    .appname("sl-hello-goodbye")
                    .summary("New person entered chat range")
                    .body(&format!(
                        "{name} entered the chat range\n{last_seen_description}",
                    ))
                    .hint(notify_rust::Hint::Resident(true))
                    .timeout(notify_rust::Timeout::Never)
                    .show()
                {
                    Ok(notify_handle) => {
                        notify_handles.insert(name.to_string().to_lowercase(), notify_handle);
                    }
                    Err(e) => {
                        tracing::error!("Error sending notification: {:?}", e);
                    }
                }
            }
            if let Some(timestamp) = timestamp {
                last_seen_in_chat_range.insert(name.to_lowercase(), timestamp);
                write_last_seen_to_db(&db, name, &timestamp)?;
            }
        }

        if let Ok(sl_chat_log_parser::ChatLogLine {
            timestamp,
            event:
                sl_chat_log_parser::ChatLogEvent::AvatarLine {
                    ref name,
                    message:
                        sl_chat_log_parser::avatar_messages::AvatarMessage::LeftArea {
                            area: sl_types::radar::Area::ChatRange,
                        },
                },
        }) = parsed_line
        {
            if let Some(timestamp) = timestamp {
                last_seen_in_chat_range.insert(name.to_lowercase(), timestamp);
                write_last_seen_to_db(&db, name, &timestamp)?;
            }
            let name = name.to_lowercase();
            let mut to_remove = Vec::new();
            for n in notify_handles.keys() {
                if *n == name {
                    to_remove.push(name.to_string());
                }
            }
            for name in to_remove {
                if let Some(notify_handle) = notify_handles.remove(&name) {
                    notify_handle.close();
                }
            }
        }

        let goodbye_actions = parsed_line.as_ref().map_or_else(
            |_| Vec::new(),
            |parsed_line| goodbye_tracker.handle(parsed_line, &clean_avatar_name),
        );
        for action in goodbye_actions {
            match action {
                GoodbyeAction::Show {
                    name,
                    message,
                    farewell: _,
                } => {
                    let key = name.to_lowercase();
                    // it is too late to say hello now
                    if let Some(notify_handle) = notify_handles.remove(&key) {
                        notify_handle.close();
                    }
                    match notify_rust::Notification::new()
                        .appname("sl-hello-goodbye")
                        .summary("Say goodbye")
                        .body(&format!(
                            "{} is about to leave\n{}",
                            escape_markup(&name),
                            escape_markup(&message)
                        ))
                        .hint(notify_rust::Hint::Resident(true))
                        .timeout(notify_rust::Timeout::Never)
                        .show()
                    {
                        Ok(notify_handle) => {
                            goodbye_handles.insert(key, notify_handle);
                        }
                        Err(e) => {
                            tracing::error!("Error sending notification: {:?}", e);
                        }
                    }
                }
                GoodbyeAction::Close(name) => {
                    if let Some(notify_handle) = goodbye_handles.remove(&name) {
                        notify_handle.close();
                    }
                }
            }
        }

        if let Ok(sl_chat_log_parser::ChatLogLine {
            timestamp,
            event:
                sl_chat_log_parser::ChatLogEvent::AvatarLine {
                    ref name,
                    message:
                        sl_chat_log_parser::avatar_messages::AvatarMessage::Chat {
                            ref message,
                            volume,
                        },
                },
        }) = parsed_line
        {
            if *name == clean_avatar_name {
                if let Some(welcome) = classify_welcome(message) {
                    tracing::debug!("Found welcoming greeting: {welcome:?}");
                    let to_remove: Vec<String> = notify_handles
                        .keys()
                        .filter(|name| welcome.includes(name))
                        .cloned()
                        .collect();
                    for name in to_remove {
                        if let Some(notify_handle) = notify_handles.remove(&name) {
                            notify_handle.close();
                        }
                    }
                }
            } else if let Some(timestamp) = timestamp
                && volume <= sl_types::chat::ChatVolume::Say
            {
                last_seen_in_chat_range.insert(name.to_lowercase(), timestamp);
                write_last_seen_to_db(&db, name, &timestamp)?;
            }
        }

        if let Ok(sl_chat_log_parser::ChatLogLine {
            timestamp: Some(timestamp),
            event:
                sl_chat_log_parser::ChatLogEvent::AvatarLine {
                    name,
                    message:
                        sl_chat_log_parser::avatar_messages::AvatarMessage::Emote { message: _, volume },
                },
        }) = parsed_line
            && volume <= sl_types::chat::ChatVolume::Say
        {
            last_seen_in_chat_range.insert(name.to_lowercase(), timestamp);
            write_last_seen_to_db(&db, &name, &timestamp)?;
        }
    }

    join_handle.await?;
    join_handle2.await?;

    Ok(())
}

/// The main function mainly just handles setting up tracing
/// and handling any Err Results.
#[tokio::main]
async fn main() -> Result<(), Error> {
    let terminal_env_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::WARN.into())
        .parse(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_string()))?;
    let file_env_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::TRACE.into())
        .parse(std::env::var("SL_HELLO_GOODBYE_LOG").unwrap_or_else(|_| "trace".to_string()))?;
    let registry = Registry::default();
    let registry =
        registry.with(tracing_subscriber::fmt::Layer::default().with_filter(terminal_env_filter));
    let log_dir = std::env::var("SL_HELLO_GOODBYE_LOG_DIR");
    if let Ok(log_dir) = log_dir {
        let log_file = if let Ok(log_file) = std::env::var("SL_HELLO_GOODBYE_LOG_FILE") {
            log_file
        } else {
            "sl_hello_goodbye.log".to_string()
        };
        tracing::info!("Logging to {}/{}", log_dir, log_file);
        let file_appender = tracing_appender::rolling::never(log_dir, log_file);
        registry
            .with(
                tracing_subscriber::fmt::Layer::default()
                    .with_writer(file_appender)
                    .with_filter(file_env_filter),
            )
            .init();
    } else {
        registry.init();
    }
    log_panics::init();
    match do_stuff().await {
        Ok(()) => (),
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    tracing::debug!("Exiting");
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn test_format_duration() {
        for (seconds, expected) in [
            (0, "0s"),
            (1, "1s"),
            (60, "1m"),
            (3_600, "1h"),
            (86_400, "1day"),
            (172_800, "2days"),
            (2_630_016, "1month"),
            (5_260_032, "2months"),
            (31_557_600, "1year"),
            (63_115_200, "2years"),
            (3_601, "1h 1s"),
            (
                31_557_600 + 2 * 2_630_016 + 3 * 86_400 + 4 * 3_600 + 5 * 60 + 6,
                "1year 2months 3days 4h 5m 6s",
            ),
        ] {
            assert_eq!(
                format_duration(std::time::Duration::from_secs(seconds)),
                expected,
                "formatting {seconds} seconds"
            );
        }
    }

    /// check that all the messages are classified as expected
    fn assert_farewell(messages: &[&str], expected: Option<&Farewell>) {
        for message in messages {
            assert_eq!(
                classify_farewell(message).as_ref(),
                expected,
                "classifying {message:?}"
            );
        }
    }

    #[test]
    fn test_classify_leaving() {
        assert_farewell(
            &[
                "I have to go",
                "sorry, gotta run!",
                "Time for me to head out...take care everyone!",
                "I am going to get some sleep, good night everyone",
                "good night everyone, need to leave",
                "tc everyone need to head back to rl.",
                "RL calls",
                "RL is calling me",
                "off to work I go",
                "time for work, have a great weekend everyone!",
                "I have to get back to work....thanks",
                "work calls",
                "time for a nap",
                "gotta go eat... bye!",
                "ich muss zur Arbeit",
                "ab ins Bett",
                "ik moet gaan werken",
                "je dois aller travailler",
                "me voy a trabajar",
                "devo andare al lavoro",
                "It is my bedtime",
                "dinner time for me",
                "ok I'm off",
                "I’m off to bed",
                "I am going to call it a day",
                "I have to go now, friends",
                "ich muss jetzt los",
                "Ich geh schlafen",
                "bin dann mal weg",
                "ik moet gaan",
                "ik ga naar bed",
                "je dois y aller",
                "je vais me coucher",
                "me voy",
                "tengo que irme",
                "devo andare",
                "tenho que ir",
            ],
            Some(&Farewell::Leaving),
        );
    }

    #[test]
    fn test_classify_group() {
        assert_farewell(
            &[
                "Good night everyone",
                "bye all :)",
                "byeeee all",
                "tc all xx",
                "take care, everyone!",
                "bye... everyone",
                "night all",
                "bye bye y'all",
                "see you all soon",
                "good night Lark and everyone",
                "thanks for the cruise, good night all",
                "have a great weekend everyone",
                "everyone have a good evening",
                "good night everyone and have a great weekend",
                "bye all of you",
                "Gute Nacht zusammen",
                "tschüss alle",
                "Tschuess Leute",
                "schönen Abend noch euch",
                "welterusten allemaal",
                "tot ziens iedereen",
                "bonne nuit à tous",
                "à bientôt tout le monde",
                "a bientot tout le monde",
                "buenas noches a todos",
                "adiós amigos",
                "buona notte a tutti",
                "boa noite pessoal",
            ],
            Some(&Farewell::Group),
        );
    }

    #[test]
    fn test_classify_group_or_hello() {
        assert_farewell(
            &[
                "Merry Christmas everyone",
                "Happy New Year all!",
                "a happy new year to you all",
                "happy holidays everybody",
                "frohe Weihnachten alle",
                "guten Rutsch euch",
                "joyeux Noël à tous",
                "bonne année tout le monde",
                "feliz año nuevo a todos",
                "gelukkig nieuwjaar allemaal",
                "buon Natale a tutti",
                "ciao a tutti",
                "salut à tous",
            ],
            Some(&Farewell::GroupOrHello),
        );
    }

    #[test]
    fn test_classify_those_leaving() {
        assert_farewell(
            &[
                "take care those leaving",
                "take care everyone leaving!",
                "good night everyone who is leaving",
                "bye all who are leaving xx",
                "tc all heading out",
                "have a good night those who leave",
                "take care people who leave",
                "sweet dreams all who are leaving and have a great xmas",
                "merry christmas Lark and all who leave",
                "happy new year to everyone who is leaving",
                "bye Lark & folks who're leaving!",
                "nini to all departing folks",
                "nini who is going",
                "those leaving take care, and thanks for coming",
                "good night to all of you who have to go",
                "gute Nacht allen die gehen",
                "welterusten iedereen die weggaat",
                "bonne nuit à tous ceux qui partent",
                "buenas noches a todos los que se van",
            ],
            Some(&Farewell::ThoseLeaving),
        );
    }

    #[test]
    fn test_classify_named() {
        for (message, names) in [
            ("bye Lark", vec!["lark"]),
            ("good night, Lark", vec!["lark"]),
            ("take care Lark and Brandy", vec!["lark", "brandy"]),
            (
                "Good night Lark, Brandy & Andy :)",
                vec!["lark", "brandy", "andy"],
            ),
            ("tc Lark xx", vec!["lark"]),
            ("bye Lark, see you tomorrow", vec!["lark"]),
            ("have a good night Lark", vec!["lark"]),
            ("gute Nacht Lark und Brandy", vec!["lark", "brandy"]),
            ("bonne nuit Zoé", vec!["zoe"]),
        ] {
            assert_eq!(
                classify_farewell(message),
                Some(Farewell::Named(
                    names.into_iter().map(ToString::to_string).collect()
                )),
                "classifying {message:?}"
            );
        }
    }

    #[test]
    fn test_classify_bare_and_vague() {
        assert_farewell(
            &[
                "bye",
                "Bye bye :)",
                "tc",
                "nini",
                "night!",
                "good night for now",
                "good night, thanks for the ride",
                "see you soon",
                "tschüss",
                "doei",
                "hasta luego",
            ],
            Some(&Farewell::Bare),
        );
        assert_farewell(
            &["ciao", "have a good night", "enjoy the rest of the evening"],
            Some(&Farewell::Vague),
        );
    }

    #[test]
    fn test_classify_no_farewell() {
        assert_farewell(
            &[
                "",
                "off to get the list",
                "am off to get the list",
                "good to see you",
                "nice to see you all",
                "enjoy your dinner",
                "enjoy your dinner, Lark",
                "I am going to head to the start",
                "Brandy",
                "hello everyone",
                "hello everyone, happy new year",
                "good evening everyone",
                "guten Abend zusammen",
                "bonsoir à tous",
                "happy christmas, hope you get all the bacon",
                "do you have to go?",
                "you have to go left there",
                "you have to go",
                "one more song before I have to go",
                "I don't have to go",
                "I will take care of that",
                "that was a good night",
                "what a night everyone",
                "they have one hair style for all the guys",
                "I have to go see the shop",
                "I have to go as fast as I can",
                "I have to work today",
                "gotta work on my beachings",
                "you need to get back to work",
                "brb, dinner time",
                "RL calls, afk for a while",
                "brb",
                "going to relog, brb",
                "afk",
                "bisous",
                "besos",
            ],
            None,
        );
    }

    /// the avatar name of the user in the tests
    const OWN_NAME: &str = "Own Avatar";

    /// process lines of the form seconds, name and message, return the actions of
    /// the last one
    fn track(tracker: &mut GoodbyeTracker, lines: &[(i64, &str, &str)]) -> Vec<GoodbyeAction> {
        let start = time::macros::datetime!(2026-01-01 12:00:00);
        lines
            .iter()
            .map(|(seconds, name, message)| {
                let message = sl_chat_log_parser::avatar_messages::avatar_message_parser()
                    .parse(message)
                    .into_result()
                    .unwrap_or(sl_chat_log_parser::avatar_messages::AvatarMessage::CameOnline);
                let line = sl_chat_log_parser::ChatLogLine {
                    timestamp: Some(start + time::Duration::seconds(*seconds)),
                    event: sl_chat_log_parser::ChatLogEvent::AvatarLine {
                        name: (*name).to_string(),
                        message,
                    },
                };
                tracker.handle(&line, OWN_NAME)
            })
            .last()
            .unwrap_or_default()
    }

    /// check if the actions are exactly one notification for the given avatar
    fn shows(actions: &[GoodbyeAction], expected: &str) -> bool {
        matches!(actions, [GoodbyeAction::Show { name, .. }] if name == expected)
    }

    /// a tracker with two avatars in chat range for a while
    fn tracker_with_lark_and_brandy() -> GoodbyeTracker {
        let mut tracker = GoodbyeTracker::default();
        track(
            &mut tracker,
            &[
                (0, "Birdy (Lark Resident)", "entered chat range (5.00 m)."),
                (0, "Brandy Resident", "entered chat range (5.00 m)."),
            ],
        );
        tracker
    }

    #[test]
    fn test_goodbye_closed_by_own_farewell() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert!(
            shows(
                &track(
                    &mut tracker,
                    &[(600, "Birdy (Lark Resident)", "I have to go")]
                ),
                "Birdy (Lark Resident)"
            ),
            "announcement shows a notification"
        );
        assert_eq!(
            track(&mut tracker, &[(605, OWN_NAME, "bye Brandy")]),
            [],
            "a goodbye to somebody else does not close it"
        );
        assert_eq!(
            track(&mut tracker, &[(610, OWN_NAME, "take care Lark")]),
            [GoodbyeAction::Close("birdy (lark resident)".to_string())]
        );
        assert_eq!(
            track(&mut tracker, &[(620, "Birdy (Lark Resident)", "night all")]),
            [],
            "no second notification after the goodbye"
        );
    }

    #[test]
    fn test_goodbye_closed_by_leaving() {
        for leaving in ["left chat range.", "left the region.", "is offline."] {
            let mut tracker = tracker_with_lark_and_brandy();
            assert_eq!(
                track(
                    &mut tracker,
                    &[
                        (600, "Brandy Resident", "bye all"),
                        (610, "Brandy Resident", leaving),
                    ]
                ),
                [GoodbyeAction::Close("brandy resident".to_string())],
                "{leaving}"
            );
        }
    }

    #[test]
    fn test_goodbye_group_closes_all() {
        for own in [
            "good night everyone",
            "take care everyone who is leaving",
            "bye",
            "have a good night",
            "gute Nacht",
        ] {
            let mut tracker = tracker_with_lark_and_brandy();
            assert_eq!(
                track(
                    &mut tracker,
                    &[
                        (600, "Brandy Resident", "bye all"),
                        (605, "Birdy (Lark Resident)", "I have to go too"),
                        (610, OWN_NAME, own),
                    ]
                ),
                [
                    GoodbyeAction::Close("birdy (lark resident)".to_string()),
                    GoodbyeAction::Close("brandy resident".to_string())
                ],
                "{own}"
            );
        }
    }

    #[test]
    fn test_is_retraction() {
        for (message, expected) in [
            ("nvm staying a bit longer lol", true),
            ("I stay a little longer", true),
            ("but will stay a bit more", true),
            ("nevermind...Have to stay for this one", true),
            ("oh wait...not leaving during this song", true),
            ("can't leave with this song going lol", true),
            ("still here for at least 15 mins", true),
            ("JK!", true),
            ("ich bleib noch ein bisschen", true),
            ("wish I could stay", false),
            ("would have loved to stay a bit longer", false),
            ("thought I would get to stay longer", false),
            ("feel free to stay as long as you like", false),
            ("I have to run, but stay and party", false),
            ("are you staying a bit longer?", false),
            ("stay safe", false),
            ("I love this song", false),
        ] {
            assert_eq!(is_retraction(message), expected, "{message:?}");
        }
    }

    #[test]
    fn test_goodbye_closed_by_retraction() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert_eq!(
            track(
                &mut tracker,
                &[
                    (600, "Brandy Resident", "bye all"),
                    (605, "Birdy (Lark Resident)", "I'm staying a bit longer"),
                ]
            ),
            [],
            "said by somebody else"
        );
        assert_eq!(
            track(
                &mut tracker,
                &[(610, "Brandy Resident", "nvm, I'll stay a bit longer")]
            ),
            [GoodbyeAction::Close("brandy resident".to_string())]
        );
        assert!(
            shows(
                &track(&mut tracker, &[(700, "Brandy Resident", "ok, bye all")]),
                "Brandy Resident"
            ),
            "leaving after all"
        );
    }

    #[test]
    fn test_goodbye_not_shown_twice() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert_eq!(
            track(
                &mut tracker,
                &[
                    (600, "Brandy Resident", "I have to go"),
                    (605, "Brandy Resident", "bye all"),
                ]
            ),
            []
        );
    }

    #[test]
    fn test_goodbye_bare_farewell() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert!(
            shows(
                &track(&mut tracker, &[(600, "Brandy Resident", "good night")]),
                "Brandy Resident"
            ),
            "unprompted"
        );
        assert_eq!(
            track(
                &mut tracker,
                &[(610, "Birdy (Lark Resident)", "good night")]
            ),
            [],
            "as a reply"
        );
        assert!(
            shows(
                &track(
                    &mut tracker,
                    &[(900, "Birdy (Lark Resident)", "good night")]
                ),
                "Birdy (Lark Resident)"
            ),
            "long after the last farewell"
        );
    }

    #[test]
    fn test_goodbye_ignores_objects_and_shouts() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert_eq!(
            track(&mut tracker, &[(600, "Greeter", "good night everyone")]),
            []
        );
        assert_eq!(
            track(
                &mut tracker,
                &[(600, "Brandy Resident", "shouts: good night everyone")]
            ),
            []
        );
    }

    #[test]
    fn test_goodbye_seasonal_wish_can_be_hello() {
        let mut tracker = tracker_with_lark_and_brandy();
        assert_eq!(
            track(
                &mut tracker,
                &[(60, "Brandy Resident", "happy new year everyone")]
            ),
            [],
            "just arrived"
        );
        assert!(
            shows(
                &track(
                    &mut tracker,
                    &[(600, "Brandy Resident", "happy new year everyone")]
                ),
                "Brandy Resident"
            ),
            "here for a while"
        );
    }

    #[test]
    fn test_is_name_of() {
        for (name, expected) in [
            ("lark", true),
            ("birdy", true),
            ("b", true),
            ("k", false),
            ("", false),
            ("brandy", false),
        ] {
            assert_eq!(
                is_name_of(name, "Birdy (Lark Resident)"),
                expected,
                "{name:?}"
            );
        }
    }

    /// what happened after a goodbye notification in [`replay_log`]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Outcome {
        /// left within five minutes and stayed away
        Left,
        /// left within five minutes but was back within ten
        Returned,
        /// did not leave within five minutes
        Stayed,
        /// not known since the user teleported
        Unknown,
    }

    /// replay a part of a chat log and return the notifications with their outcome
    fn replay_part(part: &[String], own_name: &str) -> Vec<(Farewell, String, Outcome)> {
        use sl_chat_log_parser::avatar_messages::AvatarMessage;

        let mut tracker = GoodbyeTracker::default();
        let mut results = Vec::new();
        // time of the notification, time of leaving, classification and message
        let mut open: BTreeMap<String, (time::PrimitiveDateTime, Farewell, String)> =
            BTreeMap::new();
        let mut gone: BTreeMap<String, (time::PrimitiveDateTime, Farewell, String)> =
            BTreeMap::new();
        for line in part {
            if line.contains("  Second Life: Teleport completed") {
                for (_, farewell, message) in std::mem::take(&mut open).into_values() {
                    results.push((farewell, message, Outcome::Unknown));
                }
                continue;
            }
            let Ok(parsed) = sl_chat_log_parser::chat_log_line_parser()
                .parse(line)
                .into_result()
            else {
                continue;
            };
            let Some(now) = parsed.timestamp else {
                continue;
            };
            if let sl_chat_log_parser::ChatLogEvent::AvatarLine { name, message } = &parsed.event {
                let key = name.to_lowercase();
                match message {
                    AvatarMessage::LeftArea {
                        area: sl_types::radar::Area::ChatRange | sl_types::radar::Area::Region,
                    }
                    | AvatarMessage::WentOffline => {
                        if let Some((shown, farewell, message)) = open.remove(&key) {
                            if now - shown <= time::Duration::minutes(5) {
                                gone.insert(key, (now, farewell, message));
                            } else {
                                results.push((farewell, message, Outcome::Stayed));
                            }
                        }
                    }
                    AvatarMessage::EnteredArea {
                        area: sl_types::radar::Area::ChatRange | sl_types::radar::Area::Region,
                        ..
                    } => {
                        if let Some((left, farewell, message)) = gone.remove(&key) {
                            let outcome = if now - left <= time::Duration::minutes(10) {
                                Outcome::Returned
                            } else {
                                Outcome::Left
                            };
                            results.push((farewell, message, outcome));
                        }
                    }
                    _ => (),
                }
            }
            for action in tracker.handle(&parsed, own_name) {
                if let GoodbyeAction::Show {
                    name,
                    message,
                    farewell,
                } = action
                    && let Some((_, farewell, message)) =
                        open.insert(name.to_lowercase(), (now, farewell, message))
                {
                    results.push((farewell, message, Outcome::Stayed));
                }
            }
        }
        for (_, farewell, message) in open.into_values() {
            results.push((farewell, message, Outcome::Stayed));
        }
        for (_, farewell, message) in gone.into_values() {
            results.push((farewell, message, Outcome::Left));
        }
        results
    }

    /// replays the chat log in SL_HELLO_GOODBYE_REPLAY_LOG for the avatar in
    /// SL_HELLO_GOODBYE_REPLAY_AVATAR and prints how many of the people with a
    /// goodbye notification actually left
    ///
    /// Does nothing without a log since the pre-commit hook runs ignored tests
    /// too.
    #[test]
    #[ignore = "needs a real chat log"]
    fn replay_log() -> Result<(), Box<dyn std::error::Error>> {
        let Ok(log) = std::env::var("SL_HELLO_GOODBYE_REPLAY_LOG") else {
            println!("SL_HELLO_GOODBYE_REPLAY_LOG is not set, nothing to replay");
            return Ok(());
        };
        let log = fs_err::read(log)?;
        let own_name = std::env::var("SL_HELLO_GOODBYE_REPLAY_AVATAR")?;
        let mut lines: Vec<String> = Vec::new();
        for line in String::from_utf8_lossy(&log).lines() {
            match lines.last_mut() {
                Some(last) if line.is_empty() || line.starts_with(' ') => {
                    last.push('\n');
                    last.push_str(line);
                }
                _ => lines.push(line.to_string()),
            }
        }
        let threads = std::thread::available_parallelism()?.get().div_ceil(2);
        let mut counts: BTreeMap<(String, Outcome), usize> = BTreeMap::new();
        std::thread::scope(|scope| {
            let handles: Vec<_> = lines
                .chunks(lines.len().div_ceil(threads).max(1))
                .map(|part| scope.spawn(|| replay_part(part, &own_name)))
                .collect();
            for handle in handles {
                for (farewell, message, outcome) in handle.join().unwrap_or_default() {
                    println!("{outcome:?}\t{farewell:?}\t{message}");
                    *counts
                        .entry((format!("{farewell:?}"), outcome))
                        .or_default() += 1;
                }
            }
        });
        println!("{counts:#?}");
        Ok(())
    }

    #[test]
    fn test_classify_welcome_everyone() {
        for message in [
            "hello",
            "Hello!",
            "Hallo",
            "Ahoy :)",
            "hi",
            "hello. Nice place",
            "Hello everyone",
            "hallo zusammen!",
            "hello John and everyone",
        ] {
            let welcome = classify_welcome(message);
            assert_eq!(welcome, Some(Welcome::Everyone), "welcome in {message:?}");
            assert!(welcome.is_some_and(|welcome| welcome.includes("lark resident")));
        }
    }

    #[test]
    fn test_classify_welcome_nobody() {
        for message in ["", "history is fun", "john said hello"] {
            assert_eq!(classify_welcome(message), None, "welcome in {message:?}");
        }
    }

    #[test]
    fn test_classify_welcome_named() {
        for (message, expected) in [
            ("hello john", vec!["john"]),
            ("hello john and paul", vec!["john", "paul"]),
            ("hello john, paul and mary", vec!["john", "paul", "mary"]),
            ("Hallo John und Mary!", vec!["john", "mary"]),
            ("wb Brandy", vec!["brandy"]),
            ("welcome back Andy & Sandy :)", vec!["andy", "sandy"]),
            ("hello john, how are you?", vec!["john", "how are you"]),
        ] {
            let expected = Welcome::Named(expected.into_iter().map(String::from).collect());
            assert!(!expected.includes("lark resident"));
            assert_eq!(
                classify_welcome(message),
                Some(expected),
                "welcome in {message:?}"
            );
        }
    }
}
