//! What a router prefix that is no literal is written with, and what a file
//! says of the values its settings have (#328).

use cartograph_parser::Analyzer;
use cartograph_parser::model::FileAnalysis;
use cartograph_parser::settings::{
    FieldDefault, ReadRoot, SettingClass, StatedValue, TextExpression, TextPart,
};

fn analysis(source: &str) -> FileAnalysis {
    Analyzer::new()
        .expect("grammars load")
        .analyze_source("app/main.py", source)
        .expect("source parses")
}

/// The parts, each written shortly: `'text'`, `name`, `{name}` for one that an
/// f-string formats, `$VARIABLE=default`, `?`.
fn shown(text: &TextExpression) -> String {
    let mut parts = Vec::new();
    for part in &text.parts {
        parts.push(match part {
            TextPart::Text(text) if text.is_empty() => continue,
            TextPart::Text(text) => format!("'{text}'"),
            TextPart::Read(read) if read.formatted => format!("{{{}}}", read.written()),
            TextPart::Read(read) => read.written(),
            TextPart::Environment(read) => {
                let default = read.default.as_deref().unwrap_or("?");
                format!("{}(${}={default})", read.function, read.variable)
            }
            TextPart::Unread => "?".to_owned(),
        });
    }
    parts.join(" ")
}

fn value(value: &StatedValue) -> String {
    match value {
        StatedValue::Text(text) => shown(text),
        StatedValue::Object(call) => {
            let keywords: Vec<_> = (call.keywords.iter())
                .map(|(name, text)| {
                    let text = text.as_ref().map_or("?".to_owned(), shown);
                    format!("{name}={text}")
                })
                .collect();
            let others = if call.others { ", …" } else { "" };
            format!("{}({}{others})", call.callee, keywords.join(", "))
        }
    }
}

fn prefix(written: &str) -> Option<String> {
    let source = format!("app.include_router(users, prefix={written})\n");
    let read = analysis(&source);
    let inclusion = read.router_inclusions.first().unwrap();
    assert_eq!(
        inclusion.prefix_unresolved,
        inclusion.prefix.is_none(),
        "{written}"
    );
    inclusion.prefix_expression.as_deref().map(shown)
}

#[test]
fn a_prefix_that_is_no_literal_keeps_what_it_is_written_with() {
    for (written, expected) in [
        ("PREFIX", "PREFIX"),
        ("(PREFIX)", "PREFIX"),
        ("config.API_PREFIX", "config.API_PREFIX"),
        ("settings.api.v1", "settings.api.v1"),
        ("get_settings().API", "get_settings().API"),
        ("core.get_settings().API", "core.get_settings().API"),
        ("f'{settings.API}/users'", "{settings.API} '/users'"),
        ("f'/v{VERSION}' '/users'", "'/v' {VERSION} '/users'"),
        ("PREFIX + '/users' + REST", "PREFIX '/users' REST"),
        ("f'{{x}}{A}'", "'{x}' {A}"),
        ("os.getenv('P', '/api')", "os.getenv($P=/api)"),
        (
            "os.environ.get('P', default='/api')",
            "os.environ.get($P=/api)",
        ),
        ("os.getenv('P') or '/api'", "os.getenv($P=/api)"),
        ("os.getenv('P')", "os.getenv($P=?)"),
        ("os.getenv('P', None)", "os.getenv($P=?)"),
        // What changes the text, or is not one of these, is not read.
        ("f'{API!r}'", "?"),
        ("f'{API:>8}'", "?"),
        ("f'{API=}'", "?"),
        ("settings.API.rstrip('/')", "?"),
        ("settings['API']", "?"),
        ("get_settings(True).API", "?"),
        ("os.environ['P']", "?"),
        ("os.getenv('P', DEFAULT)", "?"),
        ("os.getenv(NAME, '/api')", "?"),
        ("A if x else B", "?"),
        ("A or B", "?"),
        ("'%s/users' % A", "?"),
        ("str(A)", "?"),
    ] {
        assert_eq!(prefix(written).as_deref(), Some(expected), "{written}");
    }
    assert_eq!(prefix("'/api'"), None);
}

#[test]
fn a_prefix_that_may_be_in_a_splat_has_no_expression() {
    let read = analysis("app.include_router(users, **options)\n");
    assert!(read.router_inclusions[0].prefix_unresolved);
    assert!(read.router_inclusions[0].prefix_expression.is_none());
}

