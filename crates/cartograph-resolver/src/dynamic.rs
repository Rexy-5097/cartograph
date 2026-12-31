//! Dynamic URL resolution: from a project's files to a canonical client route.
//!
//! ```text
//! project files ─► exported constants ─► per-file Scope
//!                                             │
//! HTTP call URL ──────────────────────────────┴─► SymbolicValue
//!                                                        │
//!                                     partial reconstruction (slice 7)
//!                                                        │
//!                                          UrlObservation ─► M04 matcher
//! ```
//!
//! # Why this feeds the existing matcher rather than replacing it
//!
//! M05 changes what a client URL *is known to be*; it does not change what
//! counts as a match. A resolved URL becomes an ordinary
//! [`UrlObservation`] and flows through M03 canonicalisation and the M04
//! matcher unchanged, so every rule M04 established — static segments compare
//! exactly, ambiguity produces no edge, a route with no discriminating static
//! segment is never accepted — applies to dynamic URLs automatically.
//!
//! That matters more than it sounds. The obvious failure mode for this
//! milestone is that resolving more URLs produces more matches, including
//! wrong ones. Reusing the matcher means a dynamic URL earns an edge under
//! exactly the same evidence a literal one would.
//!
//! # Unknown stays unknown
//!
//! A segment whose value is not determined becomes a template *expression*,
//! which M03 canonicalises to `{*}` and M04 treats as an undetermined
//! position. It never becomes text, and a URL whose *prefix* is unknown is
//! still refused by the matcher, because its segment count is unknown.

use std::collections::HashMap;

use cartograph_parser::model::{
    FileAnalysis, HttpCallObservation, RouteObservation, Span, StringFact, TemplatePart,
    UrlObservation,
};

use crate::evaluator::{Scope, evaluate_expression, evaluate_string_fact};
use crate::symbolic::SymbolicValue;

/// A URL resolved as far as the source determines.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedUrl {
    /// The symbolic value the evaluator produced.
    pub value: SymbolicValue,
    /// The value re-expressed for the existing canonicalisation pipeline.
    pub observation: UrlObservation,
    /// How the evaluator got here, for the edge's evidence.
    pub derivation: Vec<String>,
}

impl ResolvedUrl {
    /// Whether every part of the URL is determined.
    #[must_use]
    pub fn is_fully_known(&self) -> bool {
        self.value.is_fully_known()
    }

    /// A one-line account of what was resolved and what was not.
    ///
    /// This is what an edge's evidence carries, so it names the constants that
    /// resolved and the reason each gap remains — never a value that was not
    /// determined.
    #[must_use]
    pub fn explain(&self) -> String {
        let mut parts = vec![format!("derived {}", self.value)];
        parts.extend(self.derivation.iter().cloned());
        if let Some(reason) = self.value.unresolved_reason() {
            parts.push(reason);
        }
        parts.join("; ")
    }
}

/// Constants a project exports, keyed by exporting file then name.
///
/// Built once per analysis and consulted when a file's imports are resolved.
pub type ExportedConstants = HashMap<String, HashMap<String, SymbolicValue>>;

/// Collects every module-scope string constant each file exports.
///
/// Slice 3. Only exported constants are collected: a file's private constants
/// are not visible to its importers, and pretending otherwise would resolve
/// values the importing module cannot actually see.
///
/// A Python module declares no exports: any module-level name can be imported
/// by name, `__all__` or not. Its constant is collected when the module binds
/// it exactly once, unconditionally, to a value fully known from the module
/// alone — the same rules that decide it for a request in that module, with
/// one more: a module-level `for`, tuple or `with` target, or a `global` in a
/// function, also rebinds it, so it is left out (#221).
#[must_use]
pub fn collect_exported_constants(files: &[FileAnalysis]) -> ExportedConstants {
    use cartograph_parser::model::{ExportStatus, SourceLanguage, SymbolKind};
    let mut out = ExportedConstants::new();
    for file in files {
        let scope = Scope::from_analysis(file);
        let python = file.language == SourceLanguage::Python;
        let rebound_in_module = |name: &str| {
            file.name_bindings
                .iter()
                .any(|b| b.name == name && b.function.is_none() && b.class.is_none())
        };
        let mut exported = HashMap::new();
        for symbol in &file.symbols {
            if symbol.enclosing.is_some() {
                continue;
            }
            // Column 1: anything further in is under an `if`, `try` or `with`
            // and may not run.
            let is_exported = if python {
                symbol.kind == SymbolKind::Variable
                    && symbol.span.start_column == 1
                    && !rebound_in_module(&symbol.name)
            } else {
                matches!(
                    symbol.export,
                    ExportStatus::Exported | ExportStatus::DefaultExported
                )
            };
            if !is_exported {
                continue;
            }
            if python {
                // Evaluated in the module's own scope, so a value built from
                // the module's other constants (`API = BASE + "/v1"`) is
                // known; anything still unknown is left out.
                if scope.get(&symbol.name).is_some() {
                    let value = evaluate_expression(&symbol.name, &scope);
                    if value.is_fully_known() {
                        exported.insert(symbol.name.clone(), value);
                    }
                }
            } else if let Some(value) = scope.get(&symbol.name) {
                exported.insert(symbol.name.clone(), value.clone());
            }
        }
        if !exported.is_empty() {
            out.insert(file.path.clone(), exported);
        }
    }
    out
}

