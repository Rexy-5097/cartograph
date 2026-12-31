//! Where a URL-conf entry's handler is declared (T-002).
//!
//! A decorator route names its handler by decorating it, so the handler is in
//! the file that declares the route. A Django URL conf does not: `urls.py`
//! says `path("orders/", views.list_orders)` and the function lives in
//! `views.py`. Naming the graph node after the *reference* put it in
//! `urls.py`, where nothing else points, while the handler's own model
//! accesses hang off the function in `views.py`. The chain from a request to
//! a table then stopped one hop short, at a node that is not a declaration.
//!
//! This module resolves the reference to the declaration, through the URL
//! conf's own imports, and nothing more:
//!
//! | Written in the URL conf | Resolved to |
//! |---|---|
//! | `list_orders`, after `from .views import list_orders` | the function |
//! | `views.list_orders`, after `from . import views` | the function |
//! | `v.list_orders`, after `from shop import views as v` or `import shop.views as v` | the function |
//! | `shop.views.list_orders`, after `import shop.views` | the function |
//! | `OrderView.as_view`, `views.OrderView.as_view` | the class |
//!
//! Flask's `add_url_rule` and `FastAPI`'s `add_api_route` are given the handler
//! by reference too, and theirs is resolved in the same way (#323). There it
//! may be `self.list_orders`, a method of the class around the call, or a
//! function defined in the function that registers it (#301).
//!
//! # What it refuses
//!
//! Anything else resolves to nothing, and the caller keeps the node it has
//! always made, named by the reference as written. In particular:
//!
//! - **A wrapper call** such as `login_required(views.orders)`. What the
//!   wrapper returns is not known here, so the wrapped view is not assumed to
//!   be the handler.
//! - **An ambiguous or unresolved import.** Never settled by picking one.
//! - **A name that is not a function or a class**, such as a module-scope
//!   `orders = OrderView.as_view()`.
//! - **`X.as_view` where `X` is not a class**, and a bare class used without
//!   `as_view`.
//!
//! # What it does not connect
//!
//! A class-based view resolves to its **class**. The methods Django
//! dispatches to are separate nodes, `OrderView.get` and `OrderView.post`, and
//! no edge joins the class to them: which of them a request reaches depends on
//! its method, and some are inherited. The class's own `queryset`
//! attribute, assigned on it or inherited, is an access by the class itself
//! (`crate::orm`, issue #126), and starts at this node.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use cartograph_core::NodeKind;
use cartograph_parser::model::{
    Callee, FileAnalysis, HttpMethodHint, RouteDeclarationStyle, RouteObservation,
    RouterBindingSource, RouterValue, SourceLanguage, Span, Symbol, SymbolKind,
};

use crate::canonical::RouteProvenance;
use crate::dependencies::ResolutionContext;
use crate::imports::{DunderAll, ModuleIndex, PythonModule, Resolution, dunder_all, import_binds};
use crate::orm::checker_only;
use crate::urlconf::contains;
use crate::view_methods::ClassViews;

/// The declaration a URL-conf entry's handler reference names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerDeclaration {
    /// [`NodeKind::Function`] for a function view, [`NodeKind::Class`] for a
    /// class-based one.
    pub kind: NodeKind,
    /// Repository-relative file holding the declaration.
    pub file: String,
    /// The full name the declaration has in that file (#301).
    pub name: String,
    /// Line the declaration starts on.
    pub line: u32,
    /// How the reference was followed, for the edge's evidence.
    pub route: String,
}

/// Every URL-conf handler reference in a project that resolves to exactly one
/// declaration.
#[derive(Debug, Default)]
pub struct HandlerIndex {
    /// Keyed by the URL conf's file and the reference as written there.
    declarations: HashMap<(String, String), HandlerDeclaration>,
    /// URL-conf references that did not resolve. Their edge must end at a
    /// route node: a node named by the reference text would be
    /// `(Function, name, urls.py)`, the identity of any real function of that
    /// name in the URL conf, and would join its model accesses (second
    /// review, S-01).
    refused: HashSet<(String, String)>,
    /// The handlers `add_url_rule` and `add_api_route` are given, by the file
    /// and the place of the call, `None` for one that did not resolve.
    /// `self.orders` is another method in each class, and `index` another
    /// function in each factory.
    registered: HashMap<(String, Span), Option<HandlerDeclaration>>,
    /// The methods a decorator lets through to a view function, or a view class
    /// serves, by where it is declared: its file, and the line of its `def` or
    /// `class` (#343).
    methods: HashMap<(String, u32), Vec<HttpMethodHint>>,
    /// The methods of the frameworks' own views that a URL conf names itself, by
    /// its file and the reference.
    library_views: HashMap<(String, String), Vec<HttpMethodHint>>,
}

