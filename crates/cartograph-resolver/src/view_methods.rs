//! The HTTP methods a class-based view serves (#343).
//!
//! ```text
//! class Orders(LoginRequiredMixin, ListView):        GET, and not POST
//!     def get_queryset(self): ...
//! ```
//!
//! Django, Django REST Framework and Flask answer a request with the method of
//! the class that is named like it, so what the class and its bases define is
//! all a view serves. The result only rules requests out, and a wrong one takes
//! a true link away. So there is one only when every base is read: a class of
//! the project whose body can hide nothing ([`ClassMethods::is_settled`]), or
//! one of the frameworks' own in the tables below. Anything else gives `None`,
//! and the view keeps every request.
//!
//! View sets are left alone: what their methods are is said where they are
//! registered. So are the classes of other libraries.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    ClassMethods, FileAnalysis, HttpMethodHint, MethodNames, ParseStatus, Symbol,
};

use HttpMethodHint::{Delete, Get, Patch, Post, Put};

use crate::dependencies::ResolutionContext;
use crate::dispatch::is_named_as_a_test;
use crate::handlers::{HandlerDeclaration, module_may_bind};
use crate::imports::{ModuleIndex, import_binds, is_python};
use crate::orm::{Ancestor, Linearized, class_at, linearize, module_is_in, object_module};

/// What a base class of a library brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Library {
    /// A view of Django's or of Django REST Framework's, and the methods it
    /// answers.
    View(&'static [HttpMethodHint]),
    /// A class of theirs, or of Python's, that answers none and is no view by
    /// itself.
    Mixin,
    /// Flask's `View`: its `methods` say what it serves.
    FlaskView,
    /// Flask's `MethodView`.
    MethodView,
}

/// The views of `django.views.generic`, `View` itself among them.
fn djangos_generic(class: &str) -> Option<Library> {
    let methods: &'static [HttpMethodHint] = match class {
        "View" => &[],
        "TemplateView"
        | "ListView"
        | "BaseListView"
        | "DetailView"
        | "BaseDetailView"
        | "ArchiveIndexView"
        | "BaseArchiveIndexView"
        | "BaseDateListView"
        | "YearArchiveView"
        | "BaseYearArchiveView"
        | "MonthArchiveView"
        | "BaseMonthArchiveView"
        | "WeekArchiveView"
        | "BaseWeekArchiveView"
        | "DayArchiveView"
        | "BaseDayArchiveView"
        | "TodayArchiveView"
        | "BaseTodayArchiveView"
        | "DateDetailView"
        | "BaseDateDetailView" => &[Get],
        "ProcessFormView" | "FormView" | "BaseFormView" | "CreateView" | "BaseCreateView"
        | "UpdateView" | "BaseUpdateView" => &[Get, Post, Put],
        "DeleteView" | "BaseDeleteView" => &[Get, Post, Delete],
        "RedirectView" => &[Get, Post, Put, Patch, Delete],
        "DeletionMixin" => &[Post, Delete],
        "ContextMixin"
        | "TemplateResponseMixin"
        | "FormMixin"
        | "ModelFormMixin"
        | "SingleObjectMixin"
        | "SingleObjectTemplateResponseMixin"
        | "MultipleObjectMixin"
        | "MultipleObjectTemplateResponseMixin"
        | "YearMixin"
        | "MonthMixin"
        | "WeekMixin"
        | "DayMixin"
        | "DateMixin" => return Some(Library::Mixin),
        _ => return None,
    };
    Some(Library::View(methods))
}

/// The views of `django.contrib.auth.views`. Not `LogoutView`: in older
/// versions it logs out whatever the method is.
fn djangos_accounts(class: &str) -> Option<Library> {
    Some(Library::View(match class {
        "LoginView" | "PasswordChangeView" | "PasswordResetView" | "PasswordResetConfirmView" => {
            &[Get, Post, Put]
        }
        "PasswordChangeDoneView" | "PasswordResetDoneView" | "PasswordResetCompleteView" => &[Get],
        _ => return None,
    }))
}

/// The views of `rest_framework.generics`.
fn rest_generic(class: &str) -> Option<Library> {
    Some(Library::View(match class {
        "GenericAPIView" => &[],
        "ListAPIView" | "RetrieveAPIView" => &[Get],
        "CreateAPIView" => &[Post],
        "DestroyAPIView" => &[Delete],
        "UpdateAPIView" => &[Put, Patch],
        "ListCreateAPIView" => &[Get, Post],
        "RetrieveUpdateAPIView" => &[Get, Put, Patch],
        "RetrieveDestroyAPIView" => &[Get, Delete],
        "RetrieveUpdateDestroyAPIView" => &[Get, Put, Patch, Delete],
        _ => return None,
    }))
}

