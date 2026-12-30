//! Evaluating what a request's URL is made of (#343).
//!
//! [`crate::dynamic::resolve_url`] reads the text of the URL the call writes,
//! in the scope of the module. The parser reads the syntax tree instead, and
//! records the local constants the URL goes through and the operands of a
//! chain with a call in it ([`cartograph_parser::url_values`]). This puts the
//! module's constants, its objects and its imports into that.
//!
//! The result is used only when it **starts with text**. A URL that does not
//! has an unknown prefix, or is not known to be a string at all, and what the
//! call writes decides what is said of it, as it did before.
//!
//! A name is read in the file that writes it. `` `${BASE}/orders` `` in
//! `urls.ts` is that file's `BASE`, whatever the file importing it calls its
//! own.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    ExportStatus, FileAnalysis, HttpCallObservation, SymbolKind, TemplatePart, UrlFact,
    UrlObservation,
};
use cartograph_parser::url_values::{
    NamedUrlValue, Sealed, UrlChange, UrlChangeKind, UrlEntry, UrlValue,
};

use crate::dynamic::{ResolvedUrl, describe_substitutions, has_determined_text, to_observation};
use crate::evaluator::{Scope, evaluate_expression};
use crate::imports::is_python;
use crate::symbolic::SymbolicValue;
use crate::{ModuleIndex, Resolution};

/// How deep names, members and copies are followed.
const DEEPEST: usize = 8;

/// How many values are followed for one URL.
const MOST: usize = 256;

/// How many calls are read inside one another, which also ends a helper that
/// calls itself.
const MOST_CALLS: usize = 8;

/// A `const` of the project: the file that declares it, and its name.
type Constant<'a> = (&'a str, &'a str);

/// The project's constants and objects of addresses.
pub struct UrlValueIndex<'a> {
    modules: &'a ModuleIndex<'a>,
    /// `None` for a name a file declares twice.
    named: HashMap<Constant<'a>, Option<&'a NamedUrlValue>>,
    changes: HashMap<Constant<'a>, Vec<Change<'a>>>,
    /// What was done to all that a module exports, each looked at once.
    of_all: HashSet<(&'a str, Change<'a>)>,
    /// The files whose objects are written to by a way that does not say which.
    rewritten: Vec<(&'a str, bool)>,
}

/// Something that may change an object; see [`UrlChange`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Change<'a> {
    /// The members below the constant.
    path: &'a [String],
    how: &'a UrlChangeKind,
    file: &'a str,
    /// Whether only tests run it.
    in_tests: bool,
}

/// Something a value is, once its names are followed.
struct Place<'a> {
    content: Content<'a>,
    /// The file its names are read in.
    file: &'a FileAnalysis,
    /// Each constant it is reached through, with the members below it.
    views: Vec<(Constant<'a>, Vec<&'a str>)>,
}

enum Content<'a> {
    Value(&'a UrlValue),
    Text(&'a str),
    Enum(&'a str),
    Module,
}

/// A member of an object.
enum Member<'a> {
    Is(Place<'a>),
    Absent,
    Unknown,
}

/// What the call of a helper gives it.
#[derive(Clone, Copy)]
struct Given<'g> {
    /// `None` for one that is `undefined`.
    arguments: &'g [Option<Vec<Piece>>],
    /// Whether there may be more, `...rest`.
    is_spread: bool,
}

/// One argument of a call.
enum Argument<'g> {
    Is(&'g [Piece]),
    /// Left out, or `undefined`: the parameter's default is used.
    LeftOut,
    /// It may be left out.
    Unknown,
}

impl<'g> Given<'g> {
    /// Outside a helper.
    const NOTHING: Given<'static> = Given {
        arguments: &[],
        is_spread: false,
    };

    fn at(self, position: u32) -> Argument<'g> {
        let argument = usize::try_from(position)
            .ok()
            .and_then(|at| self.arguments.get(at));
        match argument {
            Some(Some(pieces)) => Argument::Is(pieces),
            None if self.is_spread => Argument::Unknown,
            Some(None) | None => Argument::LeftOut,
        }
    }

    /// Whether a value given on to another helper is `undefined`.
    fn is_undefined(self, value: &UrlValue) -> bool {
        match value {
            UrlValue::Unread(written) => written == "undefined",
            UrlValue::Argument(position) => matches!(self.at(*position), Argument::LeftOut),
            UrlValue::ArgumentOr { position, default } => {
                matches!(self.at(*position), Argument::LeftOut) && self.is_undefined(default)
            }
            _ => false,
        }
    }
}