impl HandlerIndex {
    /// Resolves the handler of every URL-conf entry in `files`.
    #[must_use]
    pub fn build(files: &[FileAnalysis], modules: &ModuleIndex<'_>) -> Self {
        let mut declarations = HashMap::new();
        let mut refused = HashSet::new();
        let mut registered = HashMap::new();
        for file in files {
            if file.language != SourceLanguage::Python {
                continue;
            }
            for route in &file.routes {
                let Some(reference) = &route.handler else {
                    continue;
                };
                if route.style == RouteDeclarationStyle::Registration {
                    let handler = registered_handler(modules, file, route, reference);
                    registered.insert((file.path.clone(), route.span), handler);
                    continue;
                }
                let key = (file.path.clone(), reference.clone());
                if route.style != RouteDeclarationStyle::UrlConfEntry
                    || refused.contains(&key)
                    || declarations.contains_key(&key)
                {
                    continue;
                }
                match resolve(modules, file, reference) {
                    Some(declaration) => {
                        declarations.insert(key, declaration);
                    }
                    None => {
                        refused.insert(key);
                    }
                }
            }
        }
        let mut methods: HashMap<_, _> = files
            .iter()
            .flat_map(|file| {
                let views = file.module_facts.view_methods.iter();
                views.map(|view| ((file.path.clone(), view.line), view.methods.clone()))
            })
            .collect();
        let mut classes = ClassViews::new(files, modules);
        let views = declarations.values().chain(registered.values().flatten());
        for view in views.filter(|d| d.kind == NodeKind::Class) {
            let place = (view.file.clone(), view.line);
            if let Entry::Vacant(place) = methods.entry(place) {
                if let Some(served) = classes.methods(view) {
                    place.insert(served);
                }
            }
        }
        let library_views = refused
            .iter()
            .filter_map(|(file, reference)| {
                let served = classes.of_a_library(modules.file(file)?, reference)?;
                Some(((file.clone(), reference.clone()), served))
            })
            .collect();
        Self {
            declarations,
            refused,
            registered,
            methods,
            library_views,
        }
    }

    /// The declaration of the handler a call in `file` registers, if it
    /// resolved.
    #[must_use]
    pub fn registered(&self, file: &str, call: Span) -> Option<&HandlerDeclaration> {
        let handler = self.registered.get(&(file.to_owned(), call))?;
        handler.as_ref()
    }

    /// The declaration behind the handler `route` refers to, if it resolved.
    #[must_use]
    pub fn declaration_for(&self, route: &RouteProvenance) -> Option<&HandlerDeclaration> {
        match self.registered.get(&(route.file.clone(), route.span)) {
            Some(handler) => handler.as_ref(),
            None => self.declaration(&route.file, route.handler.as_deref()?),
        }
    }

    /// Whether `route` refers to a handler that did not resolve.
    #[must_use]
    pub fn is_refused_for(&self, route: &RouteProvenance) -> bool {
        if let Some(handler) = self.registered.get(&(route.file.clone(), route.span)) {
            return handler.is_none();
        }
        let handler = route.handler.as_ref();
        handler.is_some_and(|handler| self.is_refused(&route.file, handler))
    }

    /// The methods served by `view`, when that is known.
    #[must_use]
    pub fn served_by(&self, view: &HandlerDeclaration) -> Option<&[HttpMethodHint]> {
        let methods = self.methods.get(&(view.file.clone(), view.line));
        methods.map(Vec::as_slice)
    }

    /// The methods served by the view `reference` names in `url_conf`, when that
    /// is known: those that decorators let through to a function, or that a class
    /// defines.
    #[must_use]
    pub fn methods_of(&self, url_conf: &str, reference: &str) -> Option<&[HttpMethodHint]> {
        if let Some(view) = self.declaration(url_conf, reference) {
            return self.served_by(view);
        }
        let named = (url_conf.to_owned(), reference.to_owned());
        self.library_views.get(&named).map(Vec::as_slice)
    }

