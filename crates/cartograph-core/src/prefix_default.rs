//! A default that the path of a route rests on (#328, ADR-0026).

use std::fmt;

use serde::{Deserialize, Serialize};

/// A value the code states for a part of a route's path, and which another
/// place may replace: `API_V1_STR: str = "/api/v1"` in a settings class.
///
/// A relationship that rests on one holds as long as the deployment keeps it.
/// Nothing is read to find out: neither an environment variable nor an env
/// file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PrefixDefault {
    /// What it is called where it is used: `settings.API_V1_STR`, or the name of
    /// an environment variable.
    pub setting: String,
    /// The value the code states.
    pub value: String,
    /// The file that states it, repository-relative.
    pub file: String,
    /// One-based line.
    pub line: u32,
    /// What it is a default of.
    pub kind: DefaultKind,
}

/// What a [`PrefixDefault`] is a default of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum DefaultKind {
    /// A field of a settings class, which the environment may give a value.
    Setting,
    /// An environment variable: `os.getenv("API_PREFIX", "/api")`.
    EnvironmentVariable,
    /// An attribute of an ordinary class.
    Attribute,
    /// What the settings object is given where it is made:
    /// `Settings(API_V1_STR="/v2")`.
    Argument,
}

impl PrefixDefault {
    /// `settings.API_V1_STR = "/api/v1" (app/config.py:18)`.
    #[must_use]
    pub fn short(&self) -> String {
        format!(
            "{} = {:?} ({}:{})",
            self.setting, self.value, self.file, self.line
        )
    }
}

/// The clause an edge's evidence ends with.
impl fmt::Display for PrefixDefault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            setting,
            value,
            file,
            line,
            kind,
        } = self;
        match kind {
            DefaultKind::Setting => write!(
                f,
                "the prefix {value:?} is the default of {setting} in {file}:{line}, which the \
                 environment may change"
            ),
            DefaultKind::EnvironmentVariable => write!(
                f,
                "the prefix {value:?} is the default of the environment variable {setting} in \
                 {file}:{line}, which the environment may change"
            ),
            DefaultKind::Attribute => write!(
                f,
                "the prefix {value:?} is the default of {setting} in {file}:{line}, a setting \
                 that may be set otherwise"
            ),
            DefaultKind::Argument => write!(
                f,
                "the prefix {value:?} is the value {setting} is given in {file}:{line}, a \
                 setting that may be set otherwise"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stated(kind: DefaultKind) -> PrefixDefault {
        PrefixDefault {
            setting: "settings.API".to_owned(),
            value: "/api".to_owned(),
            file: "app/config.py".to_owned(),
            line: 18,
            kind,
        }
    }

    #[test]
    fn each_kind_says_what_may_change_it() {
        for (kind, expected) in [
            (
                DefaultKind::Setting,
                "the prefix \"/api\" is the default of settings.API in app/config.py:18, which \
                 the environment may change",
            ),
            (
                DefaultKind::EnvironmentVariable,
                "the prefix \"/api\" is the default of the environment variable settings.API in \
                 app/config.py:18, which the environment may change",
            ),
            (
                DefaultKind::Attribute,
                "the prefix \"/api\" is the default of settings.API in app/config.py:18, a \
                 setting that may be set otherwise",
            ),
            (
                DefaultKind::Argument,
                "the prefix \"/api\" is the value settings.API is given in app/config.py:18, a \
                 setting that may be set otherwise",
            ),
        ] {
            assert_eq!(stated(kind).to_string(), expected);
        }
        assert_eq!(
            stated(DefaultKind::Setting).short(),
            "settings.API = \"/api\" (app/config.py:18)"
        );
    }

    #[test]
    fn it_serialises_with_a_word_for_its_kind() {
        let json = serde_json::to_value(stated(DefaultKind::EnvironmentVariable)).unwrap();
        assert_eq!(json["kind"], "environment-variable");
        assert_eq!(json["line"], 18);
    }
}