/// One URL being read.
struct Reading<'r> {
    scope: &'r Scope,
    home: &'r str,
    /// Whose changes count.
    changes: Changes,
    left: usize,
    /// How many calls what is read is inside.
    calls: usize,
    /// Whether a helper was read.
    called: bool,
    /// Whether a value of another file was read.
    left_home: bool,
}

/// Whose changes to an object count for a reading of it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Changes {
    /// Those the application makes.
    OfTheApplication,
    /// Those of the tests too: the request is a test's.
    OfTests,
    /// None: it is asked what the literal says.
    None,
}

impl<'a> UrlValueIndex<'a> {
    /// Indexes the files' constants. `in_tests` says whether only tests run
    /// the file at a path: what it changes concerns no other request.
    #[must_use]
    pub fn build(
        files: &'a [FileAnalysis],
        modules: &'a ModuleIndex<'a>,
        in_tests: &dyn Fn(&str) -> bool,
    ) -> Self {
        let mut named: HashMap<Constant<'a>, Option<&'a NamedUrlValue>> = HashMap::new();
        for file in files {
            for constant in &file.url_values.named {
                named
                    .entry((&file.path, &constant.name))
                    .and_modify(|only| *only = None)
                    .or_insert(Some(constant));
            }
        }
        let mut index = Self {
            modules,
            named,
            changes: HashMap::new(),
            of_all: HashSet::new(),
            rewritten: Vec::new(),
        };
        if index
            .named
            .values()
            .flatten()
            .any(|constant| !matches!(constant.value, UrlValue::Text(_) | UrlValue::Joined(_)))
        {
            let mut by_name: HashMap<&str, Vec<&'a FileAnalysis>> = HashMap::new();
            for file in files.iter().filter(|file| !is_python(file)) {
                by_name
                    .entry(module_name(&file.path))
                    .or_default()
                    .push(file);
            }
            for file in files {
                let in_tests = in_tests(&file.path);
                for change in &file.url_values.changes {
                    index.add_change(file, change, in_tests, &by_name);
                }
            }
        }
        index
    }

    fn add_change(
        &mut self,
        file: &'a FileAnalysis,
        change: &'a UrlChange,
        in_tests: bool,
        by_name: &HashMap<&str, Vec<&'a FileAnalysis>>,
    ) {
        let Some((name, path)) = change.path.split_first() else {
            return;
        };
        let change = Change {
            path,
            how: &change.how,
            file: &file.path,
            in_tests,
        };
        if let Some(place) = self
            .named_place(file, name)
            .or_else(|| self.imported(file, name))
        {
            self.change_place(place, change);
            return;
        }
        let Some((specifier, bound)) = import_of(file, name) else {
            return;
        };
        // An alias this resolution does not follow, `@/urls` of a
        // `tsconfig.json`, may name any module called `urls`.
        let modules = match self.modules.imported_module(file, specifier) {
            Some(module) => vec![module],
            None if specifier.starts_with('.') => Vec::new(),
            None => by_name
                .get(module_name(specifier))
                .cloned()
                .unwrap_or_default(),
        };
        for module in modules {
            match bound {
                Bound::Named(name) => {
                    if let Some(place) = self.exported(module, name) {
                        self.change_place(place, change);
                    }
                }
                Bound::Namespace => self.change_place(
                    Place {
                        content: Content::Module,
                        file: module,
                        views: Vec::new(),
                    },
                    change,
                ),
                Bound::Default => self.change_default(module, change),
            }
        }
    }

