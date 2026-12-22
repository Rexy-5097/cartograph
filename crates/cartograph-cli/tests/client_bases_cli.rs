//! The base URL a client library puts in front of a request, through the real
//! binary: Python's httpx and aiohttp (#247), TypeScript's openapi-fetch, ky
//! and their like (#248).
//!
//! The service has `/users` and `/api/v1/users`, so a base that is dropped
//! gives a wrong exact edge, and one that is composed the right edge.

// The cases are tables of small repositories, and read best whole.
#![allow(clippy::too_many_lines)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// A throwaway tree, removed when the test finishes.
struct Tree {
    root: PathBuf,
}

const SERVICE: &str = "from fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"/users\")\ndef bare(): return []\n\n\n@app.post(\"/users\")\ndef create(): return []\n\n\n@app.get(\"/api/v1/users\")\ndef versioned(): return []\n";

impl Tree {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "cartograph-client-bases-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let tree = Self { root };
        tree.write("service/main.py", SERVICE);
        for (path, contents) in files {
            tree.write(path, contents);
        }
        tree
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(path, contents).expect("write");
    }

    fn run(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cartograph"))
            .args(args)
            .arg(&self.root)
            .output()
            .expect("the binary runs");
        String::from_utf8(output.stdout).expect("utf-8")
    }

    /// Each request as `<route> -> <handler>`, or `<route> <refusal>`, in
    /// file and line order.
    fn requests(&self) -> Vec<String> {
        let report: Value =
            serde_json::from_str(&self.run(&["match", "--json"])).expect("match emits JSON");
        let mut out: Vec<_> = report["matches"]
            .as_array()
            .expect("matches")
            .iter()
            .map(|m| {
                let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
                let decided = match text(&m["status"]).as_str() {
                    "exact" => format!("-> {}", text(&m["candidates"][0]["handler"])),
                    "unsupported" => text(&m["unsupported_reason"]),
                    other => other.to_owned(),
                };
                (
                    text(&m["client_file"]),
                    m["client_line"].as_u64().unwrap_or_default(),
                    format!("{} {decided}", text(&m["client_route"])),
                )
            })
            .collect();
        out.sort();
        out.into_iter().map(|(_, _, line)| line).collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const BARE: &str = "GET /users -> bare";
const COMPOSED: &str = "GET /api/v1/users -> versioned";
const UNKNOWN: &str = "GET /{*}/users ClientPrefixUnresolved";
const HOST: &str = "GET https://api.example.com/users ClientTargetsAbsoluteHost";

/// A name, the files of a repository, and what its requests are read as.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);

/// Runs each case as a repository of its own and reports every one that
/// differs.
fn check(tag: &str, cases: &[Case<'_>]) {
    let mut wrong = Vec::new();
    for (index, (name, files, expected)) in cases.iter().enumerate() {
        let found = Tree::new(&format!("{tag}-{index}"), files).requests();
        if found != *expected {
            wrong.push(format!(
                "{name}\n  expected {expected:?}\n  found    {found:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The three clients of #247, as reported.
#[test]
fn a_python_client_with_an_absolute_base_does_not_reach_a_local_route() {
    let files: &[(&str, &str)] = &[(
        "app/github.py",
        "import aiohttp\nimport httpx\n\nclient = httpx.Client(base_url=\"https://api.example.com\")\n\n\ndef a():\n    return client.get(\"/users\").json()\n\n\nasync def b():\n    async with httpx.AsyncClient(base_url=\"https://api.example.com\") as http:\n        return (await http.get(\"/users\")).json()\n\n\nasync def c():\n    async with aiohttp.ClientSession(base_url=\"https://api.example.com\") as session:\n        return await session.get(\"/users\")\n",
    )];
    check("issue-247", &[("as reported", files, &[HOST, HOST, HOST])]);
}

#[test]
fn a_python_client_is_known_by_what_builds_it_however_it_is_spelled() {
    check(
        "py-spelling",
        &[
            (
                "from httpx import Client",
                &[(
                    "c.py",
                    "from httpx import Client\nclient = Client(base_url='https://api.example.com')\nclient.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "import httpx as h",
                &[(
                    "c.py",
                    "import httpx as h\ndef f():\n    client = h.Client(base_url='https://api.example.com')\n    return client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "aliased class",
                &[(
                    "c.py",
                    "from httpx import AsyncClient as AC\nasync def f():\n    async with AC(base_url='https://api.example.com') as c:\n        return await c.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "aiohttp positional",
                &[(
                    "c.py",
                    "from aiohttp import ClientSession\nasync def f():\n    async with ClientSession('https://api.example.com') as session:\n        async with session.get('/users') as r:\n            return r\n",
                )],
                &[HOST],
            ),
            (
                "aiohttp replaces the base's path",
                &[(
                    "c.py",
                    "import aiohttp\nasync def f():\n    async with aiohttp.ClientSession('https://api.example.com/v2/') as session:\n        await session.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "requests_toolbelt",
                &[(
                    "c.py",
                    "from requests_toolbelt import sessions\nsession = sessions.BaseUrlSession(base_url='https://api.example.com')\nsession.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "two items in one with",
                &[(
                    "c.py",
                    "import httpx\nwith open('x') as f, httpx.Client(base_url='https://api.example.com') as client:\n    client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "walrus and conditional",
                &[(
                    "c.py",
                    "import httpx\ndef f(client=None):\n    client = client or httpx.Client(base_url='https://api.example.com')\n    return client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "global",
                &[(
                    "c.py",
                    "import httpx\nclient = None\ndef start():\n    global client\n    client = httpx.Client(base_url='https://api.example.com')\ndef f():\n    return client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "wrapped",
                &[(
                    "c.py",
                    "import httpx\nfrom contextlib import closing\nwith closing(httpx.Client(base_url='https://api.example.com')) as client:\n    client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "a class from a package not known here",
                &[(
                    "c.py",
                    "from vendor import Client\nclient = Client(base_url='https://api.example.com')\nclient.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "a project's own session class",
                &[(
                    "c.py",
                    "import requests\nclass Live(requests.Session):\n    def __init__(self, base_url=None):\n        super().__init__()\n        self.base_url = base_url\nsession = Live('https://api.example.com')\nsession.get('/users')\nother = Live()\nother.get('/users')\n",
                )],
                &[UNKNOWN, BARE],
            ),
            (
                "beside a project module called httpx",
                &[
                    ("app/__init__.py", ""),
                    ("app/httpx.py", "x = 1\n"),
                    (
                        "c.py",
                        "import httpx\nclient = httpx.Client(base_url='https://api.example.com')\nclient.get('/users')\n",
                    ),
                ],
                &[HOST],
            ),
            (
                "partial, and __enter__",
                &[(
                    "c.py",
                    "import httpx\nfrom functools import partial\nClient = partial(httpx.Client, base_url='/api/v1')\nclient = Client()\nclient.get('/users')\nhttp = httpx.Client(base_url='/api/v1').__enter__()\nhttp.get('/users')\n",
                )],
                &[UNKNOWN, COMPOSED],
            ),
            (
                "base behind **options",
                &[(
                    "c.py",
                    "import httpx\ndef f(options):\n    client = httpx.Client(**options)\n    return client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
        ],
    );
}

#[test]
fn a_python_base_is_composed_when_it_is_a_known_path_and_refused_when_it_is_not() {
    check(
        "py-base",
        &[
            (
                "relative literal",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(base_url='/api/v1')\nclient.get('/users')\n",
                )],
                &[COMPOSED],
            ),
            (
                "relative literal, trailing slash",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(base_url='/api/v1/')\nclient.get('/users')\n",
                )],
                &[COMPOSED],
            ),
            (
                "module constant",
                &[(
                    "c.py",
                    "import httpx\nBASE = 'https://api.example.com'\nclient = httpx.Client(base_url=BASE)\nclient.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "constant in an f-string",
                &[(
                    "c.py",
                    "import httpx\nHOST = 'https://api.example.com'\nclient = httpx.Client(base_url=f'{HOST}/v2')\nclient.get('/users')\n",
                )],
                &["GET https://api.example.com/v2/users ClientTargetsAbsoluteHost"],
            ),
            (
                "imported constant",
                &[
                    ("pkg/__init__.py", ""),
                    ("pkg/config.py", "API = '/api/v1'\n"),
                    (
                        "pkg/c.py",
                        "import httpx\nfrom .config import API\nclient = httpx.Client(base_url=API)\nclient.get('/users')\n",
                    ),
                ],
                &[COMPOSED],
            ),
            (
                "a parameter that shadows the constant",
                &[(
                    "c.py",
                    "import httpx\nAPI = '/api/v1'\ndef f(API):\n    client = httpx.Client(base_url=API)\n    return client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "a local, and what a function returns",
                &[(
                    "c.py",
                    "import httpx\ndef where():\n    return '/api/v1'\ndef a():\n    base = '/api/v1'\n    client = httpx.Client(base_url=base)\n    client.get('/users')\ndef b():\n    client = httpx.Client(base_url=where())\n    client.get('/users')\ndef c(base='/api/v1'):\n    client = httpx.Client(base_url=base)\n    client.get('/users')\nclass S:\n    base = '/api/v1'\n    def d(self):\n        client = httpx.Client(base_url=self.base)\n        client.get('/users')\n",
                )],
                &[COMPOSED, COMPOSED, UNKNOWN, UNKNOWN],
            ),
            (
                "environment",
                &[(
                    "c.py",
                    "import os\nimport httpx\nclient = httpx.Client(base_url=os.environ['API'])\nclient.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "environment with a default",
                &[(
                    "c.py",
                    "import os\nimport httpx\nclient = httpx.Client(base_url=os.getenv('API', '/api/v1'))\nclient.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "settings",
                &[(
                    "c.py",
                    "import httpx\nfrom app.settings import settings\nclient = httpx.Client(base_url=settings.API)\nclient.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "set later",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client()\nclient.base_url = 'https://api.example.com'\ndef f():\n    return client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "two bases",
                &[(
                    "c.py",
                    "import httpx\ndef f(new):\n    if new:\n        client = httpx.Client(base_url='/api/v1')\n    else:\n        client = httpx.Client()\n    return client.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "unknown start of the path",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(base_url='/api/v1')\ndef f(p):\n    return client.get(f'{p}/users')\n",
                )],
                &["GET /{*}/users ClientPrefixUnresolved"],
            ),
            (
                "the call names its own host",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(base_url='/api/v1')\nclient.get('https://api.example.com/users')\n",
                )],
                &[HOST],
            ),
        ],
    );
}

/// What reads a request at the path it wrote, and must go on doing so.
#[test]
fn a_python_client_without_a_base_is_read_as_before() {
    check(
        "py-none",
        &[
            (
                "requests",
                &[(
                    "c.py",
                    "import requests\nrequests.get('/users')\nsession = requests.Session()\nsession.get('/users')\nwith requests.Session() as s:\n    s.get('/users')\n",
                )],
                &[BARE, BARE, BARE],
            ),
            (
                "httpx with no base",
                &[(
                    "c.py",
                    "import httpx\nhttpx.get('/users')\nclient = httpx.Client(timeout=5)\nclient.get('/users')\n",
                )],
                &[BARE, BARE],
            ),
            (
                "base_url=None and ''",
                &[(
                    "c.py",
                    "import httpx\na = httpx.Client(base_url=None)\na.get('/users')\nb = httpx.Client(base_url='')\nb.get('/users')\n",
                )],
                &[BARE, BARE],
            ),
            (
                "aiohttp with no base",
                &[(
                    "c.py",
                    "import aiohttp\nasync def f():\n    async with aiohttp.ClientSession() as session:\n        await session.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "an unknown parameter",
                &[("c.py", "def f(client):\n    return client.get('/users')\n")],
                &[BARE],
            ),
            (
                "Flask and Django test clients",
                &[(
                    "c.py",
                    "from django.test import Client\nfrom service.main import app\nclient = app.test_client()\nclient.get('/users')\nother = Client()\nother.get('/users')\nclass T:\n    def test_x(self):\n        self.client.get('/users')\n",
                )],
                &[BARE, BARE, BARE],
            ),
            (
                "base_url of something that is no client",
                &[(
                    "c.py",
                    "class Page:\n    def test_x(self):\n        self.base_url = 'https://api.example.com'\n        self.client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "another function's client of the same name",
                &[(
                    "c.py",
                    "import httpx\ndef f():\n    client = httpx.Client(base_url='https://api.example.com')\n    return client\ndef g(client):\n    return client.get('/users')\n",
                )],
                &[BARE],
            ),
        ],
    );
}

/// `TestClient(app)` and an ASGI or WSGI transport call the application in the
/// same process: the host of the base is never contacted.
#[test]
fn a_python_client_of_an_application_object_addresses_the_application() {
    check(
        "py-app",
        &[
            (
                "TestClient",
                &[(
                    "c.py",
                    "from fastapi.testclient import TestClient\nfrom service.main import app\nclient = TestClient(app)\ndef test_a():\n    client.get('/users')\ndef test_b():\n    with TestClient(app, base_url='http://testserver') as c:\n        c.get('/users')\n",
                )],
                &[BARE, BARE],
            ),
            (
                "starlette TestClient whose base has a path",
                &[(
                    "c.py",
                    "from starlette.testclient import TestClient\nfrom service.main import app\nclient = TestClient(app, base_url='http://testserver/api/v1')\nclient.get('/users')\n",
                )],
                &[UNKNOWN],
            ),
            (
                "app=",
                &[(
                    "c.py",
                    "from httpx import AsyncClient\nfrom service.main import app\nasync def test_a():\n    async with AsyncClient(app=app, base_url='http://test') as ac:\n        await ac.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "ASGITransport",
                &[(
                    "c.py",
                    "import httpx\nfrom service.main import app\nasync def test_a():\n    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url='http://test/') as client:\n        await client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "transport by name",
                &[(
                    "c.py",
                    "from httpx import ASGITransport, AsyncClient\nfrom service.main import app\nasync def test_a():\n    transport = ASGITransport(app=app)\n    async with AsyncClient(transport=transport, base_url='http://test') as client:\n        await client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "the path of the base counts",
                &[(
                    "c.py",
                    "from httpx import ASGITransport, AsyncClient\nfrom service.main import app\nasync def test_a():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url='http://test/api/v1') as client:\n        await client.get('/users')\n",
                )],
                &[COMPOSED],
            ),
            (
                "another transport is the network",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(transport=httpx.HTTPTransport(retries=3), base_url='https://api.example.com')\nclient.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "a base from a fixture",
                &[(
                    "tests/test_c.py",
                    "import pytest\nfrom httpx import AsyncClient\nfrom service.main import app\n@pytest.fixture\ndef base_url():\n    return 'http://test'\n@pytest.fixture\nasync def client(base_url):\n    async with AsyncClient(app=app, base_url=base_url) as c:\n        yield c\nasync def test_a(client):\n    await client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "a base from a function",
                &[(
                    "c.py",
                    "from httpx import ASGITransport, AsyncClient\nfrom service.main import app\ndef base():\n    return 'http://test/api/v1'\nasync def test_a():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url=base()) as c:\n        await c.get('/users')\n",
                )],
                &[COMPOSED],
            ),
            (
                "a base from settings, or from one of two",
                &[(
                    "c.py",
                    "from httpx import AsyncClient\nfrom service.main import app\nfrom service.config import settings\nasync def test_a():\n    async with AsyncClient(app=app, base_url=settings.SERVER_HOST) as c:\n        await c.get('/users')\ndef base(v):\n    if v:\n        return 'http://test/api/v1'\n    return 'http://test'\nasync def test_b():\n    async with AsyncClient(app=app, base_url=base(1)) as c:\n        await c.get('/users')\n",
                )],
                &[UNKNOWN, UNKNOWN],
            ),
            (
                "beside a client for another host",
                &[(
                    "c.py",
                    "import httpx\nfrom service.main import app\nasync def test_a():\n    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url='http://test') as client:\n        await client.get('/users')\n    async with httpx.AsyncClient(base_url='https://api.example.com') as client:\n        await client.get('/users')\n",
                )],
                &[BARE, HOST],
            ),
        ],
    );
}

#[test]
fn a_python_client_is_followed_to_where_it_is_built() {
    const GITHUB: &str = "import httpx\nclient = httpx.Client(base_url='https://api.example.com')\ndef make():\n    return httpx.Client(base_url='https://api.example.com')\n";
    check(
        "py-follow",
        &[
            (
                "self",
                &[(
                    "c.py",
                    "import httpx\nclass GitHub:\n    def __init__(self):\n        self.client = httpx.Client(base_url='https://api.example.com')\n        self._http = None\n    def start(self):\n        self._http = httpx.AsyncClient(base_url='/api/v1')\n    def a(self):\n        return self.client.get('/users')\n    def b(self):\n        return self._http.get('/users')\n",
                )],
                &[HOST, COMPOSED],
            ),
            (
                "class attribute, inherited",
                &[(
                    "c.py",
                    "import httpx\nclass Base:\n    http = httpx.Client(base_url='https://api.example.com')\nclass GitHub(Base):\n    def a(self):\n        return self.http.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "property",
                &[(
                    "c.py",
                    "import httpx\nclass GitHub:\n    @property\n    def client(self):\n        return httpx.Client(base_url='https://api.example.com')\n    def a(self):\n        return self.client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "a client subclass",
                &[(
                    "c.py",
                    "import httpx\nclass GitHub(httpx.Client):\n    def __init__(self):\n        super().__init__(base_url='https://api.example.com')\n    def a(self):\n        return self.get('/users')\nclient = GitHub()\nclient.get('/users')\n",
                )],
                &[HOST, HOST],
            ),
            (
                "imported by name",
                &[
                    ("app/__init__.py", ""),
                    ("app/github.py", GITHUB),
                    (
                        "app/use.py",
                        "from .github import client as gh\ndef a():\n    return gh.get('/users')\n",
                    ),
                ],
                &[HOST],
            ),
            (
                "imported module",
                &[
                    ("app/__init__.py", ""),
                    ("app/github.py", GITHUB),
                    (
                        "app/use.py",
                        "from app import github\nimport app.github\ndef a():\n    return github.client.get('/users')\ndef b():\n    return app.github.client.get('/users')\n",
                    ),
                ],
                &[HOST, HOST],
            ),
            (
                "re-exported, and a star import",
                &[
                    ("app/__init__.py", "from .github import client\n"),
                    ("app/github.py", GITHUB),
                    ("one.py", "from app import client\nclient.get('/users')\n"),
                    ("two.py", "from app.github import *\nclient.get('/users')\n"),
                ],
                &[HOST, HOST],
            ),
            (
                "handed on by a module that names no client",
                &[
                    ("app/__init__.py", ""),
                    (
                        "app/gh.py",
                        "import httpx\ngithub = httpx.Client(base_url='https://api.example.com')\nclass GitHub:\n    def __init__(self):\n        self.client = github\n",
                    ),
                    ("app/again.py", "from app.gh import github\n"),
                    (
                        "app/deps.py",
                        "from app.gh import GitHub, github\ngh = GitHub()\ndef get_github():\n    return github\n",
                    ),
                    (
                        "c.py",
                        "from app.again import github\nfrom app.deps import get_github, gh\ngithub.get('/users')\nmade = get_github()\nmade.get('/users')\ngh.client.get('/users')\n",
                    ),
                ],
                &[HOST, HOST, HOST],
            ),
            (
                "based in another module",
                &[
                    ("app/__init__.py", ""),
                    ("app/github.py", "import httpx\nclient = httpx.Client()\n"),
                    (
                        "app/boot.py",
                        "from app.github import client\ndef boot(url):\n    client.base_url = url\n",
                    ),
                    (
                        "app/use.py",
                        "from app.github import client\nclient.get('/users')\n",
                    ),
                ],
                &[UNKNOWN],
            ),
            (
                "factory",
                &[
                    ("app/__init__.py", ""),
                    ("app/github.py", GITHUB),
                    (
                        "app/use.py",
                        "from app.github import make\ndef a():\n    client = make()\n    return client.get('/users')\ndef b():\n    with make() as client:\n        return client.get('/users')\n",
                    ),
                ],
                &[HOST, HOST],
            ),
            (
                "factory with the base as a parameter",
                &[(
                    "c.py",
                    "import httpx\ndef make(url):\n    return httpx.Client(base_url=url)\nclient = make('https://api.example.com')\nclient.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "factory whose base each call gives",
                &[(
                    "c.py",
                    "import httpx\ndef make(base_url: str = ''):\n    return httpx.Client(base_url=base_url)\na = make()\na.get('/users')\nb = make('')\nb.get('/users')\nc = make('/api/v1')\nc.get('/users')\nd = make(base_url='https://api.example.com')\nd.get('/users')\ne = make(settings.API)\ne.get('/users')\nf = make(*args)\nf.get('/users')\n",
                )],
                &[BARE, BARE, COMPOSED, HOST, UNKNOWN, UNKNOWN],
            ),
            (
                "factory that calls a factory, and a base with no default",
                &[(
                    "c.py",
                    "import httpx\ndef inner(base, timeout=1):\n    return httpx.Client(base_url=base, timeout=timeout)\ndef outer(path='/api/v1'):\n    return inner(path)\ndef changed(base='/api/v1'):\n    base = base + '/x'\n    return httpx.Client(base_url=base)\na = outer()\na.get('/users')\nb = outer('')\nb.get('/users')\nc = changed()\nc.get('/users')\nd = inner()\nd.get('/users')\n",
                )],
                &[COMPOSED, BARE, UNKNOWN, UNKNOWN],
            ),
            (
                "in-process factory",
                &[(
                    "c.py",
                    "from httpx import ASGITransport, AsyncClient\nfrom service.main import app\ndef make(base_url='http://test'):\n    return AsyncClient(transport=ASGITransport(app=app), base_url=base_url)\nasync def test_a():\n    async with make() as c:\n        await c.get('/users')\nasync def test_b():\n    async with make(settings.URL) as c:\n        await c.get('/users')\n",
                )],
                &[BARE, UNKNOWN],
            ),
            (
                "a client subclass whose base each call gives",
                &[(
                    "c.py",
                    "import httpx\nclass Api(httpx.Client):\n    def __init__(self, base_url='/api/v1', **kw):\n        super().__init__(base_url=base_url)\nclass Sub(Api):\n    def __init__(self, where='https://api.example.com'):\n        super().__init__(where)\na = Api()\na.get('/users')\nb = Api('')\nb.get('/users')\nc = Sub()\nc.get('/users')\nd = Sub('/api/v1')\nd.get('/users')\ndef f(api: Api):\n    api.get('/users')\n",
                )],
                &[COMPOSED, BARE, HOST, COMPOSED, UNKNOWN],
            ),
            (
                "fixture in the file",
                &[(
                    "test_c.py",
                    "import httpx\nimport pytest\n@pytest.fixture\ndef client():\n    with httpx.Client(base_url='https://api.example.com') as c:\n        yield c\ndef test_a(client):\n    client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "fixtures in conftest.py",
                &[
                    (
                        "tests/conftest.py",
                        "import pytest\nfrom httpx import ASGITransport, AsyncClient\nfrom service.main import app\n@pytest.fixture(name='client')\nasync def make_client():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url='http://test') as c:\n        yield c\n@pytest.fixture\nasync def v1():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url='http://test/api/v1') as c:\n        yield c\n",
                    ),
                    (
                        "tests/api/test_c.py",
                        "from httpx import AsyncClient\nasync def test_a(client: AsyncClient):\n    await client.get('/users')\nasync def test_b(v1: AsyncClient):\n    await v1.get('/users')\n",
                    ),
                ],
                &[BARE, COMPOSED],
            ),
            (
                "fixtures of a plugin and of a star import",
                &[
                    ("tests/__init__.py", ""),
                    ("tests/fixtures/__init__.py", ""),
                    (
                        "tests/fixtures/one.py",
                        "import pytest\nfrom httpx import ASGITransport, AsyncClient\nfrom service.main import app\n@pytest.fixture\nasync def one():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url='http://test') as c:\n        yield c\n",
                    ),
                    (
                        "tests/fixtures/two.py",
                        "import pytest\nfrom httpx import ASGITransport, AsyncClient\nfrom service.main import app\n@pytest.fixture\nasync def two():\n    async with AsyncClient(transport=ASGITransport(app=app), base_url='http://test') as c:\n        yield c\n",
                    ),
                    (
                        "tests/conftest.py",
                        "from tests.fixtures.two import *\npytest_plugins = ['tests.fixtures.one']\n",
                    ),
                    (
                        "tests/api/test_c.py",
                        "from httpx import AsyncClient\nasync def test_a(one: AsyncClient, two: AsyncClient, three: AsyncClient):\n    await one.get('/users')\n    await two.get('/users')\n    await three.get('/users')\n",
                    ),
                ],
                &[BARE, BARE, BARE],
            ),
            (
                "Depends",
                &[(
                    "c.py",
                    "from typing import Annotated\nimport httpx\nfrom fastapi import Depends\nasync def github():\n    async with httpx.AsyncClient(base_url='https://api.example.com') as c:\n        yield c\nasync def a(client: httpx.AsyncClient = Depends(github)):\n    return await client.get('/users')\nasync def b(client: Annotated[httpx.AsyncClient, Depends(github)]):\n    return await client.get('/users')\n",
                )],
                &[HOST, HOST],
            ),
            (
                "a name for Annotated",
                &[(
                    "c.py",
                    "import httpx\nfrom typing import Annotated\nfrom fastapi import Depends\ndef get_client():\n    return httpx.AsyncClient(base_url='https://api.example.com')\nGH = Annotated[httpx.AsyncClient, Depends(get_client)]\nasync def r(client: GH):\n    return await client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "a name for Annotated, declared and wrapped",
                &[(
                    "c.py",
                    "import httpx\nfrom typing import Annotated, TypeAlias\nfrom fastapi import Depends\ndef get_client():\n    return httpx.AsyncClient(base_url='https://api.example.com')\nGH: TypeAlias = Annotated[httpx.AsyncClient, Depends(get_client)]\nMaybe = Annotated[GH, 'doc']\nasync def r(client: GH):\n    return await client.get('/users')\nasync def q(client: Maybe):\n    return await client.get('/users')\n",
                )],
                &[HOST, HOST],
            ),
            (
                "a type statement",
                &[(
                    "c.py",
                    "import httpx\nfrom typing import Annotated\nfrom fastapi import Depends\ndef get_client():\n    return httpx.AsyncClient(base_url='https://api.example.com')\ntype GH = Annotated[httpx.AsyncClient, Depends(get_client)]\nasync def r(client: GH):\n    return await client.get('/users')\n",
                )],
                &[HOST],
            ),
            (
                "a name for Annotated, imported",
                &[
                    ("app/__init__.py", ""),
                    (
                        "app/deps.py",
                        "import httpx\nfrom typing import Annotated\nfrom fastapi import Depends\ndef get_client():\n    return httpx.AsyncClient(base_url='https://api.example.com')\nGH = Annotated[httpx.AsyncClient, Depends(get_client)]\n",
                    ),
                    (
                        "app/one.py",
                        "from app.deps import GH\nasync def r(client: GH):\n    return await client.get('/users')\n",
                    ),
                    (
                        "app/two.py",
                        "from app import deps\nasync def r(client: deps.GH):\n    return await client.get('/users')\n",
                    ),
                ],
                &[HOST, HOST],
            ),
            (
                "a dependency beside a call that passes another",
                &[(
                    "c.py",
                    "import httpx\nfrom typing import Annotated\nfrom fastapi import Depends\ndef get_client():\n    return httpx.AsyncClient(base_url='https://api.example.com')\nGH = Annotated[httpx.AsyncClient, Depends(get_client)]\nasync def r(client: GH):\n    return await client.get('/users')\nasync def t():\n    await r(httpx.AsyncClient())\n",
                )],
                &[UNKNOWN],
            ),
            (
                "a name for a type alone",
                &[(
                    "c.py",
                    "import httpx\nfrom typing import Annotated\nGH = Annotated[httpx.AsyncClient, 'doc']\nasync def r(client: GH):\n    return await client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "passed to a function",
                &[(
                    "c.py",
                    "import httpx\nasync def fetch(client, n):\n    return await client.get('/users')\nasync def main():\n    async with httpx.AsyncClient(base_url='https://api.example.com') as c:\n        await fetch(c, 1)\n",
                )],
                &[HOST],
            ),
            (
                "passed on, by keyword, across modules",
                &[
                    ("app/__init__.py", ""),
                    (
                        "app/calls.py",
                        "def outer(client):\n    return inner(1, http=client)\ndef inner(n, http):\n    return http.get('/users')\n",
                    ),
                    (
                        "app/use.py",
                        "import httpx\nfrom app.calls import outer as go\ngo(httpx.Client(base_url='https://api.example.com'))\n",
                    ),
                ],
                &[HOST],
            ),
            (
                "passed to a constructor",
                &[(
                    "c.py",
                    "import httpx\nclass Service:\n    def __init__(self, client):\n        self.client = client\n    def a(self):\n        return self.client.get('/users')\nservice = Service(httpx.Client(base_url='https://api.example.com'))\n",
                )],
                &[HOST],
            ),
            (
                "annotated, built out of sight",
                &[(
                    "c.py",
                    "import httpx\nclass Service:\n    def __init__(self, client: httpx.Client):\n        self.client = client\n    def a(self):\n        return self.client.get('/users')\nasync def b(client: 'httpx.AsyncClient | None'):\n    return await client.get('/users')\n",
                )],
                &[BARE, BARE],
            ),
            (
                "annotated attribute",
                &[(
                    "c.py",
                    "from dataclasses import dataclass\nimport httpx\n@dataclass\nclass Service:\n    client: httpx.Client\n    def a(self):\n        return self.client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "on an object",
                &[(
                    "c.py",
                    "import httpx\nclass GitHub:\n    def __init__(self):\n        self.client = httpx.Client(base_url='https://api.example.com')\ndef a():\n    gh = GitHub()\n    return gh.client.get('/users')\ndef b(gh: GitHub):\n    return gh.client.get('/users')\n",
                )],
                &[HOST, HOST],
            ),
        ],
    );
}

/// The two libraries of #248, as reported.
#[test]
fn a_typescript_client_with_a_base_is_not_matched_at_the_bare_path() {
    let files: &[(&str, &str)] = &[
        (
            "web/ky.ts",
            "import ky from \"ky\";\n\nconst api = ky.create({ prefixUrl: \"https://api.example.com\" });\n\nexport const b = () => api.get(\"users\").json();\n",
        ),
        (
            "web/openapi.ts",
            "import createClient from \"openapi-fetch\";\n\nconst client = createClient({ baseUrl: \"/api/v1\" });\nconst other = createClient({ baseUrl: import.meta.env.VITE_BILLING_URL });\n\nexport const a = () => client.GET(\"/users\");\nexport const c = () => other.GET(\"/users\");\n",
        ),
    ];
    check(
        "issue-248",
        &[("as reported", files, &[HOST, COMPOSED, UNKNOWN])],
    );
}

#[test]
fn a_typescript_base_is_composed_when_it_is_known_and_refused_when_it_is_not() {
    check(
        "ts-base",
        &[
            (
                "typed openapi-fetch, trailing slash",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport type { paths } from './schema';\nexport const client = createClient<paths>({ baseUrl: '/api/v1/', headers: {} });\nexport const f = async () => { const { data } = await client.GET('/users', {}); return data; };\n",
                )],
                &[COMPOSED],
            ),
            (
                "constant base",
                &[
                    ("config.ts", "export const API = '/api/v1';\n"),
                    (
                        "c.ts",
                        "import createClient from 'openapi-fetch';\nimport { API } from './config';\nconst client = createClient({ baseUrl: API });\nclient.GET('/users');\n",
                    ),
                ],
                &[COMPOSED],
            ),
            (
                "the page's own origin",
                &[
                    (
                        "a.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst a = createClient({ baseUrl: window.location.origin });\na.GET('/users');\n",
                    ),
                    (
                        "b.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst api = ky.create({ prefixUrl: location.origin });\napi.get('/users');\n",
                    ),
                    (
                        "c.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst c = createClient({ baseUrl: `${window.location.origin}/` });\nc.GET('/users');\n",
                    ),
                    (
                        "d.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst d = createClient({ baseUrl: self.origin });\nd.GET('/users');\n",
                    ),
                    (
                        "e.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst e = createClient({ baseUrl: `${location.origin}/api/v1` });\ne.GET('/users');\n",
                    ),
                ],
                &[BARE, BARE, BARE, BARE, COMPOSED],
            ),
            (
                "the page's own origin, for axios",
                &[(
                    "a.ts",
                    "import axios from 'axios';\nconst a = axios.create({ baseURL: window.location.origin });\na.get('/users');\n",
                )],
                &[UNKNOWN],
            ),
            (
                "the page's own origin, or nothing",
                &[
                    (
                        "a.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst a = createClient({ baseUrl: typeof window !== 'undefined' ? window.location.origin : '' });\na.GET('/users');\n",
                    ),
                    (
                        "b.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst host = typeof window !== 'undefined' ? window.location.origin : '';\nconst b = createClient({ baseUrl: host });\nb.GET('/users');\n",
                    ),
                    (
                        "c.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nlet h = '';\nif (typeof window !== 'undefined') h = window.location.origin;\nconst c = createClient({ baseUrl: h });\nc.GET('/users');\n",
                    ),
                    (
                        "d.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst d = createClient({ baseUrl: typeof window !== 'undefined' ? window.location.origin : undefined });\nd.GET('/users');\n",
                    ),
                    (
                        "e.ts",
                        "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst api = ky.create({ prefixUrl: typeof window !== 'undefined' ? location.origin : '/' });\napi.get('users');\nconst e = createClient({ baseUrl: typeof window !== 'undefined' ? window.location.origin : 'http://web:3000' });\ne.GET('/users');\n",
                    ),
                ],
                &[BARE, BARE, BARE, BARE, BARE, UNKNOWN],
            ),
            (
                "something else called location",
                &[(
                    "a.ts",
                    "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nimport { location } from './place';\nconst a = createClient({ baseUrl: location.origin });\na.GET('/users');\nconst b = createClient({ baseUrl: import.meta.env.API ?? window.location.origin });\nb.GET('/users');\n",
                )],
                &[UNKNOWN, UNKNOWN],
            ),
            (
                "base with a fallback",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nconst client = createClient({ baseUrl: process.env.API ?? '/api/v1' });\nclient.GET('/users');\n",
                )],
                &[UNKNOWN],
            ),
            (
                "options from elsewhere",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport { options } from 'vendor';\nconst client = createClient(options);\nclient.GET('/users');\nconst api = createClient({ ...options });\napi.GET('/users');\n",
                )],
                &[UNKNOWN, UNKNOWN],
            ),
            (
                "middleware",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nconst client = createClient({ baseUrl: '/api/v1' });\nclient.use({ onRequest() {} });\nclient.GET('/users');\n",
                )],
                &[UNKNOWN],
            ),
            (
                "the call's own base",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nconst client = createClient();\nclient.GET('/users', { baseUrl: '/api/v1' });\nky.get('/users', { prefix: '/api/v1' });\nky.post('/users', { prefixUrl: '/api/v1' });\n",
                )],
                &[UNKNOWN, UNKNOWN, "POST /{*}/users ClientPrefixUnresolved"],
            ),
            (
                "the base of a call on an imported instance itself",
                &[
                    (
                        "service.ts",
                        "import axios from 'axios';\nexport default axios.create({ timeout: 1 });\n",
                    ),
                    (
                        "c.ts",
                        "import service from './service';\nexport const f = () => service({ url: '/users', method: 'get', baseURL: base() });\n",
                    ),
                ],
                &[UNKNOWN],
            ),
            (
                "handed on by a module that names no client",
                &[
                    (
                        "api.ts",
                        "import createClient from 'openapi-fetch';\nexport const api = createClient({ baseUrl: '/api/v1' });\n",
                    ),
                    (
                        "held.ts",
                        "import { api } from './api';\nexport const c = { svc: api };\nexport let http: any = { GET: (u: string) => u };\nexport function init() { http = api; }\n",
                    ),
                    (
                        "c.ts",
                        "import { c, http } from './held';\nc.svc.GET('/users');\nhttp.GET('/users');\n",
                    ),
                ],
                &[COMPOSED, UNKNOWN],
            ),
            (
                "middleware added by a module that names no client",
                &[
                    (
                        "api.ts",
                        "import createClient from 'openapi-fetch';\nexport const api = createClient({ baseUrl: '/api/v1' });\n",
                    ),
                    (
                        "start.ts",
                        "import { api } from './api';\nimport { auth } from './auth';\napi.use(auth);\n",
                    ),
                    ("c.ts", "import { api } from './api';\napi.GET('/users');\n"),
                ],
                &[UNKNOWN],
            ),
            (
                "ky prefix, 1 and 2",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nconst api = ky.create({ prefixUrl: '/api/v1' });\napi.get('users');\nconst http = ky.create({ prefix: '/api/v1/' });\nhttp.get('/users');\n",
                )],
                &[COMPOSED, COMPOSED],
            ),
            (
                "ky baseUrl and hooks",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nconst api = ky.create({ baseUrl: '/api/v1/' });\napi.get('/users');\nconst http = ky.create({ prefixUrl: '/api/v1', hooks: { beforeRequest: [] } });\nhttp.get('/users');\n",
                )],
                &[UNKNOWN, UNKNOWN],
            ),
            (
                "ky extended",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nconst base = ky.create({ prefixUrl: '/api/v1' });\nconst api = base.extend({ timeout: 1 });\napi.get('users');\nconst http = ky.extend({ prefixUrl: 'https://api.example.com' });\nhttp.get('users');\n",
                )],
                &[COMPOSED, HOST],
            ),
            (
                "got with hooks",
                &[(
                    "c.ts",
                    "import got from 'got';\nconst api = got.extend({ prefixUrl: 'https://api.example.com', hooks: { beforeRequest: [] } });\napi.get('users');\n",
                )],
                &[UNKNOWN],
            ),
            (
                "got",
                &[(
                    "c.ts",
                    "import got from 'got';\nconst client = got.extend({ prefixUrl: 'https://api.example.com' });\nclient.get('users');\nconst api = client.extend({ prefixUrl: process.env.API });\napi.get('users');\n",
                )],
                &[HOST, UNKNOWN],
            ),
            (
                "wretch",
                &[(
                    "c.ts",
                    "import wretch from 'wretch';\nconst api = wretch('/api/v1').auth('x');\napi.get('/users');\nconst http = wretch('/api').url('/v1');\nhttp.get('/users');\n",
                )],
                &[COMPOSED, UNKNOWN],
            ),
            (
                "a client of a library not known here",
                &[(
                    "c.ts",
                    "import { ApiClient } from 'vendor';\nconst api = new ApiClient({ baseURL: '/api/v1' });\napi.get('/users');\n",
                )],
                &[UNKNOWN],
            ),
        ],
    );
}

#[test]
fn a_typescript_client_without_a_base_is_read_as_before() {
    check(
        "ts-none",
        &[
            (
                "known libraries",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nimport wretch from 'wretch';\nconst client = createClient();\nclient.GET('/users');\nky.get('/users');\nconst api = ky.create({ timeout: 1, hooks: {} });\napi.get('/users');\nconst http = wretch();\nhttp.get('/users');\nconst same = createClient({ baseUrl: '/' });\nsame.GET('/users');\n",
                )],
                &[BARE, BARE, BARE, BARE, BARE],
            ),
            (
                "ofetch is called, not observed",
                &[(
                    "c.ts",
                    "import { ofetch } from 'ofetch';\nconst api = ofetch.create({ baseURL: 'https://api.example.com' });\napi('/users');\n",
                )],
                &[],
            ),
            (
                "a body is not options",
                &[(
                    "c.ts",
                    "export const f = (api: any) => api.post('/users', { baseUrl: 'x' });\n",
                )],
                &["POST /users -> create"],
            ),
            (
                "a generated client",
                &[
                    (
                        "client.ts",
                        "import { createClient, createConfig } from '@hey-api/client-fetch';\nexport const client = createClient(createConfig({ baseUrl: 'http://localhost:8000' }));\n",
                    ),
                    (
                        "sdk.ts",
                        "import { client } from './client';\nexport const f = (options?: any) => (options?.client ?? client).get({ url: '/users', ...options });\nexport const g = () => client.get({ url: '/users' });\n",
                    ),
                ],
                &[BARE, BARE],
            ),
            (
                "axios",
                &[(
                    "c.ts",
                    "import axios from 'axios';\nconst api = axios.create({ baseURL: '/api/v1' });\napi.get('/users');\naxios.get('/users');\n",
                )],
                &[COMPOSED, BARE],
            ),
        ],
    );
}

#[test]
fn a_typescript_client_is_followed_to_where_it_is_built() {
    const CLIENT: &str = "import createClient from 'openapi-fetch';\nexport const client = createClient({ baseUrl: '/api/v1' });\nexport function make() { return createClient({ baseUrl: '/api/v1' }); }\nexport default client;\nexport { client as renamed };\n";
    check(
        "ts-follow",
        &[
            (
                "imported",
                &[
                    ("client.ts", CLIENT),
                    (
                        "index.ts",
                        "export * from './client';\nexport { default as api } from './client';\n",
                    ),
                    (
                        "use.ts",
                        "import api, { client, renamed } from './client';\nimport * as ns from './client';\nimport { api as http, client as other } from './index';\napi.GET('/users');\nclient.GET('/users');\nrenamed.GET('/users');\nns.client.GET('/users');\nhttp.GET('/users');\nother.GET('/users');\n",
                    ),
                ],
                &[COMPOSED, COMPOSED, COMPOSED, COMPOSED, COMPOSED, COMPOSED],
            ),
            (
                "exported anonymously",
                &[
                    (
                        "client.ts",
                        "import ky from 'ky';\nexport default ky.create({ prefixUrl: '/api/v1' });\n",
                    ),
                    (
                        "use.ts",
                        "import api from './client';\nexport const f = () => api.get('users');\n",
                    ),
                ],
                &[COMPOSED],
            ),
            (
                "in a function, and shadowed",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nconst client = createClient({ baseUrl: '/api/v1' });\nexport function f() { const client = createClient({ baseUrl: 'https://api.example.com' }); return client.GET('/users'); }\nexport function g(client: any) { return client.GET('/users'); }\nexport function h() { return client.GET('/users'); }\n",
                )],
                &[HOST, BARE, COMPOSED],
            ),
            (
                "factory and hook",
                &[
                    ("client.ts", CLIENT),
                    (
                        "use.tsx",
                        "import { useMemo } from 'react';\nimport createClient from 'openapi-fetch';\nimport { make } from './client';\nexport function A() { const api = make(); api.GET('/users'); return null; }\nconst useApi = () => createClient({ baseUrl: '/api/v1' });\nexport function B() { const api = useApi(); api.GET('/users'); return null; }\nexport function C() { const api = useMemo(() => createClient({ baseUrl: '/api/v1' }), []); api.GET('/users'); return null; }\n",
                    ),
                ],
                &[COMPOSED, COMPOSED, UNKNOWN],
            ),
            (
                "class members",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nexport class Users {\n  private client = createClient({ baseUrl: '/api/v1' });\n  private http;\n  constructor() { this.http = ky.create({ prefixUrl: 'https://api.example.com' }); }\n  a() { return this.client.GET('/users'); }\n  b = () => this.http.get('/users');\n}\n",
                )],
                &[COMPOSED, HOST],
            ),
            (
                "a factory whose base each call gives",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nimport ky from 'ky';\nfunction make(baseUrl = '/api/v1') { return createClient({ baseUrl }); }\nconst a = make();\na.GET('/users');\nconst b = make('');\nb.GET('/users');\nconst c = make(undefined);\nc.GET('/users');\nlet h;\nconst d = make(h);\nd.GET('/users');\nlet k;\nif (d) k = '';\nconst e = make(k);\ne.GET('/users');\n",
                )],
                &[COMPOSED, BARE, COMPOSED, COMPOSED, UNKNOWN],
            ),
            (
                "held in an object",
                &[(
                    "c.ts",
                    "import createClient from 'openapi-fetch';\nexport const api = { users: createClient({ baseUrl: '/api/v1' }) };\napi.users.GET('/users');\nconst { users } = api;\nusers.GET('/users');\n",
                )],
                &[COMPOSED, COMPOSED],
            ),
            (
                "passed in",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nexport class Users {\n  constructor(private readonly api: any) {}\n  a() { return this.api.get('/users'); }\n}\nconst load = (http: any) => http.get('/users');\nconst api = ky.create({ prefixUrl: 'https://api.example.com' });\nnew Users(api);\nload(api);\n",
                )],
                &[HOST, HOST],
            ),
            (
                "alias, let and conditional",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nconst first = ky.create({ prefixUrl: '/api/v1' });\nconst api = first;\napi.get('users');\nlet http;\nhttp = ky.create({ prefixUrl: '/api/v1' });\nhttp.get('users');\nconst client = process.env.X ? first : ky;\nclient.get('users');\n",
                )],
                &[COMPOSED, COMPOSED, UNKNOWN],
            ),
            (
                "an axios factory in another module",
                &[
                    (
                        "http.ts",
                        "import axios from 'axios';\nexport const create = () => axios.create({ baseURL: '/api/v1' });\n",
                    ),
                    (
                        "c.ts",
                        "import { create } from './http';\nconst api = create();\napi.get('/users');\n",
                    ),
                ],
                &[UNKNOWN],
            ),
            (
                "an axios instance passed in, inherited or memoised",
                &[
                    (
                        "load.ts",
                        "export function load(client: any) { return client.get('/users'); }\n",
                    ),
                    (
                        "base.ts",
                        "import axios from 'axios';\nimport { load } from './load';\nconst http = axios.create({ baseURL: '/api/v1' });\nload(http);\nexport class Base { protected http = axios.create({ baseURL: '/api/v1' }); }\n",
                    ),
                    (
                        "a.ts",
                        "import { Base } from './base';\nexport class Users extends Base {\n  all() { return this.http.get('/users'); }\n}\n",
                    ),
                    (
                        "b.ts",
                        "import axios from 'axios';\nimport { useMemo } from 'react';\nexport function V() {\n  const api = useMemo(() => axios.create({ baseURL: '/api/v1' }), []);\n  return api.get('/users');\n}\n",
                    ),
                ],
                &[UNKNOWN, UNKNOWN, UNKNOWN],
            ),
            (
                "an axios instance with no base, passed in",
                &[(
                    "a.ts",
                    "import axios from 'axios';\nconst http = axios.create({ timeout: 5 });\nfunction load(client: any) { return client.get('/users'); }\nload(http);\n",
                )],
                &[BARE],
            ),
            (
                "an axios instance not bound at module scope",
                &[(
                    "c.ts",
                    "import axios from 'axios';\nexport class Users {\n  private http = axios.create({ baseURL: 'https://api.example.com' });\n  a() { return this.http.get('/users'); }\n}\nexport function f() { const api = axios.create({ baseURL: '/api/v1' }); return api.get('/users'); }\nexport function g() { const api = axios.create({ timeout: 1 }); return api.get('/users'); }\n",
                )],
                &[UNKNOWN, UNKNOWN, BARE],
            ),
        ],
    );
}

/// What the edge and `match` say about the base.
#[test]
fn the_reports_say_what_the_base_did() {
    let tree = Tree::new(
        "reports",
        &[(
            "c.py",
            "import os\nimport httpx\na = httpx.Client(base_url='/api/v1')\na.get('/users')\nb = httpx.Client(base_url=os.environ['API'])\nb.get('/users')\n",
        )],
    );
    let json = tree.run(&["match", "--json"]);
    assert!(
        json.contains("client base URL composed with request path"),
        "{json}"
    );
    // `normalize` prints the paths as written.
    let normalized = tree.run(&["normalize"]);
    assert!(!normalized.contains("/{*}/users"), "{normalized}");
    let text = tree.run(&["match"]);
    assert!(
        text.contains("is sent on a client whose base URL Cartograph did not resolve"),
        "{text}"
    );
}

/// Recursion, cycles and depth end.
#[test]
fn clients_defined_in_terms_of_themselves_are_read() {
    let chain: String = (0..60).fold(
        "import httpx\nc0 = httpx.Client(base_url='/api/v1')\n".to_owned(),
        |mut s, i| {
            let _ = writeln!(s, "c{} = c{i}", i + 1);
            s
        },
    );
    let long = format!("{chain}c60.get('/users')\n");
    let files: &[(&str, &str)] = &[
        ("a.py", "from b import client\nclient.get('/users')\n"),
        ("b.py", "from a import client\n"),
        (
            "c.py",
            "import httpx\nclass C(C):\n    def client(self, x):\n        x = x or self.client(x)\n        return x.get('/users')\ndef f(client):\n    client = f(client)\n    return client.get('/users')\n",
        ),
        ("d.py", &long),
    ];
    let found = Tree::new("cycles", files).requests();
    assert_eq!(found.len(), 4, "{found:?}");
}

/// What `docs/resolver/client-bases.md` lists as not read.
#[test]
fn the_documented_limits_are_the_ones_there_are() {
    check(
        "limits",
        &[
            (
                "kept in app.state",
                &[(
                    "c.py",
                    "import httpx\ndef start(app):\n    app.state.client = httpx.AsyncClient(base_url='https://api.example.com')\nasync def f(request):\n    return await request.app.state.client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "returned through a local by a module that names no client",
                &[
                    ("app/__init__.py", ""),
                    (
                        "app/gh.py",
                        "import httpx\ngithub = httpx.Client(base_url='https://api.example.com')\nclass GitHub:\n    def __init__(self):\n        self.client = github\n",
                    ),
                    (
                        "app/deps.py",
                        "from app.gh import github\ndef get_github():\n    found = github\n    return found\n",
                    ),
                    (
                        "c.py",
                        "from app.deps import get_github\ngh = get_github()\ngh.get('/users')\n",
                    ),
                ],
                &[BARE],
            ),
            (
                "handed over by a module that names no client",
                &[
                    ("app/__init__.py", ""),
                    (
                        "app/gh.py",
                        "import httpx\ngithub = httpx.Client(base_url='https://api.example.com')\n",
                    ),
                    ("app/run.py", "def run(gh):\n    gh.get('/users')\n"),
                    (
                        "app/main.py",
                        "from app.gh import github\nfrom app.run import run\nrun(github)\n",
                    ),
                ],
                &[BARE],
            ),
            (
                "a base kept by a constructor, or from request.param",
                &[(
                    "tests/test_c.py",
                    "import httpx\nimport pytest\nclass Api:\n    def __init__(self, base_url=''):\n        self.client = httpx.Client(base_url=base_url)\napi = Api()\napi.client.get('/users')\n@pytest.fixture(params=['http://a.example', 'http://b.example'])\ndef client(request):\n    return httpx.Client(base_url=request.param)\ndef test_a(client):\n    client.get('/users')\n",
                )],
                &[UNKNOWN, UNKNOWN],
            ),
            (
                "taken out of a list",
                &[(
                    "c.py",
                    "import httpx\nfor client in [httpx.Client(base_url='https://api.example.com')]:\n    client.get('/users')\n",
                )],
                &[BARE],
            ),
            (
                "a project class's own get",
                &[(
                    "c.py",
                    "import requests\nclass GitHub:\n    base_url = 'https://api.example.com'\n    def get(self, path):\n        return requests.get(self.base_url + path)\n    def users(self):\n        return self.get('/users')\n",
                )],
                &["GET / ClientPathNotCanonical", BARE],
            ),
            (
                "request, stream, and a call on the constructor",
                &[(
                    "c.py",
                    "import httpx\nclient = httpx.Client(base_url='/api/v1')\nclient.request('GET', '/users')\nclient.stream('GET', '/users')\nhttpx.Client(base_url='/api/v1').get('/users')\n",
                )],
                &[],
            ),
            (
                "ky under another name",
                &[(
                    "c.ts",
                    "import ky from 'ky';\nconst billing = ky.create({ prefix: '/api/v1' });\nbilling.get('users');\nbilling.get('/users');\n",
                )],
                &[COMPOSED],
            ),
        ],
    );
}
