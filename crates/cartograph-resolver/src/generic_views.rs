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

use cartograph_parser::model::{
    AssignedValue, CallSite, Callee, FileAnalysis, Span, Symbol, SymbolKind,
};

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
/// which goes first, or when the first `model` is not a known one. A base from
/// another library is taken to have no `queryset`, and the access says so; one
/// that comes before the class with the `model` may have a `model` itself.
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
    let mut has_no_queryset = false;
    let mut is_a_view = false;
    for ancestor in &order {
        let (path, name, line) = match ancestor {
            Ancestor::Class(path, name, line) => (path, name, *line),
            Ancestor::Opaque(base) => match library_base(base) {
                LibraryBase::ModelView => {
                    is_a_view = true;
                    break;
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
        if !has_no_queryset {
            match own_queryset(holder, declared, models, index, deps) {
                OwnQueryset::Absent => {}
                OwnQueryset::Nothing => has_no_queryset = true,
                OwnQueryset::Model { .. } | OwnQueryset::Unknown => return None,
            }
        }
        let queries = Queries::new(holder, models, index);
        if found.is_none() {
            found = match own_model(holder, declared, &queries, deps) {
                OwnModel::Absent => None,
                OwnModel::Is(named) => Some((named, holder, declared)),
                OwnModel::Unknown => return None,
            };
        }
        if let Some((named, _, _)) = &found
            && reads_another(holder, declared, &named.model, &queries, deps)
        {
            return None;
        }
    }
    let (named, holder, declared) = found.filter(|_| is_a_view)?;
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

/// Whether all that the `get_queryset` of `class` does is to query other models
/// than `model`: the view then shows those. Anything else it calls,
/// `super().get_queryset()`, `self.model.objects.all()` or
/// `customer.orders.all()`, may come to `model`.
fn reads_another<S: BuildHasher>(
    file: &FileAnalysis,
    class: &Symbol,
    model: &str,
    queries: &Queries<'_, '_, S>,
    deps: &mut ResolutionContext,
) -> bool {
    let of_the_request = |callee: &Callee| {
        matches!(callee, Callee::Member { object, .. }
            if object.first().is_some_and(|name| name == "self")
                && object.get(1).is_some_and(|name| name == "request" || name == "kwargs"))
    };
    let mut others = false;
    for method in members(file, class, "get_queryset") {
        let calls = file.calls.iter().filter(|c| within(c.span, method.span));
        let calls: Vec<_> = calls.filter(|c| !of_the_request(&c.callee)).collect();
        for call in &calls {
            let is_inside =
                |outer: &&&CallSite| outer.span != call.span && within(call.span, outer.span);
            if calls.iter().any(|outer| is_inside(&outer)) {
                continue;
            }
            match queries.on_a_model(&call.callee, call.span, deps) {
                Some(access) if access.model != model => others = true,
                _ => return false,
            }
        }
    }
    others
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