    fn change_place(&mut self, place: Place<'a>, mut change: Change<'a>) {
        let place = if matches!(place.content, Content::Module) {
            match change.path.split_first() {
                Some((member, rest)) if member != "*" => {
                    change.path = rest;
                    self.exported(place.file, member)
                }
                any => {
                    change.path = any.map_or(&[], |(_, rest)| rest);
                    self.change_all(place.file, change);
                    return;
                }
            }
        } else {
            Some(place)
        };
        if let Some((constant, _)) = place.and_then(|place| place.views.into_iter().next()) {
            self.changes.entry(constant).or_default().push(change);
        }
    }

    /// A change to whatever a module exports: `init(urls)`, `patch(urls[key])`
    /// of an `import * as urls`.
    fn change_all(&mut self, module: &'a FileAnalysis, change: Change<'a>) {
        // Many files may do the same. Which one did matters only where its own
        // `const` holds the object. Barrels that export each other end here.
        let file = match change.how {
            UrlChangeKind::Held(_) => change.file,
            UrlChangeKind::Written | UrlChangeKind::Handed => "",
        };
        if !self
            .of_all
            .insert((&module.path, Change { file, ..change }))
        {
            return;
        }
        for constant in &module.url_values.named {
            // Nothing is in a text, and nobody writes to an imported name.
            let is_text = matches!(constant.value, UrlValue::Text(_) | UrlValue::Joined(_));
            if !is_text && is_exported(module, &constant.name) {
                let constant = (module.path.as_str(), constant.name.as_str());
                self.changes.entry(constant).or_default().push(change);
            }
        }
        // A barrel exports what it re-exports too.
        for import in &module.imports {
            let Some(from) = self.modules.imported_module(module, &import.specifier) else {
                continue;
            };
            if import.namespace_name.as_deref() == Some("*") {
                self.change_all(from, change);
            }
            for named in &import.named {
                let place = self.exported(from, &named.imported);
                if let Some(place) = place.filter(|p| !matches!(p.content, Content::Module)) {
                    self.change_place(place, change);
                }
            }
        }
    }

    /// A change to what a file exports by default, which no name is followed
    /// to. A write may be to any object of the file.
    fn change_default(&mut self, module: &'a FileAnalysis, change: Change<'a>) {
        if *change.how == UrlChangeKind::Written {
            self.rewritten.push((&module.path, change.in_tests));
            return;
        }
        for symbol in &module.symbols {
            if symbol.export == ExportStatus::DefaultExported && symbol.enclosing.is_none() {
                self.changes
                    .entry((&module.path, &symbol.name))
                    .or_default()
                    .push(change);
            }
        }
    }

