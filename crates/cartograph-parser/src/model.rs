//! The extracted-fact model: what an analysed file *says*, language-neutrally.
//!
//! Everything here is an **observed syntactic fact**, not a verified semantic
//! relationship. An [`HttpCallObservation`] is not an `HttpCall` graph edge; a
//! [`CallSite`] is not a resolved call; an [`Import`] specifier is a string the
//! file contains, not a resolved dependency. The resolver (M03–M06) consumes
//! these facts and produces evidenced edges; keeping the two vocabularies
//! separate is central to Cartograph (RULES 007–010).
//!
//! No type in this module names a tree-sitter construct. The model is shaped
//! by what later resolver stages need, so a Python extractor (M02) can produce
//! the same fact types from a different grammar.

use serde::{Deserialize, Serialize};

use crate::diagnostics::Diagnostic;
use crate::settings::TextExpression;

/// A source language Cartograph can extract facts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum SourceLanguage {
    /// TypeScript (`.ts`, `.mts`, `.cts`, including `.d.ts`).
    ///
    /// Renamed explicitly: kebab-case would split this into `type-script`,
    /// which is not the word, and Display already says `typescript`.
    #[serde(rename = "typescript")]
    TypeScript,
    /// TypeScript with JSX (`.tsx`).
    Tsx,
    /// Python (`.py`, `.pyi`).
    Python,
}

impl SourceLanguage {
    /// Infers the language from a file path's extension, if supported.
    /// Extension matching is case-insensitive.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = std::path::Path::new(path).extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("tsx") {
            Some(Self::Tsx)
        } else if ["ts", "mts", "cts"]
            .iter()
            .any(|e| extension.eq_ignore_ascii_case(e))
        {
            Some(Self::TypeScript)
        } else if ["py", "pyi"]
            .iter()
            .any(|e| extension.eq_ignore_ascii_case(e))
        {
            Some(Self::Python)
        } else {
            None
        }
    }
}

impl std::fmt::Display for SourceLanguage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TypeScript => f.write_str("typescript"),
            Self::Tsx => f.write_str("tsx"),
            Self::Python => f.write_str("python"),
        }
    }
}

/// A region of source text.
///
/// Lines and columns are 1-based, matching editors and the `file.tsx:34`
/// rendering the product promises. A column counts characters (Unicode scalar
/// values), and a UTF-8 byte order mark takes none. `end_column` is exclusive:
/// a span covering the single character at line 1 column 1 has
/// `start_column = 1, end_column = 2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Span {
    /// 1-based first line.
    pub start_line: u32,
    /// 1-based first column.
    pub start_column: u32,
    /// 1-based last line.
    pub end_line: u32,
    /// 1-based exclusive end column.
    pub end_column: u32,
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.start_line, self.start_column)
    }
}

/// How far parsing got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParseStatus {
    /// The file parsed without syntax errors.
    Complete,
    /// The file parsed, but contains syntax errors. Facts were still extracted
    /// from the well-formed parts — one broken region must not destroy
    /// analysis of the rest.
    CompleteWithErrors,
    /// The file could not be analysed at all (unreadable, or not UTF-8).
    /// `diagnostics` says why; every fact list is empty.
    Failed,
}

/// Everything extracted from one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAnalysis {
    /// Repository-relative path, forward slashes, validated against absolute
    /// paths and `..` traversal (same rules as the M00 domain model).
    pub path: String,
    /// The language the file was parsed as.
    pub language: SourceLanguage,
    /// How far parsing got.
    pub status: ParseStatus,
    /// Import statements, in source order.
    pub imports: Vec<Import>,
    /// Declared symbols, in source order.
    pub symbols: Vec<Symbol>,
    /// Call sites, in source order.
    pub calls: Vec<CallSite>,
    /// String and template facts, in source order.
    pub strings: Vec<StringFact>,
    /// Syntactically HTTP-looking call sites. Observations only — see
    /// [`HttpCallObservation`].
    pub http_calls: Vec<HttpCallObservation>,
    /// Route declarations found in the source. Observations only — see
    /// [`RouteObservation`]. Empty for languages/files that declare none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<RouteObservation>,
    /// Router objects created in this file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routers: Vec<RouterDeclaration>,
    /// Routers mounted inside other routers in this file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub router_inclusions: Vec<RouterInclusion>,
    /// Django URL patterns mounted from elsewhere: `include(...)` and `*name`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_inclusions: Vec<UrlConfInclusion>,
    /// Module aliases this file declares, when it is a build configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_aliases: Vec<ModuleAlias>,
    /// String enum and URL wrapper syntax that can be resolved across modules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_facts: Vec<UrlFact>,
    /// Names bound by statements that declare no [`Symbol`]: in Python, names
    /// some call in the file goes through, and in both languages, names that
    /// shadow a module-level name a request's URL reads — see [`NameBinding`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub name_bindings: Vec<NameBinding>,
    /// Python only: `if TYPE_CHECKING:` blocks — see [`TypeCheckingBlock`].
    ///
    /// Not serialised, like [`chained_calls`](Self::chained_calls): the
    /// `parse --json` document's shape is versioned, and these exist for the
    /// resolver to read, not to be reported. Nothing deserialises an analysis
    /// to resolve it.
    #[serde(skip)]
    pub type_checking_blocks: Vec<TypeCheckingBlock>,
    /// Python only: calls made on another call's result, which
    /// [`calls`](Self::calls) leaves out — see [`ChainedCall`].
    #[serde(skip)]
    pub chained_calls: Vec<ChainedCall>,
    /// Python only: the names a literal `__all__` lists, whether the module
    /// declares them, which [`Symbol::export`] records too, or imports them
    /// (#255). Not serialised, like [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub dunder_all: Vec<String>,
    /// TypeScript only: what decides an axios request's base URL beyond this
    /// file — see [`AxiosFacts`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub axios: AxiosFacts,
    /// TypeScript only: what its functions do with a request described to them
    /// — see [`HandedOn`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub handed_on: HandedOn,
    /// What the file says about the clients its requests go through, for the
    /// base URL each is sent on — see [`crate::clients`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub clients: crate::clients::ClientFacts,
    /// TypeScript only: what the module's names hold, as far as deciding what
    /// a member call on one reaches — see [`ReceiverFacts`]. Not serialised,
    /// like [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub receivers: ReceiverFacts,
    /// Python only: what the module binds for whoever imports from it — see
    /// [`ModuleFacts`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub module_facts: ModuleFacts,
    /// Python only: what else decides which router a name refers to; see
    /// [`RouterFacts`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub router_facts: RouterFacts,
    /// Python only: the calls that may be given an ORM model; see
    /// [`QueryFacts`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub query_facts: QueryFacts,
    /// Python only: what decides a router prefix that is no literal; see
    /// [`crate::settings`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub setting_facts: crate::settings::SettingFacts,
    /// Python only: what `FastAPI` calls before an endpoint; see
    /// [`crate::depends`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub depends: crate::depends::DependsFacts,
    /// TypeScript only: what each function does with a path it is given; see
    /// [`PathFacts`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub path_facts: PathFacts,
    /// TypeScript only: what the URLs of its requests are made of; see
    /// [`crate::url_values`]. Not serialised, like
    /// [`chained_calls`](Self::chained_calls).
    #[serde(skip)]
    pub url_values: crate::url_values::UrlValues,
    /// Parse problems, capped per file.
    pub diagnostics: Vec<Diagnostic>,
}

/// What the functions of a `TypeScript` file do with a path they are given
/// (#316), so that a request through the project's own client can be followed
/// to where it is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathFacts {
    /// The calls given a parameter of a function around them.
    pub uses: Vec<PathUse>,
    /// What each function that has a name gives back of a parameter.
    pub returns: Vec<PathFlow>,
    /// The module's constants, and properties of them, that are nothing before
    /// a path: empty, `/`, or the page's origin. Each by its names, sorted.
    pub nothing: Vec<Vec<String>>,
}

/// A function's parameter, and what became of it by some place in the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathFlow {
    /// The function whose parameter it is.
    pub function: Span,
    /// Which parameter, by position.
    pub parameter: u32,
    /// The property of that parameter: `path` for `({ path }) =>` and for
    /// `options.path`.
    pub field: Option<String>,
    /// Whether something that is not nothing may stand before it:
    /// `'/v2' + path`. What follows it does not count.
    pub changed: bool,
    /// What stands before it that the file alone does not decide. It is as it
    /// was given when each of these is nothing.
    pub before: Vec<PathBefore>,
    /// The functions it was handed through, in order: `buildUrl` in
    /// `fetch(buildUrl(path))`. It is as it was given when each gives it back.
    pub through: Vec<PathStep>,
}

/// Something before a path; see [`PathFlow::before`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathBefore {
    /// A name another file declares, or a property of one: nothing when that
    /// file lists it in [`PathFacts::nothing`].
    Constant(Vec<String>),
    /// A parameter that is nothing when it is left out: nothing when every call
    /// of the function, or `new` of the class, gives it no such argument.
    Default {
        /// The function's or the class's name.
        of: String,
        /// The parameter's position.
        position: u32,
    },
}

