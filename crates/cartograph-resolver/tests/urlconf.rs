//! Django URL-conf composition: the path an entry is actually served on.
//!
//! Recovery programme F-002 (2026-10-30 assessment, F4). The fixtures are the
//! shapes of real URL confs, named where they came from.

use cartograph_parser::Analyzer;
use cartograph_parser::model::{FileAnalysis, UrlObservation};
use cartograph_resolver::{
    MatchResult, MatchStatus, ModuleIndex, NormalizationNote, PrefixResolution, RouteIndex,
    UnsupportedReason, UrlConfIndex, match_client, normalize_client_call,
    normalize_route_declaration,
};

fn analyze(files: &[(&str, &str)]) -> Vec<FileAnalysis> {
    let mut a = Analyzer::new().expect("grammars load");
    files
        .iter()
        .map(|(p, s)| a.analyze_source(p, s).expect("fixture parses"))
        .collect()
}

/// Every route in the project as `(handler, served path)`, sorted.
fn served(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    let mut out: Vec<(String, String)> = parsed
        .iter()
        .flat_map(|f| {
            f.routes.iter().map(|r| {
                let route = index.served(&f.path, r).unwrap_or_else(|| r.clone());
                let path = match route.path {
                    UrlObservation::Literal { value } => value,
                    other => format!("{other:?}"),
                };
                (route.handler.unwrap_or_default(), path)
            })
        })
        .collect();
    out.sort();
    out
}

fn path_of(served: &[(String, String)], handler: &str) -> String {
    served
        .iter()
        .find(|(h, _)| h == handler)
        .unwrap_or_else(|| panic!("no route for {handler}: {served:?}"))
        .1
        .clone()
}

/// Plane's shape: a root conf, string includes, and a package whose
/// `__init__` spreads its submodules' patterns.
const PLANE: &[(&str, &str)] = &[
    (
        "apps/api/plane/urls.py",
        r#"
from django.urls import include, path

urlpatterns = [
    path("api/", include("plane.app.urls")),
    path("api/instances/", include("plane.license.urls")),
]
"#,
    ),
    (
        "apps/api/plane/license/urls.py",
        r#"
from django.urls import path
from plane.license.api.views import InstanceEndpoint, InstanceAdminEndpoint

urlpatterns = [
    path("", InstanceEndpoint.as_view(), name="instance"),
    path("admins/", InstanceAdminEndpoint.as_view()),
]
"#,
    ),
    (
        "apps/api/plane/app/urls/__init__.py",
        r"
from .analytic import urlpatterns as analytic_urls

urlpatterns = [
    *analytic_urls,
]
",
    ),
    (
        "apps/api/plane/app/urls/analytic.py",
        r#"
from django.urls import path

urlpatterns = [
    path("workspaces/<str:slug>/analytics/", AnalyticsEndpoint.as_view()),
]
"#,
    ),
];

// ── Positive ────────────────────────────────────────────────────────

#[test]
fn a_string_include_prefixes_the_included_modules_entries() {
    let s = served(PLANE);
    assert_eq!(path_of(&s, "InstanceEndpoint.as_view"), "api/instances/");
    assert_eq!(
        path_of(&s, "InstanceAdminEndpoint.as_view"),
        "api/instances/admins/"
    );
}

#[test]
fn spread_patterns_inherit_the_prefix_of_the_list_they_are_spread_into() {
    let s = served(PLANE);
    assert_eq!(
        path_of(&s, "AnalyticsEndpoint.as_view"),
        "api/workspaces/<str:slug>/analytics/"
    );
}

/// The defect itself, end to end: the frontend call reaches the view, and
/// nothing reaches a mount.
#[test]
fn a_frontend_call_under_a_mount_matches_the_view_not_the_include() {
    let mut files = PLANE.to_vec();
    files.push((
        "apps/web/services/instance.service.ts",
        r#"
import axios from "axios";
export async function getInstanceInfo() {
  return axios.get("/api/instances/");
}
"#,
    ));
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    let routes = RouteIndex::build(parsed.iter().flat_map(|f| {
        f.routes.iter().map(|r| {
            let r = index.served(&f.path, r).unwrap_or_else(|| r.clone());
            normalize_route_declaration(&r, &f.path, f.language)
        })
    }));
    let web = parsed
        .iter()
        .find(|f| f.path == "apps/web/services/instance.service.ts")
        .expect("web file");
    let call = normalize_client_call(&web.http_calls[0], &web.path, web.language);
    let result = match_client(&call, &routes);
    assert_eq!(result.status, MatchStatus::Strong, "{result:?}");
    assert_eq!(result.candidates.len(), 1, "{result:?}");
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("InstanceEndpoint.as_view")
    );
}

#[test]
fn mounts_compose_through_every_level_by_plain_concatenation() {
    let s = served(&[
        (
            "proj/urls.py",
            r#"urlpatterns = [path("api/", include("proj.api.urls"))]"#,
        ),
        (
            "proj/api/urls.py",
            r#"urlpatterns = [path("v1", include("proj.api.v1"))]"#,
        ),
        (
            "proj/api/v1.py",
            r#"urlpatterns = [path("/items/", views.items)]"#,
        ),
    ]);
    assert_eq!(
        path_of(&s, "views.items"),
        "api/v1/items/",
        "Django concatenates; no separator is added or dropped"
    );
}

#[test]
fn an_imported_module_and_an_imported_list_can_be_included_by_name() {
    let s = served(&[
        (
            "proj/urls.py",
            r#"
from proj.shop import urls as shop_urls
from proj.blog.urls import extra_patterns

urlpatterns = [
    path("shop/", include(shop_urls)),
    path("blog/", include(extra_patterns)),
]
"#,
        ),
        (
            "proj/shop/urls.py",
            r#"urlpatterns = [path("cart/", views.cart)]"#,
        ),
        (
            "proj/blog/urls.py",
            r#"
extra_patterns = [path("feed/", views.feed)]
urlpatterns = [path("post/", views.post)]
"#,
        ),
    ]);
    assert_eq!(path_of(&s, "views.cart"), "shop/cart/");
    assert_eq!(path_of(&s, "views.feed"), "blog/feed/");
    assert_eq!(
        path_of(&s, "views.post"),
        "post/",
        "only the list that was included moves; the rest of its module does not"
    );
}

/// The Django documentation's own forms: an inline list, a nested inline
/// list, and a list declared in the same module.
#[test]
fn inline_and_local_lists_are_prefixed_where_they_are_mounted() {
    let s = served(&[(
        "proj/urls.py",
        r#"
extra = [path("reports/", views.reports)]

urlpatterns = [
    path("admin-api/", include(extra)),
    path("billing/", include([
        path("invoices/", views.invoices),
        path("v2/", include([path("credits/", views.credits)])),
    ])),
    path("health/", views.health),
]
"#,
    )]);
    assert_eq!(path_of(&s, "views.reports"), "admin-api/reports/");
    assert_eq!(path_of(&s, "views.invoices"), "billing/invoices/");
    assert_eq!(path_of(&s, "views.credits"), "billing/v2/credits/");
    assert_eq!(path_of(&s, "views.health"), "health/");
}

/// Label Studio's shape: `re_path(r'^', include('projects.urls'))` in the
/// root conf, then `include((_api_urlpatterns, app_name), namespace='api')`
/// inside the app. Before the anchored-literal reading, the `^` mount made
/// every prefix under it unresolved and nothing in the repository composed.
#[test]
fn an_anchored_literal_re_path_mount_and_a_tuple_of_a_list_compose() {
    let s = served(&[
        (
            "label_studio/core/urls.py",
            r"
urlpatterns = [
    re_path(r'^', include('projects.urls')),
    re_path(r'^api-auth/', include('auth_views.urls')),
]
",
        ),
        (
            "label_studio/projects/urls.py",
            r"
_api_urlpatterns = [
    path('<int:pk>/tasks/', api.ProjectTaskListAPI.as_view()),
]
urlpatterns = [
    path('api/projects/', include((_api_urlpatterns, app_name), namespace='api')),
]
",
        ),
        (
            "label_studio/auth_views/urls.py",
            r"urlpatterns = [path('login/', views.login)]",
        ),
    ]);
    assert_eq!(
        path_of(&s, "api.ProjectTaskListAPI.as_view"),
        "api/projects/<int:pk>/tasks/"
    );
    assert_eq!(path_of(&s, "views.login"), "api-auth/login/");
}