    /// Whether `reference` in `url_conf` is a URL-conf handler reference that
    /// did not resolve to a declaration.
    #[must_use]
    pub fn is_refused(&self, url_conf: &str, reference: &str) -> bool {
        self.refused
            .contains(&(url_conf.to_owned(), reference.to_owned()))
    }

    /// The declaration behind `reference` as written in `url_conf`, if it
    /// resolved.
    #[must_use]
    pub fn declaration(&self, url_conf: &str, reference: &str) -> Option<&HandlerDeclaration> {
        self.declarations
            .get(&(url_conf.to_owned(), reference.to_owned()))
    }

    /// How many references resolved.
    #[must_use]
    pub fn len(&self) -> usize {
        self.declarations.len()
    }

    /// Whether no reference resolved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }
}

/// The function `name` of the module that a decorator beside `route` declares a
/// route on: it has the node that route ends at, whatever else may bind the
/// name. Of several, the last above `route`, when each is always defined.
fn decorated_function<'f>(
    file: &'f FileAnalysis,
    route: &RouteObservation,
    name: &str,
) -> Option<&'f Symbol> {
    let mut functions = file
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none() && s.kind == SymbolKind::Function);
    let always_runs = |span: Span| span.start_column == 1;
    let first = functions.next()?;
    let function = functions.try_fold(first, |last, next| {
        let in_order = [last.span, next.span, route.span].map(always_runs);
        let above = next.span.start_line < route.span.start_line;
        (in_order == [true; 3]).then_some(if above { next } else { last })
    })?;
    let mut decorated = file.routes.iter().filter(|route| {
        !matches!(
            route.style,
            RouteDeclarationStyle::UrlConfEntry | RouteDeclarationStyle::Registration
        )
    });
    decorated
        .any(|route| route.handler.as_ref() == Some(&function.qualified))
        .then_some(function)
}

/// The handler `app.add_url_rule("/x", view_func=reference)` is given.
///
/// Unlike a URL conf such a call is often in a function, `def
/// register(app, view)`, and what the function binds is not the module's.
fn registered_handler(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    route: &RouteObservation,
    reference: &str,
) -> Option<HandlerDeclaration> {
    let declared = |symbol: &Symbol, how: String| HandlerDeclaration {
        kind: NodeKind::Function,
        file: from.path.clone(),
        name: symbol.qualified.clone(),
        line: symbol.span.start_line,
        route: how,
    };
    if let Some(method) = reference.strip_prefix("self.") {
        let (class, method) = own_method(from, route, method)?;
        return Some(declared(method, format!("a method of `{}`", class.name)));
    }
    let mut nested = from.module_facts.nested_views.iter();
    if let Some(nested) = nested.find(|nested| nested.route == route.span) {
        let mut symbols = from.symbols.iter();
        let view = symbols.find(|s| s.kind != SymbolKind::Variable && s.span == nested.view)?;
        return Some(declared(view, "defined around the registration".to_owned()));
    }
    // Of this call only: what another function binds is nothing to it.
    if from.module_facts.inner_registrations.contains(&route.span) {
        return None;
    }
    resolve(modules, from, reference).or_else(|| {
        let function = decorated_function(from, route, reference)?;
        Some(declared(function, "declared in this file".to_owned()))
    })
}

/// The class around `route` and its method `name`, which `self.name` is when
/// it is all the class calls that.
fn own_method<'f>(
    from: &'f FileAnalysis,
    route: &RouteObservation,
    name: &str,
) -> Option<(&'f Symbol, &'f Symbol)> {
    let class = from
        .symbols
        .iter()
        .filter(|s| s.kind == SymbolKind::Class && contains(s.span, route.span))
        .max_by_key(|s| (s.span.start_line, s.span.start_column))?;
    let of_the_class = |s: &&Symbol| s.name == name && s.container == Some(class.span);
    let mut named = from.symbols.iter().filter(of_the_class);
    let (Some(method), None) = (named.next(), named.next()) else {
        return None;
    };
    (method.kind == SymbolKind::Method).then_some((class, method))
}