/// What is known of the base imported by this path.
fn library(path: &str) -> Option<Library> {
    let (module, class) = path.rsplit_once('.')?;
    if module_is_in(module, "django.views.generic") {
        return djangos_generic(class);
    }
    match (module, class) {
        ("django.views", "View") | ("rest_framework.views", "APIView") => Some(Library::View(&[])),
        ("django.contrib.auth.views", _) => djangos_accounts(class),
        // Their `dispatch` asks who the user is and goes on to the view's.
        (
            "django.contrib.auth.mixins",
            "AccessMixin"
            | "LoginRequiredMixin"
            | "PermissionRequiredMixin"
            | "UserPassesTestMixin",
        )
        | ("django.contrib.messages.views", "SuccessMessageMixin")
        | (
            "rest_framework.mixins",
            "CreateModelMixin" | "ListModelMixin" | "RetrieveModelMixin" | "UpdateModelMixin"
            | "DestroyModelMixin",
        )
        | ("abc", "ABC") => Some(Library::Mixin),
        ("rest_framework.generics", _) => rest_generic(class),
        ("rest_framework.authtoken.views", "ObtainAuthToken") => Some(Library::View(&[Post])),
        ("flask.views" | "quart.views", "View") => Some(Library::FlaskView),
        ("flask.views" | "quart.views", "MethodView") => Some(Library::MethodView),
        _ => None,
    }
}

/// Reads the methods of the class-based views of a project.
pub(crate) struct ClassViews<'a, 'i> {
    modules: &'i ModuleIndex<'a>,
    /// The classes that something in the application may have given a method.
    handed_on: HashSet<&'a str>,
    /// Those that something in the tests may have. A test does that for itself,
    /// so it counts only for the classes in the tests.
    handed_on_in_tests: HashSet<&'a str>,
    memo: HashMap<Ancestor, Linearized>,
}

impl<'a, 'i> ClassViews<'a, 'i> {
    pub(crate) fn new(files: &'a [FileAnalysis], modules: &'i ModuleIndex<'a>) -> Self {
        let handed_on = |in_tests: bool| {
            files
                .iter()
                .filter(|file| is_python(file) && is_named_as_a_test(&file.path) == in_tests)
                .flat_map(|file| &file.module_facts.classes_handed_on)
                .map(String::as_str)
                .collect()
        };
        Self {
            modules,
            handed_on: handed_on(false),
            handed_on_in_tests: handed_on(true),
            memo: HashMap::new(),
        }
    }

    /// The methods a view made of the class at `view` serves, when that is
    /// certain. Never an empty list.
    pub(crate) fn methods(&mut self, view: &HandlerDeclaration) -> Option<Vec<HttpMethodHint>> {
        let file = self.modules.file(&view.file)?;
        let class = class_at(file, &view.name, view.line)?;
        let me = Ancestor::Class(file.path.clone(), class.name.clone(), view.line);
        let mut deps = ResolutionContext::new();
        let (order, assumed) = linearize(
            self.modules,
            file,
            class,
            &me,
            &mut Vec::new(),
            &mut deps,
            &mut self.memo,
        )?;
        if !assumed.is_empty() {
            return None;
        }
        let mut own = Vec::new();
        let mut libraries = Vec::new();
        for ancestor in &order {
            match ancestor {
                Ancestor::Class(path, name, line) => {
                    let file = self.modules.file(path)?;
                    own.push(self.settled(file, class_at(file, name, *line)?)?);
                }
                Ancestor::Opaque(path) => libraries.push(library(path)?),
            }
        }
        let methods = served(&own, &libraries)?;
        (!methods.is_empty()).then_some(methods)
    }

    /// The methods of a view of the frameworks' own that a URL conf names
    /// itself: `TemplateView.as_view(template_name="about.html")`.
    pub(crate) fn of_a_library(
        &self,
        url_conf: &FileAnalysis,
        reference: &str,
    ) -> Option<Vec<HttpMethodHint>> {
        let class = reference.strip_suffix(".as_view")?;
        let names: Vec<String> = class.split('.').map(str::to_owned).collect();
        // `def urls(TemplateView)`: what a parameter holds is not the import.
        let inner = &url_conf.module_facts.inner_handlers;
        if inner.contains(names.first()?) || !self.means_one_thing(url_conf, class) {
            return None;
        }
        match library(&object_module(url_conf, &names)?)? {
            Library::View(methods) if !methods.is_empty() => Some(methods.to_vec()),
            _ => None,
        }
    }