// ── Negative and ambiguous: refuse, and keep the entry as written ───

#[test]
fn a_module_mounted_twice_is_ambiguous_and_keeps_its_written_path() {
    let files = [
        (
            "proj/urls.py",
            r#"
urlpatterns = [
    path("api/", include("proj.items")),
    path("api/v1/", include("proj.items")),
]
"#,
        ),
        (
            "proj/items.py",
            r#"urlpatterns = [path("items/", views.items)]"#,
        ),
    ];
    assert_eq!(path_of(&served(&files), "views.items"), "items/");
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    let route = &parsed[1].routes[0];
    assert_eq!(
        index.prefix_for("proj/items.py", route.span),
        PrefixResolution::Ambiguous { parents: 2 }
    );
}

#[test]
fn a_regex_or_variable_prefix_is_unresolved_never_empty() {
    let files = [
        (
            "proj/urls.py",
            r#"
urlpatterns = [
    re_path(r"^api/v(?P<version>[0-9]+)/", include("proj.items")),
    path(PREFIX, include("proj.orders")),
]
"#,
        ),
        (
            "proj/items.py",
            r#"urlpatterns = [path("items/", views.items)]"#,
        ),
        (
            "proj/orders.py",
            r#"urlpatterns = [path("orders/", views.orders)]"#,
        ),
    ];
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    for (file, at) in [(1, "proj/items.py"), (2, "proj/orders.py")] {
        let route = &parsed[file].routes[0];
        assert!(
            matches!(
                index.prefix_for(at, route.span),
                PrefixResolution::Unresolved { .. }
            ),
            "{at}"
        );
        assert!(
            index.served(at, route).is_none(),
            "{at} must keep its written path"
        );
    }
}

#[test]
fn an_unmodelled_target_mounts_nothing_and_a_regex_entry_is_never_composed() {
    let s = served(&[
        (
            "proj/urls.py",
            r#"
urlpatterns = [
    path("drf/", include(router.urls)),
    path("api/", include("proj.items")),
]
"#,
        ),
        (
            "proj/items.py",
            r#"urlpatterns = [re_path(r"^items/(?P<pk>[0-9]+)/$", views.item)]"#,
        ),
    ]);
    assert_eq!(
        path_of(&s, "views.item"),
        "^items/(?P<pk>[0-9]+)/$",
        "a regex entry is not interpreted, so no prefix is glued onto it"
    );
}

#[test]
fn a_mount_cycle_refuses() {
    let files = [
        (
            "proj/a.py",
            r#"urlpatterns = [path("a/", include("proj.b")), path("x/", views.x)]"#,
        ),
        (
            "proj/b.py",
            r#"urlpatterns = [path("b/", include("proj.a"))]"#,
        ),
    ];
    let parsed = analyze(&files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    let route = &parsed[0].routes[0];
    assert!(matches!(
        index.prefix_for("proj/a.py", route.span),
        PrefixResolution::Unresolved { .. }
    ));
}

// ── Issue #122: dotted includes, splices, roots, and marking ─────────────

/// `InvenTree`'s shape (issue #122): every app's patterns live in a list in
/// `<app>/api.py`, mounted from the root conf as
/// `include(part.api.part_api_urls)` after `import part.api`.
const INVENTREE: &[(&str, &str)] = &[
    (
        "src/InvenTree/InvenTree/urls.py",
        r"
import company.api
import part.api
from django.urls import include, path

apipatterns = [
    path('company/', include(company.api.company_api_urls)),
    path('part/', include(part.api.part_api_urls)),
    path('', InfoView.as_view()),
]

urlpatterns = [path('api/', include(apipatterns))]
",
    ),
    (
        "src/InvenTree/part/api.py",
        r"
from django.urls import path

part_api_urls = [path('', PartList.as_view())]
",
    ),
    (
        "src/InvenTree/company/api.py",
        r"
from django.urls import include, path

supplier_part_api_urls = [path('', SupplierPartList.as_view())]

company_api_urls = [path('part/', include(supplier_part_api_urls))]
",
    ),
];

fn route_span(
    parsed: &[FileAnalysis],
    file: &str,
    handler: &str,
) -> cartograph_parser::model::Span {
    let analysis = parsed.iter().find(|f| f.path == file).expect("file");
    analysis
        .routes
        .iter()
        .find(|r| r.handler.as_deref() == Some(handler))
        .unwrap_or_else(|| panic!("no route for {handler}"))
        .span
}

fn prefix_of(files: &[(&str, &str)], file: &str, handler: &str) -> PrefixResolution {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    index.prefix_for(file, route_span(&parsed, file, handler))
}

fn serving_of(files: &[(&str, &str)], file: &str, handler: &str) -> Vec<Option<String>> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    index.serving_prefixes(file, route_span(&parsed, file, handler))
}

/// Every route in the project, composed through URL confs and marked as the
/// pipeline does (`FastAPI` routers are not composed here).
fn canonical_routes(files: &[(&str, &str)]) -> Vec<cartograph_resolver::CanonicalRoute> {
    let parsed = analyze(files);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    parsed
        .iter()
        .flat_map(|f| {
            f.routes.iter().map(|r| {
                let served = index.served(&f.path, r);
                let canonical =
                    normalize_route_declaration(served.as_ref().unwrap_or(r), &f.path, f.language);
                index.mark_unknown_prefix(&f.path, r, canonical)
            })
        })
        .collect()
}

/// The handlers whose routes carry `mount-prefix-unknown`, sorted.
fn marked(files: &[(&str, &str)]) -> Vec<String> {
    let mut out: Vec<String> = canonical_routes(files)
        .into_iter()
        .filter(|r| r.notes.contains(&NormalizationNote::MountPrefixUnknown))
        .map(|r| r.provenance.handler.unwrap_or_default())
        .collect();
    out.sort();
    out
}

#[test]
fn inventree_api_lists_compose_through_the_import_that_binds_them() {
    let served = served(INVENTREE);
    assert_eq!(path_of(&served, "PartList.as_view"), "api/part/");
    assert_eq!(
        path_of(&served, "SupplierPartList.as_view"),
        "api/company/part/",
        "not `part/`, where the false edge of issue #122 was drawn"
    );
    assert_eq!(path_of(&served, "InfoView.as_view"), "api/");
    assert!(marked(INVENTREE).is_empty(), "{:?}", marked(INVENTREE));
}