/// Resolves one handler reference written in `from`.
fn resolve(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    reference: &str,
) -> Option<HandlerDeclaration> {
    // `OrderView.as_view` is the parser's record of `OrderView.as_view(...)`:
    // the view is the class, and `as_view` is how Django is handed it.
    let (target, class_based) = match reference.strip_suffix(".as_view") {
        Some(class) => (class, true),
        None => (reference, false),
    };
    // `def list_orders` in the URL conf and then `from .views import
    // list_orders`: the import rebinds the name, but the resolver prefers a
    // local declaration whatever the order. Both binding it is refused
    // (second review, S-02).
    if !target.contains('.')
        && declares(from, target)
        && (binds_by_import(from, target) || star_may_bind(modules, from, target))
    {
        return None;
    }
    let (file, name, line, route) = resolve_reference(modules, from, target).or_else(|| {
        // A parameter, a local or a loop's name is not the star import's.
        let mut inner = from.module_facts.inner_handlers.iter();
        if inner.any(|name| name == target) {
            return None;
        }
        star_imported(modules, from, target, &mut ResolutionContext::new())
    })?;

    // The name must mean one thing in the declaring module: a later `detail =
    // wrap(...)` rebinds it to something this analysis cannot see (R-03), and
    // of two functions called `detail` the one that ran last serves. A method
    // or a nested function called `detail` does not bind the module's name,
    // and has a node of its own (#301).
    let declaring = modules.file(&file)?;
    let mut named = declaring
        .symbols
        .iter()
        .filter(|symbol| symbol.name == name && symbol.enclosing.is_none());
    let (Some(declared), None) = (named.next(), named.next()) else {
        return None;
    };
    if defined_as_global(declaring, &name) {
        return None;
    }
    let kind = match (declared.kind, class_based) {
        (SymbolKind::Function, false) => NodeKind::Function,
        (SymbolKind::Class, true) => NodeKind::Class,
        // `function.as_view` and a bare class are not forms Django accepts.
        _ => return None,
    };

    Some(HandlerDeclaration {
        kind,
        file,
        name,
        line,
        route: route.to_string(),
    })
}

/// Whether a function defines `name` for the module: a nested `def name` where
/// the file also says `global name`.
pub(crate) fn defined_as_global(file: &FileAnalysis, name: &str) -> bool {
    let mut symbols = file.symbols.iter();
    let mut bindings = file.module_facts.bindings.iter();
    symbols.any(|s| s.name == name && s.enclosing.is_some())
        && bindings.any(|binding| binding.name == name)
}

/// How a reference was followed, and what following it took for granted.
#[derive(Debug, Clone, Default)]
pub(crate) struct Route {
    how: String,
    /// What the project's files cannot show, as a clause of the evidence:
    /// ``assumes `from decimal import *` in app/__init__.py (outside the
    /// project) does not define `client` ``.
    pub(crate) assumes: Option<String>,
}

impl std::fmt::Display for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.how)?;
        match &self.assumes {
            Some(assumes) => write!(f, " [{assumes}]"),
            None => Ok(()),
        }
    }
}

/// Follows a dotted Python reference written in `from` to the one
/// declaration it names: `(file, name, line, how it was reached)`.
///
/// `name` is resolved through `from`'s own bindings; `module.name` through
/// the import that binds `module`, then inside that module, following its
/// re-exports. Shared with ORM model discovery, which asks the same question
/// of a class's base (T-007). Anything that does not lead to exactly one
/// declaration is `None`.
pub(crate) fn resolve_reference(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    target: &str,
) -> Option<(String, String, u32, Route)> {
    resolve_reference_tracked(modules, from, target, &mut ResolutionContext::new())
}

/// [`resolve_reference`], recording every repository read it performed, for
/// callers whose result a cache keys on (the ORM access cache, issue #126).
pub(crate) fn resolve_reference_tracked(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    target: &str,
    deps: &mut ResolutionContext,
) -> Option<(String, String, u32, Route)> {
    if !is_dotted_name(target) {
        return None;
    }

    Some(match target.rsplit_once('.') {
        // A bare name: bound in the URL conf itself, or imported into it.
        None => match modules.resolve_python_tracked(from, target, deps) {
            Resolution::Local { line } => (
                from.path.clone(),
                target.to_owned(),
                line,
                Route {
                    how: "declared in the URL conf".to_owned(),
                    assumes: None,
                },
            ),
            Resolution::Declared {
                file,
                name,
                line,
                route: how,
            } => (file, name, line, Route { how, assumes: None }),
            _ => return None,
        },
        // `module.name`: find the module, then the name inside it.
        Some((module_reference, attribute)) => {
            // `module_file` reads `from`'s symbols and imports, and maps a
            // specifier to a file through the repository's Python paths.
            deps.record_file(&from.path);
            deps.record_path_set();
            let (module_path, route) = module_file(modules, from, module_reference, deps)?;
            deps.record_file(&module_path);
            let module = modules.file(&module_path)?;
            match modules.resolve_python_tracked(module, attribute, deps) {
                Resolution::Local { line } => (module_path, attribute.to_owned(), line, route),
                Resolution::Declared {
                    file,
                    name,
                    line,
                    route: then,
                } => {
                    let how = format!("{} then {then}", route.how);
                    (file, name, line, Route { how, ..route })
                }
                // `from .orders import *` in the package's `__init__.py`.
                Resolution::NotBound => {
                    let (file, name, line, then) = star_imported(modules, module, attribute, deps)?;
                    let how = format!("{} then {}", route.how, then.how);
                    (file, name, line, Route { how, ..route })
                }
                _ => return None,
            }
        }
    })
}

