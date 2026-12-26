//! The settings a plugin declares, and the values a monitor has for them.
//!
//! The form of a monitor is built from the declarations. The values are kept as JSON, and are read against the
//! declarations of now whenever they are used, since a plugin may have changed them after they were saved.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::monitor::Unreadable;

/// Reads a text setting, or says why it cannot be used.
pub type Reader = fn(&str) -> Result<(), Unreadable>;

/// A setting that a plugin takes.
#[derive(Clone, Debug)]
pub struct Setting {
    /// Its name in the kept values: small letters, digits and `_`. It never gets another meaning.
    pub id: String,
    /// What the form calls it.
    pub label: String,
    /// A line below the field, or nothing.
    pub help: String,
    /// Whether a text may not be empty. A number and a choice always have a value.
    pub required: bool,
    /// What a new monitor starts with, and one that was saved before there was this setting.
    pub starts: Value,
    pub field: Field,
    /// Whether it says where a check goes. When it changes, the kept secrets are asked for again: else whoever has the
    /// form open could have them sent to a place of theirs.
    pub leads: bool,
}

/// What a setting holds, and its limits.
#[derive(Clone, Debug)]
pub enum Field {
    /// One line of text.
    Text {
        /// The most characters.
        longest: usize,
        /// Shown in an empty field, or nothing.
        example: String,
        /// What else the text must be, for a plugin that is compiled in.
        reads: Option<Reader>,
    },
    /// One line of text that no page shows: the form tells only whether one is kept.
    Secret {
        /// The most characters.
        longest: usize,
    },
    Number {
        least: i64,
        most: i64,
    },
    /// One of several texts, each with what the form calls it.
    Choice(Vec<(String, String)>),
    Flag,
}

impl Setting {
    /// A text of at most `longest` characters, empty at the start.
    pub fn text(id: &str, label: &str, longest: usize) -> Self {
        let field = Field::Text {
            longest,
            example: String::new(),
            reads: None,
        };
        Self::new(id, label, Value::Text(String::new()), field)
    }

    /// A secret of at most `longest` characters.
    pub fn secret(id: &str, label: &str, longest: usize) -> Self {
        Self::new(id, label, Value::Text(String::new()), Field::Secret { longest })
    }

    /// A whole number within `least..=most`.
    pub fn number(id: &str, label: &str, least: i64, most: i64, starts: i64) -> Self {
        Self::new(id, label, Value::Number(starts), Field::Number { least, most })
    }

    /// One of `choices`, each a value and its label; the first at the start.
    pub fn choice(id: &str, label: &str, choices: &[(&str, &str)]) -> Self {
        let choices: Vec<(String, String)> = choices
            .iter()
            .map(|(value, label)| ((*value).into(), (*label).into()))
            .collect();
        let first = choices.first().map(|(value, _)| value.clone()).unwrap_or_default();
        Self::new(id, label, Value::Text(first), Field::Choice(choices))
    }

    /// Something that holds or not.
    pub fn flag(id: &str, label: &str, starts: bool) -> Self {
        Self::new(id, label, Value::Flag(starts), Field::Flag)
    }

    fn new(id: &str, label: &str, starts: Value, field: Field) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            help: String::new(),
            required: false,
            starts,
            field,
            leads: false,
        }
    }

    #[must_use]
    pub fn help(mut self, help: &str) -> Self {
        self.help = help.into();
        self
    }

    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The same setting, which says where a check goes.
    #[must_use]
    pub fn leads(mut self) -> Self {
        self.leads = true;
        self
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.field, Field::Secret { .. })
    }

    #[must_use]
    pub fn starts(mut self, text: &str) -> Self {
        self.starts = Value::Text(text.into());
        self
    }

    /// The same setting, of a text: `text` is shown while the field is empty.
    #[must_use]
    pub fn example(mut self, text: &str) -> Self {
        if let Field::Text { example, .. } = &mut self.field {
            *example = text.into();
        }
        self
    }

    /// The same setting, of a text, which `reader` must read too, unless it is empty and may be.
    #[must_use]
    pub fn read_by(mut self, reader: Reader) -> Self {
        if let Field::Text { reads, .. } = &mut self.field {
            *reads = Some(reader);
        }
        self
    }

    /// Whether `value` is one this setting takes, or why not.
    pub fn judge(&self, value: &Value) -> Result<(), String> {
        match (&self.field, value) {
            (Field::Text { longest, .. } | Field::Secret { longest }, Value::Text(text)) => {
                let reads = match &self.field {
                    Field::Text { reads, .. } => *reads,
                    _ => None,
                };
                if text.trim().is_empty() {
                    return if self.required {
                        Err(format!("{} is required.", self.label))
                    } else {
                        Ok(())
                    };
                }
                if text.chars().count() > *longest {
                    return Err(format!("{}: at most {longest} characters.", self.label));
                }
                if text.contains(['\n', '\r']) {
                    return Err(format!("{}: write it in one line.", self.label));
                }
                reads.map_or(Ok(()), |reads| reads(text).map_err(|wrong| wrong.to_string()))
            }
            (Field::Number { least, most }, Value::Number(number)) => {
                if (least..=most).contains(&number) {
                    Ok(())
                } else {
                    Err(format!("{}: a number from {least} to {most}.", self.label))
                }
            }
            (Field::Choice(choices), Value::Text(text)) if choices.iter().any(|(value, _)| value == text) => Ok(()),
            (Field::Choice(_), Value::Text(_)) => Err(format!("{}: not one of the choices.", self.label)),
            (Field::Flag, Value::Flag(_)) => Ok(()),
            _ => Err(format!("{}: not the kind of value it takes.", self.label)),
        }
    }
}