    /// Resolves a request's URL from what the parser read of it.
    ///
    /// `None` when nothing was read, or the result does not start with text.
    #[must_use]
    pub fn resolve(
        &self,
        call: &HttpCallObservation,
        file: &'a FileAnalysis,
        scope: &Scope,
        in_tests: bool,
    ) -> Option<ResolvedUrl> {
        let read = file.url_values.request(call.span)?.value.as_ref()?;
        let mut pieces = Vec::new();
        let mut reading = Reading {
            scope,
            home: &file.path,
            changes: if in_tests {
                Changes::OfTests
            } else {
                Changes::OfTheApplication
            },
            left: MOST,
            calls: 0,
            called: false,
            left_home: false,
        };
        self.collect(read, file, (0, Given::NOTHING), &mut reading, &mut pieces)?;
        let value = join(pieces);
        // A template is read this way whatever it holds. Anything else keeps
        // what is said of it as written: `"/api/orders" + suffix(id)` is
        // refused.
        let is_template = matches!(call.url, UrlObservation::Template { .. });
        let is_glued = !is_template && starts_with_text(&value) && goes_on_unread(&value);
        let is_read = starts_with_text(&value) && !is_glued;
        // What another file writes is not read again in the scope of this one,
        // whose names may be the same and mean something else.
        if !is_read && !reading.left_home {
            return None;
        }
        let derivation = match &call.url {
            UrlObservation::Dynamic { source } if is_read => {
                vec![format!("`{source}` read as what it is made of")]
            }
            UrlObservation::Template { parts } => {
                describe_substitutions(parts, &scope.at_line(call.span.start_line))
            }
            _ => Vec::new(),
        };
        // Only a chain that was read as written, `ORDERS + suffix`, still is.
        // What it says is not used: its names may be read in the wrong file.
        let was_read = || match &call.url {
            UrlObservation::Dynamic { source } => {
                let scope = scope.at_line(call.span.start_line);
                has_determined_text(&evaluate_expression(source, &scope))
            }
            _ => true,
        };
        let is_refused = is_glued && (reading.called || !was_read());
        let observation = if is_template || (!is_refused && has_determined_text(&value)) {
            to_observation(&value, call.span)
        } else {
            call.url.clone()
        };
        Some(ResolvedUrl {
            value,
            observation,
            derivation,
        })
    }