/// The declaration that only the star imports of `module` can bind `name` to
/// (#335), under the rules of [`ModuleIndex::resolve_python_star`]: one
/// declaration, and no star import that is not read.
///
/// `None` too when the module binds the name in some way that is no
/// declaration, such as `import x as name` or `for name in …`.
pub(crate) fn star_imported(
    modules: &ModuleIndex<'_>,
    module: &FileAnalysis,
    name: &str,
    deps: &mut ResolutionContext,
) -> Option<(String, String, u32, Route)> {
    if name.contains('.')
        || declares(module, name)
        || module.module_facts.bindings.iter().any(|b| b.name == name)
        || module
            .imports
            .iter()
            .any(|import| import_binds(import, name))
    {
        return None;
    }
    match modules.resolve_python_star_tracked(module, name, deps) {
        Resolution::Declared {
            file,
            name,
            line,
            route: how,
        } => Some((file, name, line, Route { how, assumes: None })),
        _ => None,
    }
}

/// The file a module reference in `from` names, and how it was bound.
///
/// Exactly one binding must lead to exactly one file. Two imports that both
/// explain the reference, or a specifier matching several files, leave the
/// question open and the answer is `None`. So does `from app import client`
/// where `app` itself binds `client`: an attribute of the package comes before
/// the submodule `app/client.py` (#252). Where only a star import from outside
/// the project could bind it, the submodule is taken and the route says so.
fn module_file(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    reference: &str,
    deps: &mut ResolutionContext,
) -> Option<(String, Route)> {
    let (head, tail) = reference
        .split_once('.')
        .map_or((reference, ""), |(head, tail)| (head, tail));
    // `views = api_views` after the import: the alias no longer names the
    // module the import bound it to (review R-04).
    if from.symbols.iter().any(|symbol| symbol.name == head) {
        return None;
    }
    let with_tail = |specifier: String| {
        if tail.is_empty() {
            specifier
        } else {
            join_specifier(&specifier, tail)
        }
    };

    let mut found: Vec<(String, Route)> = Vec::new();
    for import in &from.imports {
        let mut candidates: Vec<(String, Route)> = Vec::new();
        let plain = |how| Route { how, assumes: None };

        // `import shop.views` — the reference is the specifier itself.
        if import.named.is_empty()
            && import.namespace_name.is_none()
            && import.specifier == reference
        {
            candidates.push((
                import.specifier.clone(),
                plain(format!("`import {}`", import.specifier)),
            ));
        }
        // `import shop.views as v`
        if import.namespace_name.as_deref() == Some(head) && head != "*" {
            candidates.push((
                with_tail(import.specifier.clone()),
                plain(format!("`import {} as {head}`", import.specifier)),
            ));
        }
        // `from shop import views`, `from . import views as v`
        for named in &import.named {
            if named.local.as_deref().unwrap_or(named.imported.as_str()) == head {
                let mut stars = Vec::new();
                if package_binds(
                    modules,
                    from,
                    &import.specifier,
                    &named.imported,
                    &mut stars,
                    deps,
                ) {
                    return None;
                }
                candidates.push((
                    with_tail(join_specifier(&import.specifier, &named.imported)),
                    Route {
                        how: format!("`from {} import {}`", import.specifier, named.imported),
                        assumes: assumption(&stars, &named.imported),
                    },
                ));
            }
        }

        for (specifier, how) in candidates {
            match modules.python_module(&specifier, &from.path) {
                PythonModule::File(path) => {
                    if !found.iter().any(|(known, _)| *known == path) {
                        found.push((path, how));
                    }
                }
                // One of several files: another import that binds the name to
                // exactly one does not answer for this one.
                PythonModule::Ambiguous(_) => return None,
                PythonModule::Outside => {}
            }
        }
    }
    match found.len() {
        1 => found.pop(),
        _ => None,
    }
}

