//! The JSON a plugin that is not compiled in is spoken to with. `docs/plugins.md` tells it to whoever writes one.
//!
//! What such a plugin says is not trusted to be well formed: each text has a limit, and so have the settings.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::checks::CheckResult;
use crate::plugins::settings::{Field, Setting, Settings, Value};
use crate::plugins::{About, Asked, Expires, Outcome, Results, Starts};

/// The version of the JSON, both ways.
const VERSION: u32 = 1;

/// The most characters of a name or a label, of a line of help or an example, and of an id.
const LABEL: usize = 100;
const LINE: usize = 500;
const ID: usize = 40;

/// The most settings, and the most choices of one.
const SETTINGS: usize = 50;
const CHOICES: usize = 200;

/// The most characters a text may have, and how many it may have unless said otherwise.
const LONGEST: usize = 10_000;
const USUAL: usize = 200;

/// The most characters of a reason.
const REASON: usize = 500;

/// What stands for a secret that a plugin wrote.
const HIDDEN: &str = "…";

/// What a plugin says of itself.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Describes {
    protocol: u32,
    name: String,
    #[serde(default)]
    settings: Vec<Declares>,
    /// What the pages show for the settings, with their ids in braces.
    address: Option<String>,
    interval_s: Option<u32>,
    timeout_s: Option<u32>,
    failures_to_open: Option<u32>,
    expires: Option<DescribesExpiry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribesExpiry {
    what: String,
    days: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Declares {
    Text {
        id: String,
        label: String,
        #[serde(default)]
        help: String,
        #[serde(default)]
        required: bool,
        #[serde(default)]
        leads: bool,
        longest: Option<usize>,
        #[serde(default)]
        example: String,
        #[serde(default)]
        starts: String,
    },
    Secret {
        id: String,
        label: String,
        #[serde(default)]
        help: String,
        #[serde(default)]
        required: bool,
        longest: Option<usize>,
    },
    Number {
        id: String,
        label: String,
        #[serde(default)]
        help: String,
        #[serde(default)]
        leads: bool,
        least: i64,
        most: i64,
        starts: i64,
    },
    Choice {
        id: String,
        label: String,
        #[serde(default)]
        help: String,
        #[serde(default)]
        leads: bool,
        choices: Vec<DeclaresChoice>,
        starts: Option<String>,
    },
    Flag {
        id: String,
        label: String,
        #[serde(default)]
        help: String,
        #[serde(default)]
        leads: bool,
        #[serde(default)]
        starts: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclaresChoice {
    value: String,
    label: String,
}

impl From<Declares> for Setting {
    fn from(declares: Declares) -> Self {
        let (mut setting, help, required, leads) = match declares {
            Declares::Text {
                id,
                label,
                help,
                required,
                leads,
                longest,
                example,
                starts,
            } => {
                let setting = Self::text(&id, &label, longest.unwrap_or(USUAL));
                (setting.example(&example).starts(&starts), help, required, leads)
            }
            Declares::Secret {
                id,
                label,
                help,
                required,
                longest,
            } => (
                Self::secret(&id, &label, longest.unwrap_or(USUAL)),
                help,
                required,
                false,
            ),
            Declares::Number {
                id,
                label,
                help,
                leads,
                least,
                most,
                starts,
            } => (Self::number(&id, &label, least, most, starts), help, false, leads),
            Declares::Choice {
                id,
                label,
                help,
                leads,
                choices,
                starts,
            } => {
                let choices: Vec<(&str, &str)> = choices
                    .iter()
                    .map(|choice| (choice.value.as_str(), choice.label.as_str()))
                    .collect();
                let setting = Self::choice(&id, &label, &choices);
                let setting = match starts {
                    Some(value) => setting.starts(&value),
                    None => setting,
                };
                (setting, help, false, leads)
            }
            Declares::Flag {
                id,
                label,
                help,
                leads,
                starts,
            } => (Self::flag(&id, &label, starts), help, false, leads),
        };
        setting.help = help;
        setting.required = required;
        setting.leads = leads;
        setting
    }
}

/// What a plugin said of itself, once it was found to be good.
#[derive(Clone, Debug)]
pub struct Described {
    pub about: About,
    address: Vec<Piece>,
}

/// A part of the address the pages show.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// The value of a setting.
    Of(String),
}

impl Described {
    /// Reads the `json` in which the plugin `id` describes itself. The error says what is wrong, for the administrator.
    pub fn read(id: &str, json: &[u8]) -> Result<Self, String> {
        let said: Describes =
            serde_json::from_slice(json).map_err(|error| format!("its description cannot be read: {error}"))?;
        if said.protocol != VERSION {
            return Err(format!("it speaks version {} and not {VERSION}", said.protocol));
        }
        line("its name", &said.name, LABEL)?;
        if said.settings.len() > SETTINGS {
            return Err(format!("it has more than {SETTINGS} settings"));
        }
        let settings: Vec<Setting> = said.settings.into_iter().map(Setting::from).collect();
        let mut ids = HashSet::new();
        for setting in &settings {
            let good = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_';
            if setting.id.is_empty() || setting.id.len() > ID || !setting.id.bytes().all(good) {
                return Err(format!(
                    "the id of a setting is not of 1 to {ID} small letters, digits and _"
                ));
            }
            if !ids.insert(setting.id.as_str()) {
                return Err(format!("it has two settings “{}”", setting.id));
            }
            of_setting(setting).map_err(|wrong| format!("its setting “{}”: {wrong}", setting.id))?;
        }
        let starts = Starts {
            interval_s: said.interval_s.unwrap_or(Starts::ASKED.interval_s),
            timeout_s: said.timeout_s.unwrap_or(Starts::ASKED.timeout_s),
            failures_to_open: said.failures_to_open.unwrap_or(Starts::ASKED.failures_to_open),
        };
        if !(30..=24 * 60 * 60).contains(&starts.interval_s)
            || !(1..=60).contains(&starts.timeout_s)
            || starts.timeout_s > starts.interval_s
            || !(1..=100).contains(&starts.failures_to_open)
        {
            return Err("interval_s is 30 to 86400, timeout_s 1 to 60, failures_to_open 1 to 100".into());
        }
        let expires = said.expires.map(|expires| Expires {
            what: expires.what,
            days: expires.days,
        });
        if let Some(expires) = &expires {
            line("what expires", &expires.what, LABEL)?;
            let days = settings.iter().find(|setting| setting.id == expires.days);
            if !days.is_some_and(|days| matches!(days.field, Field::Number { .. })) {
                return Err("the days of what expires are not one of its numbers".into());
            }
        }
        let address = match said.address {
            Some(address) => {
                line("its address", &address, LINE)?;
                pieces(&address, &settings)?
            }
            None => vec![Piece::Text(said.name.clone())],
        };
        Ok(Self {
            about: About {
                id: id.into(),
                name: said.name,
                results: Results::Asked,
                settings,
                starts,
                expires,
            },
            address,
        })
    }

    /// What the pages show for `settings`.
    pub fn address(&self, settings: &Settings) -> String {
        let text = |piece: &Piece| match piece {
            Piece::Text(text) => text.clone(),
            Piece::Of(id) => match settings.get(id) {
                Some(Value::Text(text)) => text.trim().to_owned(),
                Some(Value::Number(number)) => number.to_string(),
                Some(Value::Flag(flag)) => if *flag { "yes" } else { "no" }.to_owned(),
                None => String::new(),
            },
        };
        self.address.iter().map(text).collect()
    }

    /// The secrets that `settings` have.
    pub fn secrets(&self, settings: &Settings) -> Secrets {
        let declared = self.about.settings.iter();
        let mut secrets: Vec<String> = declared
            .filter(|setting| setting.is_secret())
            .map(|setting| settings.text(&setting.id).to_owned())
            .filter(|secret| !secret.is_empty())
            .collect();
        // One may hold another: the longer goes first, or its rest would stay.
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        Secrets(secrets)
    }
}

/// Judges what `setting` declares, but for its id.
fn of_setting(setting: &Setting) -> Result<(), String> {
    line("its label", &setting.label, LABEL)?;
    if setting.help.chars().count() > LINE {
        return Err(format!("its help has more than {LINE} characters"));
    }
    match &setting.field {
        Field::Text { longest, example, .. } => {
            if !(1..=LONGEST).contains(longest) || example.chars().count() > LINE {
                return Err(format!(
                    "longest is 1 to {LONGEST}, and an example has at most {LINE} characters"
                ));
            }
            // A required one may be empty until someone writes it.
            if setting.starts == Value::Text(String::new()) {
                return Ok(());
            }
        }
        Field::Secret { longest } => {
            return if (1..=LONGEST).contains(longest) {
                Ok(())
            } else {
                Err(format!("longest is 1 to {LONGEST}"))
            };
        }
        Field::Choice(choices) => {
            let values: HashSet<&str> = choices.iter().map(|(value, _)| value.as_str()).collect();
            if choices.is_empty() || choices.len() > CHOICES || values.len() != choices.len() {
                return Err(format!("it has 1 to {CHOICES} choices, each with another value"));
            }
            for (value, label) in choices {
                line("the value of a choice", value, LABEL)?;
                line("the label of a choice", label, LABEL)?;
            }
        }
        Field::Number { .. } | Field::Flag => {}
    }
    setting
        .judge(&setting.starts)
        .map_err(|wrong| format!("what it starts with does not fit: {wrong}"))
}

/// Whether `text` is one line of 1 to `most` characters.
fn line(what: &str, text: &str, most: usize) -> Result<(), String> {
    if text.trim().is_empty() || text.chars().count() > most || text.chars().any(char::is_control) {
        return Err(format!("{what} is not one line of 1 to {most} characters"));
    }
    Ok(())
}

/// Reads an address as `{host}:{port}`.
fn pieces(address: &str, settings: &[Setting]) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    let mut rest = address;
    while let Some((text, after)) = rest.split_once('{') {
        let (id, after) = after.split_once('}').ok_or("its address has a { without its }")?;
        match settings.iter().find(|setting| setting.id == id) {
            None => return Err("its address names a setting it does not have".into()),
            Some(setting) if setting.is_secret() => return Err("its address shows a secret".into()),
            Some(_) => {}
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(text.into()));
        }
        pieces.push(Piece::Of(id.into()));
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.into()));
    }
    Ok(pieces)
}