/// Builds a file's evaluation scope, including constants it imports.
///
/// Import specifiers are resolved against the exporting files by a restricted
/// path join — relative specifiers only. A bare specifier (`"axios"`) names a
/// package, not a project file, and is not followed.
///
/// A specifier naming emitted JavaScript (`./config.js`) is not followed here,
/// because which JavaScript files exist is not known; see
/// [`scope_for_file_in`].
#[must_use]
pub fn scope_for_file(file: &FileAnalysis, exported: &ExportedConstants) -> Scope {
    scope_with_imports(file, exported, None)
}

/// [`scope_for_file`], also following a relative specifier that names the
/// JavaScript a `TypeScript` source compiles to, as `node16`/`nodenext`
/// resolution requires (`./config.js` for `config.ts`), the way `modules`
/// resolves it, and a Python constant imported from another module of the
/// project (see [`python_imports`]) (#221).
#[must_use]
pub fn scope_for_file_in(
    file: &FileAnalysis,
    exported: &ExportedConstants,
    modules: &crate::ModuleIndex<'_>,
) -> Scope {
    scope_with_imports(file, exported, Some(modules))
}

fn scope_with_imports(
    file: &FileAnalysis,
    exported: &ExportedConstants,
    modules: Option<&crate::ModuleIndex<'_>>,
) -> Scope {
    let mut scope = Scope::from_analysis(file);

    if file.language == cartograph_parser::model::SourceLanguage::Python {
        if let Some(modules) = modules {
            scope.extend_with_imports(python_imports(file, exported, modules));
        }
        return scope;
    }

    for import in &file.imports {
        if !import.specifier.starts_with('.') {
            continue; // a package, not a project file
        }
        // Only when the restricted join finds nothing, so an import that
        // resolved before resolves to the same file now.
        let Some(target) =
            resolve_relative(&file.path, &import.specifier, exported).or_else(|| {
                modules?
                    .resolve_relative_module(&import.specifier, &file.path)
                    .filter(|_| names_javascript(&import.specifier))
            })
        else {
            continue;
        };
        let Some(available) = exported.get(&target) else {
            continue;
        };
        // Only names this file actually imports are bound.
        let bindings: Vec<(String, SymbolicValue)> = import
            .named
            .iter()
            .filter_map(|named| {
                let local = named
                    .local
                    .clone()
                    .unwrap_or_else(|| named.imported.clone());
                available.get(&named.imported).map(|v| (local, v.clone()))
            })
            .collect();
        scope.extend_with_imports(bindings);
    }
    scope
}

/// The constants a Python module imports by name from another module of the
/// project, each bound under its local name (#221).
///
/// `from .config import API` and `from pkg.config import API as BASE` are
/// followed only when every step is provable:
///
/// - the import is at module level and unconditional (column 1), and the file
///   has no star import, which may bind the name again;
/// - the name resolves, by [`crate::ModuleIndex::resolve_python`], to exactly
///   one declaration in one project module, through at most the re-export
///   hops import resolution follows; an unfound or ambiguous module, or two
///   imports of the name that disagree, resolve to nothing;
/// - that module's constant is in `exported`: bound once, unconditionally, to
///   a fully known value ([`collect_exported_constants`]).
///
/// What the importing module does with the name is decided as for its own
/// constants: a module-level assignment or definition of the name wins over
/// the import ([`Scope::extend_with_imports`]), and a parameter or local of
/// that name hides it where it is bound (#172).
fn python_imports(
    file: &FileAnalysis,
    exported: &ExportedConstants,
    modules: &crate::ModuleIndex<'_>,
) -> Vec<(String, SymbolicValue)> {
    if file
        .imports
        .iter()
        .any(|import| import.namespace_name.as_deref() == Some("*"))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for import in file.imports.iter().filter(|i| i.span.start_column == 1) {
        for named in &import.named {
            let local = named.local.as_deref().unwrap_or(named.imported.as_str());
            let crate::Resolution::Declared {
                file: declaring,
                name,
                ..
            } = modules.resolve_python(file, local)
            else {
                continue;
            };
            if let Some(value) = exported.get(&declaring).and_then(|names| names.get(&name)) {
                out.push((local.to_owned(), value.clone()));
            }
        }
    }
    out
}