    /// Adds the pieces of a value; `None` when there are too many.
    ///
    /// `given` is what the call of the function being read is given, and
    /// `depth` how deep the value is.
    fn collect(
        &self,
        value: &'a UrlValue,
        file: &'a FileAnalysis,
        (depth, given): (usize, Given<'_>),
        reading: &mut Reading<'_>,
        pieces: &mut Vec<Piece>,
    ) -> Option<()> {
        reading.left = reading.left.checked_sub(1)?;
        if depth > 2 * DEEPEST {
            return None;
        }
        let written = match value {
            UrlValue::Text(text) => {
                pieces.extend(text_piece(text));
                return Some(());
            }
            UrlValue::Joined(parts) => {
                for part in parts {
                    self.collect(part, file, (depth + 1, given), reading, pieces)?;
                }
                return Some(());
            }
            UrlValue::QueryOrNothing(written) => {
                pieces.push(Piece::QueryOrNothing(written.clone()));
                return Some(());
            }
            UrlValue::Argument(position) | UrlValue::ArgumentOr { position, .. } => {
                match (given.at(*position), value) {
                    (Argument::Is(argument), _) => {
                        reading.left = reading.left.checked_sub(argument.len())?;
                        pieces.extend(argument.iter().cloned());
                    }
                    (Argument::LeftOut, UrlValue::ArgumentOr { default, .. }) => {
                        return self.collect(default, file, (depth + 1, given), reading, pieces);
                    }
                    _ => pieces.push(Piece::Value(unread("undefined"))),
                }
                return Some(());
            }
            UrlValue::Call { .. } => {
                return self.call(value, file, (depth, given), reading, pieces);
            }
            UrlValue::Unread(written) | UrlValue::Member { written, .. } => written,
            UrlValue::Name(name) => name,
            UrlValue::Object(_) => "{}",
            UrlValue::Function(_) => "() => {}",
        };
        let place = matches!(value, UrlValue::Name(_) | UrlValue::Member { .. })
            .then(|| self.place(value, file, 0, reading))
            .flatten();
        let piece = match place {
            Some(place) => {
                reading.left_home |= place.file.path != reading.home;
                match place.content {
                    Content::Text(text) => {
                        pieces.extend(text_piece(text));
                        return Some(());
                    }
                    Content::Value(
                        read @ (UrlValue::Text(_)
                        | UrlValue::Joined(_)
                        | UrlValue::QueryOrNothing(_)
                        | UrlValue::Call { .. }),
                    ) => {
                        let inner = (depth + 1, Given::NOTHING);
                        return self.collect(read, place.file, inner, reading, pieces);
                    }
                    _ => unread(written),
                }
            }
            // The parser read the name where nothing hides the module's, so
            // what hides it at other lines of the file does not matter here.
            None if matches!(value, UrlValue::Name(_)) && file.path == reading.home => {
                evaluate_expression(written, reading.scope)
            }
            None => unread(written),
        };
        pieces.push(Piece::Value(piece));
        Some(())
    }

    /// Adds what a call of a helper gives: what the helper returns, read in
    /// the file that declares it, with the arguments, read where the call is.
    fn call(
        &self,
        call: &'a UrlValue,
        file: &'a FileAnalysis,
        (depth, given): (usize, Given<'_>),
        reading: &mut Reading<'_>,
        pieces: &mut Vec<Piece>,
    ) -> Option<()> {
        let UrlValue::Call {
            of,
            args,
            is_spread,
            written,
        } = call
        else {
            return None;
        };
        let helper = self.place(of, file, 0, reading).filter(|place| {
            // `function url() {…}` may be given another function.
            !place
                .views
                .iter()
                .any(|(constant, path)| self.is_changed(*constant, path, reading.changes))
        });
        let Some(Place {
            content: Content::Value(UrlValue::Function(result)),
            file: declaring,
            ..
        }) = helper
        else {
            pieces.push(Piece::Value(unread(written)));
            return Some(());
        };
        if reading.calls == MOST_CALLS {
            return None;
        }
        let mut arguments = Vec::with_capacity(args.len());
        for argument in args {
            if given.is_undefined(argument) {
                arguments.push(None);
                continue;
            }
            let mut read = Vec::new();
            self.collect(argument, file, (depth + 1, given), reading, &mut read)?;
            arguments.push(Some(read));
        }
        let given = Given {
            arguments: &arguments,
            is_spread: *is_spread,
        };
        reading.left_home |= declaring.path != reading.home;
        reading.called = true;
        reading.calls += 1;
        self.collect(result, declaring, (depth + 1, given), reading, pieces)?;
        reading.calls -= 1;
        Some(())
    }

    /// What a name or a member is. `None` when it is not known.
    fn place(
        &self,
        value: &'a UrlValue,
        file: &'a FileAnalysis,
        depth: usize,
        reading: &mut Reading<'_>,
    ) -> Option<Place<'a>> {
        reading.left = reading.left.checked_sub(1)?;
        if depth > DEEPEST {
            return None;
        }
        let found = match value {
            UrlValue::Name(name) => self
                .named_place(file, name)
                .or_else(|| self.imported(file, name))?,
            UrlValue::Member { of, key, .. } => {
                let of = self.place(of, file, depth + 1, reading)?;
                match of.content {
                    Content::Module => self.exported(of.file, key)?,
                    Content::Enum(name) => Place {
                        content: Content::Text(enum_text(of.file, name, key)?),
                        file: of.file,
                        views: Vec::new(),
                    },
                    Content::Value(UrlValue::Object(entries)) => {
                        match self.member(entries, of.file, of.views, key, depth, reading) {
                            Member::Is(place) => place,
                            Member::Absent | Member::Unknown => return None,
                        }
                    }
                    Content::Value(_) | Content::Text(_) => return None,
                }
            }
            _ => {
                return Some(Place {
                    content: Content::Value(value),
                    file,
                    views: Vec::new(),
                });
            }
        };
        self.settled(found, depth, reading)
    }

    /// `const CURRENT = V2`, `{ orders: ORDERS }`: what it names, which is
    /// changed through either.
    fn settled(
        &self,
        found: Place<'a>,
        depth: usize,
        reading: &mut Reading<'_>,
    ) -> Option<Place<'a>> {
        match found.content {
            Content::Value(alias @ (UrlValue::Name(_) | UrlValue::Member { .. })) => {
                let mut place = self.place(alias, found.file, depth + 1, reading)?;
                place.views.extend(found.views);
                Some(place)
            }
            _ => Some(found),
        }
    }

