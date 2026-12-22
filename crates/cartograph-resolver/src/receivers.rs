//! The function a `TypeScript` member call reaches: `api.users.list()`.
//!
//! The member belongs to the receiver, so the receiver's value decides what is
//! called. `client.get()` on an axios instance is no call to a function of the
//! module that happens to be called `get` (#252).
//!
//! # What resolves
//!
//! The first name is resolved as any other, through the file's declarations
//! and imports. Its members are known when it is:
//!
//! - a **module**: `import * as api from "./api"`, or `export * as api`
//!   re-exported; the member is what the module exports under that name;
//! - a **class**, for its static methods;
//! - a variable holding `new Service()`, for the class's instance methods;
//! - a variable holding an **object literal**, for the functions written in
//!   it and for the names it holds (`{ get, list: fetchList, users: usersApi }`);
//! - a variable holding another of these by name.
//!
//! The variable is a `const`, or a `let` or `var` nothing reassigns. A class's
//! members include those of the class it extends. A member an object literal
//! or a function lacks is known too when one statement of the module's top
//! level gives it (`const api = {}; api.get = get`) and nothing else does.
//!
//! # What refuses
//!
//! Every other receiver: what a call returned (`axios.create()`, a factory),
//! a reassigned variable, `this`, a package. A member that is not there, that a
//! later spread or a computed key may replace, that the file assigns to
//! (`api.get = other`), or that is a class field or a getter.

use std::collections::HashMap;

use cartograph_parser::model::{
    ClassShape, FileAnalysis, MemberWrite, ObjectMember, SymbolKind, ValueShape,
};

use crate::imports::{ModuleIndex, Resolution};
use crate::urlconf::contains;

/// How many names are followed for one call. Aliases may form a cycle, and
/// spreads of spreads may branch; a call that needs more is refused.
const MAX_STEPS: usize = 100;

/// A value reached, and the file it is written in.
struct Held<'a> {
    file: &'a FileAnalysis,
    /// How `file` names it from its module scope, so that writes to its
    /// members there can be recognised. Empty when it has no such name.
    path: Vec<String>,
    what: What<'a>,
}

enum What<'a> {
    /// A function, or a variable nothing more is known of, by its name.
    Function(String),
    /// The module `file` itself, as a namespace.
    Module,
    Value(&'a ValueShape),
}

/// Whether an object has a member.
enum Member<'a> {
    Found(Held<'a>),
    Absent,
    /// It may have one, and what it is cannot be told.
    Unknown,
}

/// A file's member writes, by the object written to and then the member.
type Writes<'a> = HashMap<&'a [String], HashMap<&'a str, Vec<&'a MemberWrite>>>;

/// Finds what member calls reach.
pub(crate) struct Receivers<'i, 'a> {
    modules: &'i ModuleIndex<'a>,
    /// What is left of [`MAX_STEPS`] for the call being followed.
    steps: usize,
    /// By file. Every member followed asks whether it is written to, and a file
    /// may write to as many members as it calls.
    writes: HashMap<&'a str, Writes<'a>>,
}

impl<'i, 'a> Receivers<'i, 'a> {
    pub(crate) fn new(modules: &'i ModuleIndex<'a>) -> Self {
        Self {
            modules,
            steps: MAX_STEPS,
            writes: HashMap::new(),
        }
    }

    /// The declaration a call to `path` (`["api", "users", "list"]`) in `file`
    /// reaches, as its file and name, if the receiver's value decides it.
    pub(crate) fn member_function(
        &mut self,
        file: &FileAnalysis,
        path: &[String],
    ) -> Option<(String, String)> {
        self.steps = MAX_STEPS;
        let found = self.follow(self.modules.file(&file.path)?, path)?;
        let found = self.settle(found)?;
        match found.what {
            What::Function(name) => Some((found.file.path.clone(), name)),
            // The symbol is the member itself, by its span: a property the
            // parser did not name must not borrow a namesake's node.
            What::Value(ValueShape::Function(span)) => found
                .file
                .symbols
                .iter()
                .find(|s| s.kind == SymbolKind::Method && s.span == *span)
                .map(|s| (found.file.path.clone(), s.name.clone())),
            What::Value(_) | What::Module => None,
        }
    }

