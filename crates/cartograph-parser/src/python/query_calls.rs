//! The calls that are given an ORM model rather than made on one (#308, #309).
//!
//! `select(Order)`, `session.get(Order, 1)` and `get_object_or_404(Order, pk=1)`
//! read a table through an argument. This keeps which names such a call is
//! given; whether the call is an ORM's and a name is a model is for the
//! resolver to decide.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::{Walker, dotted_name, unwrap_python_value};
use crate::model::{NameBinding, QueryCall, QueryFacts, Span};
use crate::syntax::{parent_of, span_of};

/// The functions and methods that are given a model.
const GIVEN_A_MODEL: [&str; 23] = [
    // SQLAlchemy's constructs.
    "select",
    "insert",
    "update",
    "delete",
    "exists",
    "distinct",
    "aliased",
    // A session's methods.
    "query",
    "get",
    "get_one",
    "get_or_404",
    "bulk_insert_mappings",
    "bulk_update_mappings",
    // A query's own.
    "join",
    "outerjoin",
    "select_from",
    "with_entities",
    "add_columns",
    "add_entity",
    // Django's shortcuts.
    "get_object_or_404",
    "get_list_or_404",
    "aget_object_or_404",
    "aget_list_or_404",
];

/// The longest chain read: `a.b().c().d`. A longer one is not a query anyone
/// writes, and reading each link of it again from the start costs its square.
const LONGEST_CHAIN: usize = 64;

/// Whether a module's name may be a session's, going by its letters.
fn may_be_a_session(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("sess") || name.contains("db")
}