/// A call whose result goes on for a path; see [`PathFlow::through`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathStep {
    /// What is called, as a property chain.
    pub callee: Vec<String>,
    /// The function, when a plain name calls one written in this file.
    pub called: Option<Span>,
    /// The call.
    pub at: Span,
    /// Which argument the path is in.
    pub position: u32,
    /// The property of an object written in that argument.
    pub into: Option<String>,
}

/// A call given a parameter of a function around it (#316): `fetch` in
/// `get = (path) => fetch(BASE + path)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathUse {
    /// The parameter, and what became of it.
    pub path: PathFlow,
    /// The call, by [`HttpCallObservation::span`] for one that is also taken
    /// for a request.
    pub call: Span,
    /// What is called, as a property chain; empty when nothing can be told by
    /// it. Of a member of a local, the member's name after an empty one.
    pub callee: Vec<String>,
    /// The function, when a plain name calls one written in this file.
    pub called: Option<Span>,
    /// Which argument of the call it is in.
    pub position: u32,
    /// The property of an object written in that argument: `url` for
    /// `send({ url: path })`.
    pub into: Option<String>,
    /// Whether the call's options state a base: `$fetch(path, { baseURL })`.
    pub rebased: bool,
}

/// What a Python module binds, asked by a module that imports from it (#252).
///
/// [`FileAnalysis::name_bindings`] keeps only names a call in the same file
/// goes through, and in a package's `__init__.py` usually none does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleFacts {
    /// Every module-scope binding no [`Symbol`] records: a tuple, `for`,
    /// `with`, `except`, `case` or `:=` target, and a `global` in a function.
    pub bindings: Vec<NameBinding>,
    /// Whether [`FileAnalysis::dunder_all`] is all of `__all__`: the list or
    /// tuple assigned to it holds plain string literals and nothing else.
    pub dunder_all_is_whole: bool,
    /// What the calls assigned to module-level names are told about the models
    /// of a database object, in source order.
    pub model_options: Vec<ModelOption>,
    /// What each class body says about a primary key, for the classes that say
    /// anything: one that is not here declares none.
    pub class_keys: Vec<ClassKeys>,
    /// What each class statement says of a table, for those that say anything.
    pub class_tables: Vec<ClassTable>,
    /// The first names of the handlers that a function, class body, lambda or
    /// comprehension around a URL-conf entry binds itself: `index` in
    /// `def urls(index): return [path("x/", index)]`. Nothing at module level is
    /// what the entry means by it.
    pub inner_handlers: Vec<String>,
    /// The same for a [`RouteDeclarationStyle::Registration`]: those, by their
    /// spans, whose handler something around them binds.
    pub inner_registrations: Vec<Span>,
    /// The registrations in a function whose handler is a `def` of that
    /// function, or of one around it: `add_url_rule("/x", view_func=index)`
    /// in a `create_app()` that defines `index` (#301).
    pub nested_views: Vec<NestedView>,
    /// What the module-scope lists that hold URL-conf entries are built from,
    /// in source order (#323).
    pub url_list_parts: Vec<ListPart>,
    /// The routes that are stated to serve a function and are given no methods,
    /// by their spans: `@app.route("/x")`, but not `methods=NAMES`. What that
    /// means is the framework's to say (#343).
    pub routes_without_methods: Vec<Span>,
    /// The `add_url_rule` calls that are given no view function, by their spans:
    /// `app.add_url_rule("/", endpoint="index")`. What the endpoint names serves
    /// them, and it is nearly always one that a route beside it declares.
    pub routes_without_view: Vec<Span>,
    /// The functions that a decorator of Django's or of Django REST Framework's
    /// restricts to some methods: `@require_POST`, `@api_view(["GET"])`.
    pub view_methods: Vec<ViewMethods>,
    /// The methods of each class at module level (#343).
    pub class_methods: Vec<ClassMethods>,
    /// The classes that something else is given, or that are changed from
    /// outside, by the last name: `Orders` for `add_export(views.Orders)`,
    /// `for view in (Orders, Items)` and `Orders.post = answer`. Whatever has a
    /// class may give it a method. A name that starts in lower case is left out.
    pub classes_handed_on: std::collections::BTreeSet<String>,
    /// The functions whose attribute `methods` is set, by the last name:
    /// `index.methods = ["GET", "POST"]`. `add_url_rule` serves these.
    pub methods_set_on: Vec<String>,
    /// The `if` and `match` statements. What is in one may never run.
    pub choices: Vec<Span>,
}

/// The methods the decorators of a view function let through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewMethods {
    /// The line its `def` is on.
    pub line: u32,
    /// The methods.
    pub methods: Vec<HttpMethodHint>,
}

/// What a class says of the HTTP methods a view made of it serves, its bases
/// left aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassMethods {
    /// The line the class is on, as in its [`Symbol`].
    pub line: u32,
    /// The methods it has a function for, or may have: any name in the class
    /// body itself counts, so there is none beside these.
    pub methods: Vec<HttpMethodHint>,
    /// Its `http_method_names`, by which Django lets methods through.
    pub http_method_names: MethodNames,
    /// Its `methods`, by which Flask does.
    pub stated: MethodNames,
    /// Whether nothing in it, or on it, may give it another method: a
    /// `dispatch` of its own, a decorator, `setattr(self, name, …)`.
    pub is_settled: bool,
}

/// A list of methods in a class body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MethodNames {
    /// There is none.
    Absent,
    /// There is one, and it is not read.
    Unread,
    /// It holds these.
    Are(Vec<HttpMethodHint>),
}

/// One part of a module-scope list: `[…]` and `api_urls` in
/// `urlpatterns = […] + api_urls`, or what `urlpatterns += […]` adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPart {
    /// The list's name.
    pub list: String,
    /// Whether nothing written before it is known to come before it in the
    /// list: it is the first of an assignment, or put in front of what is there.
    /// Any other part comes after those that are written before it.
    pub starts: bool,
    /// The part.
    pub span: Span,
}

/// A keyword that decides what the models of a Flask-SQLAlchemy database
/// object are, and whether they name their tables (#329):
/// `db = SQLAlchemy(model_class=Base)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    /// The call it is given to.
    pub call: Span,
    /// `model_class`, `disable_autonaming`, or `**` for `**options`, which may
    /// hold either.
    pub name: String,
    /// The value, when it is a name, a chain of names, `True` or `False`.
    pub value: Option<String>,
}

/// What a class body says about a primary key, which decides whether a
/// Flask-SQLAlchemy model has a table of its own or its parent's (#343).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassKeys {
    /// The class.
    pub class: Span,
    /// The members that are one for certain:
    /// `id = db.Column(db.Integer, primary_key=True)`, or `__table_args__`
    /// for a `PrimaryKeyConstraint` in it.
    pub keys: Vec<String>,
    /// The first member that may be one and is not read: `id = make_id()`.
    pub unread: Option<String>,
    /// The names in the `Mapped[...]` annotations of the columns. One that
    /// stands for `Annotated[int, mapped_column(primary_key=True)]` makes its
    /// column a primary key.
    pub types: Vec<String>,
    /// Whether something here may give one to the subclasses of a model too: a
    /// `declared_attr.cascading`, or a `__table_args__` that is a method.
    pub reaches_subclasses: bool,
    /// Whether `__table_args__` may hold a `PrimaryKeyConstraint`.
    pub args_may_hold_one: bool,
}

/// What the keywords of a class statement say of a table (#321):
/// `class Order(SQLModel, table=True)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassTable {
    /// The class.
    pub class: Span,
    /// Its `table`.
    pub table: TableKeyword,
    /// Whether it is given a `registry`, which makes it a base and no table.
    pub has_registry: bool,
}

/// What a class statement says for `table`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableKeyword {
    /// Nothing.
    Absent,
    /// `True` or `False`; `None` is no table either.
    Is(bool),
    /// Something else, or `**options` that may hold it, with the name it is
    /// written as when it is one.
    Unread(Option<String>),
}

/// What a file says about the values its module-scope names hold, so that a
/// call `api.get(…)` can be followed to the member `get` *of `api`* (#252).
///
/// A member's name alone says nothing: `client.get(…)` on an axios instance
/// is no call to a function of the module that happens to be called `get`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiverFacts {
    /// Each top-level class whose name is given nothing else, and each
    /// top-level variable every value of which is one of the forms
    /// [`ValueShape`] reads. A name that is not here holds something whose
    /// members are not known, or a function.
    pub held: Vec<HeldValue>,
    /// What calling a function of the file gives, where its body says.
    pub results: Vec<FunctionResult>,
    /// Assignments to a member of a module-scope name, or of `this`,
    /// anywhere in the file: after `api.get = other`, what `api` was created
    /// with no longer says what `api.get` is.
    pub writes: Vec<MemberWrite>,
}

/// A module-scope name and what it holds; see [`ReceiverFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldValue {
    /// The declared name.
    pub name: String,
    /// Its value.
    pub value: ValueShape,
}