/// Resolves a relative import specifier to a known file path.
///
/// Deliberately restricted: no `node_modules` walk, no `tsconfig` path
/// aliases, no index resolution beyond the common extensions. An unresolved
/// specifier simply contributes no bindings, so its constants stay unknown.
fn resolve_relative(from: &str, specifier: &str, exported: &ExportedConstants) -> Option<String> {
    let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
    let mut segments: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for part in specifier.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    let base = segments.join("/");
    [
        format!("{base}.ts"),
        format!("{base}.tsx"),
        format!("{base}.py"),
        format!("{base}/index.ts"),
        format!("{base}/index.tsx"),
        base.clone(),
    ]
    .into_iter()
    .find(|candidate| exported.contains_key(candidate))
}

/// Whether a specifier ends in a JavaScript extension, the only form
/// [`scope_for_file_in`] follows beyond [`resolve_relative`].
fn names_javascript(specifier: &str) -> bool {
    specifier
        .rsplit_once('.')
        .is_some_and(|(_, extension)| matches!(extension, "js" | "jsx" | "mjs" | "cjs"))
}

/// Resolves one HTTP call's URL against a scope.
///
/// Returns `None` when the observation carries nothing to improve on — a URL
/// already literal needs no evaluation, and one the parser could not represent
/// cannot be evaluated.
#[must_use]
pub fn resolve_url(
    call: &HttpCallObservation,
    file: &FileAnalysis,
    scope: &Scope,
) -> Option<ResolvedUrl> {
    // A function-local import hides the module constant in its body.
    let scope = &*scope.at_line(call.span.start_line);
    let (value, derivation) = match &call.url {
        // Already determined; M05 has nothing to add.
        UrlObservation::Literal { .. } => return None,

        UrlObservation::Template { parts } => {
            let fact = StringFact::Template {
                parts: parts.clone(),
                span: call.span,
            };
            let value = evaluate_string_fact(&fact, scope);
            (value, describe_substitutions(parts, scope))
        }

        // A dynamic URL is a bare expression — an identifier naming a
        // constant, most usefully. Resolving it is exactly slice 3's payoff.
        UrlObservation::Dynamic { source } => {
            let value = evaluate_expression(source, scope);
            let note = match value.as_literal() {
                Some(_) => vec![format!("`{source}` resolved from a module constant")],
                None => Vec::new(),
            };
            (value, note)
        }
    };

    // Find the file's own imports in the evidence when a constant came from
    // elsewhere; cheap and useful when reading an edge later.
    let _ = file;

    // A bare expression of which no text was determined — a parameter
    // (`url`), a property (`row.url`), a call this subset does not follow
    // (`apiUrl(endpoint)`) — stays the expression the parser saw. Re-expressed
    // as a template it would read as a URL whose *prefix* is unknown, and the
    // matcher would refuse it for that (`ClientPrefixUnresolved`), when in
    // fact the whole URL is undetermined. Kept as it is, it is refused as the
    // dynamic path it is, for the reason `normalize` gives it too (#165).
    // Only a `+` chain whose leading identifier or property evaluates to
    // unknown text, followed by known text (`base + "/orders"`,
    // `config.base + "/orders"`), has a determined suffix, so it is still a
    // template with an unknown prefix. A chain with any other leading operand
    // (`buildBase() + "/orders"`) is not read as a chain at all: it evaluates
    // to one unsupported value and is kept as the expression.
    let observation = match &call.url {
        UrlObservation::Dynamic { .. } if !has_determined_text(&value) => call.url.clone(),
        _ => to_observation(&value, call.span),
    };

    Some(ResolvedUrl {
        value,
        observation,
        derivation,
    })
}

