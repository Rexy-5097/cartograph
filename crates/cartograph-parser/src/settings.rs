//! What a router prefix is written with, when it is no string literal, and what
//! the names in it may hold (#328).
//!
//! ```text
//! app.include_router(api, prefix=settings.API_V1_STR)
//! settings = Settings()
//! class Settings(BaseSettings):
//!     API_V1_STR: str = "/api/v1"
//! ```
//!
//! The three are usually in three files, and a file does not know which of its
//! values another one uses for a prefix. So each Python file keeps the few facts
//! that decide one, and the resolver puts them together. Nothing here reads an
//! environment variable: only its name and the default beside it are kept.

use crate::model::Span;

/// Text put together from parts, `f"{settings.API}/users"`. One part for a plain
/// name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextExpression {
    /// The parts, from left to right.
    pub parts: Vec<TextPart>,
}

/// One part of a [`TextExpression`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextPart {
    /// Text that is written out.
    Text(String),
    /// What a name or an attribute holds.
    Read(ValueRead),
    /// `os.getenv("API_PREFIX", "/api")`.
    Environment(EnvironmentRead),
    /// Anything else.
    Unread,
}

/// A name, or an attribute of one: `PREFIX`, `settings.api.v1`,
/// `get_settings().API`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueRead {
    /// What it starts with.
    pub root: ReadRoot,
    /// The attributes read of that, in order.
    pub attributes: Vec<String>,
    /// Whether an f-string formats it. A member of a `(str, Enum)` class is then
    /// its name and not its value.
    pub formatted: bool,
}

impl ValueRead {
    /// The whole as it is written: `get_settings().API`.
    #[must_use]
    pub fn written(&self) -> String {
        let mut written = match &self.root {
            ReadRoot::Name(name) => name.clone(),
            ReadRoot::Call(callee) => format!("{callee}()"),
        };
        for attribute in &self.attributes {
            written.push('.');
            written.push_str(attribute);
        }
        written
    }
}

/// A path that a call is given, a router's prefix say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StatedPath {
    /// The path, when it is a literal.
    pub(crate) literal: Option<String>,
    /// Whether there may be one that is not a literal.
    pub(crate) unresolved: bool,
    /// What that one is written with. `None` when it may be in `**options`.
    pub(crate) expression: Option<Box<TextExpression>>,
}

impl StatedPath {
    pub(crate) fn literal(value: String) -> Self {
        Self {
            literal: Some(value),
            ..Self::default()
        }
    }

    /// One that may be there, and where is not known.
    pub(crate) fn unseen() -> Self {
        Self {
            unresolved: true,
            ..Self::default()
        }
    }

    pub(crate) fn written(expression: TextExpression) -> Self {
        Self {
            expression: Some(Box::new(expression)),
            ..Self::unseen()
        }
    }
}

/// What a [`ValueRead`] starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadRoot {
    /// A plain name.
    Name(String),
    /// A call that is given nothing, by the dotted name of what it calls.
    Call(String),
}

/// A read of an environment variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentRead {
    /// What is called, as written. Whether it is the one of `os` is for the
    /// file's imports to say.
    pub function: String,
    /// The variable's name.
    pub variable: String,
    /// The text that stands in for a variable that is not set.
    pub default: Option<String>,
}

/// What a name is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatedValue {
    /// Text, or a name that may stand for text or for an object.
    Text(TextExpression),
    /// What a call makes.
    Object(ObjectCall),
}

/// A call whose result is kept: `Settings(API="/v2")`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectCall {
    /// What is called, dotted.
    pub callee: String,
    /// The keywords, and the text each is given when it is text.
    pub keywords: Vec<(String, Option<TextExpression>)>,
    /// Whether it is given anything else: by position, `*args` or `**values`.
    pub others: bool,
    /// The line it is on.
    pub line: u32,
}

/// What a Python file says about the values of its settings and constants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingFacts {
    /// What names are given by an assignment, by where the name starts: those of
    /// the module, and in a file with routers those of its functions too. Plain
    /// literals are left out: they are string facts.
    pub assigned: Vec<(Span, StatedValue)>,
    /// The classes.
    pub classes: Vec<SettingClass>,
    /// What the module's functions that take nothing return, for those with one
    /// `return`, by the span of the function.
    pub returned: Vec<(Span, StatedValue)>,
    /// Every attribute that is set on something else than the object a method
    /// belongs to.
    pub writes: Vec<AttributeWrite>,
    /// Every environment variable that is set under a name that is written out:
    /// `os.environ["API"] = "/v2"`.
    pub environment_writes: Vec<(String, Span)>,
}

/// `settings.API = "/v2"` or `setattr(settings, name, value)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeWrite {
    /// What it is set on. `None` when the file does not say what that is.
    pub object: Option<ValueRead>,
    /// The attribute. `None` when its name is not written.
    pub attribute: Option<String>,
    /// Where.
    pub span: Span,
}

/// What a class says of the values its attributes have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingClass {
    /// Where the class is, as in its symbol.
    pub span: Span,
    /// The attributes its body states once, by a plain assignment or an
    /// annotation.
    pub fields: Vec<SettingField>,
    /// The names its body binds in any other way: a method, a nested class, an
    /// assignment in an `if`, a second one.
    pub others: Vec<String>,
    /// What its methods may give another value: `self.API = …`, and the fields
    /// that a validator is on or names.
    pub changed: Vec<String>,
    /// Whether they may change one that is not named: `setattr(self, name, …)`,
    /// a validator on `"*"`.
    pub changes_any: bool,
}

/// One attribute of a class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingField {
    /// Its name.
    pub name: String,
    /// The line it is on.
    pub line: u32,
    /// What it is given.
    pub default: FieldDefault,
    /// Whether its annotation is more than a plain type, and so may change what
    /// it is given: `Annotated[str, AfterValidator(add_slash)]`.
    pub is_converted: bool,
    /// Whether it is given its value under another name.
    pub has_alias: bool,
}

/// What an attribute is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldDefault {
    /// Nothing: `API: str`, `Field(...)`, `None`.
    Absent,
    /// A value, text or an object.
    Stated(StatedValue),
    /// Something that is not read.
    Unread,
}