/// An assignment to a member; see [`ReceiverFacts::writes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberWrite {
    /// The target as a property chain: `["api", "get"]`, `["this", "get"]`.
    /// The last is `*` for a computed member (`api[name] = …`).
    pub path: Vec<String>,
    /// Where the assignment is.
    pub span: Span,
    /// What it assigns: [`ValueShape::Unknown`] for `+=` and the like, and
    /// for a value that uses a name not the module's own.
    pub value: ValueShape,
    /// Whether it is a plain assignment that is a statement of the module's
    /// top level, and so always runs.
    pub always_runs: bool,
    /// Whose member it is when the target starts with `this`, and is written
    /// where `this` is known: in a method, a field or a static block of a
    /// class, and the arrow functions in them.
    pub this: Option<ThisClass>,
}

/// The class `this` belongs to; see [`MemberWrite::this`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThisClass {
    /// The whole class, as in [`ClassShape::span`].
    pub class: Span,
    /// Whether `this` is the class itself rather than an instance.
    pub is_static: bool,
}

/// What a call of a function gives: the value of each `return` in its body.
///
/// Recorded for a top-level function, a static method and a getter of a
/// top-level class. An async function or a generator gives something else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionResult {
    /// The module-scope name, or `None` for a method.
    pub name: Option<String>,
    /// The method's [`Symbol`] span, as in [`ValueShape::Function`].
    pub span: Span,
    /// The value of each `return`, once.
    pub returns: Vec<ValueShape>,
    /// The class the return type names, when it names one type (besides
    /// `null` and `undefined`). Without it, no value is
    /// [`ValueShape::Unknown`].
    pub declared: Option<String>,
    /// Each expression returned that is read as [`ValueShape::Unknown`], as
    /// written but on one line and without a call's arguments.
    pub unread: Vec<String>,
    /// Whether a value depends on `this` being the class that declares the
    /// method, which a subclass it is called through is not.
    pub uses_this: bool,
}

/// What a value is, read from its syntax with parentheses, type assertions
/// and `Object.freeze(…)` looked through. An assignment is what it assigns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueShape {
    /// A method or a property function. The span is its [`Symbol`]'s, when
    /// one was recorded for it.
    Function(Span),
    /// Another name's value, as a property chain: `get`, `users.list`.
    Reference(Vec<String>),
    /// `new Service(…)`, with the class as a property chain.
    Instance(Vec<String>),
    /// An object literal's members, in source order.
    Object(Vec<ObjectMember>),
    /// A class.
    Class(ClassShape),
    /// What calling the function a property chain names gives:
    /// `Api.getInstance()`.
    Call(Vec<String>),
    /// What reading a getter gives, by its [`FunctionResult`]'s span.
    Getter(Span),
    /// One of several: `a ?? b`, `a || b`, `c ? a : b`, or each value a
    /// variable is given.
    OneOf(Vec<ValueShape>),
    /// `null`, `undefined` or `false`: no member can be called on it.
    Nothing,
    /// Anything else.
    Unknown,
}

/// One entry of an object literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectMember {
    /// `name: value`, `name` or `name() { … }`.
    Property {
        /// The key.
        name: String,
        /// Its value.
        value: ValueShape,
    },
    /// `...value`.
    Spread(ValueShape),
    /// A computed key, which may be any name.
    Computed,
}

/// A class as a receiver; see [`ValueShape::Class`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassShape {
    /// What it extends, if anything.
    pub base: Option<Box<ValueShape>>,
    /// Its methods and fields with a body or a declaration of their own.
    pub members: Vec<ClassMember>,
    /// Whether a computed key may declare any name.
    pub computed: bool,
    /// The whole class.
    pub span: Span,
}

/// A method or field of a class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassMember {
    /// Its name.
    pub name: String,
    /// Whether it belongs to the class itself rather than to its instances.
    pub is_static: bool,
    /// What it is declared with. A field holding a function is
    /// [`ValueShape::Unknown`]: no symbol is recorded for it. So is what a
    /// constructor's parameter property (`private api: Api`) is given.
    pub value: ValueShape,
}

/// The body of an `if TYPE_CHECKING:` (or `if typing.TYPE_CHECKING:`) block.
///
/// What is bound there exists only for a type checker: `TYPE_CHECKING` is
/// `False` when the module runs. Recorded so that a name bound twice, once
/// for the checker and once for real (`Base = Any` beside
/// `Base = registry.generate_base()`), can be read as the binding that runs
/// (#202). Whether the guard really is `typing`'s is for the reader to check
/// against the file's imports; the guard is kept as written for that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeCheckingBlock {
    /// The condition as written: `TYPE_CHECKING` or `<module>.TYPE_CHECKING`.
    pub guard: String,
    /// The block under the `if`; never its `else`.
    pub body: Span,
}

/// A call whose callee is an attribute of another call's result:
/// `registry(metadata=m).generate_base()`.
///
/// [`CallSite`] records only callees that are a name or a plain property
/// chain, so the outer call is otherwise missing; the inner one is in
/// [`FileAnalysis::calls`] at `receiver`. Recorded so that what such an
/// expression produces can be decided from its parts, never guessed from
/// positions (#202).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainedCall {
    /// The whole outer call.
    pub span: Span,
    /// The call whose result is called on.
    pub receiver: Span,
    /// The attribute called: `generate_base`.
    pub property: String,
}

/// The calls in a Python file that may be given an ORM model, and what tells
/// whether they are an ORM's (#308, #309).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryFacts {
    /// The calls, in source order.
    pub calls: Vec<QueryCall>,
    /// Every binding of a name [`calls`](Self::calls) start from, which
    /// [`FileAnalysis::name_bindings`] keeps only for a name that is called.
    pub bindings: Vec<NameBinding>,
    /// For the span of such a binding, the names in the annotation of the
    /// parameter, or in what makes the value: `Session` for `s: Session` and
    /// for `with Session(engine) as s`.
    pub held: Vec<(Span, Vec<String>)>,
    /// The same for what the module's own assignments give a name that may be
    /// a session's, `db = SQLAlchemy()`, in source order. Kept in a file
    /// without calls too: another imports the name.
    pub module_held: Vec<(String, Vec<String>)>,
    /// The module's names for a type with what goes with it, and the names in
    /// the type alone: `Session` for
    /// `DatabaseDep = Annotated[Session, Depends(get_db)]` (#321). Kept in a
    /// file without calls too.
    pub annotated: Vec<(String, Vec<String>)>,
}

/// A call given names by position: `select(Order)`,
/// `session.query(Order.id)`, `get_object_or_404(Order, pk=pk)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryCall {
    /// What is called, name by name. A part that is itself called ends in
    /// `()`: `Session(engine).get` is `Session()`, `get`.
    pub callee: Vec<String>,
    /// Each argument that is a name or a chain of names. Of a `get`, only the
    /// first argument.
    pub given: Vec<Vec<String>>,
    /// The whole call.
    pub span: Span,
}

/// What a file's functions do with a request described to them (#300).
///
/// `load({ url: '/orders' })` is a request when `load` sends what it is given,
/// and `load` may be anywhere in the project, reached in many ways. So a file
/// says what each function of a name hands on, and to what; the resolver
/// follows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandedOn {
    /// The calls given a request's URL, or its whole description.
    pub calls: Vec<Handing>,
    /// The functions, by what they can be called by.
    pub functions: Vec<NamedFunction>,
    /// The names that hold something other than a function written there.
    pub made: Vec<Made>,
    /// The requests, by [`HttpCallObservation::span`], whose description comes
    /// after something else: `request(OpenAPI, { url })` (#325).
    pub described_second: Vec<Span>,
}

/// A call given a request's URL or description: `request` in
/// `load = ({ url }) => request({ url })`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handing {
    /// The call; for one that is itself taken for a request, that request's
    /// [`HttpCallObservation::span`].
    pub span: Span,
    /// The function that was given what the call hands on, and which of its
    /// parameters, as bits. `None` when it is written in the call.
    pub given: Option<(Span, u32)>,
    /// Which argument of the call it is.
    pub position: u32,
    /// Whether the function called is known to send it, by what it is bound to
    /// or by its name. Of any other, its own code may say so.
    pub sends: bool,
    /// What is called, as a property chain. Only its first and last names when
    /// there is a call between them: `Transport.instance().send(…)`.
    pub callee: Vec<String>,
    /// What gives the function called when it has no name, as
    /// [`Made::from`]: `makeSender('/api')({ url })`.
    pub made_by: Vec<Vec<String>>,
}

/// A function and a name it is known by; see [`HandedOn::functions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFunction {
    /// Its own name, that of the variable or property that holds it, or
    /// `default` for the module's default export. A function passed to a call
    /// whose result a property holds has that name too:
    /// `{ load: debounce(…) }`.
    pub name: String,
    /// The function.
    pub span: Span,
    /// Whether the name is a variable's, rather than a property's or a
    /// method's.
    pub bound: bool,
    /// Whether it has a parameter.
    pub takes: bool,
}