    /// The assignments in `file` that may replace the member `path` names: to
    /// it, or to a computed member of the same object.
    fn writes_to(&mut self, file: &'a FileAnalysis, path: &[String]) -> Vec<&'a MemberWrite> {
        let Some((member, object)) = path.split_last() else {
            return Vec::new();
        };
        if object.is_empty() || file.receivers.writes.is_empty() {
            return Vec::new();
        }
        let index = self.writes.entry(&file.path).or_insert_with(|| {
            let mut index = Writes::new();
            for write in &file.receivers.writes {
                if let Some((written, of)) = write.path.split_last() {
                    let members = index.entry(of).or_default();
                    members.entry(written).or_default().push(write);
                }
            }
            index
        });
        let Some(members) = index.get(object) else {
            return Vec::new();
        };
        [member.as_str(), "*"]
            .iter()
            .filter_map(|written| members.get(written))
            .flatten()
            .copied()
            .collect()
    }

    fn writes(&mut self, file: &'a FileAnalysis, path: &[String]) -> bool {
        !self.writes_to(file, path).is_empty()
    }

    /// Whether the class's own code assigns to `this.name`.
    fn writes_itself(&mut self, file: &'a FileAnalysis, class: &ClassShape, name: &str) -> bool {
        self.writes_to(file, &["this".to_owned(), name.to_owned()])
            .iter()
            .any(|write| contains(class.span, write.span))
    }

    /// The value `path` names from the module scope of `file`.
    fn follow(&mut self, file: &'a FileAnalysis, path: &[String]) -> Option<Held<'a>> {
        self.steps = self.steps.checked_sub(1)?;
        let (first, members) = path.split_first()?;
        let resolution = self.modules.resolve_typescript(file, first);
        // `file` may assign to a member of what it imports. What it assigns
        // to a member of its own name, [`Self::member`] weighs.
        let own = matches!(resolution, Resolution::Local { .. });
        if (if own { 3 } else { 2 }..=path.len()).any(|len| self.writes(file, &path[..len])) {
            return None;
        }
        let mut held = self.named(resolution, file, first)?;
        for member in members {
            held = self.member(held, member)?;
        }
        Some(held)
    }

    /// What a resolved name holds.
    fn named(
        &self,
        resolution: Resolution,
        asked_in: &FileAnalysis,
        asked: &str,
    ) -> Option<Held<'a>> {
        let (at, name) = match resolution {
            Resolution::Local { .. } => (asked_in.path.clone(), asked.to_owned()),
            Resolution::Declared { file, name, .. } => (file, name),
            Resolution::Module { file } => {
                return Some(Held {
                    file: self.modules.file(&file)?,
                    path: Vec::new(),
                    what: What::Module,
                });
            }
            _ => return None,
        };
        let file = self.modules.file(&at)?;
        let mut values = file.receivers.held.iter().filter(|h| h.name == name);
        let what = match (values.next(), values.next()) {
            (Some(only), None) => What::Value(&only.value),
            (Some(_), Some(_)) => return None,
            (None, _) => file
                .symbols
                .iter()
                .any(|s| {
                    s.name == name
                        && s.enclosing.is_none()
                        && matches!(s.kind, SymbolKind::Function | SymbolKind::Variable)
                })
                .then(|| What::Function(name.clone()))?,
        };
        Some(Held {
            file,
            path: vec![name],
            what,
        })
    }

    /// The value itself, where `held` is another name for it.
    fn settle(&mut self, mut held: Held<'a>) -> Option<Held<'a>> {
        while let What::Value(ValueShape::Reference(path)) = held.what {
            held = self.follow(held.file, path)?;
        }
        Some(held)
    }

    /// `held.member`.
    fn member(&mut self, held: Held<'a>, member: &str) -> Option<Held<'a>> {
        // An alias is a name of its own to write through.
        if self.writes(held.file, &joined(&held.path, member)) {
            return self.given_member(&held, member);
        }
        let held = self.settle(held)?;
        let path = joined(&held.path, member);
        if self.writes(held.file, &path) {
            return self.given_member(&held, member);
        }
        let file = held.file;
        match held.what {
            What::Module => {
                let resolution = self.modules.typescript_export(file, member);
                self.named(resolution, file, member)
            }
            What::Value(ValueShape::Object(members)) => {
                match self.object_member(file, &held.path, members, member) {
                    Member::Found(found) => Some(found),
                    Member::Absent | Member::Unknown => None,
                }
            }
            What::Value(ValueShape::Instance(class)) => {
                let class = self.follow(file, class)?;
                self.class_member(class, member, false)
            }
            What::Value(ValueShape::Class(_)) => self.class_member(held, member, true),
            What::Function(_) | What::Value(_) => None,
        }
    }

    /// The member one statement gives an object that lacks it:
    /// `const api = {}; api.list = list`.
    fn given_member(&mut self, held: &Held<'a>, member: &str) -> Option<Held<'a>> {
        let lacks_it = match &held.what {
            What::Value(ValueShape::Object(members)) => matches!(
                self.object_member(held.file, &held.path, members, member),
                Member::Absent
            ),
            What::Function(name) => held
                .file
                .symbols
                .iter()
                .any(|s| &s.name == name && s.kind == SymbolKind::Function),
            _ => false,
        };
        let path = joined(&held.path, member);
        let given = self.writes_to(held.file, &path);
        let [only] = given.as_slice() else {
            return None;
        };
        let value = only
            .value
            .as_ref()
            .filter(|_| lacks_it && only.path == path)?;
        Some(Held {
            file: held.file,
            path,
            what: What::Value(value),
        })
    }

    /// The last entry of an object literal that defines `name`, as evaluating
    /// the literal leaves it.
    fn object_member(
        &mut self,
        file: &'a FileAnalysis,
        path: &[String],
        members: &'a [ObjectMember],
        name: &str,
    ) -> Member<'a> {
        for entry in members.iter().rev() {
            match entry {
                ObjectMember::Property { name: key, value } if key == name => {
                    return Member::Found(Held {
                        file,
                        path: if path.is_empty() {
                            Vec::new()
                        } else {
                            joined(path, name)
                        },
                        what: What::Value(value),
                    });
                }
                ObjectMember::Property { .. } => {}
                ObjectMember::Computed => return Member::Unknown,
                ObjectMember::Spread(value) => match self.spread_member(file, value, name) {
                    Member::Absent => {}
                    known => return known,
                },
            }
        }
        Member::Absent
    }

    /// What `...value` gives an object under `name`. Only an object literal's
    /// members are all known; an instance's methods are not copied at all,
    /// but its fields are.
    fn spread_member(
        &mut self,
        file: &'a FileAnalysis,
        value: &'a ValueShape,
        name: &str,
    ) -> Member<'a> {
        let spread = Held {
            file,
            path: Vec::new(),
            what: What::Value(value),
        };
        let Some(spread) = self.settle(spread) else {
            return Member::Unknown;
        };
        if self.writes(spread.file, &joined(&spread.path, name)) {
            return Member::Unknown;
        }
        match spread.what {
            What::Value(ValueShape::Object(members)) => {
                self.object_member(spread.file, &spread.path, members, name)
            }
            _ => Member::Unknown,
        }
    }

    /// A static or an instance method of a class, or of one it extends.
    fn class_member(&mut self, class: Held<'a>, name: &str, is_static: bool) -> Option<Held<'a>> {
        let mut class = class;
        loop {
            self.steps = self.steps.checked_sub(1)?;
            class = self.settle(class)?;
            let What::Value(ValueShape::Class(shape)) = class.what else {
                return None;
            };
            let prototype = joined(&joined(&class.path, "prototype"), name);
            if shape.computed
                || self.writes(class.file, &joined(&class.path, name))
                || self.writes(class.file, &prototype)
                || self.writes_itself(class.file, shape, name)
            {
                return None;
            }
            // Overload signatures are not members, so two of one name are two
            // definitions, and the last is the one the class keeps.
            let own = shape
                .members
                .iter()
                .rfind(|m| m.name == name && m.is_static == is_static);
            if let Some(own) = own {
                return Some(Held {
                    file: class.file,
                    path: if is_static {
                        joined(&class.path, name)
                    } else {
                        Vec::new()
                    },
                    what: What::Value(&own.value),
                });
            }
            class = Held {
                file: class.file,
                path: Vec::new(),
                what: What::Value(shape.base.as_deref()?),
            };
        }
    }
}

fn joined(path: &[String], member: &str) -> Vec<String> {
    let mut joined = path.to_vec();
    joined.push(member.to_owned());
    joined
}