/// Python reads a dotted name through what the file binds its first part to.
/// Every import form that binds it to a module composes; the list and the
/// module it names are both found.
#[test]
fn a_dotted_include_composes_through_every_import_form() {
    let shop_urls = (
        "shop/urls.py",
        r#"
urlpatterns = [path("items/", ItemList.as_view())]
urlpatterns += [path("more/", More.as_view())]
"#,
    );
    let shop_api = (
        "shop/api.py",
        r#"api_urls = [path("list/", ApiList.as_view())]"#,
    );
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        // (conf file, conf source, handler, expected path, what it shows)
        (
            "proj/urls.py",
            "import shop.urls\nurlpatterns = [path(\"shop/\", include(shop.urls))]",
            "ItemList.as_view",
            "shop/items/",
            "`import a.b`, then the module",
        ),
        (
            "proj/urls.py",
            "import shop.urls as su\nurlpatterns = [path(\"shop/\", include(su))]",
            "ItemList.as_view",
            "shop/items/",
            "`import a.b as c`, then `c`",
        ),
        (
            "proj/urls.py",
            "import shop.urls as su\nurlpatterns = [path(\"shop/\", include(su.urlpatterns))]",
            "More.as_view",
            "shop/more/",
            "`c.urlpatterns` is the whole module, entries appended later included",
        ),
        (
            "proj/urls.py",
            "import shop.urls\nurlpatterns = [path(\"shop/\", include(shop.urls.urlpatterns))]",
            "More.as_view",
            "shop/more/",
            "`a.b.urlpatterns` likewise",
        ),
        (
            "proj/urls.py",
            "from shop import api\nurlpatterns = [path(\"shop/\", include(api.api_urls))]",
            "ApiList.as_view",
            "shop/list/",
            "`from p import m`, then a list in `m`",
        ),
        (
            "proj/urls.py",
            "import shop.api\nurlpatterns = [path(\"shop/\", include(shop.api.api_urls))]",
            "ApiList.as_view",
            "shop/list/",
            "`import a.b`, then a list in `a.b`",
        ),
        (
            "shop/root_urls.py",
            "from . import api\nurlpatterns = [path(\"shop/\", include(api.api_urls))]",
            "ApiList.as_view",
            "shop/list/",
            "a relative `from . import m`",
        ),
    ];
    for (conf, source, handler, expected, shows) in cases {
        let files = [(*conf, *source), shop_urls, shop_api];
        assert_eq!(
            path_of(&served(&files), handler),
            *expected,
            "{shows}: {source}"
        );
        assert!(
            !marked(&files).contains(&(*handler).to_owned()),
            "{shows}: {source}"
        );
    }
}

/// `include(api.urls)` where `api` is a local router, or a name nothing binds,
/// mounts nothing — however well `api/urls.py` would fit the suffix.
#[test]
fn a_dotted_include_through_an_object_or_an_unbound_name_mounts_nothing() {
    for head in [
        "from rest_framework import routers\napi = routers.DefaultRouter()",
        "from .routing import api",
        // `billing/__init__.py` declares `api`, so Python's `from billing
        // import api` is that object, not the `billing/api/` package.
        "from billing import api",
        "",
    ] {
        let conf = format!(
            "{head}\nurlpatterns = [\n    path(\"api/\", include(api.urls)),\n    \
             path(\"billing/\", include(\"billing.api.urls\")),\n]"
        );
        let files = [
            ("proj/urls.py", conf.as_str()),
            ("proj/routing.py", "api = Api()"),
            ("billing/__init__.py", "api = Api()"),
            (
                "billing/api/urls.py",
                r#"urlpatterns = [path("invoices/", InvoiceList.as_view())]"#,
            ),
        ];
        assert_eq!(
            path_of(&served(&files), "InvoiceList.as_view"),
            "billing/invoices/",
            "mounted once, not twice: {head:?}"
        );
        assert!(marked(&files).is_empty(), "{head:?}: {:?}", marked(&files));
    }
}

/// A name imported and then rebound to an object is the object, as Python
/// reads it, so `include(api.urls)` mounts nothing even though `shop/api/`
/// is a package with a `urls` module.
#[test]
fn an_imported_name_rebound_to_an_object_mounts_nothing() {
    let files = [
        (
            "proj/urls.py",
            "from shop import api
api = Api()
urlpatterns = [path(\"api/\", include(api.urls))]",
        ),
        (
            "shop/api/urls.py",
            r#"urlpatterns = [path("invoices/", InvoiceList.as_view())]"#,
        ),
    ];
    assert_eq!(path_of(&served(&files), "InvoiceList.as_view"), "invoices/");
}

/// A test URL conf that includes the root conf by module reference does not
/// make the project's routes unknown: the mount composes.
#[test]
fn a_test_conf_including_the_root_conf_by_module_keeps_it_composed() {
    let files = [
        (
            "proj/urls.py",
            r#"urlpatterns = [path("shop/", include("shop.urls"))]"#,
        ),
        (
            "shop/urls.py",
            r#"urlpatterns = [path("items/", ItemList.as_view())]"#,
        ),
        (
            "tests/urls.py",
            r#"
import proj.urls
urlpatterns = [path("", include(proj.urls)), path("only/", Only.as_view())]
"#,
        ),
    ];
    assert_eq!(path_of(&served(&files), "ItemList.as_view"), "shop/items/");
    assert!(marked(&files).is_empty(), "{:?}", marked(&files));
}

/// Django serves a list spliced into `urlpatterns` by `+`, `+=`, `.extend` or
/// a spread exactly where `urlpatterns` is served.
#[test]
fn a_list_spliced_into_urlpatterns_is_served_where_urlpatterns_is() {
    let lists = [
        (
            "shop/api.py",
            r#"api_urls = [path("items/", ItemList.as_view())]"#,
        ),
        (
            "blog/api.py",
            r#"
blog_urls = [path("posts/", PostList.as_view())]
feed_urls = [path("feed/", Feed.as_view())]
"#,
        ),
    ];
    let splices = r#"
from django.conf.urls.static import static
from shop.api import api_urls
import blog.api
urlpatterns = [path("", Home.as_view())] + api_urls + static("/media/")
urlpatterns.extend(blog.api.blog_urls)
urlpatterns += [*blog.api.feed_urls]
"#;
    let at_root = [("proj/urls.py", splices), lists[0], lists[1]];
    let served_at_root = served(&at_root);
    for (handler, path) in [
        ("ItemList.as_view", "items/"),
        ("PostList.as_view", "posts/"),
        ("Feed.as_view", "feed/"),
    ] {
        assert_eq!(path_of(&served_at_root, handler), path);
    }
    assert!(marked(&at_root).is_empty(), "{:?}", marked(&at_root));

    // Spliced into a conf that is itself mounted, the lists take its prefix.
    let mounted = [
        (
            "config/urls.py",
            r#"urlpatterns = [path("api/", include("proj.urls"))]"#,
        ),
        ("proj/urls.py", splices),
        lists[0],
        lists[1],
    ];
    let served_mounted = served(&mounted);
    assert_eq!(path_of(&served_mounted, "ItemList.as_view"), "api/items/");
    assert_eq!(path_of(&served_mounted, "Feed.as_view"), "api/feed/");
    assert!(marked(&mounted).is_empty(), "{:?}", marked(&mounted));
}

/// A conf that gets `urlpatterns` by import, or by a star import of a conf
/// that defines it, can be `ROOT_URLCONF`. A star import of a module that
/// binds no `urlpatterns` does not make a list module one.
#[test]
fn a_conf_that_imports_urlpatterns_can_be_the_root() {
    let files = [
        (
            "config/urls_base.py",
            r#"urlpatterns = [path("base/", Base.as_view())]"#,
        ),
        (
            "config/urls_dev.py",
            r#"
from config.urls_base import urlpatterns
urlpatterns += [path("debug/", Debug.as_view())]
"#,
        ),
        (
            "config/urls_local.py",
            r#"
from config.urls_base import *
urlpatterns += [path("local/", Local.as_view())]
"#,
        ),
        (
            "shop/list_urls.py",
            r#"
from shop.views import *
shop_urls = [path("items/", ItemList.as_view())]
"#,
        ),
        ("shop/views.py", "class ItemList: pass"),
    ];
    assert_eq!(marked(&files), vec!["ItemList.as_view".to_owned()]);
}

#[test]
fn an_unmounted_conf_that_defines_urlpatterns_is_still_a_root() {
    for source in [
        r#"urlpatterns = [path("health/", views.health)]"#,
        r#"urlpatterns: list = [path("health/", views.health)]"#,
    ] {
        let files = [("proj/urls.py", source)];
        assert_eq!(
            prefix_of(&files, "proj/urls.py", "views.health"),
            PrefixResolution::Known {
                prefix: String::new(),
                chain: Vec::new(),
                rests_on: Vec::new(),
            },
            "{source}"
        );
        assert_eq!(
            serving_of(&files, "proj/urls.py", "views.health"),
            vec![Some(String::new())]
        );
        assert!(marked(&files).is_empty());
    }
}

/// A list module mounted by something this analysis cannot resolve
/// (`include(api.get_urls())`): Django serves a module on its own only as
/// `ROOT_URLCONF`, which binds `urlpatterns`, so this one is mounted
/// somewhere unknown.
const UNRESOLVED: &[(&str, &str)] = &[
    (
        "proj/urls.py",
        r#"
from django.urls import include, path
from shop import api
urlpatterns = [
    path("", Home.as_view()),
    path("items/<str:slug>/", BySlug.as_view()),
    path("items/latest/", Latest.as_view()),
    path("shop/", include(api.get_urls())),
]
"#,
    ),
    (
        "shop/api.py",
        r#"
from django.urls import include, path
item_urls = [
    path("<slug:pk>/", ItemDetail.as_view()),
    path("all/", AllItems.as_view()),
]
shop_urls = [
    path("items/", include(item_urls)),
    path("", ShopIndex.as_view()),
]
"#,
    ),
];

/// Placement is where the analysis always put such an entry — the module is
/// placed as a root and the known lower part of the chain still composes —
/// but nothing says the entry is served there, so it is marked.
#[test]
fn an_entry_under_an_unresolved_mount_keeps_its_placement_and_is_marked() {
    let served = served(UNRESOLVED);
    assert_eq!(
        path_of(&served, "ItemDetail.as_view"),
        "items/<slug:pk>/",
        "the known lower chain composes, as before issue #122"
    );
    assert_eq!(path_of(&served, "ShopIndex.as_view"), "");
    assert_eq!(
        serving_of(UNRESOLVED, "shop/api.py", "ItemDetail.as_view"),
        vec![None]
    );
    assert_eq!(path_of(&served, "AllItems.as_view"), "items/all/");

    // Marking is idempotent: a route marked twice carries the note once.
    let parsed = analyze(UNRESOLVED);
    let modules = ModuleIndex::build(&parsed);
    let index = UrlConfIndex::build(&parsed, &modules);
    let shop = parsed
        .iter()
        .find(|f| f.path == "shop/api.py")
        .expect("file");
    let route = &shop.routes[0];
    let once = index.mark_unknown_prefix(
        &shop.path,
        route,
        normalize_route_declaration(route, &shop.path, shop.language),
    );
    let twice = index.mark_unknown_prefix(&shop.path, route, once);
    assert_eq!(
        twice
            .notes
            .iter()
            .filter(|n| **n == NormalizationNote::MountPrefixUnknown)
            .count(),
        1
    );
    assert_eq!(
        marked(UNRESOLVED),
        vec![
            "AllItems.as_view".to_owned(),
            "ItemDetail.as_view".to_owned(),
            "ShopIndex.as_view".to_owned()
        ]
    );
}

/// Matches the one client call in `client` against every route in `files`,
/// composed through URL confs and marked as `pipeline::resolve` does
/// (`FastAPI` routers are not composed here).
fn match_one(files: &[(&str, &str)], client: &str) -> MatchResult {
    let routes = RouteIndex::build(canonical_routes(files));
    let parsed = analyze(files);
    let web = parsed
        .iter()
        .find(|f| f.path == client)
        .expect("client file");
    let call = normalize_client_call(&web.http_calls[0], &web.path, web.language);
    match_client(&call, &routes)
}

fn with_client<'a>(files: &[(&'a str, &'a str)], call: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut files = files.to_vec();
    files.push(("web/client.ts", call));
    files
}

/// Review findings B1/E1 (issue #122): the marked entry is the best candidate
/// where it is placed. The call is refused with its reason, and the less
/// specific route behind it is not promoted into an edge. Placing the entry
/// at its bare written path `all/`, as the first fix did, left `BySlug` as
/// the only candidate and made it a Strong false edge.
#[test]
fn a_marked_best_candidate_is_refused_and_no_rival_is_promoted() {
    let files = with_client(
        UNRESOLVED,
        r#"import axios from "axios"; export const f = () => axios.get("/items/all/");"#,
    );
    let result = match_one(&files, "web/client.ts");
    assert_eq!(result.status, MatchStatus::Unsupported, "{result:?}");
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::RoutePrefixUnknown)
    );
    assert!(result.accepted().is_none());
    assert_eq!(
        result.candidates[0].route.provenance.handler.as_deref(),
        Some("AllItems.as_view"),
        "the refused candidate is kept as evidence"
    );
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.route.provenance.handler.as_deref() == Some("BySlug.as_view")),
        "the rival was weighed, and not accepted"
    );
}