/// A route whose path is written with constants, `@app.get(STATS)` or
/// `path(f"{API}/orders/", view)`, with what is known of it read (#323).
///
/// `None` when nothing of the path becomes known, and for a path that is
/// written out. The constants are those a request's URL may name.
#[must_use]
pub fn read_route_path(route: &RouteObservation, scope: &Scope) -> Option<RouteObservation> {
    let scope = &*scope.at_line(route.span.start_line);
    let value = match &route.path {
        UrlObservation::Literal { .. } => return None,
        UrlObservation::Template { parts } => evaluate_string_fact(
            &StringFact::Template {
                parts: parts.clone(),
                span: route.span,
            },
            scope,
        ),
        UrlObservation::Dynamic { source } => evaluate_expression(source, scope),
    };
    has_determined_text(&value).then(|| RouteObservation {
        path: to_observation(&value, route.span),
        ..route.clone()
    })
}

/// Whether any of the value's text is determined.
pub(crate) fn has_determined_text(value: &SymbolicValue) -> bool {
    match value {
        SymbolicValue::Literal { .. } => true,
        SymbolicValue::Concat { parts } => parts.iter().any(has_determined_text),
        _ => false,
    }
}

/// Notes which substitutions resolved and which did not.
pub(crate) fn describe_substitutions(parts: &[TemplatePart], scope: &Scope) -> Vec<String> {
    parts
        .iter()
        .filter_map(|part| match part {
            TemplatePart::Text { .. } => None,
            TemplatePart::Expression { source, .. } => {
                let value = evaluate_expression(source, scope);
                value
                    .as_literal()
                    .map(|resolved| format!("`{source}` resolved to \"{resolved}\""))
            }
        })
        .collect()
}

/// Re-expresses a symbolic value as an observation the existing pipeline
/// understands.
///
/// Slice 7, and the point at which M05 hands back to M03/M04. A fully
/// determined value becomes a literal; a partially determined one becomes a
/// template whose unresolved parts are expressions, which canonicalisation
/// turns into `{*}` positions. Nothing is flattened into text.
pub(crate) fn to_observation(value: &SymbolicValue, span: Span) -> UrlObservation {
    if let Some(literal) = value.as_literal() {
        return UrlObservation::Literal { value: literal };
    }

    let mut parts = Vec::new();
    for part in value.parts() {
        match part {
            SymbolicValue::Literal { value } => parts.push(TemplatePart::Text {
                value: value.clone(),
            }),
            SymbolicValue::Unknown { name } => parts.push(TemplatePart::Expression {
                source: name.clone(),
                span,
            }),
            SymbolicValue::EnvVar { name } => parts.push(TemplatePart::Expression {
                // Kept distinguishable in evidence; still an unresolved position.
                source: format!("process.env.{name}"),
                span,
            }),
            SymbolicValue::Unsupported { source } => parts.push(TemplatePart::Expression {
                source: source.clone(),
                span,
            }),
            SymbolicValue::Concat { .. } => {
                // `normalized()` removes nesting before this point.
                parts.push(TemplatePart::Expression {
                    source: part.to_string(),
                    span,
                });
            }
        }
    }
    UrlObservation::Template { parts }
}

/// Rewrites an HTTP call observation with its resolved URL.
///
/// The call is otherwise untouched — same callee, same method hint, same span —
/// so downstream stages cannot tell a resolved URL from a literal one except
/// by the evidence, which is the point.
#[must_use]
pub fn with_resolved_url(
    call: &HttpCallObservation,
    resolved: &ResolvedUrl,
) -> HttpCallObservation {
    HttpCallObservation {
        request_context: call.request_context.clone(),
        callee: call.callee.clone(),
        method_hint: call.method_hint,
        url: resolved.observation.clone(),
        enclosing: call.enclosing.clone(),
        caller: call.caller.clone(),
        span: call.span,
    }
}