/// What a plugin reads to check once.
pub fn request(asked: &Asked<'_>) -> String {
    #[derive(Serialize)]
    struct Request {
        protocol: u32,
        settings: serde_json::Map<String, serde_json::Value>,
        timeout_s: u32,
    }
    let request = Request {
        protocol: VERSION,
        settings: asked.settings.to_object(),
        timeout_s: asked.timeout_s,
    };
    serde_json::to_string(&request).expect("texts, numbers and truths are JSON")
}

/// What a plugin answers to a check.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    up: Option<bool>,
    cannot_check: Option<String>,
    reason: Option<String>,
    millis: Option<u32>,
    status: Option<u16>,
    /// In seconds since the Unix epoch.
    expires_at: Option<i64>,
}

/// Reads the `json` a plugin answered to a check that began at `checked_at` and took `took` milliseconds. What it says
/// of its `secrets` is taken out.
pub fn outcome(json: &[u8], secrets: &Secrets, checked_at: i64, took: u32) -> Outcome {
    let unread = || Outcome::CannotCheck("What the plugin answered cannot be read.".into());
    let Ok(answer) = serde_json::from_slice::<Answer>(json) else {
        return unread();
    };
    let mut result = match (answer.up, answer.cannot_check) {
        (Some(true), None) => CheckResult::up(checked_at, answer.millis.unwrap_or(took)),
        (Some(false), None) => {
            let reason = answer.reason.map(|reason| secrets.taken_out_of_line(&reason));
            let reason = reason.filter(|reason| !reason.is_empty());
            CheckResult::down(
                checked_at,
                reason.unwrap_or_else(|| "The plugin gave no reason.".into()),
            )
        }
        (None, Some(reason)) => return Outcome::CannotCheck(secrets.taken_out_of_line(&reason)),
        _ => return unread(),
    };
    result.status = answer.status;
    result.expires_at = answer.expires_at.and_then(|seconds| seconds.checked_mul(1000));
    Outcome::Found(result)
}