/// What taking the submodule `name` takes for granted of `stars`, the star
/// imports from outside the project that could bind it.
fn assumption(stars: &[String], name: &str) -> Option<String> {
    let verb = match stars.len() {
        0 => return None,
        1 => "does",
        _ => "do",
    };
    Some(format!(
        "assumes {} (outside the project) {verb} not define `{name}`",
        stars.join(" and ")
    ))
}

/// Whether the package `specifier` names, imported in `from`, may bind `name`
/// to something other than its own submodule of that name, as far as the
/// project shows, or is loaded without having that submodule. Star imports from
/// outside the project that may bind it are added to `stars`.
///
/// `from app import client` takes the attribute `client` of `app` if it has
/// one, and `client = Client()` in `app/__init__.py` gives it one. The module
/// `app/client.py` is then not what the name means, however well it fits.
fn package_binds(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    specifier: &str,
    name: &str,
    stars: &mut Vec<String>,
    deps: &mut ResolutionContext,
) -> bool {
    let packages = match modules.python_module(specifier, &from.path) {
        PythonModule::File(path) => vec![path],
        // Which of them is meant is not known, so any may decide (#254).
        PythonModule::Ambiguous(paths) => paths,
        // A directory without `__init__.py` binds nothing.
        PythonModule::Outside => return false,
    };
    let dotted = join_specifier(specifier, name);
    let submodule = modules.resolve_python_module(&dotted, &from.path);
    let question = Attribute {
        name,
        submodule: submodule.as_deref(),
        may_be_literal: true,
    };
    packages
        .iter()
        .filter_map(|path| modules.file(path))
        .any(|package| {
            binds_at_run_time(
                modules,
                package,
                &question,
                stars,
                &mut HashSet::new(),
                deps,
            )
        })
        || matches!((packages.as_slice(), &submodule), ([package], Some(submodule))
            if modules.in_another_tree((specifier, package), (&dotted, submodule), &from.path))
}

/// The package `specifier` names, imported in `from`, when it is one file and
/// binds `name` to something other than its own submodule of that name; see
/// [`package_binds`]. A star import from outside the project is taken not to,
/// and a literal is not counted: see [`is_literal`].
pub(crate) fn package_rebinding<'a>(
    modules: &ModuleIndex<'a>,
    from: &FileAnalysis,
    specifier: &str,
    name: &str,
) -> Option<&'a FileAnalysis> {
    let PythonModule::File(path) = modules.python_module(specifier, &from.path) else {
        return None;
    };
    let package = modules.file(&path)?;
    let submodule = modules.resolve_python_module(&join_specifier(specifier, name), &from.path);
    binds_at_run_time(
        modules,
        package,
        &Attribute {
            name,
            submodule: submodule.as_deref(),
            may_be_literal: false,
        },
        &mut Vec::new(),
        &mut HashSet::new(),
        &mut ResolutionContext::new(),
    )
    .then_some(package)
}

/// The attribute [`binds_at_run_time`] asks about, and the file of the
/// package's submodule of that name.
struct Attribute<'q> {
    name: &'q str,
    submodule: Option<&'q str>,
    /// Whether a literal is an answer.
    may_be_literal: bool,
}

/// Whether `symbol` is a variable of `file` that is given a literal: `users =
/// None`, `users = []`.
///
/// Where an attribute of `users` is mounted, `users.router`, the literal is not
/// what it was: it has none, and the application would not start. So the
/// fallback of `try: from . import users` / `except ImportError: users = None`
/// says nothing against the import.
///
/// The parser keeps what each module-level assignment gives a name, except a
/// value with no name in it.
pub(crate) fn is_literal(file: &FileAnalysis, symbol: &Symbol) -> bool {
    let start = |span: Span| (span.start_line, span.start_column);
    let given = || {
        let mut bindings = file.router_facts.bindings.iter();
        bindings.find(|b| b.name == symbol.name && start(b.span) == start(symbol.span))
    };
    symbol.kind == SymbolKind::Variable
        && symbol.enclosing.is_none()
        && symbol.value_span.is_some()
        && given().is_none_or(|binding| {
            matches!(&binding.source, RouterBindingSource::Assigned(RouterValue::Name(name)) if name == "None")
        })
}