/// A name for what another expression gives; see [`HandedOn::made`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    /// The variable, or the name it is exported under.
    pub name: String,
    /// The property of the value it takes: `const { send } = useSender()`.
    pub member: Option<String>,
    /// Whether the value is what a call gives, rather than what a name holds.
    pub called: bool,
    /// The names in the value, as property chains: `withAuth` and `raw` for
    /// `withAuth(raw)`. What is called comes first, empty when it has no name.
    pub from: Vec<Vec<String>>,
    /// The value.
    pub span: Span,
}

/// What a file says about axios base URLs that another module can depend on
/// (#175).
///
/// One file settles a base only for an instance it creates once and never
/// writes to or lets go of. The rest is decided across modules: an instance
/// exported from here and imported elsewhere, a write here to an instance
/// another module created, and the library's own `axios.defaults`, which
/// every module shares. The resolver reads these facts; the extractor alone
/// cannot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxiosFacts {
    /// Bindings to an axios instance: created here, exported under another
    /// name, or aliased.
    pub instances: Vec<AxiosInstance>,
    /// Module-scope names whose instance this file may change or hand to code
    /// that may: a write to its `defaults` base (`api.defaults.baseURL = …`,
    /// `defaults` replaced, destructured or passed on), an interceptor that may
    /// change where a request goes, or the instance itself passed as an argument, stored,
    /// returned or destructured. The library's own binding is
    /// [`library_unsettled`](Self::library_unsettled) instead.
    pub unsettled: Vec<String>,
    /// Those of [`unsettled`](Self::unsettled) that are only copied, spread
    /// into an object: that may keep an instance, and changes no config.
    pub only_spread: Vec<String>,
    /// Exported names that no other fact speaks of: a default export written in
    /// place, `export const { api } = …`, `export namespace api`.
    pub other_exports: Vec<String>,
    /// The constants another object could be created from; see
    /// [`AxiosConfig`].
    pub configs: Vec<AxiosConfig>,
    /// The same for the library's own binding (`axios.defaults.baseURL = …`,
    /// `axios.interceptors…`): it reaches every module's requests on the
    /// library and on instances created without a `baseURL`.
    pub library_unsettled: bool,
    /// The HTTP calls made through a module-scope binding, with that binding:
    /// what the resolver needs to decide the base the call is sent on.
    pub requests: Vec<AxiosRequest>,
    /// The module-scope declarations whose code uses a name that may lead to
    /// an instance, sorted by name; see [`AxiosValue`].
    pub values: Vec<AxiosValue>,
}

/// What the code of one module-scope declaration uses, for deciding whether a
/// request through it may be sent on an instance's base (#246).
///
/// `const api = createApi('/v2')` and `const request = config =>
/// service(config)` are not instances this reading can name, but the code
/// behind them reaches one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiosValue {
    /// The declaration's name, or `default` for a default export.
    pub name: String,
    /// Another declaration of this file it stands for: the one exported under
    /// this name, or the class of `new Http()`.
    pub of: Option<String>,
    /// The module-scope names its code uses: declarations, instances and
    /// imports of this file, the library's own binding left out.
    pub uses: Vec<AxiosUse>,
    /// Whether it uses the library itself, whose requests take the base of
    /// `axios.defaults`.
    pub library: bool,
    /// Whether it gives the library a base: it creates an instance with one
    /// that is not provably empty, or uses the library and names `baseURL`.
    pub based: bool,
    /// The function whose result it holds, `createApi` for
    /// `const api = createApi('/v2')`.
    pub made_by: Option<String>,
    /// The functions it can be called through, and where each passes what it
    /// is given.
    pub members: Vec<AxiosMember>,
    /// Whether it holds anything other than functions, which may keep what a
    /// call gives it: a queue, a map, a class's fields.
    pub data: bool,
}

/// A module-scope name some code uses; see [`AxiosValue::uses`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AxiosUse {
    /// The name.
    pub name: String,
    /// The members read from it, `["getToken"]` for `store.getToken()`. Only
    /// for a namespace import; empty for the whole of what the name is.
    pub path: Vec<String>,
}

/// A function of an [`AxiosValue`], and where the URL it is given goes.
///
/// `async get(url) { const r = await fetch(url); if (r.status === 401)
/// onExpired(); return r; }` passes it to `fetch` alone, so what `onExpired`
/// does with an instance is not about this request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiosMember {
    /// The property it is called through; empty when the declaration itself is
    /// the function.
    pub name: String,
    /// The calls that are given one of its parameters.
    pub passes: Vec<AxiosPass>,
    /// Its parameters, as bits, that it may leave outside itself
    /// (`this.url = url`): what sends them then is not known from its calls.
    pub keeps: u32,
    /// Whether it passes one to the library itself.
    pub library: bool,
    /// Whether it gives the library a base; see [`AxiosValue::based`].
    pub based: bool,
}

/// One call an [`AxiosMember`] passes a parameter to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AxiosPass {
    /// The module-scope name called, or the declaration's own for a call on
    /// `this`.
    pub to: String,
    /// The members it is called through: `["get"]` in `service.get(url)`.
    pub path: Vec<String>,
    /// For each argument, the parameters it may hold, as bits.
    pub positions: Vec<u32>,
    /// Whether anything `to` leads to may be what is called, as for the
    /// result of `pick()` in `pick().get(url)`; `positions` then has one
    /// entry.
    pub whole: bool,
}

/// A module-scope `const` holding an object literal whose effect on a base is
/// fully readable, and which this file only reads: what
/// `axios.create(config)` in this file or another takes its base from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiosConfig {
    /// The constant's name, or the one it is exported under.
    pub name: String,
    /// What it says of the base, in order; empty when it names none.
    pub parts: Vec<AxiosConfigPart>,
}

/// One entry of a config that says, or may say, which base is used. The last
/// that states one wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxiosConfigPart {
    /// `baseURL: '/v2'`.
    Base(String),
    /// All of another constant, `...common` or `common` itself, by its name in
    /// this file: an imported one, for the resolver to read.
    Of(String),
}

/// A binding to an axios instance; see [`AxiosFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiosInstance {
    /// The binding's name; `default` for a default export.
    pub name: String,
    /// What binds it.
    pub binding: AxiosBinding,
}

/// How an [`AxiosInstance`] is bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxiosBinding {
    /// `const api = axios.create(…)`, or `export default axios.create(…)`,
    /// with the base its requests are sent on as far as this file can tell:
    /// `Some("")` for none, `None` when not known.
    Created {
        /// The creation base, or `None` when this file cannot prove it.
        base: Option<String>,
        /// What the base is read from when only an imported constant is
        /// missing; empty otherwise.
        config: Vec<AxiosConfigPart>,
    },
    /// `export default api` or `export { api as client }`: the same instance
    /// under another exported name.
    Exported {
        /// The local binding exported.
        of: String,
    },
    /// `const client = api`, in any scope: a copy of a local instance or of
    /// an imported binding. A request through it is never composed.
    Alias {
        /// The binding copied.
        of: String,
    },
    /// `require('./http').default`, or what `import('./http')` gives: a value
    /// another module exports, which may be an instance. A request through it
    /// is never composed.
    Loaded {
        /// The module's specifier.
        specifier: String,
        /// The members read from the module; empty for the module itself.
        path: Vec<String>,
    },
}

/// An HTTP call made through a module-scope binding; see [`AxiosFacts`].
// Independent facts of one call, not a state.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiosRequest {
    /// The call, as [`HttpCallObservation::span`].
    pub span: Span,
    /// The binding the request goes through: `api` in `api.get(…)`, `ns` in
    /// `ns.api.get(…)`. For a local made by a function (`const api =
    /// useApi()`), that function; for an instance no module-scope name holds,
    /// `this`, which names no binding.
    pub receiver: String,
    /// The members it is called through, the method last: `["api", "get"]` in
    /// `ns.api.get(…)`, and none in `api({ url })` (#246).
    pub path: Vec<String>,
    /// Whether the base it is sent on comes from the library's defaults: a
    /// request on the library itself (`axios.get(…)`, `axios(…)`), or on an
    /// instance this file created without a `baseURL` of its own.
    pub library_base: bool,
    /// Whether the call's own config may set its base (`{ baseURL }`, or a
    /// spread that could carry one).
    pub config_base: bool,
    /// Whether what is called is something calling the binding returned: the
    /// binding is a factory.
    pub made: bool,
    /// Whether the binding is one of those an expression leads to, rather than
    /// named by the callee: `(options.client ?? client).get({ url })`, a local
    /// or a class's field that holds it. Its base is not composed.
    pub through: bool,
    /// Whether the call observed is only evidence of a request on the binding
    /// if that is an instance: `service(build({ url }))`, where `build` may
    /// send the request itself, or `service(options, { url })`.
    pub indirect: bool,
}