/// The secrets of a check, the longest first. It has no `Debug`.
#[derive(Clone, Default)]
pub struct Secrets(Vec<String>);

impl Secrets {
    /// `text` without them. One that was written in another way, as encoded in a URL, is not found.
    pub fn taken_out(&self, text: &str) -> String {
        let without = |text: String, secret: &String| text.replace(secret, HIDDEN);
        self.0.iter().fold(text.to_owned(), without)
    }

    /// The same, in one line of a bounded length, for a page and an alert.
    pub fn taken_out_of_line(&self, text: &str) -> String {
        let text = self.taken_out(text);
        let mut line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        line.retain(|c| !c.is_control());
        if let Some((end, _)) = line.char_indices().nth(REASON) {
            line.truncate(end);
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(json: &serde_json::Value) -> Result<Described, String> {
        Described::read("program-test", json.to_string().as_bytes())
    }

    fn with(setting: serde_json::Value) -> serde_json::Value {
        json!({"protocol": 1, "name": "Test", "settings": [setting]})
    }

    #[test]
    fn a_description_is_read_whole() {
        let described = read(&json!({
            "protocol": 1,
            "name": "Mailbox",
            "settings": [
                {"id": "host", "type": "text", "label": "Host", "required": true, "leads": true, "example": "a.example"},
                {"id": "port", "type": "number", "label": "Port", "least": 1, "most": 65535, "starts": 993},
                {"id": "how", "type": "choice", "label": "How", "starts": "b", "help": "Which.",
                 "choices": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}]},
                {"id": "strict", "type": "flag", "label": "Strict", "starts": true},
                {"id": "password", "type": "secret", "label": "Password", "required": true}
            ],
            "address": "imap://{host}:{port}/",
            "interval_s": 300,
            "expires": {"what": "certificate", "days": "port"}
        }))
        .unwrap();
        let about = &described.about;
        assert_eq!((about.id.as_str(), about.name.as_str()), ("program-test", "Mailbox"));
        assert_eq!((about.starts.interval_s, about.starts.timeout_s), (300, 10));
        assert!(about.settings[0].required && about.settings[0].leads && !about.settings[1].leads);
        assert_eq!(about.settings[2].help, "Which.");
        let settings = Settings::starting(&about.settings)
            .with("host", " mail.example ")
            .with("password", "hunter2");
        assert_eq!(settings.text("how"), "b");
        assert!(settings.flag("strict"));
        assert_eq!(described.address(&settings), "imap://mail.example:993/");
    }

