//! The model of a Django generic view that says `model = Order` (#333).
//!
//! ```text
//! class OrderList(ListView):
//!     model = Order
//! ```
//!
//! `ListView`, `DetailView`, `CreateView` and the others build their query, or
//! their form, from `model` when they have no `queryset`. In any other class a
//! `model` is whatever the class makes of it, so it counts only on one that
//! inherits, to the end, from one of those.

use std::collections::HashMap;
use std::hash::BuildHasher;

use cartograph_parser::model::{AssignedValue, Callee, FileAnalysis, Span, Symbol, SymbolKind};

use crate::dependencies::ResolutionContext;
use crate::imports::ModuleIndex;
use crate::model_queries::Queries;
use crate::orm::{
    AccessKind, AccessOwner, Ancestor, InheritedQueryset, Linearized, OrmAccessSite, OrmFlavor,
    OrmModel, OwnQueryset, both_assumed, class_at, linearize, module_is_in, own_queryset, within,
};

/// The classes of `django.views.generic` that have a `model`, each `None` until
/// a view sets it. The rest of the module has none.
const MODEL_VIEWS: [&str; 28] = [
    "ArchiveIndexView",
    "BaseArchiveIndexView",
    "BaseCreateView",
    "BaseDateDetailView",
    "BaseDateListView",
    "BaseDayArchiveView",
    "BaseDeleteView",
    "BaseDetailView",
    "BaseListView",
    "BaseMonthArchiveView",
    "BaseTodayArchiveView",
    "BaseUpdateView",
    "BaseWeekArchiveView",
    "BaseYearArchiveView",
    "CreateView",
    "DateDetailView",
    "DayArchiveView",
    "DeleteView",
    "DetailView",
    "ListView",
    "ModelFormMixin",
    "MonthArchiveView",
    "MultipleObjectMixin",
    "SingleObjectMixin",
    "TodayArchiveView",
    "UpdateView",
    "WeekArchiveView",
    "YearArchiveView",
];

/// What is known of a base outside the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LibraryBase {
    /// One of [`MODEL_VIEWS`]: `model` and `queryset` are `None`.
    ModelView,
    /// One of Django's that has neither: `LoginRequiredMixin`, `View`.
    HasNoModel,
    /// Not read.
    Other,
}

/// What is known of the base imported by this path.
pub(crate) fn library_base(path: &str) -> LibraryBase {
    let (module, class) = path.rsplit_once('.').unwrap_or(("", path));
    if module_is_in(module, "django.views.generic") {
        if MODEL_VIEWS.binary_search(&class).is_ok() {
            LibraryBase::ModelView
        } else {
            LibraryBase::HasNoModel
        }
    } else if matches!(
        module,
        "django.contrib.auth.mixins" | "django.contrib.messages.views" | "django.views"
    ) {
        LibraryBase::HasNoModel
    } else {
        LibraryBase::Other
    }
}

/// What a class body says about `model`.
enum OwnModel {
    /// The body does not bind it.
    Absent,
    /// It assigns a known Django model.
    Is(Named),
    /// It assigns something else, or in a way that is not read.
    Unknown,
}

/// A `model = Order`.
struct Named {
    model: String,
    expression: String,
    span: Span,
    assumes: Option<String>,
}

fn own_model<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    queries: &Queries<'_, '_, S>,
    deps: &mut ResolutionContext,
) -> OwnModel {
    let mut members = members(file, class, "model");
    let assignment = match (members.next(), members.next()) {
        (None, _) => return OwnModel::Absent,
        (Some(only), None) if only.kind == SymbolKind::Variable => only,
        _ => return OwnModel::Unknown,
    };
    let Some(AssignedValue::Name { name }) = &assignment.assigned else {
        return OwnModel::Unknown;
    };
    let path: Vec<String> = name.split('.').map(str::to_owned).collect();
    let reached = queries
        .reached(&path, assignment.span, deps)
        .filter(|reached| {
            reached.names == path.len() && queries.is_of(&reached.model, OrmFlavor::Django)
        });
    reached.map_or(OwnModel::Unknown, |reached| {
        OwnModel::Is(Named {
            model: reached.model,
            expression: format!("model = {name}"),
            span: assignment.span,
            assumes: reached.assumes,
        })
    })
}