/// Restricted URL expressions. No JS is executed to collect these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UrlFact {
    /// A literal enum member.
    EnumString {
        /// Declaration name.
        name: String,
        /// Enum member name.
        key: String,
        /// Literal member value.
        value: String,
    },
    /// A function whose only statement returns a literal path.
    LiteralReturn {
        /// Declaration name.
        name: String,
        /// Literal prefix.
        path: String,
    },
    /// A function applying a prefix to a relative first argument.
    PrefixIfRelative {
        /// Declaration name.
        name: String,
        /// Function called for the prefix.
        prefix_function: String,
        /// Whether the second parameter has the detail branch: when it is
        /// truthy, an `:id` segment of the path is replaced by it, and
        /// otherwise it is appended as a final segment (`{pk}/`). Without
        /// this branch, a call that supplies a second argument is refused.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        detail: bool,
    },
    /// A request whose URL is a helper applied to an enum member, and at
    /// most a second argument.
    EnumArgument {
        /// Location of the HTTP call.
        span: Span,
        /// Local name of the URL helper.
        helper: String,
        /// Local name of the enum.
        enumeration: String,
        /// Enum member name.
        key: String,
        /// The second argument's source text, when one is supplied. A literal
        /// that is falsy in JavaScript (`undefined`, `null`, `false`, `0`, an
        /// empty string) is recorded as no argument, since a helper branch
        /// that tests it is not taken.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second: Option<String>,
    },
}

/// A name bound by something other than a declaration or an import.
///
/// Python binds a name by assignment (including tuple, starred and annotated
/// targets, augmented assignment and `:=`), by a `for`, `with … as`,
/// `except … as` or `case … as` target, and by a function's parameters. A
/// binding inside a function makes the name local to all of that function,
/// which is how `Part = apps.get_model("part", "Part")` in a migration test
/// stops meaning the imported `Part` model (issue #167). Module-scope plain
/// assignments are already [`SymbolKind::Variable`] symbols and are not
/// repeated here.
///
/// Only names that are the callee, or the root of the callee's chain, of some
/// call in the same file are recorded: a binding no call goes through cannot
/// change what a call resolves to, and recording every local would drown the
/// useful facts (the reason [`SymbolKind::Variable`] is module scope only).
///
/// A binding of a name some request's URL reads is recorded too, in Python
/// and TypeScript, when a module-level variable or an import also binds the
/// name: there it shadows the module's value, which must not decide the URL
/// (issue #172). Python also records a `lambda` parameter or comprehension
/// target for this, credited to the function around it. TypeScript records
/// only a binding between the request and the module (a parameter, a local
/// in an enclosing block, a `catch` or loop target, a destructured name),
/// credited to the innermost declared symbol around it, or to none for a
/// module-level callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameBinding {
    /// The bound name.
    pub name: String,
    /// The function or method the name is local to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// The class whose body binds the name. A class body's names are
    /// attributes of the class: neither its methods nor the code around the
    /// class see them.
    ///
    /// Both `None` when the name is bound at module scope or declared `global`
    /// in a function, so that the binding may be what any code in the file
    /// sees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Where the binding target, parameter or `global` statement is.
    pub span: Span,
}

/// An import statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    /// The module specifier as written: `"./api"`, `"react"`.
    ///
    /// A string the file contains — not a resolved module. Resolution to a
    /// file or package is later work.
    pub specifier: String,
    /// `import X from "m"` — the default binding, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_name: Option<String>,
    /// `import * as ns from "m"` — the namespace binding, if present; also
    /// the name `export * as ns from "m"` exports, and `*` for
    /// `export * from "m"` and Python's `from m import *`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace_name: Option<String>,
    /// `import { a, b as c } from "m"` — named bindings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<NamedImport>,
    /// `import type …` — a type-only import.
    pub type_only: bool,
    /// Where the statement is.
    pub span: Span,
}

/// One named binding inside an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedImport {
    /// The exported name being imported.
    pub imported: String,
    /// The local alias, when `as` renamed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
}

/// What kind of declaration a symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum SymbolKind {
    /// A function declaration (including generators).
    Function,
    /// A class declaration.
    Class,
    /// A method inside a class.
    Method,
    /// A module-scope `const`/`let`/`var` binding.
    ///
    /// Only module-scope variables are recorded: they are what M05's constant
    /// propagation needs (`const BASE = "/api/v1"`), and recording every local
    /// would drown the useful facts.
    Variable,
    /// An interface declaration.
    Interface,
    /// A type alias.
    TypeAlias,
    /// An enum declaration.
    Enum,
}

/// Whether and how a symbol is exported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportStatus {
    /// Not exported.
    NotExported,
    /// `export …` or listed in an `export { … }` clause under its own name.
    Exported,
    /// `export default …`, or `export { name as default }`.
    DefaultExported,
    /// The language has no export statement, so the question does not apply.
    ///
    /// Python's default. Python declares no exports: module-level names are
    /// importable by definition, and the leading-underscore convention is
    /// visible in the symbol's own name. Reporting `NotExported` here would
    /// assert something the source never said. A module that *does* declare
    /// `__all__` is different — that is a real export list, and symbols named
    /// in it are marked [`ExportStatus::Exported`].
    NotApplicable,
}

/// A handler that is defined in the function that registers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NestedView {
    /// Where the [`RouteObservation`] is.
    pub route: Span,
    /// Where the function is.
    pub view: Span,
}

/// A declared symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Symbol {
    /// What kind of declaration this is.
    pub kind: SymbolKind,
    /// The declared name. An anonymous `export default` declaration is
    /// recorded as `default`.
    ///
    /// `export { a as b }` records `b` as a symbol of its own, exported, with
    /// the kind, span and value span of `a`'s module-scope declaration: `b`
    /// is the name importers use, and `a` is the declaration it stands for
    /// (#193). The shared span is what ties the two together.
    pub name: String,
    /// `async` functions and methods.
    pub is_async: bool,
    /// Name of the nearest enclosing named symbol (class for methods, outer
    /// function for nested functions). `None` at module scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    /// Whether and how the symbol is exported.
    pub export: ExportStatus,
    /// Base classes of a class declaration, as written.
    ///
    /// Empty for anything that is not a class. Recorded because inheritance is
    /// how a framework marks a class as special — a `SQLAlchemy` declarative
    /// model or a `Django` model is identified by its base, and reading it is
    /// the difference between resolving a table and guessing at one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bases: Vec<String>,
    /// Decorators applied to the declaration, as written, without the `@`.
    ///
    /// A dotted decorator keeps its path (`app.get`); a call keeps only the
    /// callee (`app.get("/orders")` records `app.get`, and the route itself
    /// becomes a [`RouteObservation`]). Recorded as observations: nothing here
    /// asserts what a decorator *does*.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decorators: Vec<String>,
    /// Where the declaration is.
    pub span: Span,
    /// For a variable, where the value it is assigned is, with parentheses and
    /// type assertions (`as`, `satisfies`) looked through. `None` for anything
    /// else, and for a variable declared without a value.
    ///
    /// Recorded so that "this value *is* a string" can be decided from the
    /// syntax: a string fact is the whole value exactly when its span is this
    /// span. Deciding it from positions alone mistook `x ? A : '/b'`,
    /// `N * "t"` and a value split over lines for a literal (remediation
    /// T-010).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_span: Option<Span>,
    /// For a Python variable whose value *is* the literal `True` or `False`
    /// (parentheses and an annotation looked through), that value. `None` for
    /// any other value — a name, a call, `not x`, `1`, `"True"` — and for
    /// TypeScript, where nothing reads it yet.
    ///
    /// Recorded because a Django `Meta` option such as `abstract` is decided by
    /// its value, not by being assigned: `abstract = False` is a concrete
    /// model, and reading the assignment alone refused its table (issue #161).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_bool: Option<bool>,
    /// For a Python variable whose value is made of names, which ones: see
    /// [`AssignedValue`]. `None` for any other value, and for TypeScript,
    /// where nothing reads it yet.
    ///
    /// Recorded because an assignment is one of the ways a base class gets
    /// its name, and what it is can only be read from what it was assigned
    /// (#255). Not serialised, like [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub assigned: Option<AssignedValue>,
    /// Python only: one entry for each base class that is not a name or a
    /// dotted name, which [`bases`](Self::bases) leaves out. For a call,
    /// `declarative_base()`, what it calls; `None` for anything else,
    /// `Generic[T]`, and for a metaclass that is not `ABCMeta`. Without them
    /// a class deriving from a call reads as one with no base (#255). Not
    /// serialised either.
    #[serde(skip)]
    pub other_bases: Vec<Option<Callee>>,
    /// What the graph calls this declaration: its name after the names of the
    /// declarations around it, `AuditRepo.create`, and with a number when an
    /// earlier one in the file has the same (#301, ADR-0025; see
    /// [`crate::names`]). An export alias has that of the declaration it stands
    /// for. Not serialised, like [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub qualified: String,
    /// Where the innermost declaration around this one is: in TypeScript also
    /// a `const` whose value holds it, or a function that nothing names,
    /// `run(() => { … })`, neither of which [`enclosing`](Self::enclosing)
    /// names. Not serialised either.
    #[serde(skip)]
    pub container: Option<Span>,
}