/// The control: a known route that outranks a marked rival is joined as
/// before. Only the best candidate's mark refuses a call.
#[test]
fn a_known_route_that_outranks_a_marked_rival_still_matches() {
    let files = with_client(
        UNRESOLVED,
        r#"import axios from "axios"; export const f = () => axios.get("/items/latest/");"#,
    );
    let result = match_one(&files, "web/client.ts");
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.route.provenance.handler.as_deref() == Some("ItemDetail.as_view")),
        "the marked route is a rival here: {result:?}"
    );
    assert_eq!(
        result
            .accepted()
            .and_then(|c| c.route.provenance.handler.as_deref()),
        Some("Latest.as_view"),
        "{result:?}"
    );
}

/// A marked route that ties with a known one keeps the result ambiguous;
/// the known route is not promoted.
#[test]
fn a_marked_route_still_rivals_so_an_ambiguity_stays_ambiguous() {
    let files = with_client(
        UNRESOLVED,
        r#"import axios from "axios"; export const f = () => axios.get("/items/5/");"#,
    );
    let result = match_one(&files, "web/client.ts");
    assert_eq!(result.status, MatchStatus::Ambiguous, "{result:?}");
    assert!(result.accepted().is_none());
}

/// Review finding E6: a module mounted at `""` and at `v1/` is served at its
/// written path, so it is not marked, and a request to that path is joined.
/// Mounted only under other prefixes, its written path is not served.
#[test]
fn a_module_mounted_twice_is_marked_only_when_no_mount_serves_it_as_written() {
    let call = r#"import axios from "axios"; export const f = () => axios.get("/items/");"#;
    let shop = (
        "shop/urls.py",
        r#"urlpatterns = [path("items/", ItemList.as_view())]"#,
    );
    let at_root_and_v1 = with_client(
        &[
            (
                "proj/urls.py",
                r#"urlpatterns = [path("", include("shop.urls")), path("v1/", include("shop.urls"))]"#,
            ),
            shop,
        ],
        call,
    );
    assert_eq!(
        serving_of(&at_root_and_v1, "shop/urls.py", "ItemList.as_view"),
        vec![Some(String::new()), Some("v1/".to_owned())]
    );
    assert!(marked(&at_root_and_v1).is_empty());
    let result = match_one(&at_root_and_v1, "web/client.ts");
    assert!(result.accepted().is_some(), "{result:?}");

    // The same for a list mounted twice.
    let list_at_root_and_v1 = with_client(
        &[
            (
                "proj/urls.py",
                r#"
from shop.api import api_urls
urlpatterns = [path("", include(api_urls)), path("v1/", include(api_urls))]
"#,
            ),
            (
                "shop/api.py",
                r#"api_urls = [path("items/", ItemList.as_view())]"#,
            ),
        ],
        call,
    );
    assert_eq!(
        serving_of(&list_at_root_and_v1, "shop/api.py", "ItemList.as_view"),
        vec![Some(String::new()), Some("v1/".to_owned())]
    );
    assert!(marked(&list_at_root_and_v1).is_empty());
    assert!(
        match_one(&list_at_root_and_v1, "web/client.ts")
            .accepted()
            .is_some()
    );

    let at_a_and_b = with_client(
        &[
            (
                "proj/urls.py",
                r#"urlpatterns = [path("a/", include("shop.urls")), path("b/", include("shop.urls"))]"#,
            ),
            shop,
        ],
        call,
    );
    assert_eq!(marked(&at_a_and_b), vec!["ItemList.as_view".to_owned()]);
    let result = match_one(&at_a_and_b, "web/client.ts");
    assert_eq!(
        result.unsupported_reason,
        Some(UnsupportedReason::RoutePrefixUnknown),
        "{result:?}"
    );
}