    #[test]
    fn what_does_not_fit_is_refused_with_its_place() {
        let text = |more: serde_json::Value| {
            let mut setting = json!({"id": "a", "type": "text", "label": "A"});
            setting
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            with(setting)
        };
        assert!(read(&text(json!({}))).is_ok());
        let number = json!({"id": "a", "type": "number", "label": "A", "least": 1, "most": 3, "starts": 4});
        let same = json!({"value": "a", "label": "A"});
        let choice = json!({"id": "a", "type": "choice", "label": "A", "choices": [same.clone(), same]});
        let mut twice = text(json!({}));
        let again = twice["settings"][0].clone();
        twice["settings"].as_array_mut().unwrap().push(again);
        let secret = |address: &str| {
            let mut described = with(json!({"id": "key", "type": "secret", "label": "Key"}));
            described["address"] = address.into();
            described
        };
        for (described, wrong) in [
            (json!({"protocol": 2, "name": "Test"}), "version 2"),
            (json!({"protocol": 1, "name": " "}), "its name"),
            (
                json!({"protocol": 1, "name": "Test", "colour": 1}),
                "unknown field `colour`",
            ),
            (json!({"protocol": 1, "name": "Test", "timeout_s": 61}), "timeout_s"),
            (text(json!({"id": "A b"})), "small letters"),
            (text(json!({"label": "a\nb"})), "“a”: its label"),
            (text(json!({"longest": 0})), "“a”: longest"),
            (text(json!({"longest": 2, "starts": "abc"})), "“a”: what it starts with"),
            (with(number), "“a”: what it starts with"),
            (with(choice), "“a”: it has 1 to"),
            (twice, "two settings “a”"),
            (secret("{key}"), "shows a secret"),
            (secret("{gone}"), "does not have"),
            (secret("{key"), "without its }"),
        ] {
            let error = read(&described).unwrap_err();
            assert!(error.contains(wrong), "{error}");
        }
    }

    #[test]
    fn an_answer_is_read_and_tells_no_secret() {
        let secrets = Secrets(vec!["hunter22".into(), "hunter2".into()]);
        let read = |json: &str| outcome(json.as_bytes(), &secrets, 5, 7);
        assert_eq!(read(r#"{"up": true}"#), Outcome::Found(CheckResult::up(5, 7)));
        let mut found = CheckResult::up(5, 12);
        (found.status, found.expires_at) = (Some(200), Some(9000));
        assert_eq!(
            read(r#"{"up": true, "millis": 12, "status": 200, "expires_at": 9}"#),
            Outcome::Found(found)
        );
        assert_eq!(
            read(r#"{"up": false, "reason": "No hunter22,\n no\u0007 hunter2."}"#),
            Outcome::Found(CheckResult::down(5, "No …, no …."))
        );
        assert_eq!(
            read(r#"{"cannot_check": "hunter2 is missing"}"#),
            Outcome::CannotCheck("… is missing".into())
        );
        for nonsense in [
            "",
            "up",
            "{}",
            r#"{"up": true, "cannot_check": "a"}"#,
            r#"{"up": 1}"#,
            r#"{"up": true} x"#,
        ] {
            assert_eq!(
                read(nonsense),
                Outcome::CannotCheck("What the plugin answered cannot be read.".into()),
                "{nonsense}"
            );
        }
    }
}