    /// The member `key` of an object: what the last entry that gives it one
    /// gives, unless something may have changed it since.
    fn member(
        &self,
        entries: &'a [UrlEntry],
        file: &'a FileAnalysis,
        mut views: Vec<(Constant<'a>, Vec<&'a str>)>,
        key: &'a str,
        depth: usize,
        reading: &mut Reading<'_>,
    ) -> Member<'a> {
        for (_, path) in &mut views {
            path.push(key);
        }
        if reading.changes != Changes::None
            && views
                .iter()
                .any(|(constant, path)| self.is_changed(*constant, path, reading.changes))
        {
            return Member::Unknown;
        }
        for entry in entries.iter().rev() {
            match entry {
                UrlEntry::Property { name, value } if name == key => {
                    return Member::Is(Place {
                        content: Content::Value(value),
                        file,
                        views,
                    });
                }
                UrlEntry::Property { .. } => {}
                UrlEntry::Open => return Member::Unknown,
                UrlEntry::Spread(copied) => {
                    let Some(Place {
                        content: Content::Value(UrlValue::Object(inner)),
                        file: from,
                        views: seen,
                    }) = self.place(copied, file, depth + 1, reading)
                    else {
                        return Member::Unknown;
                    };
                    match self.member(inner, from, seen, key, depth + 1, reading) {
                        Member::Is(mut place) => {
                            place.views.extend(views);
                            return Member::Is(place);
                        }
                        Member::Absent => {}
                        Member::Unknown => return Member::Unknown,
                    }
                }
            }
        }
        Member::Absent
    }

    /// Whether the member at `asked` of a constant may hold something else
    /// than its literal gives it.
    fn is_changed(&self, constant: Constant<'a>, asked: &[&str], count: Changes) -> bool {
        let sealed = self
            .named
            .get(&constant)
            .copied()
            .flatten()
            .map_or(Sealed::No, |constant| constant.sealed);
        let counts = |from_tests: bool| count == Changes::OfTests || !from_tests;
        if self
            .rewritten
            .iter()
            .any(|(file, from_tests)| *file == constant.0 && counts(*from_tests))
        {
            return true;
        }
        self.changes.get(&constant).is_some_and(|changes| {
            changes.iter().filter(|c| counts(c.in_tests)).any(|change| {
                let same = change
                    .path
                    .iter()
                    .zip(asked)
                    .all(|(changed, asked)| changed == "*" || changed == asked);
                // Code that is given an object can write to what is in it.
                let reaches = same
                    && change.path.len() < asked.len()
                    && match sealed {
                        Sealed::No => true,
                        Sealed::Outside => asked.len() > 1,
                        Sealed::Whole => false,
                    };
                match change.how {
                    UrlChangeKind::Written => same && change.path.len() <= asked.len(),
                    UrlChangeKind::Handed => reaches,
                    UrlChangeKind::Held(by) => {
                        reaches && self.is_touched((change.file, by), count, 0)
                    }
                }
            })
        })
    }

    /// Whether anything is done to a constant that may change what it holds.
    fn is_touched(&self, constant: Constant<'a>, count: Changes, depth: usize) -> bool {
        let changes = self.changes.get(&constant).into_iter().flatten();
        changes
            .filter(|change| count == Changes::OfTests || !change.in_tests)
            .any(|change| match change.how {
                UrlChangeKind::Written => true,
                UrlChangeKind::Handed => !self.is_text(constant, change.path),
                UrlChangeKind::Held(by) => {
                    depth >= DEEPEST || self.is_touched((change.file, by), count, depth + 1)
                }
            })
    }

    /// Whether the member at `path` of a constant is text or a function by its
    /// literal, which no code it is given to can change.
    fn is_text(&self, constant: Constant<'a>, path: &'a [String]) -> bool {
        let mut reading = Reading {
            scope: &Scope::new(),
            home: "",
            changes: Changes::None,
            left: MOST,
            calls: 0,
            called: false,
            left_home: false,
        };
        let mut place = self
            .modules
            .file(constant.0)
            .and_then(|file| self.named_place(file, constant.1))
            .and_then(|place| self.settled(place, 0, &mut reading));
        for key in path {
            place = match place {
                Some(Place {
                    content: Content::Value(UrlValue::Object(entries)),
                    file,
                    views,
                }) => match self.member(entries, file, views, key, 0, &mut reading) {
                    Member::Is(place) => self.settled(place, 0, &mut reading),
                    Member::Absent | Member::Unknown => None,
                },
                _ => None,
            };
        }
        matches!(
            place,
            Some(Place {
                content: Content::Text(_)
                    | Content::Value(
                        UrlValue::Text(_)
                            | UrlValue::Joined(_)
                            | UrlValue::QueryOrNothing(_)
                            | UrlValue::Function(_)
                    ),
                ..
            })
        )
    }

    /// A constant or an enum that `file` declares as `name`.
    fn named_place(&self, file: &'a FileAnalysis, name: &str) -> Option<Place<'a>> {
        if let Some(value) = self.named.get(&(file.path.as_str(), name)) {
            return value.map(|value| Place {
                content: Content::Value(&value.value),
                file,
                views: vec![((&file.path, &value.name), Vec::new())],
            });
        }
        let mut enums = file
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Enum && s.enclosing.is_none() && s.name == name);
        let only = enums.next().filter(|_| enums.next().is_none())?;
        Some(Place {
            content: Content::Enum(&only.name),
            file,
            views: Vec::new(),
        })
    }

    /// What an import of `file` binds `name` to.
    fn imported(&self, file: &'a FileAnalysis, name: &str) -> Option<Place<'a>> {
        self.resolved(self.modules.resolve_typescript(file, name))
    }

    /// What `module` exports as `name`.
    fn exported(&self, module: &'a FileAnalysis, name: &str) -> Option<Place<'a>> {
        self.resolved(self.modules.typescript_export(module, name))
    }

    fn resolved(&self, resolution: Resolution) -> Option<Place<'a>> {
        match resolution {
            Resolution::Module { file } => Some(Place {
                content: Content::Module,
                file: self.modules.file(&file)?,
                views: Vec::new(),
            }),
            Resolution::Declared { file, name, .. } => {
                let file = self.modules.file(&file)?;
                is_exported(file, &name).then(|| self.named_place(file, &name))?
            }
            _ => None,
        }
    }
}