/// The value of a Python assignment, as far as it is made of names.
/// Parentheses and an annotation are looked through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignedValue {
    /// `Base`, `db.Model` or `None`.
    Name {
        /// The name, as written but without whitespace.
        name: String,
    },
    /// `a if condition else b`: either.
    Choice {
        /// The two values.
        values: Vec<AssignedValue>,
    },
    /// `cast(T, value)` or `<module>.cast(T, value)`. Whether the function is
    /// `typing.cast` is for the reader to check against the file's imports.
    Cast {
        /// The function called, as written.
        function: String,
        /// The second argument.
        value: Box<AssignedValue>,
    },
}

/// The callee shape of a call site, as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Callee {
    /// `foo(…)`.
    Identifier {
        /// The identifier.
        name: String,
    },
    /// `a.b.c(…)` — a plain property chain.
    Member {
        /// The object chain, e.g. `["a", "b"]` for `a.b.c(…)`. `this` appears
        /// as the literal text `this`.
        object: Vec<String>,
        /// The final property, e.g. `c`.
        property: String,
    },
}

impl std::fmt::Display for Callee {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identifier { name } => f.write_str(name),
            Self::Member { object, property } => {
                write!(f, "{}.{property}", object.join("."))
            }
        }
    }
}

/// A syntactic call site.
///
/// **Not** a resolved call. Which declaration `foo` refers to needs semantic
/// resolution (LSP, M04); this records only what the file says. Calls whose
/// callee is not a plain identifier or property chain (computed members,
/// immediately-invoked expressions) are not recorded — an unreliable fact is
/// worse than an absent one (RULE 009).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallSite {
    /// Python only: the callee's name, or the root of its chain, is bound by
    /// a `lambda` parameter or a comprehension's `for` target around the
    /// call, so the call reaches that binding and nothing declared elsewhere.
    /// Not set where Python evaluates the call outside that binding: in the
    /// comprehension's first iterable and in a parameter's default.
    ///
    /// Kept on the call rather than as a [`NameBinding`]: those scopes are
    /// narrower than a function, and a comprehension's variable does not
    /// leak into the function around it, so recording it as a local of that
    /// function would hide accesses written outside the comprehension.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bound_in_expression: bool,
    /// Python only: a `lambda` or generator expression around the call,
    /// inside its function, holds it, so the call runs only if that is
    /// invoked or iterated, which the function itself may never do. A
    /// generator's first iterable and a `lambda`'s parameter defaults run
    /// where they are written and are not deferred; nor is anything in a
    /// list, set or dict comprehension, which runs at once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
    /// TypeScript only: where the callee's name, or the root of its chain, is
    /// bound between the call and the module (a parameter, a local, a
    /// `catch` or loop target), for a name the module's top level also binds.
    /// The call reaches this binding, not the module's (#252). Not
    /// serialised, like [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub local_binding: Option<Span>,
    /// What is being called, as written.
    pub callee: Callee,
    /// `new Foo(…)` rather than `foo(…)`.
    pub is_new: bool,
    /// How many arguments appear at the call site.
    pub argument_count: u32,
    /// Where the call is.
    pub span: Span,
    /// The named scope the call sits in, by the rule
    /// [`HttpCallObservation::enclosing`] uses: a function, a method, or a
    /// module-level `const` bound to a function, and the class for a call in a
    /// class body, such as a field initialiser. `None` at module scope and
    /// inside an anonymous function, including where a variable holds the
    /// call's result: `const user = await createUser()` is not a function
    /// that calls `createUser`. A class is a scope but makes no call, so this
    /// is not by itself the call's caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
}

/// One piece of a template literal, in source order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplatePart {
    /// Literal text between substitutions.
    Text {
        /// The raw text, escapes preserved as written.
        value: String,
    },
    /// A `${…}` substitution. Preserved as source text for M05's restricted
    /// evaluator — **not** evaluated, not guessed at.
    Expression {
        /// The substitution's source text, e.g. `BASE` or `orderId`.
        source: String,
        /// Where the substitution is.
        span: Span,
    },
}

/// One operand of a string concatenation chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConcatPart {
    /// A string literal operand.
    Literal {
        /// The literal's content.
        value: String,
    },
    /// Any other operand, preserved as source text.
    Expression {
        /// The operand's source text.
        source: String,
    },
}

/// A string-shaped fact.
///
/// Import specifiers are recorded on their [`Import`] and not duplicated here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StringFact {
    /// A plain string literal.
    Literal {
        /// The content between the quotes, escapes preserved as written.
        value: String,
        /// Where the literal is.
        span: Span,
    },
    /// A template literal, structure preserved for M05. `` `${BASE}/orders` ``
    /// is recorded as its parts — it is **not** resolved to a concrete URL
    /// here, and nothing in M01 pretends otherwise.
    Template {
        /// The parts, in source order.
        parts: Vec<TemplatePart>,
        /// Where the template is.
        span: Span,
    },
    /// A `+` chain in which at least one operand is a string literal.
    Concatenation {
        /// The flattened operands, in source order.
        parts: Vec<ConcatPart>,
        /// Where the whole chain is.
        span: Span,
    },
}

impl StringFact {
    /// Where this fact is.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Literal { span, .. }
            | Self::Template { span, .. }
            | Self::Concatenation { span, .. } => *span,
        }
    }
}

/// An HTTP method suggested by the callee's own name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethodHint {
    /// `.get(…)` or `method: "GET"`.
    Get,
    /// `.post(…)` or `method: "POST"`.
    Post,
    /// `.put(…)` or `method: "PUT"`.
    Put,
    /// `.delete(…)` or `method: "DELETE"`.
    Delete,
    /// `.patch(…)` or `method: "PATCH"`.
    Patch,
    /// `.head(…)` or `method: "HEAD"`.
    Head,
    /// `.options(…)` or `method: "OPTIONS"`.
    Options,
}

impl HttpMethodHint {
    /// Maps a method name to a hint, case-insensitively.
    ///
    /// `None` for a name that does not identify a known method — never a
    /// default (RULE 009). Public because the resolver canonicalises method
    /// names too (M03), and two independent name tables would eventually
    /// disagree about what `PATCH` means.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "get" => Some(Self::Get),
            "post" => Some(Self::Post),
            "put" => Some(Self::Put),
            "delete" => Some(Self::Delete),
            "patch" => Some(Self::Patch),
            "head" => Some(Self::Head),
            "options" => Some(Self::Options),
            _ => None,
        }
    }

    /// The method the Fetch API sends for `init.method`.
    ///
    /// Fetch upper-cases only `DELETE`, `GET`, `HEAD`, `OPTIONS`, `POST` and
    /// `PUT`, and sends any other name as written. Method names are
    /// case-sensitive, so `"patch"` is not `PATCH` (#264). Axios upper-cases
    /// every name, and [`Self::from_name`] is right for it.
    #[must_use]
    pub fn from_fetch_name(name: &str) -> Option<Self> {
        Self::from_name(name).filter(|method| *method != Self::Patch || name == "PATCH")
    }
}

/// The URL argument of an HTTP-looking call, as observed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UrlObservation {
    /// A string literal URL: `fetch("/orders")`.
    Literal {
        /// The literal's content.
        value: String,
    },
    /// A template literal URL, structure preserved for M05.
    Template {
        /// The template's parts, in source order.
        parts: Vec<TemplatePart>,
    },
    /// Anything else — an identifier, a call, a concatenation. Preserved as
    /// source text; explicitly **not** resolved.
    Dynamic {
        /// The argument's source text.
        source: String,
    },
}

/// Request options evidenced separately from an explicit method or URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequestContext {
    /// A string fetch with no method option and no local fetch binding.
    FetchWithoutMethod,
    /// A module-level axios.create binding with a literal local base path.
    AxiosBase(String),
    /// A configured client whose base cannot be determined safely.
    AxiosBaseUnresolved,
    /// Any other client library's base, a local path or an absolute URL, that
    /// the resolver found in front of this request (#247, #248). The
    /// extractor never states it.
    ClientBase(String),
    /// Such a client is built with a base that is not known here.
    ClientBaseUnresolved,
    /// The call is to the project's own client, which puts something before
    /// the path it is given (#316). The extractor never states it.
    WrapperRebases,
    /// The call is given an object with a URL, `analytics.track({ url })`, and
    /// nothing in the file says that the function sends it (#300). The
    /// resolver may find that it does.
    SenderUnknown,
}

