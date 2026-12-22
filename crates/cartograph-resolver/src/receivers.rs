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

use cartograph_parser::model::{ClassShape, FileAnalysis, ObjectMember, SymbolKind, ValueShape};

use crate::imports::{ModuleIndex, Resolution};
use crate::urlconf::contains;

/// How many names are followed for one call. Aliases may form a cycle, and
/// spreads of spreads may branch; a call that needs more is refused.
const MAX_STEPS: usize = 100;

/// The declaration a call to `path` (`["api", "users", "list"]`) in `file`
/// reaches, as its file and name, if the receiver's value decides it.
pub(crate) fn member_function(
    modules: &ModuleIndex<'_>,
    file: &FileAnalysis,
    path: &[String],
) -> Option<(String, String)> {
    let mut lookup = Lookup {
        modules,
        steps: MAX_STEPS,
    };
    let found = lookup.follow(file, path)?;
    let found = lookup.settle(found)?;
    match found.what {
        What::Function(name) => Some((found.file.path.clone(), name)),
        // The symbol is the member itself, by its span: a property the parser
        // did not name must not borrow a namesake's node.
        What::Value(ValueShape::Function(span)) => found
            .file
            .symbols
            .iter()
            .find(|s| s.kind == SymbolKind::Method && s.span == *span)
            .map(|s| (found.file.path.clone(), s.name.clone())),
        What::Value(_) | What::Module => None,
    }
}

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

struct Lookup<'i, 'a> {
    modules: &'i ModuleIndex<'a>,
    steps: usize,
}

impl<'a> Lookup<'_, 'a> {
    /// The value `path` names from the module scope of `file`.
    fn follow(&mut self, file: &FileAnalysis, path: &[String]) -> Option<Held<'a>> {
        self.steps = self.steps.checked_sub(1)?;
        let (first, members) = path.split_first()?;
        let resolution = self.modules.resolve_typescript(file, first);
        // `file` may assign to a member of what it imports. What it assigns
        // to a member of its own name, [`Self::member`] weighs.
        let own = matches!(resolution, Resolution::Local { .. });
        if (if own { 3 } else { 2 }..=path.len()).any(|len| writes(file, &path[..len])) {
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
        if writes(held.file, &joined(&held.path, member)) {
            return self.given_member(&held, member);
        }
        let held = self.settle(held)?;
        let path = joined(&held.path, member);
        if writes(held.file, &path) {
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
        let mut given = held
            .file
            .receivers
            .writes
            .iter()
            .filter(|write| same_member(&write.path, &path));
        let (Some(only), None) = (given.next(), given.next()) else {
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
        if writes(spread.file, &joined(&spread.path, name)) {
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
                || writes(class.file, &joined(&class.path, name))
                || writes(class.file, &prototype)
                || writes_itself(class.file, shape, name)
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

/// Whether `file` assigns to the member `path` names, or to a computed member
/// of the same object. A path of one name is no member.
fn writes(file: &FileAnalysis, path: &[String]) -> bool {
    path.len() > 1
        && file
            .receivers
            .writes
            .iter()
            .any(|write| same_member(&write.path, path))
}

/// Whether the class's own code assigns to `this.name`.
fn writes_itself(file: &FileAnalysis, class: &ClassShape, name: &str) -> bool {
    let path = ["this".to_owned(), name.to_owned()];
    file.receivers
        .writes
        .iter()
        .any(|write| same_member(&write.path, &path) && contains(class.span, write.span))
}

fn same_member(write: &[String], path: &[String]) -> bool {
    let (Some((written, object)), Some((member, of))) = (write.split_last(), path.split_last())
    else {
        return false;
    };
    object == of && (written == member || written == "*")
}