/// Whether running `module` binds the attribute at its top level to something
/// other than the submodule, as far as the project shows.
///
/// What only a type checker sees binds nothing: an annotation without a value
/// (`client: Client`), and the body of `if TYPE_CHECKING:`. Nor does what a
/// function or a class binds for itself. A star import binds what the star
/// module exports: the names its literal `__all__` lists, or else whatever
/// that module binds. One from outside the project may bind any name, and is
/// added to `stars` for the caller to state.
fn binds_at_run_time(
    modules: &ModuleIndex<'_>,
    module: &FileAnalysis,
    attribute: &Attribute<'_>,
    stars: &mut Vec<String>,
    visited: &mut HashSet<String>,
    deps: &mut ResolutionContext,
) -> bool {
    let Attribute {
        name,
        submodule,
        may_be_literal,
    } = *attribute;
    deps.record_file(&module.path);
    if !visited.insert(module.path.clone()) {
        return false; // a cycle adds nothing new
    }
    let runs = |span: Span| !checker_only(module, span);
    let declared = module.symbols.iter().any(|s| {
        s.name == name
            && s.enclosing.is_none()
            && (s.kind != SymbolKind::Variable || s.value_span.is_some())
            && runs(s.span)
            && (may_be_literal || !is_literal(module, s))
    });
    let bound = module
        .module_facts
        .bindings
        .iter()
        .any(|b| b.name == name && runs(b.span));
    if declared || bound {
        return true;
    }
    let is_submodule = |specifier: &str| {
        submodule.is_some()
            && modules
                .resolve_python_module(specifier, &module.path)
                .as_deref()
                == submodule
    };
    let own_imports = module.imports.iter().filter(|import| {
        runs(import.span)
            && !module.symbols.iter().any(|s| {
                matches!(
                    s.kind,
                    SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
                ) && contains(s.span, import.span)
            })
    });
    for import in own_imports {
        if import.namespace_name.as_deref() == Some("*") {
            let star = match modules.python_module(&import.specifier, &module.path) {
                PythonModule::File(path) => modules.file(&path),
                PythonModule::Ambiguous(_) => None,
                PythonModule::Outside => {
                    let star = format!("`from {} import *` in {}", import.specifier, module.path);
                    if !stars.contains(&star) {
                        stars.push(star);
                    }
                    continue;
                }
            };
            let Some(star) = star else {
                return true; // one of several files: which is not known
            };
            if star_exports(modules, star, attribute, stars, visited, deps) {
                return true;
            }
        } else if import_binds(import, name) {
            let named = import
                .named
                .iter()
                .find(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name);
            let to_submodule = match (named, &import.namespace_name) {
                (Some(named), _) => {
                    is_submodule(&join_specifier(&import.specifier, &named.imported))
                }
                (None, Some(_)) => is_submodule(&import.specifier),
                // `import client` is the top-level module of that name.
                (None, None) => false,
            };
            if !to_submodule {
                return true;
            }
        }
    }
    false
}

/// Whether `from <star> import *` may bind `name`; see [`binds_at_run_time`].
fn star_exports(
    modules: &ModuleIndex<'_>,
    star: &FileAnalysis,
    attribute: &Attribute<'_>,
    stars: &mut Vec<String>,
    visited: &mut HashSet<String>,
    deps: &mut ResolutionContext,
) -> bool {
    let name = attribute.name;
    deps.record_file(&star.path);
    // `__all__.extend(…)` adds names the literal does not list.
    let extended = star.calls.iter().any(|call| {
        matches!(&call.callee, Callee::Member { object, .. }
            if object.first().is_some_and(|root| root == "__all__"))
    });
    match dunder_all(star) {
        DunderAll::Single if star.dunder_all.iter().any(|listed| listed == name) => true,
        DunderAll::Single if star.module_facts.dunder_all_is_whole && !extended => false,
        DunderAll::Absent if name.starts_with('_') => false,
        _ => binds_at_run_time(modules, star, attribute, stars, visited, deps),
    }
}

/// Whether an import in `file` binds `name`.
pub(crate) fn binds_by_import(file: &FileAnalysis, name: &str) -> bool {
    file.imports.iter().any(|import| {
        import
            .named
            .iter()
            .any(|n| n.local.as_deref().unwrap_or(n.imported.as_str()) == name)
            || import.namespace_name.as_deref() == Some(name)
    })
}