/// A syntactically HTTP-looking call site.
///
/// **This is an observation, not a claim.** It asserts only that the file
/// contains a call shaped like an HTTP request. It does not assert that a
/// backend route exists, and it must never become an `HttpCall` graph edge on
/// its own — the resolver (M04) matches observations against extracted backend
/// routes and only then produces an evidenced edge.
///
/// Recognition is a documented syntactic heuristic (see the extractor); the
/// downstream cost of a false observation is bounded because matching happens
/// later against real routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpCallObservation {
    /// Optional constraints from the syntax surrounding this request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_context: Option<RequestContext>,
    /// The callee as written, e.g. `fetch` or `axios.get`.
    pub callee: String,
    /// Method suggested by the callee name or a literal `method:` property.
    /// `None` means unknown — it is not defaulted to GET (RULE 009).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method_hint: Option<HttpMethodHint>,
    /// The first argument, as observed.
    pub url: UrlObservation,
    /// The function the call sits inside, when it sits inside one.
    ///
    /// A generated API client wraps every request in a function, and that
    /// function is what a component imports and calls. Recording it is what
    /// lets the graph keep the client wrapper on the path rather than
    /// attaching a component straight to a backend handler.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    /// What the graph calls [`enclosing`](Self::enclosing), its
    /// [`Symbol::qualified`] (#301). Not serialised, like
    /// [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub caller: Option<String>,
    /// Where the call is.
    pub span: Span,
}

/// The declaration syntax a [`RouteObservation`] was matched from.
///
/// # Why this names a syntax rather than a framework
///
/// It originally named frameworks (`FastApi`, `Flask`, `Django`). Running the
/// extractor over Flask's own repository disproved that: Flask 2.x supports
/// `@app.get("/x")` shortcuts whose syntax is *identical* to `FastAPI`'s, and
/// twenty Flask routes were consequently labelled `FastAPI` — one of them
/// `@app.get("/result/<id>")`, carrying Flask's `<id>` dialect under a
/// `FastAPI` label. A label that wrong is worse than none, and M03 would have
/// inherited the error.
///
/// So this records what was actually seen. Determining the framework needs
/// evidence this crate does not have (resolved imports, installed packages),
/// and **M03 should canonicalise paths from the path syntax itself** —
/// `{id}`, `<int:id>` and `:id` are distinguishable without knowing the
/// framework, and reading them directly is more robust than trusting a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum RouteDeclarationStyle {
    /// A decorator named for an HTTP verb: `@app.get("/x")`, `@router.post(...)`.
    ///
    /// Used by `FastAPI` and by Flask 2.x's shortcuts; the syntax alone does
    /// not distinguish them.
    VerbDecorator,
    /// A decorator carrying the method separately: `@app.route("/x", methods=[…])`.
    ///
    /// Flask's classic form, and the form Flask extensions reuse.
    RouteDecorator,
    /// A URL-configuration entry: `path("orders/", view)` / `re_path(...)`.
    ///
    /// Django's form.
    UrlConfEntry,
    /// A call that names the handler: Flask's `app.add_url_rule("/x",
    /// view_func=f)` and `FastAPI`'s `router.add_api_route("/x", f)` (#323).
    Registration,
}

/// A module alias declared by a build configuration.
///
/// `vite.config.ts` writes `resolve: { alias: { openapi: "/openapi-gen" } }`,
/// and a frontend then imports `"openapi/queries"`. Without the alias that
/// specifier is indistinguishable from a package name, so the import cannot be
/// followed and a component cannot be linked to the client it calls.
///
/// An observation of what the configuration says. Whether it resolves to a
/// file is the resolver's question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleAlias {
    /// The specifier prefix being aliased, e.g. `openapi`.
    pub alias: String,
    /// What it stands for, exactly as written, e.g. `/openapi-gen`.
    pub target: String,
    /// Where the declaration is.
    pub span: Span,
}

/// A router object created in source: `APIRouter(prefix="/pools")`, or a Flask
/// blueprint, `Blueprint("pools", __name__, url_prefix="/pools")`. An
/// application, `FastAPI()` or `Flask(__name__)`, is recorded as one too.
///
/// An observation, not a mounted router. Whether it is ever included
/// anywhere, and under what path, is a separate fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterDeclaration {
    /// The variable the router was bound to; `self.router` for one a method
    /// stores on its instance. The function it is local to, if any, is the
    /// innermost one around [`span`](Self::span).
    pub name: String,
    /// The `prefix=` argument, a blueprint's `url_prefix`, when it is a string
    /// literal. For a flask-restx namespace it is the `path`, or `/` and the
    /// name, which is what the library makes of one without a path.
    ///
    /// `None` covers both "no prefix" and "a prefix this analysis cannot
    /// read"; [`RouterDeclaration::prefix_is_literal`] separates them, because
    /// a dynamic prefix must refuse rather than compose as empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Whether a `prefix=` argument was present but not a literal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefix_unresolved: bool,
    /// That argument, when it is not a literal; `None` when it may be in
    /// `**options`. Not serialised, like [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub prefix_expression: Option<Box<TextExpression>>,
    /// The constructor as written — `APIRouter`, `AirflowRouter`. A blueprint's
    /// or a Flask application's is named as its module declares it, whatever
    /// it is imported as. For a flask-restx object it is the class as written,
    /// `rx.Api`, or `namespace` for what `api.namespace(...)` makes.
    pub constructor: String,
    /// Every name and attribute chain in the constructor's arguments. One may
    /// be a router this one wraps: `VersionedRouter(items.router)`.
    #[serde(skip)]
    pub arguments: Vec<String>,
    /// Whether this may be a flask-restx or flask-restplus `Api` or `Namespace`
    /// (#326). Its class is only known by name here: whose it is, the resolver
    /// decides.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flask_restx: bool,
    /// What a flask-restx object is made on, as written: the `app` of
    /// `Api(app)`, the `api` of `api.namespace("users")`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_on: Option<String>,
    /// Where the declaration is.
    pub span: Span,
}

impl RouterDeclaration {
    /// Whether the prefix is known exactly.
    #[must_use]
    pub fn prefix_is_literal(&self) -> bool {
        !self.prefix_unresolved
    }

    /// Whether this is an application, which has no prefix and is mounted in
    /// nothing.
    #[must_use]
    pub fn is_application(&self) -> bool {
        matches!(self.constructor.as_str(), "FastAPI" | "Flask" | "Quart")
    }

    /// Whether this is a Flask blueprint (issue #285), or one of a library
    /// that follows Flask's rules for them.
    #[must_use]
    pub fn is_blueprint(&self) -> bool {
        self.constructor.ends_with("Blueprint")
    }

    /// Whether this is a django-ninja API, which a Django URL conf mounts with
    /// `path("api/", api.urls)` (issue #262).
    #[must_use]
    pub fn is_ninja_api(&self) -> bool {
        self.constructor.ends_with("NinjaAPI") || self.constructor == "NinjaExtraAPI"
    }
}

/// A Django URL conf mounting other URL patterns under a prefix.
///
/// `path("api/", include("app.urls"))` is not a route: `include` is not a
/// view, and nothing is served at `api/` unless the included module declares
/// it. Recording it as a route made every frontend call to `/api/...` match
/// the mount instead of the view behind it. Spreading another module's
/// patterns into a list — `urlpatterns = [*analytic_urls]` — mounts them too,
/// with an empty prefix.
///
/// An observation, like a route: which module or list the target names is
/// the resolver's question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlConfInclusion {
    /// The pattern the target is mounted under, when it is a plain string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Whether a pattern was present but cannot be composed: not a string
    /// literal, or a `re_path` regex, which this analysis does not interpret.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefix_unresolved: bool,
    /// What is mounted.
    pub target: IncludedUrlConf,
    /// The whole mount: the `path(...)` call, or the `*name` element.
    pub span: Span,
}

/// What a [`UrlConfInclusion`] mounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IncludedUrlConf {
    /// `include("app.urls")` or `include(("app.urls", "app"))`: a module named
    /// by its dotted path.
    Module {
        /// The dotted path as written.
        specifier: String,
    },
    /// `include(app_urls)`, `*analytic_urls`: a name, which may be an
    /// imported module, an imported list or a list declared in this file.
    Name {
        /// The name as written; dotted when it is an attribute.
        name: String,
    },
    /// `include([path(...), ...])`: the patterns are written in place.
    Inline {
        /// The list, so the entries inside it can be found by position.
        span: Span,
    },
    /// Anything else, kept as source text and not resolved.
    Other {
        /// The argument's source text.
        source: String,
    },
}