/// What the body of `class` binds as `name`.
fn members<'f>(
    file: &'f FileAnalysis,
    class: &'f Symbol,
    name: &'f str,
) -> impl Iterator<Item = &'f Symbol> {
    file.symbols.iter().filter(move |s| {
        s.name == name
            && s.enclosing.as_deref() == Some(class.name.as_str())
            && within(s.span, class.span)
    })
}

/// The access a class makes by its `model`, its own or inherited, when it is
/// one of Django's generic views and has no `queryset`.
///
/// The attributes are looked up as Python does, in method resolution order.
/// Nothing is said when a class before the generic view has a `queryset`,
/// which goes first, when the first `model` is not a known one, or when the
/// `get_queryset` that runs shows other models. A base from another library is
/// taken to have no `queryset`, and the access says so; one that comes before
/// the class with the `model` may have a `model` itself.
pub(crate) fn named_by_model<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    models: &HashMap<String, OrmModel, S>,
    index: &ModuleIndex<'_>,
    deps: &mut ResolutionContext,
    memo: &mut HashMap<Ancestor, Linearized>,
) -> Option<OrmAccessSite> {
    if class.bases.is_empty() {
        return None;
    }
    let me = Ancestor::Class(file.path.clone(), class.name.clone(), class.span.start_line);
    let (order, reached) = linearize(index, file, class, &me, &mut Vec::new(), deps, memo)?;
    let mut found: Option<(Named, &FileAnalysis, &Symbol)> = None;
    let mut unread: Vec<&str> = Vec::new();
    let mut read: Vec<(&FileAnalysis, &Symbol)> = Vec::new();
    let mut has_no_queryset = false;
    let mut is_a_view = false;
    for ancestor in &order {
        let (path, name, line) = match ancestor {
            Ancestor::Class(path, name, line) => (path, name, *line),
            Ancestor::Opaque(_) if is_a_view => continue,
            Ancestor::Opaque(base) => match library_base(base) {
                LibraryBase::ModelView => {
                    is_a_view = true;
                    continue;
                }
                LibraryBase::HasNoModel => continue,
                LibraryBase::Other if found.is_some() => {
                    unread.push(base.rsplit('.').next().unwrap_or(base));
                    continue;
                }
                LibraryBase::Other => return None,
            },
        };
        let holder = index.file(path)?;
        deps.record_file(path);
        let declared = class_at(holder, name, line)?;
        // After the generic view only a view matters: what the two have in
        // common, `SingleObjectMixin`, comes after both.
        if is_a_view {
            let (above, _) = linearize(
                index,
                holder,
                declared,
                ancestor,
                &mut Vec::new(),
                deps,
                memo,
            )?;
            let is_model_view = |base: &Ancestor| {
                matches!(base, Ancestor::Opaque(base)
                    if library_base(base) == LibraryBase::ModelView)
            };
            if !above.iter().any(is_model_view) {
                continue;
            }
        }
        if !has_no_queryset {
            match own_queryset(holder, declared, models, index, deps) {
                OwnQueryset::Absent => {}
                OwnQueryset::Nothing => has_no_queryset = true,
                OwnQueryset::Model { .. } | OwnQueryset::Unknown => return None,
            }
        }
        read.push((holder, declared));
        if found.is_none() && !is_a_view {
            let queries = Queries::new(holder, models, index);
            found = match own_model(holder, declared, &queries, deps) {
                OwnModel::Absent => None,
                OwnModel::Is(named) => Some((named, holder, declared)),
                OwnModel::Unknown => return None,
            };
        }
    }
    let (named, holder, declared) = found.filter(|_| is_a_view)?;
    // The first `get_queryset` runs, and the next one where it calls `super()`.
    for (holder, declared) in read {
        let queries = Queries::new(holder, models, index);
        match shown(holder, declared, &named.model, &queries, deps) {
            Shown::ByTheNext => {}
            Shown::MayBeTheModel => break,
            Shown::Others => return None,
        }
    }
    let inherited = !std::ptr::eq(declared, class);
    let no_queryset = (!unread.is_empty()).then(|| {
        let bases = unread.join(", ");
        format!("assumes {bases} (outside the project) set no `queryset`")
    });
    let assumes = both_assumed(named.assumes, no_queryset.as_ref());
    Some(OrmAccessSite {
        model: named.model,
        handler: Some(class.name.clone()),
        expression: named.expression,
        kind: AccessKind::Query,
        file: file.path.clone(),
        span: if inherited { class.span } else { named.span },
        owner: AccessOwner::Class {
            line: class.span.start_line,
        },
        inherited_from: inherited.then(|| InheritedQueryset {
            class: declared.name.clone(),
            file: holder.path.clone(),
            line: named.span.start_line,
        }),
        assumes: reached
            .iter()
            .fold(assumes, |all, one| both_assumed(all, Some(one))),
    })
}