impl<'a> Walker<'a, '_> {
    /// Keeps the calls that may be given a model, before
    /// [`Self::keep_router_facts`] takes the calls, and what else the resolver
    /// needs to judge them.
    pub(super) fn keep_query_calls(&mut self) {
        // `from sqlalchemy import select as sa_select`.
        let aliases: HashMap<&str, &str> = self
            .analysis
            .imports
            .iter()
            .flat_map(|import| &import.named)
            .filter(|named| GIVEN_A_MODEL.contains(&named.imported.as_str()))
            .filter_map(|named| Some((named.local.as_deref()?, named.imported.as_str())))
            .collect();
        let mut calls: Vec<QueryCall> = self
            .calls
            .iter()
            .filter_map(|call| self.query_call(*call, &aliases))
            .collect();
        calls.sort_by_key(|call| (call.span.start_line, call.span.start_column));
        let roots: HashSet<&str> = calls
            .iter()
            .flat_map(|call| call.given.iter().chain([&call.callee]))
            .filter_map(|path| path.first().map(String::as_str))
            .collect();
        let module_held: Vec<(String, Vec<String>)> = self
            .module_held
            .iter()
            .map(|(name, value)| (self.slice(*name), value))
            .filter(|(name, _)| roots.contains(name) || may_be_a_session(name))
            .map(|(name, value)| (name.to_owned(), self.words(*value)))
            .collect();
        if calls.is_empty() {
            self.analysis.query_facts.module_held = module_held;
            return;
        }
        let bindings: Vec<NameBinding> = self
            .analysis
            .name_bindings
            .iter()
            .filter(|binding| roots.contains(binding.name.as_str()))
            .cloned()
            .collect();
        let bound: HashSet<Span> = bindings.iter().map(|binding| binding.span).collect();
        let assigned = self
            .assigned
            .iter()
            .filter(|(span, _)| bound.contains(span))
            .map(|(span, value)| (*span, self.words(*value)));
        let held = self
            .held
            .iter()
            .filter(|(span, _)| bound.contains(span))
            .map(|(span, value)| (*span, self.words(*value)));
        // What an annotation says goes before what the value does.
        let held = held.chain(assigned).collect();
        self.analysis.query_facts = QueryFacts {
            calls,
            bindings,
            held,
            module_held,
            annotated: std::mem::take(&mut self.analysis.query_facts.annotated),
        };
    }

    fn query_call(
        &self,
        [call, callee, arguments]: [Node<'a>; 3],
        aliases: &HashMap<&str, &str>,
    ) -> Option<QueryCall> {
        let last = match callee.kind() {
            "identifier" => {
                let written = self.slice(callee);
                aliases.get(written).copied().unwrap_or(written)
            }
            "attribute" => self.slice(callee.child_by_field_name("attribute")?),
            _ => return None,
        };
        let on_func = callee.kind() == "attribute"
            && callee.child_by_field_name("object").is_some_and(|object| {
                let named = object.child_by_field_name("attribute").unwrap_or(object);
                self.slice(named) == "func"
            });
        if arguments.kind() != "argument_list" || !(on_func || GIVEN_A_MODEL.contains(&last)) {
            return None;
        }
        let mut cursor = arguments.walk();
        let all: Vec<_> = arguments
            .named_children(&mut cursor)
            .filter(|argument| argument.kind() != "comment")
            .collect();
        // `d.get(key)` and `", ".join(names)` are the most common calls there
        // are, and take no model: a session's `get` needs the key as well.
        if matches!(last, "get" | "get_one" | "get_or_404") && all.len() < 2 {
            return None;
        }
        let positional = all.iter().filter(|a| a.kind() != "keyword_argument");
        let given: Vec<Vec<String>> = if last.contains("get") {
            // The model is the first argument, and nothing else is.
            positional
                .take(1)
                .filter_map(|a| self.given_name(*a))
                .collect()
        } else {
            // `select([Order.id, Order.total])`, `select(*[Order.id])`.
            let mut pending: Vec<_> = positional.rev().copied().collect();
            let mut given = Vec::new();
            while let Some(argument) = pending.pop() {
                if matches!(
                    argument.kind(),
                    "list" | "tuple" | "list_splat" | "parenthesized_expression"
                ) {
                    let mut cursor = argument.walk();
                    let inner: Vec<_> = argument.named_children(&mut cursor).collect();
                    pending.extend(inner.into_iter().rev());
                } else {
                    given.extend(self.given_name(argument));
                }
            }
            given
        };
        let callee = self.chain(callee)?;
        // `[select(Order) for Order in models]`: no model of that name.
        let theirs = self.expression_names.get(&call.id());
        let is_theirs =
            |path: &[String]| theirs.is_some_and(|names| names.iter().any(|n| *n == path[0]));
        let mut given = given;
        given.retain(|path| !is_theirs(path));
        if given.is_empty() || is_theirs(&callee) {
            return None;
        }
        Some(QueryCall {
            callee,
            given,
            span: span_of(call, self.source),
        })
    }

    /// The name an argument is: `Order`, `models.Order.id`, and for a call of
    /// a column's method, `Order.id.label("n")`, that chain.
    fn given_name(&self, argument: Node<'_>) -> Option<Vec<String>> {
        let argument = self.in_col(argument).unwrap_or(argument);
        let named = match argument.kind() {
            "call" => argument
                .child_by_field_name("function")
                .filter(|function| function.kind() == "attribute")?,
            _ => argument,
        };
        self.chain(named)
            .filter(|chain| chain.iter().all(|name| !name.ends_with("()")))
    }

    /// What `col` of `sqlmodel` is given, in an argument that starts with it:
    /// `Order.id` of `col(Order.id)` and of `col(Order.id).label("n")` (#321).
    /// It returns its argument, and tells a type checker that it is a column.
    fn in_col<'t>(&self, argument: Node<'t>) -> Option<Node<'t>> {
        let mut current = argument;
        for _ in 0..LONGEST_CHAIN {
            current = match current.kind() {
                "call" => {
                    let function = current.child_by_field_name("function")?;
                    if self.is_col(function) {
                        let arguments = current.child_by_field_name("arguments")?;
                        let mut cursor = arguments.walk();
                        let mut given = arguments.named_children(&mut cursor);
                        return given.find(|argument| argument.kind() != "comment");
                    }
                    function
                }
                "attribute" => current.child_by_field_name("object")?,
                "parenthesized_expression" => current.named_child(0)?,
                _ => return None,
            };
        }
        None
    }

    /// Whether a callee is the `col` of `sqlmodel`, by the file's imports.
    fn is_col(&self, function: Node<'_>) -> bool {
        const PACKAGE: &str = "sqlmodel";
        let mut imports = self.analysis.imports.iter();
        match function.kind() {
            "identifier" => {
                let written = self.slice(function);
                imports.any(|import| {
                    let of = import.specifier.split('.').next();
                    of == Some(PACKAGE)
                        && import.named.iter().any(|named| {
                            named.imported == "col"
                                && named.local.as_deref().unwrap_or("col") == written
                        })
                })
            }
            "attribute" => {
                let part = |field| function.child_by_field_name(field).map(|n| self.slice(n));
                part("attribute") == Some("col")
                    && part("object").is_some_and(|object| {
                        imports.any(|import| {
                            import.specifier == PACKAGE
                                && import.named.is_empty()
                                && import.namespace_name.as_deref().unwrap_or(PACKAGE) == object
                        })
                    })
            }
            _ => false,
        }
    }

    /// A chain of names, calls and string keys from its first name:
    /// `Session(engine).query` is `Session()`, `query`, and
    /// `info.context["db"].get` is `info`, `context`, `db`, `get`.
    fn chain(&self, node: Node<'_>) -> Option<Vec<String>> {
        let mut names: Vec<String> = Vec::new();
        let mut current = node;
        let mut called = false;
        while names.len() < LONGEST_CHAIN {
            let (name, next) = match current.kind() {
                "identifier" => (self.text(current), None),
                "attribute" => (
                    self.text(current.child_by_field_name("attribute")?),
                    current.child_by_field_name("object"),
                ),
                "call" if !called => {
                    current = current.child_by_field_name("function")?;
                    called = true;
                    continue;
                }
                "parenthesized_expression" => {
                    current = current.named_child(0)?;
                    continue;
                }
                "subscript" => {
                    let key = current.child_by_field_name("subscript")?;
                    let text = self.slice(key);
                    let key = text.trim_matches(|c| c == '"' || c == '\'');
                    if key.len() + 2 != text.len() {
                        return None;
                    }
                    (key.to_owned(), current.child_by_field_name("value"))
                }
                _ => return None,
            };
            names.push(if called { format!("{name}()") } else { name });
            called = false;
            let Some(next) = next else {
                names.reverse();
                return Some(names);
            };
            current = next;
        }
        None
    }

    /// The names in an annotation, or in what makes a value:
    /// `Annotated[Session, Depends(get_db)]`, `SessionLocal()`. A display or
    /// a constant is `dict`, `str` and the like, by what it makes.
    fn words(&self, node: Node<'_>) -> Vec<String> {
        let node = match node.kind() {
            "await" => node.named_child(0).unwrap_or(node),
            _ => node,
        };
        let made = match node.kind() {
            "dictionary" | "dictionary_comprehension" => Some("dict"),
            "list" | "list_comprehension" => Some("list"),
            "set" | "set_comprehension" => Some("set"),
            "tuple" | "generator_expression" => Some("tuple"),
            // An annotation may be written as a string.
            "string" if parent_of(node).is_some_and(|parent| parent.kind() != "type") => {
                Some("str")
            }
            "integer" | "float" => Some("int"),
            _ => None,
        };
        if let Some(made) = made {
            return vec![made.to_owned()];
        }
        // What the call is given says nothing about its result.
        let read = match node.kind() {
            "call" => node.child_by_field_name("function").unwrap_or(node),
            _ => node,
        };
        self.written_names(read)
    }

    /// Every name in the text of a node.
    fn written_names(&self, node: Node<'_>) -> Vec<String> {
        self.slice(node)
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Notes, for a call in a `lambda` or a comprehension, what names those
    /// bind around it: not for one in a first iterable or a default, which is
    /// evaluated outside.
    pub(super) fn note_expression_names(&mut self, call: Node<'a>) {
        let innermost = self.frames.iter().rev().take_while(|frame| {
            !matches!(
                frame.node.kind(),
                "function_definition" | "class_definition"
            )
        });
        let names: Vec<String> = innermost
            .filter(|frame| !frame.outside.contains(&call.start_byte()))
            .flat_map(|frame| &frame.binders)
            .map(|(name, _)| name.clone())
            .collect();
        if !names.is_empty() {
            self.expression_names.insert(call.id(), names);
        }
    }

    /// Keeps a module's `Name = Annotated[Type, ...]`; see
    /// [`QueryFacts::annotated`]. What stands beside the type, a `Depends(...)`
    /// or a description, says how it is made and not what it is.
    pub(super) fn keep_annotated(&mut self, name: Node<'a>, value: Node<'a>) {
        let value = unwrap_python_value(value);
        let is_annotated = value.kind() == "subscript"
            && value
                .child_by_field_name("value")
                .and_then(|head| dotted_name(head, self.source))
                .is_some_and(|head| head.rsplit('.').next() == Some("Annotated"));
        if !is_annotated {
            return;
        }
        if let Some(kind) = value.child_by_field_name("subscript") {
            // It may be quoted: `Annotated["Session", ...]`.
            let kept = (self.text(name), self.written_names(kind));
            self.analysis.query_facts.annotated.push(kept);
        }
    }

    /// Notes what a parameter's annotation, or the value of `with … as name`,
    /// says that name holds.
    pub(super) fn hold(&mut self, name: Node<'a>, says: Option<Node<'a>>) {
        if let Some(says) = says {
            self.held.push((span_of(name, self.source), says));
        }
    }

    /// `with Session(engine) as session:`.
    pub(super) fn hold_with_target(&mut self, node: Node<'a>) {
        let target = node
            .child_by_field_name("alias")
            .and_then(|alias| match alias.kind() {
                "identifier" => Some(alias),
                _ => alias.named_child(0),
            });
        if let Some(name) = target.filter(|name| name.kind() == "identifier") {
            if parent_of(node).is_some_and(|parent| parent.kind() == "with_item") {
                self.hold(name, node.named_child(0));
            }
        }
    }
}