#[test]
fn every_kind_of_mount_keeps_it() {
    let source = "\
import flask_restx
from flask import Blueprint
from flask_restx import Api, Namespace
a = APIRouter(prefix=P)
b = Blueprint('b', __name__, url_prefix=P)
c = Api(app, prefix=P)
d = Namespace('d', path=P)
app.register_blueprint(b, url_prefix=P)
app.mount(P, sub)
api.add_namespace(d, path=P)
api.add_namespace(d, P)
api.add_router(P, r)
";
    let read = analysis(source);
    let routers = read
        .routers
        .iter()
        .map(|r| (r.name.as_str(), &r.prefix_expression));
    let declared: Vec<_> = routers
        .filter_map(|(name, prefix)| Some((name, shown(prefix.as_deref()?))))
        .collect();
    let expected = ["a", "b", "c", "d"].map(|name| (name, "P".to_owned()));
    assert_eq!(declared, expected);
    let mounts = read.router_inclusions.iter();
    let mounts: Vec<_> = mounts
        .filter_map(|i| i.prefix_expression.as_deref())
        .map(shown)
        .collect();
    assert_eq!(mounts, ["P"; 5]);
}

#[test]
fn a_parameter_that_hides_the_name_is_kept() {
    let source = "\
PREFIX = '/api'
def make(PREFIX):
    app.include_router(users, prefix=PREFIX)
";
    let read = analysis(source);
    assert!(
        read.name_bindings
            .iter()
            .any(|b| b.name == "PREFIX" && b.function.as_deref() == Some("make"))
    );
}

#[test]
fn names_keep_what_they_are_given() {
    let source = "\
settings: Settings = get_settings()
other = Settings(API='/v2', debug=True)
root = Settings(values)
alias = settings
PREFIX = os.getenv('P', '/api')
PLAIN = '/plain'
TOTAL = f'{PLAIN}/x'
JOINED = '/a' '/b'

def create_app():
    local = get_settings()
    app.include_router(users, prefix=local.API)
";
    let read = analysis(source);
    let kept: Vec<_> = (read.setting_facts.assigned.iter())
        .map(|(at, stated)| format!("{}: {}", at.start_line, value(stated)))
        .collect();
    let expected = [
        "1: get_settings()",
        "2: Settings(API='/v2', debug=?)",
        "3: Settings(, …)",
        "4: settings",
        "5: os.getenv($P=/api)",
        "7: {PLAIN} '/x'",
        "8: '/a' '/b'",
        "11: get_settings()",
    ];
    assert_eq!(kept, expected);
}

#[test]
fn a_function_keeps_its_one_return() {
    let source = "\
def one():
    return Settings()

def named():
    return settings

def two(flag=1):
    return Settings()

def either():
    if x:
        return Dev()
    return Settings()

async def later():
    return Settings()

def its_own():
    settings = Settings()
    return settings

def imported():
    from other import settings
    return settings

class A:
    def method():
        return Settings()
";
    let returned: Vec<_> = (analysis(source).setting_facts.returned.iter())
        .map(|(at, stated)| format!("{}: {}", at.start_line, value(stated)))
        .collect();
    assert_eq!(returned, ["1: Settings()", "4: settings"]);
}

fn class(body: &str) -> SettingClass {
    let source = format!(
        "from pydantic import Field\nfrom dataclasses import field\nclass Settings(Base):\n{body}\n"
    );
    analysis(&source).setting_facts.classes.remove(0)
}

fn field(line: &str) -> String {
    let class = class(&format!("    {line}"));
    let field = class.fields.first().unwrap();
    assert_eq!(field.name, "API", "{line}");
    let mut shown = match &field.default {
        FieldDefault::Absent => "none".to_owned(),
        FieldDefault::Unread => "?".to_owned(),
        FieldDefault::Stated(stated) => value(stated),
    };
    if field.is_converted {
        shown.push_str(" converted");
    }
    if field.has_alias {
        shown.push_str(" alias");
    }
    shown
}

#[test]
fn a_field_keeps_its_default() {
    for (line, expected) in [
        ("API = '/v1'", "'/v1'"),
        ("API: str = '/v1'", "'/v1'"),
        ("API: Final[str] = '/v1'", "'/v1'"),
        ("API: ClassVar[str] = '/v1'", "'/v1'"),
        ("API: Optional[str] = '/v1'", "'/v1'"),
        ("API: str | None = '/v1'", "'/v1'"),
        ("API: Literal['/v1', '/v2'] = '/v1'", "'/v1'"),
        ("API: str = Field('/v1', description='x')", "'/v1'"),
        ("API: str = Field(default='/v1')", "'/v1'"),
        ("API: str = field(default='/v1')", "'/v1'"),
        ("API: str = Field('/v1', alias='x')", "'/v1' alias"),
        (
            "API: str = Field('/v1', validation_alias='x')",
            "'/v1' alias",
        ),
        ("API: str = os.getenv('P', '/v1')", "os.getenv($P=/v1)"),
        ("API: str = ROOT + '/v1'", "ROOT '/v1'"),
        ("API: Api = Api()", "Api()"),
        ("API: Api = Field(default_factory=Api)", "Api()"),
        ("API: Annotated[str, Field(min_length=1)] = '/v1'", "'/v1'"),
        ("API: str", "none"),
        ("API: str = None", "none"),
        ("API: str = Field(...)", "none"),
        ("API: str = Field()", "none"),
        ("API: str = Field(default_factory=lambda: '/v1')", "?"),
        ("API: str = make('/v1')", "make(, …)"),
        ("API: str = x['/v1']", "?"),
        (
            "API: Annotated[str, AfterValidator(f)] = '/v1'",
            "'/v1' converted",
        ),
        (
            "API: Annotated[str, Field('/v2', title='x')] = '/v1'",
            "'/v1' converted",
        ),
        ("API: AnyHttpUrl = '/v1'", "'/v1' converted"),
    ] {
        assert_eq!(field(line), expected, "{line}");
    }
}

