//! What an analysis can say about something it does not show.
//!
//! The graph holds the symbols that take part in a proved relationship. A
//! name that is missing from it, or a list of calls none of which found a
//! route, has a reason the analysis often knows, and a user who is not told it
//! takes the gap for a finding. The clients that say so, the CLI and the MCP
//! server, take the words from here, so neither says more than the other.

use std::collections::HashSet;

use cartograph_core::NodeKind;
use cartograph_graph::names::{may_mean, may_mean_declaration};
use cartograph_graph::trace;
use cartograph_parser::model::{Callee, FileAnalysis, Import, SourceLanguage, SymbolKind};

use crate::exclude_tests::is_test;
use crate::pipeline::Analysis;
use crate::unread::name_some;

/// Said when client calls were found and no backend route was (#304): every
/// call is then a `no-match`, which reads as "this route does not exist" when
/// the back end was never seen.
pub const NO_BACKEND_ROUTES: &str = "No backend routes were found. Cartograph reads FastAPI, \
     Flask and Django routes, but not Django REST Framework routers. If the back end is in \
     another folder, run it on the folder that holds both.";

/// Where the source gives views to a router of Django REST Framework, whose
/// routes are not read (#320).
#[derive(Debug, Clone, Default)]
pub struct UnreadRouters(Vec<String>);

impl UnreadRouters {
    /// `router.register(…)` on a router of the framework: one the file makes,
    /// or imports from a file that makes routers. Those in test files are left
    /// out with `without_tests`.
    pub(crate) fn of(analyses: &[FileAnalysis], without_tests: bool) -> Self {
        let python: Vec<&FileAnalysis> = analyses
            .iter()
            .filter(|file| file.language == SourceLanguage::Python)
            .collect();
        let makers = files_with_routers(&python);
        if makers.is_empty() {
            return Self::default();
        }
        let mut places = Vec::new();
        for (index, file) in python.iter().enumerate() {
            if without_tests && is_test(&file.path) {
                continue;
            }
            let declares = |file: &FileAnalysis, name: &str| {
                let mut symbols = file.symbols.iter();
                symbols.any(|s| s.kind == SymbolKind::Variable && s.name == name)
            };
            let is_router = |name: &str| {
                // A local of a function is no symbol; its name has to say it.
                let own = makers.contains(&index)
                    && (declares(file, name) || name.to_lowercase().contains("router"))
                    && !file.imports.iter().any(|import| binds(import, name));
                own || file.imports.iter().any(|import| {
                    let mut named = import.named.iter();
                    let named = named.find(|n| n.local.as_ref().unwrap_or(&n.imported) == name);
                    named.is_some_and(|named| {
                        makers.iter().any(|maker| {
                            is_module(&python[*maker].path, &import.specifier)
                                && declares(python[*maker], &named.imported)
                        })
                    })
                })
            };
            for call in &file.calls {
                if let Callee::Member { object, property } = &call.callee
                    && let [name] = object.as_slice()
                    && property == "register"
                    && is_router(name)
                {
                    places.push(format!("{}:{}", file.path, call.span.start_line));
                }
            }
            // `DefaultRouter().register(…)`.
            for call in file
                .chained_calls
                .iter()
                .filter(|c| c.property == "register")
            {
                let mut made = file.calls.iter();
                let made = made.find(|made| made.span == call.receiver);
                let made_a_router = made.is_some_and(|made| match &made.callee {
                    Callee::Identifier { name } | Callee::Member { property: name, .. } => {
                        name.ends_with("Router")
                    }
                });
                if makers.contains(&index) && made_a_router {
                    places.push(format!("{}:{}", file.path, call.span.start_line));
                }
            }
        }
        Self(places)
    }

    /// How many registrations there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What was not read, and what that means for a request; `None` when there
    /// is nothing to say.
    #[must_use]
    pub fn describe(&self) -> Option<String> {
        let (count, one) = (self.len(), self.len() == 1);
        (count > 0).then(|| {
            format!(
                "{count} view set{} registered on a Django REST Framework router ({}). The routes \
                 {} not read, so a request to one of them is shown as `no matching route`, and \
                 nothing is shown to depend on {}",
                if one { "" } else { "s" },
                name_some(&self.0, str::to_owned),
                if one { "it gives are" } else { "they give are" },
                if one { "it" } else { "them" },
            )
        })
    }
}