/// The value of a setting.
///
/// The names of the variants are kept with an open page, whose format does not describe itself. The database has plain
/// JSON instead: see [`Settings::to_json`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Value {
    Text(String),
    Number(i64),
    Flag(bool),
}

/// The values of a monitor's settings, by their ids.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings(BTreeMap<String, Value>);

impl Settings {
    /// What a new monitor starts with.
    pub fn starting(declared: &[Setting]) -> Self {
        let values = declared.iter().map(|one| (one.id.clone(), one.starts.clone()));
        Self(values.collect())
    }

    /// These values as `declared` has them now: one that is missing gets what it starts with, and one that is not
    /// declared is left out. None is changed to fit, which [`judge`](Self::judge) tells.
    #[must_use]
    pub fn as_declared(&self, declared: &[Setting]) -> Self {
        let value = |one: &Setting| self.0.get(&one.id).unwrap_or(&one.starts).clone();
        Self(declared.iter().map(|one| (one.id.clone(), value(one))).collect())
    }

    /// These values as a form can show them: as [`as_declared`](Self::as_declared), and one of another type than its
    /// setting takes gives way to what the setting starts with, since no field could hold it.
    #[must_use]
    pub fn in_form(&self, declared: &[Setting]) -> Self {
        let mut settings = self.as_declared(declared);
        for one in declared {
            let same = settings.get(&one.id).map(std::mem::discriminant) == Some(std::mem::discriminant(&one.starts));
            if !same {
                settings.0.insert(one.id.clone(), one.starts.clone());
            }
        }
        settings
    }

    /// Whether every value is one its setting takes, or why the first is not.
    pub fn judge(&self, declared: &[Setting]) -> Result<(), String> {
        declared.iter().try_for_each(|one| match self.0.get(&one.id) {
            Some(value) => one.judge(value),
            None => Err(format!("{} is missing.", one.label)),
        })
    }

    /// The first of `declared` that does not take the value it has here: for kept settings, of which a reason may tell
    /// the label and never the value, since it may be a secret of an older declaration.
    pub fn unfit<'d>(&self, declared: &'d [Setting]) -> Option<&'d Setting> {
        declared
            .iter()
            .find(|one| self.0.get(&one.id).is_none_or(|value| one.judge(value).is_err()))
    }

    /// The text `id`, empty when there is none.
    pub fn text(&self, id: &str) -> &str {
        match self.0.get(id) {
            Some(Value::Text(text)) => text,
            _ => "",
        }
    }

    /// The number `id`, 0 when there is none.
    pub fn number(&self, id: &str) -> i64 {
        match self.0.get(id) {
            Some(Value::Number(number)) => *number,
            _ => 0,
        }
    }

    /// The truth `id`, `false` when there is none.
    pub fn flag(&self, id: &str) -> bool {
        matches!(self.0.get(id), Some(Value::Flag(true)))
    }

    pub fn get(&self, id: &str) -> Option<&Value> {
        self.0.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Value> {
        self.0.get_mut(id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Value> {
        self.0.remove(id)
    }

    pub fn set(&mut self, id: &str, value: impl Into<Value>) {
        self.0.insert(id.into(), value.into());
    }

    /// The same settings, with `value` as `id`.
    #[must_use]
    pub fn with(mut self, id: &str, value: impl Into<Value>) -> Self {
        self.set(id, value);
        self
    }

    /// A JSON object, as the database has them.
    pub fn to_json(&self) -> String {
        serde_json::Value::Object(self.to_object()).to_string()
    }

    /// The same, as a program has them.
    pub fn to_object(&self) -> serde_json::Map<String, serde_json::Value> {
        self.0
            .iter()
            .map(|(id, value)| {
                let value = match value {
                    Value::Text(text) => text.as_str().into(),
                    Value::Number(number) => (*number).into(),
                    Value::Flag(flag) => (*flag).into(),
                };
                (id.clone(), value)
            })
            .collect()
    }

    /// Reads what [`to_json`](Self::to_json) wrote. The error never repeats a value, which may be a secret.
    pub fn from_json(text: &str) -> Result<Self, NotSettings> {
        let object: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).map_err(|_| NotSettings)?;
        let value = |value: serde_json::Value| match value {
            serde_json::Value::String(text) => Ok(Value::Text(text)),
            serde_json::Value::Number(number) => number.as_i64().map(Value::Number).ok_or(NotSettings),
            serde_json::Value::Bool(flag) => Ok(Value::Flag(flag)),
            _ => Err(NotSettings),
        };
        object
            .into_iter()
            .map(|(id, found)| Ok((id, value(found)?)))
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

/// As the database has them. What cannot be read is no settings at all, so that one broken row does not keep the others
/// from being read: its monitor then misses a setting it needs, and cannot be checked.
impl From<String> for Settings {
    fn from(json: String) -> Self {
        Self::from_json(&json).unwrap_or_default()
    }
}

/// Tells the ids alone, since a value may be a secret.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<i64> for Value {
    fn from(number: i64) -> Self {
        Self::Number(number)
    }
}

impl From<bool> for Value {
    fn from(flag: bool) -> Self {
        Self::Flag(flag)
    }
}

/// Settings that are not a JSON object of texts, whole numbers and truths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotSettings;

impl fmt::Display for NotSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the settings are not a JSON object of texts, whole numbers and truths")
    }
}