/// One router being mounted inside another: `parent.include_router(child)`,
/// `parent.register_blueprint(child)`, `parent.add_router("/x", child)`,
/// `parent.mount("/x", child)` or `parent.add_namespace(child)`.
// Which of these it is, and whether its prefix was read: not a state.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterInclusion {
    /// The binding and field in a simple prefix reference like settings.BASE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_attribute: Option<(String, String)>,
    /// The router being mounted into.
    pub parent: String,
    /// The router being mounted, as written when it is a name or an
    /// attribute. A call is reduced to its callee (`get_router()`), and any
    /// other expression to `(expression)`.
    pub child: String,
    /// The same argument, as far as it can be followed.
    #[serde(skip)]
    pub child_value: RouterValue,
    /// A `prefix=` stated at the inclusion site, when it is a literal; the
    /// `url_prefix=` of a blueprint's registration, the `path=` of an
    /// `add_namespace`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Whether a `prefix=` was present at the inclusion site but not literal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefix_unresolved: bool,
    /// That prefix, when it is not a literal; `None` when it may be in
    /// `**options`. Not serialised, like [`FileAnalysis::chained_calls`].
    #[serde(skip)]
    pub prefix_expression: Option<Box<TextExpression>>,
    /// Whether this is `register_blueprint`. Its `url_prefix` replaces the
    /// blueprint's own; an `include_router`'s goes before the router's (#285).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub registers_blueprint: bool,
    /// Whether this is django-ninja's `add_router("/x", child)` (#262). Any
    /// object may have a method of that name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adds_ninja_router: bool,
    /// Whether this is `parent.mount("/x", child)` (#343). It says something
    /// only of a child that is an application: what else is mounted, a folder of
    /// static files say, is no router.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mounts_application: bool,
    /// Whether this is flask-restx's `add_namespace(child, path="/x")` (#326).
    /// The path replaces the namespace's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adds_namespace: bool,
    /// Where the inclusion is.
    pub span: Span,
}

/// The names in an expression, last first.
///
/// Read as a slice. An expression inside another shares the outer one's list:
/// nested calls that each held a copy of every name below them took memory
/// with the square of the depth, over a gigabyte for an 18 KB file.
#[derive(Clone, Default)]
pub struct RouterNames {
    list: std::sync::Arc<[String]>,
    range: std::ops::Range<usize>,
}

impl RouterNames {
    /// The names of `list` in `range`, which must be within it.
    pub(crate) fn new(list: std::sync::Arc<[String]>, range: std::ops::Range<usize>) -> Self {
        debug_assert!(range.start <= range.end && range.end <= list.len());
        Self { list, range }
    }

    /// Whether both are parts of one list, held once.
    #[must_use]
    pub fn shares_with(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.list, &other.list)
    }
}

impl From<Vec<String>> for RouterNames {
    fn from(names: Vec<String>) -> Self {
        let range = 0..names.len();
        Self::new(names.into(), range)
    }
}

impl std::ops::Deref for RouterNames {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.list[self.range.clone()]
    }
}

impl std::fmt::Debug for RouterNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for RouterNames {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for RouterNames {}

/// An expression that may produce a router, as far as its syntax says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterValue {
    /// A name or an unbroken attribute chain: `router`, `items.router`.
    Name(String),
    /// A call of one: `get_router()`, `items.build(deps)`.
    Call {
        /// The callee, dotted.
        callee: String,
        /// Every name and attribute chain in the arguments, which the result
        /// may be or hold (`versioned(items.router)`).
        arguments: RouterNames,
    },
    /// An attribute of a call's result: `ItemController().router`.
    CallAttribute {
        /// The callee, dotted.
        callee: String,
        /// The names in the call's arguments, as for [`Call`](Self::Call).
        arguments: RouterNames,
        /// The attribute.
        attribute: String,
    },
    /// The dotted path of a module's attribute, in a string:
    /// `"events.api.router"`.
    ImportPath(String),
    /// Anything else, with every name and attribute chain in it: a list, a
    /// subscript, a conditional, a literal.
    Expression(RouterNames),
}

impl RouterValue {
    /// The value as it is written, shortened: a call to its callee,
    /// `get_router()`, and what is neither a name nor a call to `(expression)`.
    #[must_use]
    pub fn written(&self) -> String {
        match self {
            Self::Name(name) | Self::ImportPath(name) => name.clone(),
            Self::Call { callee, .. } => format!("{callee}()"),
            Self::CallAttribute {
                callee, attribute, ..
            } => format!("{callee}().{attribute}"),
            Self::Expression(_) => "(expression)".to_owned(),
        }
    }
}

impl Default for RouterValue {
    fn default() -> Self {
        Self::Expression(RouterNames::default())
    }
}

/// What decides which router a name refers to, beyond the declarations and
/// inclusions themselves (#250, #251).
///
/// Module-level assignments are kept for every file, because another may
/// import what they bind; the rest for files that declare, include, return or
/// decorate with a router.
/// The function each fact belongs to is the innermost one around its span.
///
/// The last three say what a function's parameter is given: a function may add
/// routes to a router it is handed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouterFacts {
    /// Names bound in functions, and names assigned at module scope.
    pub bindings: Vec<RouterBinding>,
    /// What functions return, one entry per `return` with a value.
    pub returns: Vec<RouterReturn>,
    /// Parameters that take one argument, in the files the rest is kept for.
    pub parameters: Vec<RouterParameter>,
    /// What calls pass. All of them in the files the rest is kept for; in
    /// others, those passing something named as a router or an application, or
    /// passing one imported name to another, and those of an `init_app`. A file
    /// with one of these has the rest kept too.
    pub passed: Vec<RouterArguments>,
    /// Functions named other than to call them, `HOOKS = [register]`: names
    /// this file imports, and in the files the rest is kept for any name or
    /// attribute chain. A name that starts with a capital is left out.
    pub referenced: Vec<RouterReference>,
    /// What [`RouterDeclaration::flask_restx`] marks, in a file that does not
    /// import the library: `api = HttpsApi(app)`, where the class is another
    /// file's. Kept apart from the routers because any `SomeAPI()` is among
    /// them, and most are no such thing. One that `return Api(app)` hands out
    /// is here too, named `return`.
    pub restx: Vec<RouterDeclaration>,
}

/// A parameter; see [`RouterFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterParameter {
    /// The identifier that names it.
    pub span: Span,
    /// Its place among the parameters a positional argument reaches, `self`
    /// included. `None` when only a keyword does.
    pub position: Option<usize>,
}

/// The arguments of one call; see [`RouterFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterArguments {
    /// The call.
    pub call: Span,
    /// Positional arguments, in order.
    pub positional: Vec<RouterValue>,
    /// Keyword arguments by name.
    pub keywords: Vec<(String, RouterValue)>,
    /// Whether `*args` or `**options` may pass more.
    pub unpacked: bool,
}

/// A name used as a value; see [`RouterFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterReference {
    /// The name or attribute chain, dotted.
    pub name: String,
    /// Where it is used.
    pub span: Span,
}

/// One binding of a name; see [`RouterFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterBinding {
    /// The name bound.
    pub name: String,
    /// The identifier that binds it.
    pub span: Span,
    /// What binds it.
    pub source: RouterBindingSource,
}

/// What a [`RouterBinding`] binds its name to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterBindingSource {
    /// `child = users`.
    Assigned(RouterValue),
    /// A parameter whose annotation names a router class.
    RouterParameter,
    /// `global app`: the function's `app` is the module's.
    Global,
    /// Any other parameter, a loop variable, a `with` or tuple target.
    Unread,
}

/// One `return` statement; see [`RouterFacts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterReturn {
    /// What is returned.
    pub value: RouterValue,
    /// The statement.
    pub span: Span,
}

/// A route declaration found in source.
///
/// # This is an observation, not an endpoint
///
/// It asserts only that a file contains syntax declaring a route with this
/// shape. It does **not** assert that the route is reachable, that the
/// framework is actually mounted, that the handler is the one that runs, or
/// that any client calls it. It is never an edge.
///
/// Matching a route against an [`HttpCallObservation`] is the resolver's job
/// (M04), and canonicalising the path across dialects is M03's. Neither
/// happens here: the path is preserved exactly as written, unnormalised.
///
/// The path is preserved exactly as written, in whatever dialect the source
/// used. The path reuses [`UrlObservation`] deliberately — a declared route path and
/// a called URL are the same kind of thing observed from opposite ends, and
/// giving M03 one shape to canonicalise from both sides is the point of a
/// language-neutral model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteObservation {
    /// The declaration syntax that was matched.
    pub style: RouteDeclarationStyle,
    /// HTTP methods the declaration states, in source order.
    ///
    /// **Empty means the source did not say.** It is never defaulted to `GET`:
    /// Flask's `@app.route("/x")` implies GET only through framework
    /// semantics, which is inference, not observation (RULE 009). A Flask
    /// `methods=["GET", "POST"]` list yields both entries, which is why this
    /// is a list rather than an `Option`. A flask-restx `Resource` states them
    /// by the functions its class defines, `def get`, `def post` (#326).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<HttpMethodHint>,
    /// The declared path, exactly as written — `{id}`, `<int:id>` and regex
    /// syntax are all preserved verbatim for M03 to canonicalise.
    pub path: UrlObservation,
    /// The object the decorator was bound to — `app`, `router`, `pools_router`.
    ///
    /// Recorded because a route's served path is not the path its decorator
    /// states: the router it is registered on may carry a prefix, and that
    /// router may itself be included in another. Composing them needs to know
    /// which router this is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiver: Option<String>,
    /// The handler symbol, when it is syntactically available.
    ///
    /// The decorated function for FastAPI/Flask, by its
    /// [`qualified`](Symbol::qualified) name: the plain one for a function of
    /// the module, `create_app.index` for one in a factory (#301). The
    /// referenced callable for Django, as written. `None` when the source does not name one statically — never
    /// guessed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// Where the declaration is.
    pub span: Span,
}