/// What an import binds a name to.
#[derive(Clone, Copy)]
enum Bound<'a> {
    Named(&'a str),
    Default,
    Namespace,
}

/// The specifier of the import of `file` that binds `name`, and what it binds.
fn import_of<'a>(file: &'a FileAnalysis, name: &str) -> Option<(&'a str, Bound<'a>)> {
    file.imports.iter().find_map(|import| {
        let bound = if import.default_name.as_deref() == Some(name) {
            Bound::Default
        } else if import.namespace_name.as_deref() == Some(name) {
            Bound::Namespace
        } else {
            let mut named = import.named.iter();
            let named = named.find(|n| n.local.as_deref().unwrap_or(&n.imported) == name)?;
            Bound::Named(&named.imported)
        };
        Some((import.specifier.as_str(), bound))
    })
}

/// What a path or a specifier calls a module: `urls` for `web/urls.ts` and
/// `web/urls/index.ts`.
fn module_name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let name = file.split_once('.').map_or(file, |(name, _)| name);
    if name == "index" && !folder.is_empty() {
        folder.rsplit_once('/').map_or(folder, |(_, name)| name)
    } else {
        name
    }
}

/// Whether a file exports what it declares as `name`, under any name.
fn is_exported(file: &FileAnalysis, name: &str) -> bool {
    let of_the_module = || file.symbols.iter().filter(|s| s.enclosing.is_none());
    of_the_module().filter(|s| s.name == name).any(|declared| {
        of_the_module().any(|s| {
            s.kind == declared.kind
                && s.span == declared.span
                && s.export != ExportStatus::NotExported
        })
    })
}