#[test]
fn a_class_keeps_what_else_may_change_a_field() {
    let class_of = class(
        "    A = '/a'
    A = '/b'
    B: str = '/b'
    if DEV:
        C = '/c'
    def D(self): ...
    @field_validator('B', mode='before')
    def check(cls, v): return v
    def __init__(self):
        super().__init__(E='/e')
    def later(self):
        self.F = 1
        setattr(self, 'G', 1)
    @model_validator(mode='before')
    def fill(cls, values):
        values['H'] = 1",
    );
    let fields: Vec<_> = class_of.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(fields, ["A", "B"]);
    for name in ["A", "C", "D", "check"] {
        assert!(class_of.others.iter().any(|n| n == name), "{name}");
    }
    assert!(!class_of.others.iter().any(|n| n == "B"));
    for name in ["B", "E", "F", "G", "H"] {
        assert!(class_of.changed.iter().any(|n| n == name), "{name}");
    }
    assert!(!class_of.changes_any);
    for body in [
        "    @validator('*')\n    def f(cls, v): return v",
        "    @field_validator(*NAMES)\n    def f(cls, v): return v",
        "    def __init__(self, **values):\n        for k, v in values: setattr(self, k, v)",
        "    def f(self):\n        self.__dict__['A'] = 1",
        "    def f(self):\n        object.__setattr__(self, name, 1)",
    ] {
        assert!(class(body).changes_any, "{body}");
    }
}

#[test]
fn an_attribute_set_elsewhere_keeps_what_it_is_set_on() {
    let source = "\
settings.A = 1
config.settings.B = 1
setattr(settings, 'C', 1)
setattr(settings, name, 1)
settings.__setattr__('J', 1)
get_settings().D = 1

def on_a_parameter(settings):
    settings.E = 1

def on_a_local():
    made = Settings()
    made.F = 1

def on_an_import():
    from app.config import settings
    settings.G = 1

def on_anything(row, key):
    setattr(row, key, 1)

for settings.H in values: ...
settings.I, x = 1, 2
";
    let writes: Vec<_> = (analysis(source).setting_facts.writes.iter())
        .map(|write| {
            let object = write.object.as_ref().map_or("?".to_owned(), |object| {
                assert!(matches!(object.root, ReadRoot::Name(_) | ReadRoot::Call(_)));
                object.written()
            });
            format!("{object} {}", write.attribute.as_deref().unwrap_or("?"))
        })
        .collect();
    let expected = [
        "settings A",
        "config.settings B",
        "settings C",
        "settings ?",
        "settings J",
        "get_settings() D",
        "? E",
        "Settings() F",
        "settings G",
        "settings H",
        "settings I",
    ];
    assert_eq!(writes, expected);
}

#[test]
fn nothing_of_it_is_serialised() {
    let read = analysis("settings = Settings()\napp.include_router(r, prefix=settings.API)\n");
    let json = serde_json::to_string(&read).unwrap();
    for name in ["prefix_expression", "setting_facts"] {
        assert!(!json.contains(name), "{name}");
    }
}

#[test]
fn what_nests_deeply_is_read_without_a_deep_stack() {
    const DEPTH: usize = 1_500;
    let nested =
        |open: &str, close: &str| format!("x = {}y{}\n", open.repeat(DEPTH), close.repeat(DEPTH));
    for source in [
        nested("f(k=", ")"),
        nested("os.getenv('A') or ", ""),
        nested("(", ")"),
        nested("y + ", ""),
        format!("x = y{}\n", ".a".repeat(DEPTH)),
    ] {
        let mount = "app.include_router(users, prefix=x)\n";
        analysis(&format!("{source}{mount}"));
        analysis(&format!("def f():\n    return {}", &source[4..]));
        analysis(&format!("class A:\n    {source}"));
        analysis(&format!(
            "app.include_router(users, prefix={})\n",
            &source[4..]
        ));
    }
}

#[test]
fn an_environment_variable_that_is_set_is_kept_by_its_name() {
    let source = "\
import os
os.environ['A'] = '/a'
os.environ.setdefault('B', '/b')
def start(environ, name, data):
    environ['C'] = '/c'
    environ[name] = '/d'
    data['E'] = '/e'
del os.environ['F']
print(os.environ['G'], os.environ.get('H'))
";
    let set: Vec<_> = (analysis(source).setting_facts.environment_writes.iter())
        .map(|(variable, at)| format!("{variable} {}", at.start_line))
        .collect();
    assert_eq!(set, ["A 2", "B 3", "C 5"]);
}