/// The files, by index, that import the framework's router classes, or a class
/// of the project named as a router from one that does.
fn files_with_routers(python: &[&FileAnalysis]) -> HashSet<usize> {
    let imports_theirs = |file: &FileAnalysis| {
        file.imports.iter().any(|import| {
            let module = import.specifier.as_str();
            let mut named = import.named.iter();
            module == "rest_framework.routers"
                || module.starts_with("rest_framework_nested")
                || (module == "rest_framework" && named.any(|n| n.imported == "routers"))
        })
    };
    let mut makers: HashSet<usize> = (0..python.len())
        .filter(|index| imports_theirs(python[*index]))
        .collect();
    // A router class of the project's own, however many modules away.
    loop {
        let more: Vec<usize> = (0..python.len())
            .filter(|index| !makers.contains(index))
            .filter(|index| {
                python[*index].imports.iter().any(|import| {
                    let mut named = import.named.iter();
                    named.any(|n| n.imported.ends_with("Router"))
                        && makers
                            .iter()
                            .any(|maker| is_module(&python[*maker].path, &import.specifier))
                })
            })
            .collect();
        if more.is_empty() {
            return makers;
        }
        makers.extend(more);
    }
}

/// Whether the file at `path` may be the module `specifier` names, by its last
/// name.
fn is_module(path: &str, specifier: &str) -> bool {
    let module = path.strip_suffix(".py").unwrap_or(path);
    let module = module.strip_suffix("/__init__").unwrap_or(module);
    let last = specifier.rsplit('.').next().unwrap_or_default();
    !last.is_empty() && module.rsplit('/').next() == Some(last)
}

/// Whether an import gives a file the name.
fn binds(import: &Import, name: &str) -> bool {
    let mut named = import.named.iter();
    named.any(|n| n.local.as_ref().unwrap_or(&n.imported) == name)
        || import.namespace_name.as_deref() == Some(name)
        || (import.named.is_empty() && import.specifier.split('.').next() == Some(name))
}

/// The names the source declares, with where: what tells a symbol the graph
/// left out from one that does not exist.
#[derive(Debug, Clone, Default)]
pub struct Declarations(Vec<Declaration>, Vec<Box<str>>);

#[derive(Debug, Clone)]
struct Declaration {
    /// The full name, which its node has (#301).
    name: Box<str>,
    /// Index into [`Analysis::files`].
    file: usize,
    line: u32,
    is_class: bool,
}

impl Declarations {
    /// Every declared name in `analyses`, which are in the order of
    /// [`Analysis::files`].
    pub(crate) fn of(analyses: &[FileAnalysis]) -> Self {
        Self(
            analyses
                .iter()
                .enumerate()
                .flat_map(|(file, analysis)| {
                    analysis.symbols.iter().map(move |symbol| Declaration {
                        name: symbol.qualified.as_str().into(),
                        file,
                        line: symbol.span.start_line,
                        is_class: symbol.kind == SymbolKind::Class,
                    })
                })
                .collect(),
            analyses.iter().map(|a| a.path.as_str().into()).collect(),
        )
    }

    /// Whether `file` declares what has the full name `name`.
    pub(crate) fn has(&self, name: &str, file: &str) -> bool {
        self.in_file(name, file).next().is_some()
    }

    fn in_file<'d>(
        &'d self,
        name: &'d str,
        file: &'d str,
    ) -> impl Iterator<Item = &'d Declaration> + 'd {
        let named = self.0.iter().filter(move |d| &*d.name == name);
        named.filter(move |d| self.1.get(d.file).is_some_and(|path| &**path == file))
    }
}

impl Analysis {
    /// Whether [`NO_BACKEND_ROUTES`] is to be said: a client call was found and
    /// no route was.
    #[must_use]
    pub fn no_backend_routes(&self) -> bool {
        self.totals.http_observations > 0 && self.totals.routes == 0
    }