impl std::error::Error for NotSettings {}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared() -> Vec<Setting> {
        vec![
            Setting::text("address", "Address", 20).required(),
            Setting::number("redirects", "Redirects", 0, 10, 5),
            Setting::choice("method", "Method", &[("GET", "GET"), ("HEAD", "HEAD")]),
            Setting::flag("strict", "Strict", true),
        ]
    }

    #[test]
    fn a_new_monitor_starts_with_what_is_declared() {
        let settings = Settings::starting(&declared());
        assert_eq!((settings.text("address"), settings.text("method")), ("", "GET"));
        assert_eq!((settings.number("redirects"), settings.flag("strict")), (5, true));
        assert_eq!(settings.judge(&declared()), Err("Address is required.".into()));
        assert_eq!(settings.with("address", "a").judge(&declared()), Ok(()));
    }

    #[test]
    fn a_value_outside_its_limits_is_refused() {
        let good = Settings::starting(&declared()).with("address", "a");
        for (id, value) in [
            ("address", Value::from(" ")),
            ("address", Value::from("a\nb")),
            ("address", Value::from("a text that is too long")),
            ("address", Value::from(1)),
            ("redirects", Value::from(11)),
            ("redirects", Value::from("5")),
            ("method", Value::from("POST")),
            ("strict", Value::from("true")),
        ] {
            let wrong = good.clone().with(id, value.clone());
            assert!(wrong.judge(&declared()).is_err(), "{id}: {value:?}");
        }
    }

    #[test]
    fn a_reader_reads_a_text_that_is_there() {
        let reader: Reader = |text| {
            if text == "good" {
                Ok(())
            } else {
                Err(Unreadable("Write good."))
            }
        };
        let setting = Setting::text("word", "Word", 20).read_by(reader);
        assert_eq!(setting.judge(&"good".into()), Ok(()));
        assert_eq!(setting.judge(&"bad".into()), Err("Write good.".into()));
        assert_eq!(setting.judge(&"".into()), Ok(()));
    }

    #[test]
    fn kept_settings_follow_what_is_declared_now() {
        let kept = Settings::default()
            .with("address", "a")
            .with("gone", 1)
            .with("redirects", "5");
        let read = kept.as_declared(&declared());
        assert_eq!((read.text("address"), read.text("method")), ("a", "GET"));
        assert_eq!(read.get("gone"), None);
        // Not bent into a number.
        assert_eq!(
            read.judge(&declared()),
            Err("Redirects: not the kind of value it takes.".into())
        );
        assert_eq!(read.unfit(&declared()).map(|one| one.id.as_str()), Some("redirects"));
        assert_eq!(kept.in_form(&declared()).number("redirects"), 5);
        assert!(read.with("redirects", 5).unfit(&declared()).is_none());
    }

    #[test]
    fn json_is_written_and_read() {
        let settings = Settings::starting(&declared()).with("address", "a \"b\"");
        let json = settings.to_json();
        assert_eq!(
            json,
            r#"{"address":"a \"b\"","method":"GET","redirects":5,"strict":true}"#
        );
        assert_eq!(Settings::from_json(&json), Ok(settings));
        for wrong in ["", "[]", r#"{"a":1.5}"#, r#"{"a":null}"#, r#"{"a":{}}"#] {
            assert_eq!(Settings::from_json(wrong), Err(NotSettings), "{wrong}");
        }
    }

    #[test]
    fn debug_tells_no_value() {
        let settings = Settings::default().with("token", "hidden");
        assert_eq!(format!("{settings:?}"), r#"{"token"}"#);
    }
}