/// What the `get_queryset` of a class shows.
enum Shown {
    /// There is none, or it calls `super()`.
    ByTheNext,
    /// The view's `model`, as far as its calls tell.
    MayBeTheModel,
    /// Other models.
    Others,
}

/// The manager methods that give one object, or none: it is looked up on the
/// way to what is shown.
const GIVES_ONE: [&str; 9] = [
    "create",
    "earliest",
    "first",
    "get",
    "get_by_natural_key",
    "get_or_create",
    "last",
    "latest",
    "update_or_create",
];

/// Reads the `get_queryset` of `class` by the calls in it. One that queries
/// another model shows that one, unless something in it may come to `model`: a
/// query of `model`, `self.model.objects.all()`, `customer.orders.all()`, or a
/// manager method of the project's own. A method of a local, `qs.filter(…)`, or
/// a function, `Q(…)`, does not.
fn shown<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    model: &str,
    queries: &Queries<'_, '_, S>,
    deps: &mut ResolutionContext,
) -> Shown {
    let mut methods = members(file, class, "get_queryset").peekable();
    if methods.peek().is_none() {
        return Shown::ByTheNext;
    }
    let mut others = false;
    for method in methods {
        let calls: Vec<_> = file
            .calls
            .iter()
            .filter(|call| within(call.span, method.span))
            .map(|call| (call, queries.on_a_model(&call.callee, call.span, deps)))
            .collect();
        if calls
            .iter()
            .any(|(call, _)| matches!(&call.callee, Callee::Identifier { name } if name == "super"))
        {
            return Shown::ByTheNext;
        }
        let given = file.query_facts.calls.iter();
        let mut given = given.filter(|call| within(call.span, method.span));
        if given.any(|call| {
            let accesses = queries.given_a_model(call, deps);
            accesses.iter().any(|access| access.model == model)
        }) {
            return Shown::MayBeTheModel;
        }
        for (call, access) in &calls {
            let may_be_it = match access {
                Some(access) if access.model == model => true,
                // An argument of another model's query is not what is shown.
                _ if calls.iter().any(|(outer, access)| {
                    access.is_some() && outer.span != call.span && within(call.span, outer.span)
                }) =>
                {
                    false
                }
                Some(access) => {
                    let gives_one = matches!(&call.callee, Callee::Member { property, .. }
                        if GIVES_ONE.contains(&property.as_str()));
                    others |= !gives_one && access.kind != AccessKind::Unknown;
                    access.kind == AccessKind::Unknown
                }
                None => may_come_to_the_model(&call.callee),
            };
            if may_be_it {
                return Shown::MayBeTheModel;
            }
        }
    }
    if others {
        Shown::Others
    } else {
        Shown::MayBeTheModel
    }
}

/// Whether an unread call may give the view's `model`: one that starts at the
/// view itself, or goes through an attribute of something.
fn may_come_to_the_model(callee: &Callee) -> bool {
    let Callee::Member { object, .. } = callee else {
        return false;
    };
    match object.as_slice() {
        [view, attribute, ..] if view == "self" => attribute != "request" && attribute != "kwargs",
        [only] => only == "self",
        [] => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_is_known_by_the_path_it_is_imported_by() {
        assert!(MODEL_VIEWS.is_sorted());
        for (path, known) in [
            ("django.views.generic.ListView", LibraryBase::ModelView),
            (
                "django.views.generic.edit.CreateView",
                LibraryBase::ModelView,
            ),
            ("django.views.generic.TemplateView", LibraryBase::HasNoModel),
            ("django.views.View", LibraryBase::HasNoModel),
            (
                "django.contrib.auth.mixins.LoginRequiredMixin",
                LibraryBase::HasNoModel,
            ),
            ("rest_framework.generics.ListAPIView", LibraryBase::Other),
            ("django.views.generics.ListView", LibraryBase::Other),
            ("ListView", LibraryBase::Other),
        ] {
            assert_eq!(library_base(path), known, "{path}");
        }
    }
}