    /// Why the symbol `query` names is not in the graph, when the source has
    /// it: a model whose name two classes share, a class that may be a model,
    /// or a declaration no proved relationship touches; or the table of a model
    /// that was refused. `None` when nothing read declares it.
    ///
    /// `query` is read as [`trace::resolve_symbol`] reads it, and a file
    /// qualifier narrows the answer as it narrows the lookup. Meant for a
    /// query that lookup did not find.
    #[must_use]
    pub fn why_absent(&self, query: &str) -> Option<String> {
        let (qualifier, name) = trace::split_query(query);
        let kind = qualifier.and_then(cartograph_core::identity::kind_from_token);
        let file_hint = qualifier.filter(|_| kind.is_none());
        // `function:Category` does not ask about a model of that name.
        let of_a_class = kind.is_none_or(|kind| matches!(kind, NodeKind::Class | NodeKind::Table));
        let not_a_class = kind.is_some_and(|kind| kind != NodeKind::Class);
        let named_in = |file: &str| file_hint.is_none_or(|hint| trace::path_matches(file, hint));

        // The rivals are listed whole, whichever of them was named: the
        // others are the reason.
        let rivals: Vec<_> = self.orm.rivals.iter().filter(|m| m.name == name).collect();
        if of_a_class && rivals.iter().any(|model| named_in(&model.file)) {
            let places: Vec<String> = rivals
                .iter()
                .map(|model| format!("{}:{}", model.file, model.span.start_line))
                .collect();
            return Some(format!(
                "`{name}` was refused: {} model classes have this name, so none of them is in \
                 the graph ({})",
                rivals.len(),
                name_some(&places, str::to_owned)
            ));
        }
        if let Some(model) = self
            .orm
            .unresolved_candidates
            .iter()
            .find(|model| of_a_class && model.name == name && named_in(&model.file))
        {
            return Some(format!(
                "`{name}` at {}:{} may be a model, but was refused: {}",
                model.file,
                model.span.start_line,
                model.table.explain()
            ));
        }

        // Nothing else of the name is an answer to `table:users`. To `users` it
        // is half of one: a handler is often named after what it lists.
        let may_be_a_table = kind.is_none_or(|kind| kind == NodeKind::Table);
        let table = (may_be_a_table && file_hint.is_none())
            .then(|| self.why_no_table(name))
            .flatten();
        if kind == Some(NodeKind::Table) && table.is_some() {
            return table;
        }

        // A `kind:name` query, or a wrong file, can miss a symbol that is in
        // the graph all the same. That one is a near miss, not an absence.
        let in_graph: HashSet<(&str, &str)> = self
            .graph
            .nodes()
            .filter(|node| may_mean(name, node))
            .filter_map(|node| Some((node.name(), node.location()?.file())))
            .collect();
        let places: Vec<String> = self
            .declarations
            .0
            .iter()
            .filter(|declaration| may_mean_declaration(name, &declaration.name))
            .filter(|declaration| !(not_a_class && declaration.is_class))
            .filter_map(|declaration| Some((self.files.get(declaration.file)?, declaration)))
            .filter(|(file, declaration)| {
                named_in(file) && !in_graph.contains(&(&*declaration.name, file.as_str()))
            })
            .map(|(file, declaration)| format!("{file}:{}", declaration.line))
            .collect();
        if places.is_empty() {
            return table;
        }
        // Its callers may be known and refused (#317).
        let refused: Vec<String> = self
            .refused_where(|endpoint| {
                let is_meant = if endpoint.kind == NodeKind::Route {
                    endpoint.name == name
                } else {
                    may_mean_declaration(name, &endpoint.name)
                };
                is_meant && named_in(&endpoint.file)
            })
            .iter()
            .map(|refused| format!("{}:{}", refused.file, refused.line))
            .collect();
        let refused = match refused.len() {
            0 => String::new(),
            1 => format!("; a refused request may reach it ({})", refused[0]),
            count => format!(
                "; {count} refused requests may reach it ({})",
                name_some(&refused, str::to_owned)
            ),
        };
        Some(format!(
            "`{name}` is declared in the source ({}), but no relationship in this analysis \
             touches it{refused}{}",
            name_some(&places, str::to_owned),
            table.map_or_else(String::new, |why| format!(". {why}"))
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::pipeline::{self, Analysis, Options};

    /// A throwaway tree, removed when the test finishes.
    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str, files: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir()
                .join(format!("cartograph-absence-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for (path, text) in files {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().expect("a parent")).expect("create");
                std::fs::write(path, text).expect("write");
            }
            Self(root)
        }

        fn analyse(&self) -> Analysis {
            pipeline::run(&self.0, Options { quiet: true }).expect("the tree analyses")
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MODEL: &str = "from django.db import models\n\nclass Category(models.Model):\n    pass\n";

    #[test]
    fn a_name_two_models_share_was_refused_and_both_are_named() {
        let tree = Tree::new(
            "rivals",
            &[("blog/models.py", MODEL), ("shop/models.py", MODEL)],
        );
        let analysis = tree.analyse();
        let expected = "`Category` was refused: 2 model classes have this name, so none of them \
                        is in the graph (blog/models.py:3, shop/models.py:3)";
        for query in ["Category", "shop/models.py:Category", "class:Category"] {
            assert_eq!(analysis.why_absent(query).as_deref(), Some(expected));
        }
        assert_eq!(analysis.why_absent("other.py:Category"), None);
    }

    /// A kind asks about one of the things a name stands for, so the reason
    /// another is missing is not an answer.
    #[test]
    fn a_function_is_not_explained_by_a_refused_model_of_its_name() {
        let tree = Tree::new(
            "kinds",
            &[
                ("blog/models.py", MODEL),
                ("shop/models.py", MODEL),
                (
                    "web/Category.ts",
                    "export const Category = () => fetch('/api/c');\n",
                ),
            ],
        );
        let analysis = tree.analyse();
        let why = analysis.why_absent("function:Category").expect("a reason");
        assert!(
            why.contains("is declared in the source (web/Category.ts:1)"),
            "{why}"
        );
        for query in ["Category", "class:Category", "table:Category"] {
            let why = analysis.why_absent(query).expect("a reason");
            assert!(why.contains("was refused: 2 model classes"), "{why}");
        }
    }

    #[test]
    fn a_class_whose_base_was_not_read_may_be_a_model() {
        let tree = Tree::new(
            "candidate",
            &[(
                "app/models.py",
                "from company.db import Base\n\nclass Invoice(Base):\n    __tablename__ = 'invoices'\n",
            )],
        );
        let why = tree.analyse().why_absent("Invoice").expect("a reason");
        assert!(
            why.contains("`Invoice` at app/models.py:3 may be a model"),
            "{why}"
        );
    }

    #[test]
    fn a_declared_name_without_a_relationship_is_told_from_an_unknown_one() {
        let tree = Tree::new(
            "declared",
            &[(
                "web.ts",
                "\nexport const listOrders = () => fetch('/api/orders');\n",
            )],
        );
        let analysis = tree.analyse();
        assert_eq!(
            analysis.why_absent("listOrders").as_deref(),
            Some(
                "`listOrders` is declared in the source (web.ts:2), but no relationship in this \
                 analysis touches it"
            )
        );
        assert_eq!(analysis.why_absent("listOrder"), None);
    }

    /// Issue #301: a method is asked about by its own name or by its full one.
    #[test]
    fn a_method_without_a_relationship_is_found_by_either_name() {
        let source = "\
class Repo:
    def save(self): ...
class Log:
    def save(self): ...
def load(): ...
";
        let analysis = Tree::new("methods", &[("repo.py", source)]).analyse();
        for (query, places) in [
            ("save", Some("repo.py:2, repo.py:4")),
            ("Repo.save", Some("repo.py:2")),
            ("repo.py:Log.save", Some("repo.py:4")),
            ("function:Log.save", Some("repo.py:4")),
            ("load", Some("repo.py:5")),
            ("Repo.load", None),
            ("Other.save", None),
        ] {
            let why = analysis.why_absent(query);
            let said = places.map(|places| format!("is declared in the source ({places})"));
            match said {
                Some(said) => assert!(
                    why.as_ref().is_some_and(|why| why.contains(&said)),
                    "{query}: {why:?}"
                ),
                None => assert_eq!(why, None, "{query}"),
            }
        }
    }

    #[test]
    fn a_symbol_that_is_in_the_graph_is_never_called_absent() {
        let model = MODEL.replace("pass", "class Meta:\n        db_table = 'categories'");
        let tree = Tree::new("present", &[("shop/models.py", &model)]);
        let analysis = tree.analyse();
        // The class and its table are nodes; only the qualifier is wrong.
        assert_eq!(analysis.why_absent("function:Category"), None);
        assert_eq!(analysis.why_absent("Category"), None);
    }

    #[test]
    fn no_backend_routes_is_said_only_when_a_client_call_was_found() {
        let client = "export const f = () => fetch('/api/orders');\n";
        let server = "from flask import Flask\napp = Flask(__name__)\n\n@app.get('/x')\ndef x():\n    return []\n";
        for (tag, files, said) in [
            ("client", vec![("web.ts", client)], true),
            ("neither", vec![("web.ts", "export const a = 1;\n")], false),
            ("both", vec![("web.ts", client), ("app.py", server)], false),
        ] {
            let analysis = Tree::new(tag, &files).analyse();
            assert_eq!(analysis.no_backend_routes(), said, "{tag}");
        }
    }
}