/// The text of a member of a string enum, when the file states one.
fn enum_text<'a>(file: &'a FileAnalysis, of: &str, member: &str) -> Option<&'a str> {
    let mut texts = file.url_facts.iter().filter_map(|fact| match fact {
        UrlFact::EnumString { name, key, value } if name == of && key == member => {
            Some(value.as_str())
        }
        _ => None,
    });
    texts.next().filter(|_| texts.next().is_none())
}

fn text_piece(text: &str) -> Option<Piece> {
    (!text.is_empty()).then(|| {
        Piece::Value(SymbolicValue::Literal {
            value: text.to_owned(),
        })
    })
}

/// Whether a request that `fetch` is given no method for is a GET: its URL is
/// known to be a string, so it is not a `Request` with a method of its own.
#[must_use]
pub fn is_text(url: &UrlObservation) -> bool {
    match url {
        UrlObservation::Literal { value } => !value.is_empty(),
        UrlObservation::Template { parts } => {
            matches!(parts.first(), Some(TemplatePart::Text { value }) if !value.is_empty())
        }
        UrlObservation::Dynamic { .. } => false,
    }
}

/// A part of a URL.
#[derive(Clone)]
enum Piece {
    Value(SymbolicValue),
    /// A query, or nothing; as the source writes it.
    QueryOrNothing(String),
}

/// An expression that is not read, as what the evaluator calls it: an
/// environment variable, an unknown name, or a form it does not interpret.
fn unread(written: &str) -> SymbolicValue {
    let value = evaluate_expression(written, &Scope::new());
    match value {
        SymbolicValue::Unknown { .. } | SymbolicValue::EnvVar { .. } => value,
        _ => SymbolicValue::Unsupported {
            source: written.to_owned(),
        },
    }
}

/// Whether something that is not read goes on with a word of the path, as in
/// `/api/orders{unknown}`. It may be a query, more of the path or the rest of
/// the word, and only the last is what one unknown segment would say.
fn goes_on_unread(value: &SymbolicValue) -> bool {
    let mut in_a_word = false;
    for part in value.parts() {
        match part {
            SymbolicValue::Literal { value } if value.contains(['?', '#']) => return false,
            SymbolicValue::Literal { value } => {
                in_a_word = value.ends_with(char::is_alphanumeric);
            }
            _ if in_a_word => return true,
            _ => {}
        }
    }
    false
}

/// The pieces as one value.
///
/// A query or nothing at the very end leaves the path as it is, so it is a
/// query: `/api/orders?{unknown}`. Before anything else it is an unknown part
/// of the path, because what follows it is in the path when it is nothing.
fn join(pieces: Vec<Piece>) -> SymbolicValue {
    let last = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Value(_)));
    let mut parts = Vec::new();
    for (at, piece) in pieces.into_iter().enumerate() {
        match piece {
            Piece::Value(value) => parts.push(value),
            Piece::QueryOrNothing(source) => {
                if last.is_some_and(|last| at > last) {
                    parts.push(SymbolicValue::Literal {
                        value: "?".to_owned(),
                    });
                }
                parts.push(SymbolicValue::Unsupported { source });
            }
        }
    }
    SymbolicValue::Concat { parts }.normalized()
}

fn starts_with_text(value: &SymbolicValue) -> bool {
    match value {
        SymbolicValue::Literal { value } => !value.is_empty(),
        SymbolicValue::Concat { parts } => {
            matches!(parts.first(), Some(SymbolicValue::Literal { .. }))
        }
        _ => false,
    }
}
