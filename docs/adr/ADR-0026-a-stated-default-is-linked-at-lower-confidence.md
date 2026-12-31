# ADR-0026 — A stated default is linked at lower confidence

**Status:** Proposed · 2026-12-31 · The owner's decision of 2026-12-31 on #328

## Context

Many applications take the prefix of their routes from a setting:

```python
class Settings(BaseSettings):
    API_V1_STR: str = "/api/v1"

app.include_router(api_router, prefix=settings.API_V1_STR)
```

The code states a value, and the environment may replace it. Cartograph showed the
right route for a request to `/api/v1/users`, marked it `mount_prefix_unresolved` and
drew no link. In a project of this shape every route was behind that one prefix, so
nothing was linked at all.

The rule of the product is never to claim a relationship that the code does not prove.
That the route is served at `/api/v1/users` is not proved. That it is served there as
long as the setting keeps the default that the code states is.

## Decision

Such a link is drawn, and it is the second claim, not the first:

- Its confidence is half of what it would be with a literal prefix. The strongest,
  0.49, is below the weakest link between a request and a route whose prefix is
  proved, 0.52. Several defaults count once.
- Its status is `strong`, never `exact`.
- Its evidence names the setting, the value, and the file and line that state it, and
  says that the environment may change it. The same is given as data,
  `prefix_defaults`, on the edge and on the candidate, and every output shows it.
- It never wins over a proved route. When a route whose prefix is proved fits the
  request too, and the one by a default ranks first or equal, the result is ambiguous.

The same holds for `os.getenv("API_PREFIX", "/api")`, for an attribute of a plain
settings class, and for a value given where the settings object is made.

A default counts only while nothing in the code may change it. When the setting is
assigned in the application, when a validator or a constructor may set it, when its
type may convert it, or when the application sets its environment variable, the route
is only shown as a candidate, as before. When there is no default, nothing is assumed.
A loop of `setattr` over what an unread call gives is not taken for a change of the
settings: it is how applications update a row, and to count it would undo this
decision for most of them.

Neither the environment nor an env file is read, now or by this decision.

A prefix that is a constant is no default. Where the code proves what a name holds, it
counts as a literal, with full confidence and no mark.

## Alternatives

- **Link only what the user confirms**, in a settings file of the project
  (`API_V1_STR = "/api/v1"`). Such a link would be as good as proved. Not chosen: a
  first run on such a project would still show nothing, and a file that no one keeps
  up to date would make a wrong link look certain.
- **Both**: a default at lower confidence, and a confirmed value at full confidence.
  It can be added later without changing anything decided here. Not chosen now,
  because it needs a configuration format that nothing else needs.
- **Keep the candidate only.** Not chosen: the request and the route are there, and
  the user is left to join them by hand for the whole application.
- **Read the env file.** Rejected: it may hold secrets, often is not in the
  repository, and says how one machine is set up and not what is deployed.

## Consequences

Projects that use neither form have the decisions they had, and the same JSON.

A deployment that sets the variable to something else makes these links wrong. The
mark says so, and a reader who knows the deployment can judge it.

The factor of one half is a choice and not a measurement. No labelled data holds such
a link, so the calibration of M08 says nothing about it.

A request that was linked to a proved route stays linked to it when that route is the
better match. One that fits a proved route and, equally well or better, a route by a
default is now ambiguous. Before, that was so for simple settings classes only; for
the forms that are newly read, such as `os.getenv` with a default, a link to the
proved route is given up.