/// A regex or variable mount prefix is unknown, so the entries below it are
/// marked; a cycle likewise.
#[test]
fn an_unreadable_mount_prefix_or_a_cycle_marks_the_entries_below_it() {
    let shop = (
        "shop/urls.py",
        r#"urlpatterns = [path("items/", ItemList.as_view())]"#,
    );
    for conf in [
        r#"urlpatterns = [re_path(r"^(?P<version>v[0-9]+)/", include("shop.urls"))]"#,
        r#"urlpatterns = [path(PREFIX, include("shop.urls"))]"#,
    ] {
        let files = [("proj/urls.py", conf), shop];
        assert_eq!(
            serving_of(&files, "shop/urls.py", "ItemList.as_view"),
            vec![None],
            "{conf}"
        );
        assert_eq!(
            marked(&files),
            vec!["ItemList.as_view".to_owned()],
            "{conf}"
        );
    }
    let cycle = [
        (
            "proj/a.py",
            r#"a_urls = [path("a/", include("proj.b")), path("x/", X.as_view())]"#,
        ),
        (
            "proj/b.py",
            r#"urlpatterns = [path("b/", include("proj.a"))]"#,
        ),
    ];
    assert_eq!(serving_of(&cycle, "proj/a.py", "X.as_view"), vec![None]);
    assert_eq!(marked(&cycle), vec!["X.as_view".to_owned()]);
}