/// Whether the local declaration of `name` may not be what the URL conf's
/// use of it sees, because a star import may bind it instead (third review,
/// U-10).
///
/// Python runs the module top to bottom, so the use sees the last binding
/// before it. A star import counts when it comes before the use and after
/// the declaration (fourth review, V-07), or anywhere before the use when the
/// declaration is conditional (under `if`, `try`, `with`) or comes after the
/// use (fifth review, W-01, W-02). A star module may bind the name when it is
/// outside the project, or binds it at module level by declaration, by
/// import, or through a star import that may (V-06, W-03). `__all__` is not
/// read, so a module that declares the name but excludes it still counts.
fn star_may_bind(modules: &ModuleIndex<'_>, file: &FileAnalysis, name: &str) -> bool {
    let declarations: Vec<&Symbol> = file
        .symbols
        .iter()
        .filter(|s| s.name == name && s.enclosing.is_none())
        .collect();
    let Some(last_declaration) = declarations.iter().map(|s| s.span.start_line).max() else {
        return false;
    };
    // A module-level statement starts in column 1; anything further in is
    // inside a compound statement and may not run.
    let conditional = declarations.iter().any(|s| s.span.start_column != 1);
    // When each use runs. A route written inside a function body runs when
    // the function is called, which may be any time after its `def`: before
    // or after a later statement. So it spans from its own line to the end of
    // the module (sixth review, X-02; seventh review, Y-01). A class body
    // runs where it is written (Y-02, Y-03); a method's body is a function.
    let bodies: Vec<(u32, u32)> = file
        .symbols
        .iter()
        .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
        .map(|s| (s.span.start_line, s.span.end_line))
        .collect();
    let uses: Vec<(u32, u32)> = file
        .routes
        .iter()
        .filter(|route| {
            route
                .handler
                .as_deref()
                .is_some_and(|h| h.strip_suffix(".as_view").unwrap_or(h) == name)
        })
        .map(|route| {
            let line = route.span.start_line;
            // `<=`: a one-line `def f(): return [path(...)]` (Y-04).
            if bodies
                .iter()
                .any(|(start, end)| *start <= line && line <= *end)
            {
                (line, u32::MAX)
            } else {
                (line, line)
            }
        })
        .collect();
    let first_use = uses.iter().map(|u| u.0).min().unwrap_or(u32::MAX);
    // One answer serves every use of the name, so a star import before the
    // *last* use counts (sixth review, X-01).
    let last_use = uses.iter().map(|u| u.1).max().unwrap_or(u32::MAX);
    let after_use = last_declaration > first_use;
    file.imports
        .iter()
        .filter(|import| {
            let line = import.span.start_line;
            import.namespace_name.as_deref() == Some("*")
                && line < last_use
                && (conditional || after_use || line > last_declaration)
        })
        .any(|import| {
            // A chain back to this URL conf supplies only its own binding
            // (fifth review, W-03).
            let mut visited = HashSet::from([file.path.clone()]);
            module_may_bind(modules, file, &import.specifier, name, &mut visited)
        })
}

/// Whether `from <specifier> import *`, written in `from`, may bind `name`.
pub(crate) fn module_may_bind(
    modules: &ModuleIndex<'_>,
    from: &FileAnalysis,
    specifier: &str,
    name: &str,
    visited: &mut HashSet<String>,
) -> bool {
    let Some(module) = modules
        .resolve_python_module(specifier, &from.path)
        .and_then(|target| modules.file(&target))
    else {
        return true; // outside the project: unknown
    };
    if !visited.insert(module.path.clone()) {
        return false; // a cycle adds nothing new
    }
    module
        .symbols
        .iter()
        .any(|s| s.name == name && s.enclosing.is_none())
        || binds_by_import(module, name)
        || module
            .imports
            .iter()
            .filter(|i| i.namespace_name.as_deref() == Some("*"))
            .any(|i| module_may_bind(modules, module, &i.specifier, name, visited))
}

/// Whether `file` declares `name` at module scope.
fn declares(file: &FileAnalysis, name: &str) -> bool {
    file.symbols
        .iter()
        .any(|symbol| symbol.name == name && symbol.enclosing.is_none())
}

/// `shop` + `views` is `shop.views`; `.` + `views` is `.views`.
pub(crate) fn join_specifier(specifier: &str, name: &str) -> String {
    if specifier.ends_with('.') || specifier.is_empty() {
        format!("{specifier}{name}")
    } else {
        format!("{specifier}.{name}")
    }
}

/// `a`, `a.b`, `a.b.c` — identifiers joined by dots, and nothing else.
fn is_dotted_name(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}