/// Resolve a guarded URL builder only when the string enum, the wrapper
/// and its constant prefix function are all uniquely declared.
///
/// A call that supplies a second argument resolves only through a helper
/// with the detail branch (`UrlFact::PrefixIfRelative::detail`), and the
/// argument is taken as present: JavaScript takes that branch only when it is
/// truthy, which no static reading can know (#125). The result is the detail
/// path with the argument as an unknown position, so it is never an exact
/// match, and the derivation says what was assumed.
#[must_use]
pub fn resolve_enum_url(
    call: &HttpCallObservation,
    file: &FileAnalysis,
    modules: &crate::ModuleIndex<'_>,
) -> Option<ResolvedUrl> {
    use cartograph_parser::model::{SymbolKind, UrlFact};
    let (helper, enumeration, key, second) = file.url_facts.iter().find_map(|fact| match fact {
        UrlFact::EnumArgument {
            span,
            helper,
            enumeration,
            key,
            second,
        } if *span == call.span => Some((helper, enumeration, key, second)),
        _ => None,
    })?;
    let (helpers, builder) = unique_declaration(file, modules, helper, SymbolKind::Function)?;
    let (enums, enum_name) = unique_declaration(file, modules, enumeration, SymbolKind::Enum)?;
    let mut values = enums.url_facts.iter().filter_map(|fact| match fact {
        UrlFact::EnumString {
            name,
            key: k,
            value,
        } if name == &enum_name && key == k => Some(value),
        _ => None,
    });
    let suffix = values.next()?;
    if values.next().is_some()
        || suffix.contains(['\\', '?', '#'])
        || suffix.starts_with("//")
        || suffix.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let (prefix_fn, detail) = helpers.url_facts.iter().find_map(|fact| match fact {
        UrlFact::PrefixIfRelative {
            name,
            prefix_function,
            detail,
        } if name == &builder => Some((prefix_function, *detail)),
        _ => None,
    })?;
    if second.is_some() && !detail {
        return None;
    }
    let (prefixes, prefix_name) =
        unique_declaration(helpers, modules, prefix_fn, SymbolKind::Function)?;
    let prefix = prefixes.url_facts.iter().find_map(|fact| match fact {
        UrlFact::LiteralReturn { name, path } if name == &prefix_name => Some(path),
        _ => None,
    })?;
    let path = if suffix.starts_with('/') {
        suffix.clone()
    } else {
        format!("{prefix}{suffix}")
    };
    let mut derivation = vec![format!(
        "{builder} in {} applied to {enum_name}.{key} in {}",
        helpers.path, enums.path
    )];
    let value = match second {
        None if !suffix.contains(':') => SymbolicValue::Literal { value: path },
        None => return None,
        Some(argument) => {
            derivation.push(format!(
                "`{argument}` taken as supplied, so the detail branch applies"
            ));
            SymbolicValue::Concat {
                parts: detail_parts(&path, argument)?,
            }
        }
    };
    Some(ResolvedUrl {
        observation: to_observation(&value, call.span),
        value,
        derivation,
    })
}

/// The path the detail branch builds: the argument replaces an `:id`
/// segment, or is appended as a final segment.
///
/// Refused when the result is not one whole segment for the argument: an
/// `:id` inside a longer segment (`replace` would splice into it), any other
/// placeholder (the call does not fill it), or a path with no trailing slash
/// (the argument would be glued onto the last segment).
fn detail_parts(path: &str, argument: &str) -> Option<Vec<SymbolicValue>> {
    let unknown = SymbolicValue::Unknown {
        name: argument.to_owned(),
    };
    let literal = |value: &str| SymbolicValue::Literal {
        value: value.to_owned(),
    };
    if path.contains(':') {
        let segments: Vec<&str> = path.split('/').collect();
        let at = segments.iter().position(|s| *s == ":id")?;
        if path.matches(':').count() != 1 {
            return None;
        }
        let before = segments[..at].join("/") + "/";
        let after = if at + 1 == segments.len() {
            String::new()
        } else {
            "/".to_owned() + &segments[at + 1..].join("/")
        };
        let mut parts = vec![literal(&before), unknown];
        if !after.is_empty() {
            parts.push(literal(&after));
        }
        return Some(parts);
    }
    path.ends_with('/')
        .then(|| vec![literal(path), unknown, literal("/")])
}

fn unique_declaration<'a>(
    file: &'a FileAnalysis,
    modules: &crate::ModuleIndex<'a>,
    binding: &str,
    kind: cartograph_parser::model::SymbolKind,
) -> Option<(&'a FileAnalysis, String)> {
    use crate::Resolution;
    use cartograph_parser::model::{ExportStatus, ParseStatus};
    if file.status != ParseStatus::Complete {
        return None;
    }
    let (owner, name) = match modules.resolve_typescript(file, binding) {
        Resolution::Declared {
            file: path, name, ..
        } => (modules.file(&path)?, name),
        Resolution::Local { .. } => (file, binding.to_owned()),
        _ => return None,
    };
    // A method or a nested function of the name does not bind it here (#301).
    let mut declarations = owner
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none());
    let decl = declarations.next()?;
    // `export { name as alias }` exports the declaration under the alias, a
    // symbol of the same kind and span (#193).
    let exported = |d: &cartograph_parser::model::Symbol| {
        owner.symbols.iter().any(|s| {
            s.enclosing.is_none()
                && s.kind == d.kind
                && s.span == d.span
                && s.export == ExportStatus::Exported
        })
    };
    if owner.status != ParseStatus::Complete
        || decl.kind != kind
        || declarations.next().is_some()
        || (owner.path != file.path && !exported(decl))
    {
        return None;
    }
    Some((owner, name))
}