    /// What `class` says of its methods, when nothing may give it others.
    fn settled(&self, file: &'a FileAnalysis, class: &Symbol) -> Option<&'a ClassMethods> {
        if file.status != ParseStatus::Complete
            || !class.other_bases.is_empty()
            || self.handed_on.contains(class.name.as_str())
            || is_named_as_a_test(&file.path)
                && self.handed_on_in_tests.contains(class.name.as_str())
            // `except ImportError: class Upload(View)` declares the class for
            // when the import of another one fails.
            || !self.means_one_thing(file, &class.name)
            || !class.bases.iter().all(|b| self.means_one_thing(file, b))
        {
            return None;
        }
        let mut read = file.module_facts.class_methods.iter();
        read.find(|read| read.line == class.span.start_line)
            .filter(|read| read.is_settled)
    }

    /// Whether the first name of `reference` is bound in one way in `file`.
    /// After `try: from a import Base` / `except ImportError: from b import
    /// Base` it may be either.
    fn means_one_thing(&self, file: &FileAnalysis, reference: &str) -> bool {
        let name = reference.split('.').next().unwrap_or(reference);
        let declared = file
            .symbols
            .iter()
            .filter(|s| s.name == name && s.enclosing.is_none());
        let imported = file.imports.iter().filter(|import| {
            // `import django.forms` and `import django.views` bind one module.
            (!import.named.is_empty() || import.namespace_name.is_some())
                && import_binds(import, name)
        });
        let by_name = declared.count() + imported.count();
        let otherwise = &file.module_facts.bindings;
        by_name <= 1
            && !otherwise.iter().any(|binding| binding.name == name)
            && (by_name == 0 || !self.may_come_with_a_star(file, name))
    }

    /// Whether a star import may bind `name` as well.
    fn may_come_with_a_star(&self, file: &FileAnalysis, name: &str) -> bool {
        let mut visited = HashSet::from([file.path.clone()]);
        file.imports
            .iter()
            .filter(|import| import.namespace_name.as_deref() == Some("*"))
            .any(|import| {
                module_may_bind(self.modules, file, &import.specifier, name, &mut visited)
            })
    }
}

/// The methods served by a class with these ancestors, itself first: `own` of
/// the project, `libraries` of the frameworks.
fn served(own: &[&ClassMethods], libraries: &[Library]) -> Option<Vec<HttpMethodHint>> {
    let is_flasks = libraries
        .iter()
        .any(|l| matches!(l, Library::FlaskView | Library::MethodView));
    let is_djangos = libraries.iter().any(|l| matches!(l, Library::View(_)));
    match (is_djangos, is_flasks) {
        (true, false) => Some(served_by_django(own, libraries)),
        (false, true) => served_by_flask(own, libraries.contains(&Library::MethodView)),
        _ => None,
    }
}

/// Every method that is defined, less those `http_method_names` keeps out. A
/// list that is not read may keep some out, and lets no other in.
fn served_by_django(own: &[&ClassMethods], libraries: &[Library]) -> Vec<HttpMethodHint> {
    let defined = own.iter().flat_map(|class| &class.methods);
    let of_libraries = libraries.iter().flat_map(|library| match library {
        Library::View(methods) => *methods,
        _ => &[],
    });
    let mut methods = without_repeats(defined.chain(of_libraries));
    let mut lists = own.iter().map(|class| &class.http_method_names);
    if let Some(MethodNames::Are(names)) = lists.find(|list| **list != MethodNames::Absent) {
        methods.retain(|method| names.contains(method));
    }
    methods
}

/// Flask reads `methods` of the class. A `MethodView` that does not state it
/// itself has those it defines functions for, and what its bases state.
fn served_by_flask(own: &[&ClassMethods], is_method_view: bool) -> Option<Vec<HttpMethodHint>> {
    let stated = own.iter().map(|class| &class.stated);
    let first = if is_method_view {
        stated.clone().next()
    } else {
        stated.clone().find(|list| **list != MethodNames::Absent)
    };
    match first {
        Some(MethodNames::Are(methods)) => return Some(methods.clone()),
        Some(MethodNames::Unread) => return None,
        _ if !is_method_view => return Some(vec![Get]),
        _ => {}
    }
    let mut all: Vec<&HttpMethodHint> = own.iter().flat_map(|class| &class.methods).collect();
    for list in stated {
        match list {
            MethodNames::Are(methods) => all.extend(methods),
            MethodNames::Unread => return None,
            MethodNames::Absent => {}
        }
    }
    Some(without_repeats(all.into_iter()))
}

fn without_repeats<'m>(all: impl Iterator<Item = &'m HttpMethodHint>) -> Vec<HttpMethodHint> {
    let mut methods = Vec::new();
    for method in all {
        if !methods.contains(method) {
            methods.push(*method);
        }
    }
    methods
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_is_known_by_the_path_it_is_imported_by() {
        for (path, known) in [
            ("django.views.View", Some(Library::View(&[]))),
            ("django.views.generic.View", Some(Library::View(&[]))),
            ("django.views.generic.ListView", Some(Library::View(&[Get]))),
            (
                "django.views.generic.edit.UpdateView",
                Some(Library::View(&[Get, Post, Put])),
            ),
            (
                "django.views.generic.DeleteView",
                Some(Library::View(&[Get, Post, Delete])),
            ),
            ("django.views.generic.edit.FormMixin", Some(Library::Mixin)),
            (
                "django.contrib.auth.mixins.LoginRequiredMixin",
                Some(Library::Mixin),
            ),
            (
                "rest_framework.generics.UpdateAPIView",
                Some(Library::View(&[Put, Patch])),
            ),
            ("rest_framework.views.APIView", Some(Library::View(&[]))),
            ("flask.views.MethodView", Some(Library::MethodView)),
            ("flask.views.View", Some(Library::FlaskView)),
            ("django.contrib.auth.views.LogoutView", None),
            ("rest_framework.viewsets.ModelViewSet", None),
            ("rest_framework.viewsets.GenericViewSet", None),
            ("django.views.generics.ListView", None),
            ("ListView", None),
        ] {
            assert_eq!(library(path), known, "{path}");
        }
    }
}
