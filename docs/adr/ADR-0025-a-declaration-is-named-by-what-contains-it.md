# ADR-0025 — A declaration is named by what contains it

**Status:** Proposed · 2026-12-31 · Refines [ADR-0011](ADR-0011-node-identity-within-a-graph.md)

## Context

A node's identity is (kind, name, file). ADR-0011 noted that two artefacts of
one name in one file collapse into one node, and held that no analysis but the
ORM resolver, which refuses the case, produced it. That is no longer so. A
repository class with a method `create` and a route handler `create` in the same
file were one node, and a request to the handler was traced to the table that
only the method writes (#301). Two nested `wrapper` functions, two class-based
endpoints and two generated services did the same. Each edge was right; the path
through the shared node was a claim that no line of source supports.

Several resolvers refused relationships to avoid that node, and so lost ones that
are true.

## Decision

The identity stays (kind, name, file). The name of a function, method or class is
now the names of the declarations that contain it, outermost first, joined with a
dot: `AuditRepo.create`, `create_app.create`. In TypeScript a top-level variable
counts as the container of what its value declares. A declaration of the module
keeps its plain name. Beyond 32 levels the name is cut.

Two things that contain declarations give them no name. What is declared in a
function that nothing names, `run(() => { function load() {} })`, is numbered
after the module's own declarations of its name, wherever it is written. A
TypeScript `namespace` is not read as a container either: the `load` of two of
them are `load` and `load#2`.

Declarations whose full names are still equal are numbered in source order. The
first keeps the name; later ones are `create#2`, `create#3`. Stubs marked with
`typing.overload` declare no function of their own and are not numbered.

The parser computes the name once, from positions. Every analysis uses it, so two
that describe one declaration agree.

A query may give any trailing part of the name. `create` finds `AuditRepo.create`
when nothing else is called `create`, and lists the candidates otherwise. With a
file, the complete name selects its own declaration, as a complete path does
(#305): `main.py:create` is the function of the module.

## Alternatives

- **Qualify only when two names collide.** Rejected: adding a method would rename
  a function nobody touched, and a diff would report its relationships as removed
  and added.
- **Put the line in the identity.** Rejected in ADR-0011: any edit above a
  declaration would rename it.
- **Refuse every relationship of a shared name.** Rejected: names such as
  `create`, `get` and `list` are ordinary, and most of their relationships are
  proved.
- **A separate scope field on the node.** Rejected: identity, lookup, diff, layout
  and every client would each have to learn it, and a printed name would still not
  say which declaration it is.

## Consequences

A path passes through one declaration only. Names in text, JSON and MCP answers
change once for methods and nested functions. The shape of the JSON does not
change, so its schema version does not either. The desktop map seeds positions
from names, so it may place those nodes differently once.

Comparing two trees is not affected, since one binary reads both. Adding a class
to a file changes no relationship of a function that has the name of one of its
methods. Two cases are as before. A method with the name of an imported module,
`def crud(self)` beside `from app import crud`, still refuses what the file reaches
through that module, `crud.get_users()`. And a view that the file rebinds through
`global` is refused once a method has its name too.

Relationships that were refused only because two declarations shared a node are
drawn: a call to `PrivateService.createUser()` beside `UsersService.createUser`,
and a helper or a view beside a method of its name.

A path that existed only because two declarations shared a node is gone, including
one that happened to be true: a handler `create` that calls `repo.create()` in the
same file. Cartograph does not resolve such Python method calls, so nothing proved
it.

Writing a declaration before another of the same full name shifts the numbers
after it, and a diff may show both as changed. A syntax error that hides a class
from the parser can rename its methods. Renaming a class renames its
methods, which is a removal and an addition as every rename is (ADR-0014).

The keys inside an object are not part of a name: `api.users.list` and
`api.orders.list` would both be `api.list`. The parser therefore still leaves such
a function unnamed when something else in the file, other than a member of a class,
has its key, and its requests belong to the file.