/// Two chains that meet again higher up are both followed: a diamond is not
/// a cycle.
#[test]
fn every_chain_to_an_entry_is_followed() {
    let files = [
        (
            "proj/urls.py",
            r#"urlpatterns = [path("x/", include("proj.left")), path("y/", include("proj.right"))]"#,
        ),
        (
            "proj/left.py",
            r#"urlpatterns = [path("l/", include("proj.leaf"))]"#,
        ),
        (
            "proj/right.py",
            r#"urlpatterns = [path("r/", include("proj.leaf"))]"#,
        ),
        ("proj/leaf.py", r#"urlpatterns = [path("z/", Z.as_view())]"#),
    ];
    assert_eq!(
        serving_of(&files, "proj/leaf.py", "Z.as_view"),
        vec![Some("x/l/".to_owned()), Some("y/r/".to_owned())]
    );
    assert_eq!(marked(&files), vec!["Z.as_view".to_owned()]);
}

/// A diamond: both chains to the leaf pass through the same mount higher up.
/// Each is followed, the place they share is walked once, and the leaf is
/// placed where both agree.
#[test]
fn a_diamond_is_followed_through_the_place_both_chains_share() {
    let files = with_client(
        &[
            (
                "proj/urls.py",
                r#"urlpatterns = [path("api/", include("proj.mid"))]"#,
            ),
            (
                "proj/mid.py",
                r#"mid_urls = [path("", include("proj.left")), path("", include("proj.right"))]"#,
            ),
            (
                "proj/left.py",
                r#"left_urls = [path("v/", include("proj.leaf"))]"#,
            ),
            (
                "proj/right.py",
                r#"right_urls = [path("v/", include("proj.leaf"))]"#,
            ),
            ("proj/leaf.py", r#"leaf_urls = [path("z/", Z.as_view())]"#),
        ],
        r#"import axios from "axios"; export const f = () => axios.get("/api/v/z/");"#,
    );
    assert_eq!(
        serving_of(&files, "proj/leaf.py", "Z.as_view"),
        vec![Some("api/v/".to_owned())]
    );
    assert_eq!(
        prefix_of(&files, "proj/leaf.py", "Z.as_view").known(),
        Some("api/v/")
    );
    assert!(marked(&files).is_empty());
    assert!(match_one(&files, "web/client.ts").accepted().is_some());
}

/// Review findings A1/D3 (issue #122): a module every mount places under the
/// same prefix is placed there. Two test confs that splice the root conf
/// give it two parents, both roots, so its includes still compose.
#[test]
fn a_module_every_mount_places_alike_is_placed_there() {
    let files = with_client(
        &[
            (
                "proj/urls.py",
                r#"urlpatterns = [path("api/shop/", include("shop.urls"))]"#,
            ),
            (
                "shop/urls.py",
                r#"urlpatterns = [path("items/", Items.as_view())]"#,
            ),
            (
                "tests/urls_a.py",
                r#"
from proj.urls import urlpatterns as base_urlpatterns
urlpatterns = base_urlpatterns + [path("t/", T.as_view())]
"#,
            ),
            (
                "tests/urls_b.py",
                r"
import proj.urls
urlpatterns = []
urlpatterns += proj.urls.urlpatterns
",
            ),
        ],
        r#"import axios from "axios"; export const f = () => axios.get("/api/shop/items/");"#,
    );
    assert_eq!(
        prefix_of(&files, "shop/urls.py", "Items.as_view").known(),
        Some("api/shop/")
    );
    assert!(marked(&files).is_empty());
    assert_eq!(
        match_one(&files, "web/client.ts").status,
        MatchStatus::Strong
    );
}

/// Review finding A2 (issue #122): `urlpatterns += apipatterns` in a test
/// module (`InvenTree`'s `test_serializers.py`) mounts the production list a
/// second time, at the root. Production mounts it under `api/`, so only that
/// mount places it, and the bare path only the test conf serves is never
/// joined.
#[test]
fn a_test_conf_splicing_a_production_list_does_not_move_it() {
    let conf = [
        (
            "proj/urls.py",
            r#"
apipatterns = [path("company/", include("company.api")), path("search/", Search.as_view())]
urlpatterns = [path("api/", include(apipatterns))]
"#,
        ),
        (
            "company/api.py",
            r#"urlpatterns = [path("part/", PartList.as_view())]"#,
        ),
        // A test conf that mounts the production module somewhere else too.
        (
            "tests/urls.py",
            r#"urlpatterns = [path("", include("company.api"))]"#,
        ),
        (
            "proj/test_serializers.py",
            r#"
from proj.urls import apipatterns
urlpatterns = [path("x/", X.as_view())]
urlpatterns += apipatterns
"#,
        ),
    ];
    assert_eq!(
        prefix_of(&conf, "proj/urls.py", "Search.as_view").known(),
        Some("api/")
    );
    assert_eq!(
        prefix_of(&conf, "company/api.py", "PartList.as_view").known(),
        Some("api/company/")
    );
    assert!(marked(&conf).is_empty());
    for (path, status) in [
        ("/api/search/", MatchStatus::Strong),
        ("/api/company/part/", MatchStatus::Strong),
        ("/search/", MatchStatus::NoMatch),
        ("/part/", MatchStatus::NoMatch),
    ] {
        let call =
            format!(r#"import axios from "axios"; export const f = () => axios.get("{path}");"#);
        let files = with_client(&conf, &call);
        let result = match_one(&files, "web/client.ts");
        assert_eq!(result.status, status, "{path}: {result:?}");
    }
}

/// Review finding A3 (issue #122): Python binds a name to the last import
/// before its use. `import urls.helpers` binds `urls` to the top-level
/// package; `from shop import urls` after it rebinds it to `shop.urls`.
#[test]
fn the_last_import_before_a_mount_binds_its_name() {
    let files = [
        (
            "proj/urls.py",
            r#"
import urls.helpers
from shop import urls
urlpatterns = [path("shop/", include(urls))]
"#,
        ),
        (
            "shop/urls/__init__.py",
            r#"urlpatterns = [path("items/", Items.as_view())]"#,
        ),
    ];
    assert_eq!(
        prefix_of(&files, "shop/urls/__init__.py", "Items.as_view").known(),
        Some("shop/")
    );
    assert!(marked(&files).is_empty());
}

/// Review finding A4 (issue #122): an import inside a function binds nothing
/// at module level, so it is no evidence the module could be `ROOT_URLCONF`.
#[test]
fn an_import_inside_a_function_is_not_root_evidence() {
    let files = [
        (
            "proj/urls.py",
            r#"urlpatterns = [path("shop/", include(shop_urls_from_settings()))]"#,
        ),
        (
            "shop/api.py",
            r#"
def debug_patterns():
    from proj.urls import urlpatterns
    return urlpatterns

shop_urls = [path("cart/", Cart.as_view())]
"#,
        ),
    ];
    assert_eq!(
        serving_of(&files, "shop/api.py", "Cart.as_view"),
        vec![None]
    );
    assert_eq!(marked(&files), vec!["Cart.as_view".to_owned()]);
}

/// Review finding D2 (issue #122): a name bound both by an import and by an
/// assignment — an optional app's `except ImportError` fallback, or a list
/// extended after importing it — mounts both lists, since either may be the
/// one served.
#[test]
fn a_name_bound_by_an_import_and_an_assignment_mounts_both() {
    let optional = [
        (
            "proj/urls.py",
            r#"
try:
    from extras.urls import extra_urls
except ImportError:
    extra_urls = []
urlpatterns = [path("", Home.as_view())]
urlpatterns += extra_urls
"#,
        ),
        (
            "extras/urls.py",
            r#"extra_urls = [path("extras/", Extras.as_view())]"#,
        ),
    ];
    assert_eq!(
        serving_of(&optional, "extras/urls.py", "Extras.as_view"),
        vec![Some(String::new())]
    );
    assert!(marked(&optional).is_empty());

    let rebound = [
        (
            "proj/urls.py",
            r#"
from shop.api import api_urls
api_urls = api_urls + [path("local/", Local.as_view())]
urlpatterns = []
urlpatterns += api_urls
"#,
        ),
        (
            "shop/api.py",
            r#"api_urls = [path("items/", Items.as_view())]"#,
        ),
    ];
    assert_eq!(
        serving_of(&rebound, "shop/api.py", "Items.as_view"),
        vec![Some(String::new())]
    );
    assert!(marked(&rebound).is_empty());
}

/// Review finding A7 (issue #122): with `c = Router()` in `pkg/__init__.py`,
/// Python reads `pkg.c.urls` as the router's attribute, not the submodule
/// `pkg/c.py`, so the include mounts nothing.
#[test]
fn a_package_attribute_in_the_middle_of_a_dotted_include_is_an_object() {
    let files = [
        (
            "proj/urls.py",
            r#"
import pkg
urlpatterns = [path("c/", include(pkg.c.urls))]
"#,
        ),
        ("pkg/__init__.py", "c = Router()"),
        ("pkg/c.py", r#"urls = [path("x/", X.as_view())]"#),
    ];
    assert_eq!(serving_of(&files, "pkg/c.py", "X.as_view"), vec![None]);
    assert_eq!(marked(&files), vec!["X.as_view".to_owned()]);
}

/// A module that star-imports `urlpatterns` from four modules away can be the
/// root; five away is not followed, and a star-import cycle ends.
#[test]
fn star_imports_are_followed_four_deep_and_a_cycle_ends() {
    let chain = |depth: usize| -> Vec<(String, String)> {
        let mut files = vec![(
            "proj/urls.py".to_owned(),
            "from proj.s1 import *\nextra = [path(\"x/\", X.as_view())]".to_owned(),
        )];
        for i in 1..depth {
            files.push((
                format!("proj/s{i}.py"),
                format!("from proj.s{} import *", i + 1),
            ));
        }
        files.push((format!("proj/s{depth}.py"), "urlpatterns = []".to_owned()));
        files
    };
    for (depth, root) in [(4, true), (5, false)] {
        let owned = chain(depth);
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        let expected = if root {
            vec![Some(String::new())]
        } else {
            vec![None]
        };
        assert_eq!(
            serving_of(&files, "proj/urls.py", "X.as_view"),
            expected,
            "{depth} star imports away"
        );
    }
    let cycle = [
        (
            "proj/a.py",
            "from proj.b import *\nextra = [path(\"x/\", X.as_view())]",
        ),
        ("proj/b.py", "from proj.a import *"),
    ];
    assert_eq!(serving_of(&cycle, "proj/a.py", "X.as_view"), vec![None]);
}

/// More distinct serving prefixes than an entry could be checked against are
/// given up as unknown.
#[test]
fn more_than_sixty_four_serving_prefixes_are_unknown() {
    let shop = (
        "shop/urls.py",
        r#"urlpatterns = [path("items/", Items.as_view())]"#,
    );
    for (mounts, expected) in [(64, 64), (65, 1)] {
        let entries: Vec<String> = (0..mounts)
            .map(|i| format!(r#"path("p{i}/", include("shop.urls"))"#))
            .collect();
        let conf = format!("urlpatterns = [{}]", entries.join(", "));
        let files = [("proj/urls.py", conf.as_str()), shop];
        let serving = serving_of(&files, "shop/urls.py", "Items.as_view");
        assert_eq!(serving.len(), expected, "{mounts} mounts");
        if expected == 1 {
            assert_eq!(serving, vec![None]);
        }
    }
}

/// Review finding A6 (issue #122): a module mounted three times at each of ten
/// levels is reached by 59 049 chains, which all agree. Each walk keeps what
/// every place resolved to, so it is walked once; that is for speed only, and
/// this test pins the answer, not the time.
#[test]
fn a_place_many_chains_pass_through_composes_to_one_prefix() {
    let mut owned: Vec<(String, String)> = (0..10)
        .map(|i| {
            let next = format!(r#"path("a/", include("proj.l{}"))"#, i + 1);
            (
                format!("proj/l{i}.py"),
                format!("urlpatterns = [{next}, {next}, {next}]"),
            )
        })
        .collect();
    owned.push((
        "proj/l10.py".to_owned(),
        r#"urlpatterns = [path("z/", Z.as_view())]"#.to_owned(),
    ));
    let files: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let prefix = "a/".repeat(10);
    assert_eq!(
        serving_of(&files, "proj/l10.py", "Z.as_view"),
        vec![Some(prefix.clone())]
    );
    assert_eq!(
        prefix_of(&files, "proj/l10.py", "Z.as_view").known(),
        Some(prefix.as_str())
    );
    assert!(marked(&files).is_empty());
}

/// `InvenTree`'s SCIM module: `urlpatterns = scim_urls`, mounted by a dotted
/// include inside a list spliced into the root conf, which
/// `test_serializers.py` splices too. The test module's splice does not count,
/// so the entries are placed under `scim/v2/`.
#[test]
fn a_module_whose_urlpatterns_is_its_own_list_composes() {
    let files = [
        (
            "InvenTree/urls.py",
            r"
import scim.api
backendpatterns = [path('scim/v2/', include(scim.api))]
urlpatterns = []
urlpatterns += backendpatterns
",
        ),
        (
            "scim/api.py",
            r"
scim_urls = [path('Users', UsersView.as_view())]
urlpatterns = scim_urls
",
        ),
        (
            "InvenTree/test_serializers.py",
            r"
from InvenTree.urls import backendpatterns
urlpatterns = [path('x/', X.as_view())]
urlpatterns += backendpatterns
",
        ),
    ];
    assert_eq!(
        prefix_of(&files, "scim/api.py", "UsersView.as_view").known(),
        Some("scim/v2/")
    );
    assert!(marked(&files).is_empty());
}

/// Review finding A1 (issue #122, third review): production reaches a list
/// only through its module (`urlpatterns = format_suffix_patterns(item_urls)`,
/// which mounts nothing), and a test module splices the list itself. The
/// test module's splice does not move it to the root.
#[test]
fn a_test_module_splicing_a_list_production_reaches_through_its_module_does_not_move_it() {
    for (owner, splice) in [
        (
            "shop/tests/test_views.py",
            "from shop.urls import item_urls\nurlpatterns = []\nurlpatterns += item_urls",
        ),
        (
            "shop/tests.py",
            "import shop.urls\nurlpatterns = [*shop.urls.item_urls]",
        ),
        (
            "shop/test/urls.py",
            "from shop.urls import item_urls\nurlpatterns = [path(\"x/\", X.as_view())] + item_urls",
        ),
        (
            "shop/testcases.py",
            "from shop.urls import item_urls\nurlpatterns = []\nurlpatterns.extend(item_urls)",
        ),
        (
            "shop/urls_test.py",
            "from shop.urls import item_urls\nurlpatterns = []\nurlpatterns += item_urls",
        ),
        (
            "shop/api_tests.py",
            "from shop.urls import item_urls\nurlpatterns = []\nurlpatterns += item_urls",
        ),
        (
            "conftest.py",
            "from shop.urls import item_urls\nurlpatterns = []\nurlpatterns += item_urls",
        ),
    ] {
        let conf = [
            (
                "proj/urls.py",
                r#"urlpatterns = [path("api/shop/", include("shop.urls"))]"#,
            ),
            (
                "shop/urls.py",
                r#"
item_urls = [path("items/", Items.as_view())]
urlpatterns = format_suffix_patterns(item_urls)
"#,
            ),
            (owner, splice),
        ];
        assert_eq!(
            prefix_of(&conf, "shop/urls.py", "Items.as_view").known(),
            Some("api/shop/"),
            "{owner}"
        );
        for (path, status) in [
            ("/api/shop/items/", MatchStatus::Strong),
            ("/items/", MatchStatus::NoMatch),
        ] {
            let call = format!(
                r#"import axios from "axios"; export const f = () => axios.get("{path}");"#
            );
            let files = with_client(&conf, &call);
            let result = match_one(&files, "web/client.ts");
            assert_eq!(result.status, status, "{owner} {path}: {result:?}");
        }
    }
}

/// Review findings A3 and D3 (issue #122, third review) and A2, A3, D2, D3
/// (fourth review): production code only test modules mount under a prefix
/// — the root conf a test conf wraps at `testing/`, a reusable app its test
/// conf mounts, what a production module named like a test mounts — is
/// served where settings say, which this analysis does not read. Its entries
/// are marked and never joined, at the test prefix or at the root.
#[test]
fn production_code_only_test_modules_mount_is_marked() {
    let wrapped_root = vec![
        (
            "proj/urls.py",
            r#"urlpatterns = [path("items/", Items.as_view()), path("api/", include("shop.urls"))]"#,
        ),
        (
            "shop/urls.py",
            r#"urlpatterns = [path("cart/", Cart.as_view())]"#,
        ),
        (
            "proj/tests/urls.py",
            r#"urlpatterns = [path("testing/", include("proj.urls"))]"#,
        ),
        (
            "proj/tests/urls_alt.py",
            "import proj.urls
urlpatterns = [path(\"testing/\", include(proj.urls))]",
        ),
    ];
    let reusable = vec![
        (
            "myapp/urls.py",
            r#"urlpatterns = [path("widgets/", Widgets.as_view())]"#,
        ),
        (
            "tests/urls.py",
            r#"urlpatterns = [path("api/", include("myapp.urls"))]"#,
        ),
    ];
    let named_like_a_test = vec![
        (
            "proj/urls.py",
            r#"urlpatterns = [path("qa/", include("proj.testing"))]"#,
        ),
        (
            "proj/testing.py",
            r#"urlpatterns = [path("runs/", include("runs.urls"))]"#,
        ),
        (
            "runs/urls.py",
            r#"urlpatterns = [path("history/", History.as_view())]"#,
        ),
    ];
    for (conf, paths) in [
        (
            &wrapped_root,
            &[
                "/items/",
                "/testing/items/",
                "/api/cart/",
                "/testing/api/cart/",
            ][..],
        ),
        (&reusable, &["/widgets/", "/api/widgets/"][..]),
        (&named_like_a_test, &["/history/", "/qa/runs/history/"][..]),
    ] {
        assert!(!marked(conf).is_empty(), "{conf:?}");
        for path in paths {
            let call = format!(
                r#"import axios from "axios"; export const f = () => axios.get("{path}");"#
            );
            let files = with_client(conf, &call);
            let result = match_one(&files, "web/client.ts");
            assert!(
                !matches!(result.status, MatchStatus::Exact | MatchStatus::Strong),
                "{path}: {result:?}"
            );
        }
    }
}

/// Review findings A2 and D1 (issue #122, third review): two imports of one
/// name in `try`/`except ImportError` or `if`/`else` are alternatives, and
/// this analysis cannot tell which runs. Every module they bind is mounted
/// where the name is used, so neither is left looking like a root.
#[test]
fn imports_that_are_alternatives_mount_every_module_they_bind() {
    for head in [
        "try:\n    import shop.api_fast as shop_api\nexcept ImportError:\n    import shop.api_compat as shop_api",
        "if settings.FAST:\n    from shop import api_fast as shop_api\nelse:\n    from shop import api_compat as shop_api",
    ] {
        let conf =
            format!("{head}\nurlpatterns = [path(\"api/shop/\", include(shop_api.shop_urls))]");
        let files = [
            ("proj/urls.py", conf.as_str()),
            (
                "shop/api_fast.py",
                r#"shop_urls = [path("cart/", FastCart.as_view()), path("fast/", Fast.as_view())]"#,
            ),
            (
                "shop/api_compat.py",
                r#"shop_urls = [path("cart/", CompatCart.as_view())]"#,
            ),
        ];
        assert_eq!(
            prefix_of(&files, "shop/api_compat.py", "CompatCart.as_view").known(),
            Some("api/shop/"),
            "{head}"
        );
        assert_eq!(
            prefix_of(&files, "shop/api_fast.py", "Fast.as_view").known(),
            Some("api/shop/"),
            "{head}"
        );
        for (path, status) in [
            ("/api/shop/cart/", MatchStatus::Ambiguous),
            ("/api/shop/fast/", MatchStatus::Strong),
            ("/cart/", MatchStatus::NoMatch),
        ] {
            let call = format!(
                r#"import axios from "axios"; export const f = () => axios.get("{path}");"#
            );
            let with = with_client(&files, &call);
            let result = match_one(&with, "web/client.ts");
            assert_eq!(result.status, status, "{head} {path}: {result:?}");
        }
    }
    // Two `from` imports of a list, spliced at the root: both lists are
    // mounted there.
    let files = [
        (
            "proj/urls.py",
            "try:\n    from ee.urls import extra_urls\nexcept ImportError:\n    from ce.urls import extra_urls\nurlpatterns = [path(\"x/\", X.as_view())]\nurlpatterns += extra_urls",
        ),
        (
            "ee/urls.py",
            r#"extra_urls = [path("ee-only/", Ee.as_view())]"#,
        ),
        (
            "ce/urls.py",
            r#"extra_urls = [path("ce-only/", Ce.as_view())]"#,
        ),
    ];
    assert!(marked(&files).is_empty(), "{:?}", marked(&files));
}

/// Review finding A5 (issue #122, third review): the right-hand side of an
/// assignment reads the binding before it, never the list being built, so
/// `urlpatterns = [path("api/", include(urlpatterns)), ...]` mounts the
/// imported module, not the root conf inside itself.
#[test]
fn a_list_that_includes_its_own_name_mounts_the_earlier_binding() {
    let conf = [
        (
            "proj/urls.py",
            r#"
from shop.urls import urlpatterns
urlpatterns = [path("api/", include(urlpatterns)), path("health/", Health.as_view())]
"#,
        ),
        (
            "shop/urls.py",
            r#"urlpatterns = [path("items/", Items.as_view())]"#,
        ),
    ];
    assert!(marked(&conf).is_empty(), "{:?}", marked(&conf));
    for (path, status) in [
        ("/health/", MatchStatus::Strong),
        ("/api/items/", MatchStatus::Strong),
        ("/items/", MatchStatus::NoMatch),
    ] {
        let call =
            format!(r#"import axios from "axios"; export const f = () => axios.get("{path}");"#);
        let files = with_client(&conf, &call);
        let result = match_one(&files, "web/client.ts");
        assert_eq!(result.status, status, "{path}: {result:?}");
    }
}

/// Review findings A4, C2 and D6 (issue #122, third review): an import inside
/// a function binds nothing at module level, so it neither changes nor
/// blocks the module-level binding of a dotted or a bare include name.
#[test]
fn an_import_inside_a_function_does_not_bind_an_include_name() {
    for (import, mount) in [
        ("from shop import api", "include(api.urls)"),
        ("from shop.api import urls", "include(urls)"),
    ] {
        let conf = format!(
            "{import}\ndef debug():\n    {}\nurlpatterns = [path(\"s/\", {mount})]",
            import.replace("shop", "debugshop")
        );
        let files = [
            ("proj/urls.py", conf.as_str()),
            (
                "shop/api/urls.py",
                r#"urlpatterns = [path("cart/", Cart.as_view())]"#,
            ),
            (
                "debugshop/api/urls.py",
                r#"urlpatterns = [path("debug/", Debug.as_view())]"#,
            ),
        ];
        assert_eq!(
            prefix_of(&files, "shop/api/urls.py", "Cart.as_view").known(),
            Some("s/"),
            "{import}"
        );
        assert_eq!(
            prefix_of(&files, "debugshop/api/urls.py", "Debug.as_view").known(),
            Some(""),
            "{import}"
        );
    }
}

/// Review finding A6 (issue #122, third review): a package that rebinds a
/// name by import (`from .v2 import api` in `pkg/__init__.py`) makes
/// `pkg.api` that object, not the `pkg/api/` package, so `include(pkg.api.urls)`
/// mounts nothing. Importing the submodule itself (`from . import api`)
/// changes nothing.
#[test]
fn a_package_attribute_rebound_by_an_import_is_not_its_submodule() {
    for (init, mounted) in [("from .v2 import api", false), ("from . import api", true)] {
        let files = [
            (
                "proj/urls.py",
                "import pkg\nurlpatterns = [path(\"api/\", include(pkg.api.urls))]",
            ),
            ("pkg/__init__.py", init),
            (
                "pkg/api/urls.py",
                r#"urlpatterns = [path("cart/", Cart.as_view())]"#,
            ),
            (
                "pkg/v2/api/urls.py",
                r#"urlpatterns = [path("cart2/", Cart2.as_view())]"#,
            ),
        ];
        let prefix = prefix_of(&files, "pkg/api/urls.py", "Cart.as_view");
        assert_eq!(
            prefix.known(),
            Some(if mounted { "api/" } else { "" }),
            "{init}"
        );
    }
}

/// Review finding C3 (issue #122, third review): a chain deeper than twelve
/// mounts is not followed, so its entries are not known to be served where
/// they are placed.
#[test]
fn a_chain_deeper_than_twelve_mounts_is_unknown() {
    let mut owned: Vec<(String, String)> = (0..14)
        .map(|i| {
            (
                format!("proj/l{i}.py"),
                format!(r#"urlpatterns = [path("a/", include("proj.l{}"))]"#, i + 1),
            )
        })
        .collect();
    owned.push((
        "proj/l14.py".to_owned(),
        r#"urlpatterns = [path("z/", Z.as_view())]"#.to_owned(),
    ));
    let files: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    assert_eq!(serving_of(&files, "proj/l14.py", "Z.as_view"), vec![None]);
    assert_eq!(marked(&files), vec!["Z.as_view".to_owned()]);
}

/// The bindings a name has where it is mounted: the module-level imports and
/// the last assignment before the mount. An import or an assignment after the
/// mount is not in force there, and a local list and an import of the same
/// name are both mounted.
#[test]
fn only_the_bindings_before_a_mount_are_mounted() {
    let files = [
        (
            "proj/urls.py",
            r#"
from shop.api import api_urls
api_urls = api_urls + [path("local/", Local.as_view())]
urlpatterns = [path("v1/", include(api_urls)), path("v2/", include(late_urls))]
from other.api import api_urls
late_urls = [path("late/", Late.as_view())]
"#,
        ),
        (
            "shop/api.py",
            r#"api_urls = [path("items/", Items.as_view())]"#,
        ),
        (
            "other/api.py",
            r#"api_urls = [path("others/", Others.as_view())]"#,
        ),
    ];
    for (file, handler, prefix) in [
        ("proj/urls.py", "Local.as_view", "v1/"),
        ("shop/api.py", "Items.as_view", "v1/"),
        ("other/api.py", "Others.as_view", ""),
        ("proj/urls.py", "Late.as_view", ""),
    ] {
        assert_eq!(
            prefix_of(&files, file, handler).known(),
            Some(prefix),
            "{handler}"
        );
    }
}

/// A test URL conf's mount of another test module still places it: only
/// production code is protected from test mounts.
#[test]
fn a_test_conf_still_places_another_test_module() {
    let files = [
        (
            "proj/tests/urls.py",
            r#"urlpatterns = [path("sub/", include("proj.tests.sub_urls"))]"#,
        ),
        (
            "proj/tests/sub_urls.py",
            r#"urlpatterns = [path("probe/", Probe.as_view())]"#,
        ),
    ];
    assert_eq!(
        prefix_of(&files, "proj/tests/sub_urls.py", "Probe.as_view").known(),
        Some("sub/")
    );
    assert!(marked(&files).is_empty());
}

/// Review findings A1 and D4 (issue #122, fourth review): assignments of one
/// name are usually alternatives (`if`/`else`, `try`/`except`, a wrapper such
/// as `format_suffix_patterns`), so every one before the mount is mounted, and
/// none is left at the root.
#[test]
fn every_local_assignment_of_a_mounted_name_is_mounted() {
    for conf in [
        "if settings.HAS_EE:
    ee_urls = [path(\"license/\", License.as_view())]
else:
    ee_urls = []
urlpatterns = [path(\"ee/\", include(ee_urls))]",
        "try:
    ee_urls = [path(\"license/\", License.as_view())]
except ImportError:
    ee_urls = []
urlpatterns = [path(\"ee/\", include(ee_urls))]",
        "ee_urls = [path(\"license/\", License.as_view())]
ee_urls = format_suffix_patterns(ee_urls)
urlpatterns = [path(\"ee/\", include(ee_urls))]",
    ] {
        let files = [("proj/urls.py", conf)];
        assert_eq!(
            prefix_of(&files, "proj/urls.py", "License.as_view").known(),
            Some("ee/"),
            "{conf}"
        );
        assert!(marked(&files).is_empty(), "{conf}");
    }
}

/// Review finding D1 (issue #122, fourth review): a mount inside a function
/// reads the module's bindings when the function is called, so a list
/// assigned after the function is the one it mounts.
#[test]
fn a_mount_inside_a_function_sees_every_module_level_binding() {
    let files = [(
        "proj/urls.py",
        r#"
def build_urlpatterns():
    return [path("api/", include(api_urls))]

api_urls = [path("items/", Items.as_view())]
urlpatterns = build_urlpatterns()
"#,
    )];
    assert_eq!(
        prefix_of(&files, "proj/urls.py", "Items.as_view").known(),
        Some("api/")
    );
}
