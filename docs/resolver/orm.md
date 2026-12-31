# ORM and database resolution (M06)

Implemented in [`cartograph-resolver`](../../crates/cartograph-resolver/) (`orm.rs`).
Completes the chain the product exists to produce:

```
CheckoutButton.tsx → POST /api/orders → create_order() → Order → orders
```

Static source analysis only. Nothing executes Python, imports a module,
connects to a database, reads the environment, or runs an ORM.

## The rule that decides every case

**A class is a model only when the source says so.** Inheriting a recognised
ORM base is the evidence; a name that looks like a model is not.

| Framework | Recognised bases |
|---|---|
| SQLAlchemy | `DeclarativeBase`; `db.Model`, unless it is shown to be something else; `<object>.Model`, when the object is shown to be a Flask-SQLAlchemy one (below); `Base` or `Model`, when it is shown to be a declarative base (below) |
| SQLModel | `SQLModel` of `sqlmodel`, or a class of the project that inherits from it; and the class itself says `table=True` ([below](#sqlmodel-321)) |
| Django | `models.Model`, unless it is shown to be something else; `Model`, when it is shown to be Django's (below) |

Only module-scope classes are considered; a model defined inside a function is
not a module's schema. `class OrderBase` is not `Base`, and `class Plain` with
a `__tablename__` is not a model.

**`Base` is read by what it is, not by its name** (#202). It is the usual name
for `declarative_base()`'s result, but just as natural for a Django abstract
model or a plugin class, and reading it by spelling made Django models
SQLAlchemy ones without a table, or made a plain class a phantom model that
removed a real namesake as ambiguous. A base written `Base` makes a class a
SQLAlchemy model only when every binding of `Base` that runs is a declarative
base, and there is at least one. A binding inside `if TYPE_CHECKING:` (or
`if typing.TYPE_CHECKING:`, the guard imported from `typing` or
`typing_extensions`) does not run and is not counted, so the `else` binding
decides. What is traced:

| Binding of `Base` | Read as |
|---|---|
| `from sqlalchemy.orm import DeclarativeBase as Base`, or any import from a `sqlalchemy` module | declarative base |
| `Base = declarative_base()` or `automap_base()`, the function imported from `sqlalchemy`, under an alias too (`declarative_base as db_base`), or called through a `sqlalchemy` module (`orm.declarative_base()`) | declarative base |
| `Base = reg.generate_base()` where `reg = registry(...)` at module level, or `Base = registry(...).generate_base()`, `registry` imported from `sqlalchemy` (`sqlalchemy.orm.registry(...)` too) | declarative base |
| a class decorated `@as_declarative()` or `@reg.as_declarative_base()` | declarative base |
| `from app.db import Base`, followed to what binds `Base` in that project module, including a re-export from `sqlalchemy` (`app/db.py: from sqlalchemy.orm import DeclarativeBase as Base`), through any number of modules | whatever that binding is |
| bound more than once (`if`/`else`, `try`/`except`, assigned twice), every binding a declarative base | declarative base |
| `class Base(models.Model)` | a model by its own base; subclasses take its ORM (below) |
| `class Base(DeclarativeBase)`, under any name, `DeclarativeBase` imported from `sqlalchemy` | the base that models are built on, not a model itself (#343); its subclasses are SQLAlchemy models. One that names a table is read as a model |

What is not, and makes nothing a model: a `Base` bound by nothing; imported
from outside the project and outside `sqlalchemy`; bound only by a star
import; assigned any other value (`object`, a call to a project function, even
one called `declarative_base`, or `generate_base()` on something not shown to
be a `registry`); both declared and imported in one file, since which runs last
is not recorded; bound more than once when any binding is not a declarative
base; guarded by a `TYPE_CHECKING` that is not `typing`'s, or by any other
condition (`if not TYPE_CHECKING:`). Only the spelling `Base` is traced: a
declarative base under another name, such as `SqlBase = declarative_base()`,
was not recognised before and is not now.

**`Model` is read by what it is, too** (#255). Django, Flask-SQLAlchemy and
Flask-AppBuilder each call their base `Model`, and so do Keras for a neural
network, Mesa for a simulation and lmfit for a curve. Reading it by spelling
made each of those an ORM model, with an access edge from every function that
constructed it, and one sharing a Django model's name removed that model as
ambiguous. A base written `Model`, or imported under that name and renamed
(`from django.db.models import Model as M`), makes a class a model when every
module-level binding of it that runs is an ORM's base, and there is at least
one. The ORM is the one the binding names. A class that names its own table may
be a model without that (below). What is traced:

| Binding | Read as |
|---|---|
| `Model` imported from `django.db.models`, `django.contrib.gis.db.models`, `djongo.models` or `django_mysql.models`, or a submodule of one | Django |
| `Model` imported from `flask_appbuilder`, `flask_sqlalchemy` or a submodule of either; `from sqlalchemy.orm import DeclarativeBase as Model` | SQLAlchemy |
| `declarative_base()`, `registry(...).generate_base()`, a class decorated `@as_declarative()`: whatever the table above accepts for `Base` | SQLAlchemy |
| `database.Model` or `database.make_declarative_base()` where `database` is, under any name, an instance of `flask_sqlalchemy`'s `SQLAlchemy`, of `flask_appbuilder`'s `SQLA`, or of a project class inheriting one | SQLAlchemy |
| an assignment: `Model = database.Model`, `Model = extensions.db.Model`, either branch of `db.Model if db else object`, the second argument of `typing.cast(Any, db.Model)` | whatever the value is |
| a class: `class Model(database.Model)`, `class Model(models.Model)`, `class Model(declarative_base())`, `class Model(SqlBase)` with `SqlBase = declarative_base()` | the ORM of its base |
| `from app.db import Model`, `from .db import Base as Model`, `import app.db` with `app.db.Model`: a name in a project module or package, with or without an `__init__.py` | whatever binds it there, and on through the modules that one imports from |
| no other binding, and a star import: `from django.db.models import *`, `from flask_appbuilder import *`, or of a project module that binds the name and has no `__all__` or one listing it | as above. The last one decides, so one after it that is not read refuses, and one before it does not matter |
| `object` or `None` under an `except`, an `if`, or before the import: a stand-in for a missing library | not counted, when there is another binding |
| bound more than once, every binding an ORM's | that ORM. When they are not the same ORM's, the class's own `__tablename__` or `Meta.db_table` decides, and a class with neither is a model whose ORM is not named |
| only one of several bindings runs, an ORM's base in one branch and in the others a name this analysis cannot read or a class with no base: `try: from django.db.models import Model` with `except ImportError: from compat import Model`, or `db.Model if full else Lite` | a model whose ORM is not named, unless its own `__tablename__` or `Meta.db_table` says. Not when another branch is a known library's, or when a binding at the left margin follows another |

An import inside a function binds nothing at module level and is not counted;
nor is one inside `if TYPE_CHECKING:`.

**`models.Model` and `db.Model`** are traced the same way, so Keras' `from
tensorflow.keras import models` with `class Forecast(models.Model)` makes no
model either. They are the conventional spellings of Django's and
Flask-SQLAlchemy's base, so where the binding cannot be followed (nothing
binds `models`, `db = make_db()`, a missing project module, a star import of a
library) they are still read as those. Two things speak against that: a
binding shown to be something else, and, for `models.Model`, an import of
`models` from a library that is not Django (`from corp.library import
models`). That import says which module it is, while `from corp.library import
db` does not say what the object is, and `db.Model` stays SQLAlchemy's.

**`database.Model`, `extensions.db.Model`** and any other `<object>.Model` is a
SQLAlchemy base only when every binding of the object that runs is an instance
of `flask_sqlalchemy`'s `SQLAlchemy`, of `flask_appbuilder`'s `SQLA`, or of a
project class inheriting one, through any number of modules (#343). Its spelling
says nothing: `keras.Model`, `ml.Model` of a project module and `store.Model`
from a factory that is not read make nothing a model. An object kept on another
one, `ext.db.Model` with `ext = Extensions()`, is not followed.

**A class that names its own table is a model** under any base written this way
that is not shown to be something else: `from mycompany.db import Model`,
`Model = wrap(Model)`, `db, Model = db, db.Model`, or a project `class Model`
over a mixin from outside the project. The declaration is the evidence:
`__tablename__` or `__table__` in the class body makes it SQLAlchemy's, and
`db_table` in its `Meta` Django's. A `__table__`, or a `__tablename__` that is
a method, leaves the table unresolved. A class deriving from such a model is
one too.

**Shown to be something else** means that every binding is one of:

- a class of the project whose bases, followed to the end, are all read and
  none an ORM's, with no decorator and no metaclass but `ABCMeta`; or a function;
- a name from a library known to have a `Model` of its own: Keras, TensorFlow,
  PyTorch, Pydantic, Mesa, lmfit, Gurobi, Peewee (with playhouse), Tortoise,
  Odoo, MongoEngine, PynamoDB, Cassandra, App Engine. A project that is itself
  such a package, or has one of that name at its root or in `src`, is read
  instead;
- a name from Django's or SQLAlchemy's own modules that is not a model base,
  such as `Manager`.

A class under such a base is no model, whatever it declares, and is left out.
Only one that says something a model says, such as a `__tablename__` under
Keras' `Model`, is still an unresolved candidate, when the base comes from
outside the project ([below](#a-base-outside-the-analysed-tree-162)).

**What else is refused is reported.** A class whose base is written `Model`,
`models.Model` or `db.Model`, that names no table and is not taken for a model,
is an unresolved candidate ([below](#a-base-outside-the-analysed-tree-162)):
one under a `Model` from a library this analysis does not know, a call it does
not follow, an ORM's `Model` in one branch and Keras' in the other, or bound by
nothing.

A Django default table is derived when `Model` is imported by name or is a
class in the project; for a `Model` that is star-imported from Django or
assigned (`Model = models.Model`) it stays unresolved, and only a declared
`Meta.db_table` names the table.

**A `.pyi` stub declares no model** (#199). A stub restates a module's types
for a checker; nothing in it runs. Counting its classes made
`class Order(models.Model): ...` in `models.pyi` a second `Order` beside the
one in `models.py`, and the real model was removed as ambiguous with its table
and every edge. An import never resolves to a stub either
([incremental engine](../development/incremental-engine.md)).

## Table-name resolution

| Case | Result |
|---|---|
| `__tablename__ = "orders"` | `Declared` — read exactly |
| `Meta.db_table = "orders"` | `Declared` — read exactly |
| Flask-SQLAlchemy model without `__tablename__`, its base the `Model` of a `db` traced to `SQLAlchemy(...)` | `Derived` — the class name in snake case, `blog_post` for `BlogPost` ([below](#flask-sqlalchemys-default-329)) |
| SQLAlchemy model without `__tablename__` that inherits from a model with a table | `Shared` — the parent's table; under Flask-SQLAlchemy only when it has no primary key of its own ([below](#a-model-that-inherits-from-another-one-343)) |
| any other SQLAlchemy model without `__tablename__` | **Unresolved** |
| SQLModel model without `__tablename__` | `Derived` — the class name in lower case, `heroteam` for `HeroTeam`, or the `__tablename__` of a base ([below](#sqlmodel-321)) |
| Django without `db_table`, the model's own `Meta.app_label` is a string literal | `Derived` — `<app_label>_<modelname>` |
| Django without `db_table`, `Meta.app_label` assigned something else | **Unresolved** |
| Django model whose base, at any depth, sets `app_label` or `db_table` in its `Meta`, or `proxy` to anything but a literal `False`; or a `Meta` in the chain extends a class outside the model's bases, or is bound by assignment; or a base inside the project does not resolve to one class | **Unresolved** — the option may be inherited |
| `__tablename__`, `db_table`, `app_label`, or an `apps.py` `label`/`name` assigned twice, or not a whole string literal, or holding an escape | **Unresolved** |
| one of those bound other than by a plain assignment in the class body: under `if`, `try`, `with` or `for`, by `+=`, `:=`, a tuple target, an import or a `def`, deleted with `del`, or annotated with no value | **Unresolved** — not the default, nor what an earlier assignment gave |
| any of these options in a `Meta` that is itself under an `if` or `try`, or is one of two | **Unresolved** — not known to be the model's `Meta` |
| Django without `db_table` or `Meta.app_label`, app package's `apps.py` states its label or name | `Derived` — `<app_label>_<modelname>` |
| Django without `db_table`, no `apps.py`, or one that is contradictory, non-literal or names another app | **Unresolved** |
| Django model whose own `Meta` says `abstract = True` or `proxy = True` | **Unresolved** — no table of its own |
| Django model whose own `Meta` says `abstract = False` or `proxy = False` | as if the option were absent |
| `abstract` or `proxy` assigned twice, or anything but a literal `True` or `False`, or bound other than by a plain assignment (under `if`/`try`, a tuple target, `:=`, `|=`) | **Unresolved** — not known whether the model has a table |
| `db_table = settings.TABLE` | **Unresolved** — not a string literal |

An explicit declaration always wins. **No name is ever derived from a class
name alone**: it takes a library whose documented rule that is, shown to be the
one in use. Django's default is `applabel_modelname` and the app label lives
in the app's configuration, not the model file — deriving `order` from `Order`
would be wrong for every app that sets a label. The label is therefore read
from the app package's own `apps.py`: the `label` its `AppConfig` subclass
states, else the last component of its `name`, which must be the package's own
directory ([BUG-0009](../../agentos/artifacts/bugs/ART-BUG-0009-django-default-tables.md)).
Anything less certain refuses. `abstract` and `proxy` are read by value
([#161](https://github.com/Rexy-5097/cartograph/issues/161)): only a literal
`True` turns one on, a literal `False` is the same as not assigning it, and
any other value (a name, a call, `not x`, `1`) refuses the table as unknown
rather than reading it as either. So does an option bound other than by a
plain assignment: under `if` or `try`, in a tuple target, by `:=` or by `|=`.
Only the model's own `Meta` decides `abstract`, as in Django, which resets it
on an abstract base's `Meta`: a subclass with no `Meta`, or with
`class Meta(Base.Meta)`, is concrete unless it says `abstract = True` itself.
`proxy` is not reset, so a subclass inherits it the same two ways; a base
whose `Meta` sets `proxy` to anything but a literal `False` refuses the
subclass's table, like an inherited `app_label` or `db_table`.

A model is recognised by a `models.Model` or SQLAlchemy base, by
`AbstractUser`/`AbstractBaseUser` imported from `django.contrib.auth.models`,
or by a base that **resolves to a class already known to be a model**: in the
same file, or in another file through the class's own imports, across any
number of files (`class Order(TimeStamped)` with
`from core.models import TimeStamped`). It takes that model's ORM. Resolution
is by import, never by name: a base that merely shares a model's name, an
ambiguous import and an import that leaves the project make nothing a model;
the last two may leave a candidate ([below](#a-base-outside-the-analysed-tree-162)).
Nor does `base.Stamped` after `from core import base` where `core/__init__.py`
assigns `base` itself, which hides the module `core/base.py` (#252). Where
only a star import from outside the project could, the base is read, and the
edges of the model and of the models inheriting from it state the assumption,
``assumes `from decimal import *` in core/__init__.py (outside the project)
does not define `base` ``. An access through a class-level `queryset` states
it too, for the model's module and for those of the classes it inherits from.
A star import is followed under the rules of
[import resolution](imports.md): in the package the base is imported from
(`core/models/__init__.py: from .base import *`, #190) and in the model's own
file (`from core.models.base import *`, #203). One that cannot be followed
makes nothing a model, and the class is not reported as a candidate either:
whether a class is a model and whether its base is outside the analysed tree
are decided by the same resolution, so a subclass of a project model is never
said to inherit Django's own `models.Model` from outside the tree.

`abstract`, `proxy`, `db_table` and `app_label` count only when assigned inside
the model's own `Meta`. A field with one of those names is a column. A binding
in a method, a nested class, a `lambda` or a comprehension is not the class's,
and one under `if TYPE_CHECKING:` (`typing`'s) never runs: `__tablename__: str`
there leaves the real `__tablename__ = "orders"` as it is.

Plain SQLAlchemy 2.0 requires
`__tablename__` on a concrete model that inherits from no other one, so its
absence there means abstract or a naming callback this analysis cannot see. Both
refuse.

Real evidence for the refusal being right: Django's own `unmanaged_models`
tests declare `A02` with `db_table = "a01"`. Reading the declaration gives
`a01`; deriving from the class name would have given `a02` — wrong.

**Ownership is decided by span containment, not by name.** Every Django model
nests a class called `Meta`, so matching the attribute by owner *name* attributes
the first `db_table` in a file to every model in it. That was a real defect,
found by inspecting output: a model with a dynamic `db_table` inherited an
unrelated model's table.

### Flask-SQLAlchemy's default (#329)

```python
db = SQLAlchemy(app)

class BlogPost(db.Model):       # the table `blog_post`
    id = db.Column(db.Integer, primary_key=True)
```

The library names a table after the class, in snake case: `HTTPLog` is
`http_log` and `OAuthClient` is `o_auth_client`. The name is derived where the
library would do so and nothing else can have named the table:

| Written | Table |
|---|---|
| `class A(db.Model)`, `class A(database.Model)` or `class A(extensions.db.Model)`, where the object is traced, through any number of modules, to `SQLAlchemy(...)` from `flask_sqlalchemy` | derived |
| `db.Model` that is SQLAlchemy's by its spelling only: nothing binds `db`, `db = make_db()` | **Unresolved** |
| `SQLAlchemy(model_class=Base)`, `Base` a class of the project that derives from `DeclarativeBase`, `DeclarativeBaseNoMeta` or the library's own `Model`, or has no base | derived |
| a `model_class` that names a table itself, has an `__init_subclass__` or a decorator, such as `@as_declarative()`, is `declarative_base()`'s result, or is not read | **Unresolved** |
| `disable_autonaming=True`, or anything but a literal `False`; `SQLAlchemy(**options)` | **Unresolved** |
| `db` made by a project subclass of `SQLAlchemy` | derived, unless the subclass has an `__init__`, a `Model` or a `make_declarative_base` of its own, or another base |
| the class says `__abstract__ = True` | **Unresolved** — it has no table. A subclass of it has one |
| a base in the project, at any depth, with a `__tablename__` or `__table__` | **Unresolved** — that is used instead |
| a base in the project, at any depth, with an `__init_subclass__` | **Unresolved** — it runs before the library looks for a name, and may set one |
| `class Dog(Animal)`, `Animal` a model with a table | that one's, or a table of its own when it has a primary key of its own ([below](#a-model-that-inherits-from-another-one-343)) |
| a base from outside the project, `class User(UserMixin, db.Model)` | derived; the rule says ``assumes UserMixin (outside the project) set no __tablename__`` |
| a base that does not resolve, or is not a name (`Generic[T]`, a call), or a metaclass | **Unresolved** |
| Flask-AppBuilder's `Model`, or `SQLA().Model` | **Unresolved** — only its older versions name tables |

`trace` says why, where it ends at a model whose table is not known.

### A model that inherits from another one (#343)

```python
class Employee(Base):
    __tablename__ = "employees"

class Manager(Employee):        # the table `employees`
    __mapper_args__ = {"polymorphic_identity": "manager"}
```

SQLAlchemy calls it single-table inheritance: a class that ends up with no table
of its own uses the one of the model it inherits from, at any depth, also through
an abstract model. `Manager` is linked to `employees`, and the evidence names the
parent: ``shares "employees" with `Employee` (app/people.py:3), which it inherits
from``. Flask-SQLAlchemy would name a table after the class, and does so only
when the class has a primary key that is not its parent's:

| Written, in Flask-SQLAlchemy | Table |
|---|---|
| `class Manager(Employee)` with columns, relationships and methods, none of them a primary key | the parent's |
| `id = db.Column(..., primary_key=True)` or `mapped_column(..., primary_key=True)` in the class body, or a `PrimaryKeyConstraint` in its `__table_args__` | `manager`, its own |
| the same in a mixin or an abstract model that comes before the parent, or as what a `@declared_attr` method returns | its own |
| a primary key in a mixin or abstract model **above** the parent | the parent's: the key is the parent's |
| `Mapped[int]`, `Mapped[Status]`, `Mapped[datetime]`: a built-in type, one of Python's or SQLAlchemy's modules, or a class of the project | no key |
| `Mapped[intpk]`, where `intpk` is an `Annotated[...]` or comes from outside the project | **Unresolved** |
| `id = make_id()`, `id = other.id`, `primary_key=FLAG`, `**options`, a column under an `if`, a `@declared_attr` that does more than return, `__table_args__ = ARGS` | **Unresolved** — it may be a key |
| a `@declared_attr.cascading` that may be a key, or a `__table_args__` method that may hold one, anywhere above | **Unresolved** — it is run for the subclasses too |

For both libraries the table stays **Unresolved**, and the reason says which it
is, when something else may name it:

- a base beside the parent has a `__tablename__` or `__table__`;
- a base, at any depth, has an `__init_subclass__`, a metaclass, or a base that is
  not a name (`Generic[T]`, a call);
- the class inherits from two models with a table, from one that may be abstract
  (`__abstract__ = FLAG`), or from a base that does not resolve to one class;
- the parent's own table is not known;
- the models are not traced to SQLAlchemy's declarative base or to
  `SQLAlchemy(...)`: a `db` from a module that is not read, Flask-AppBuilder's
  `Model`, or `disable_autonaming=True`.

A base from outside the project is assumed not to decide it, and the evidence
says so: ``assumes UserMixin (outside the project) set no __tablename__ and no
primary key``.

### SQLModel (#321)

```python
class UserBase(SQLModel):              # a schema, no table
    email: str

class User(UserBase, table=True):      # the table `user`
    id: int | None = Field(default=None, primary_key=True)

class UserPublic(UserBase):            # a schema again
    id: int
```

**Only `table=True` makes a model**, in the statement of the class itself. A
class without it is no model, no candidate and no rival, whatever it is called
and whatever it inherits from: `class LogRead(Log)` under a table model `Log` has
no table, and neither has a class with `table=False`. So the schemas beside a
model never make its name ambiguous.

**`SQLModel` is read by what binds it**, as `Model` is above: imported from
`sqlmodel` or a module in it, under any name, as `sm.SQLModel`, by
`from sqlmodel import *`, or handed on by modules of the project. A class of the
project that inherits from it counts too, at any depth and under any name:
`class Base(SQLModel)`, or one that is called `SQLModel` itself. Every binding
that runs has to be one.

The table is the first of these that applies:

| Written | Table |
|---|---|
| `registry=...` in the class statement, `__abstract__ = True`, or an `__abstract__` that is not read | **Unresolved** — such a class is a base |
| a base, at any depth, that is a table model itself, or may be | **Unresolved**, also with a `__tablename__` |
| `__tablename__ = "orders"` in the class, annotated or not | `Declared` |
| any other `__tablename__` or a `__table__` in the class | **Unresolved** |
| a base that does not resolve to one class, or is not a name (`Generic[T]`, a call); a metaclass; a base with an `__init_subclass__` | **Unresolved** |
| the nearest base that has a `__tablename__`, in the order Python looks, is under `SQLModel` and gives a string literal | that name; the evidence says which base |
| that base has a method, `@declared_attr def __tablename__(cls)`, another value, or a `__table__`; or it is a plain mixin | **Unresolved** — it says what the table is called |
| none of these | the class name in lower case, with no underscores |

A base from outside the project is assumed not to name the table, and the
evidence says so: ``assumes Audited (outside the project) set no
__tablename__``.

Where `table` is not a literal, `table=IS_TABLE` or `**options`, it is not known
whether the class is a model. It is listed as a candidate, as a class whose base
is not read is ([below](#a-base-outside-the-analysed-tree-162)). So is one that
says `table=True` under a base from a library:
`class Account(SQLModelBaseUserDB, table=True)`. Under a base that is known to be
something else, such as pydantic's `BaseModel`, `table=True` means nothing.

These rules are taken from SQLModel's documentation and from what is known of its
source; they were not checked by running the library. The least certain is the
one for a table model under another table model, which is why it is refused.

## A base outside the analysed tree (#162)

```python
from django.db import models
from auditlog.models import AbstractLogEntry

class AuditLogEntry(AbstractLogEntry):
    note = models.TextField()
```

`AbstractLogEntry` comes from a library the analysis does not read, so whether
`AuditLogEntry` is a model, and which table it has, cannot be proven, and no
table is claimed. The class is not left out silently either: it is reported as
an **unresolved candidate**, apart from the models, with a reason naming every
base that leaves the tree and the module each is imported from. A base reached
through classes in the project names the nearest of them, the one that
inherits it directly (``inherited through `LogBase` ``):

> base `AbstractLogEntry` (imported from `auditlog.models`) is not in the
> analysed tree, so whether the class is a model, and its table, are unknown

The summary counts these as `possible models`, when there are any, and the text
of `match` lists each with its place and its reason. A SQLModel class whose
`table` is not a literal is one of them too, with that as the reason (#321), and
so is a SQLModel that shares its name with a model of SQLAlchemy or Django.

`match --json` lists it in `orm` in the shape every model with an unresolved
table already has: no `table`, that reason in `table_evidence`
(`table not resolved: …`), and no `accessed_by`. It is not counted in
`totals.orm_models`. A candidate draws no node and no edge, never makes a model
name ambiguous, and no access resolves to it: `AuditLogEntry.objects.all()` is
not an ORM access, because no model, and no table, is known. There is no list
of unresolved accesses to put it in, so it is left out.

Subclassing an imported name is what forms, serializers, filter sets,
factories, enums, exceptions and test cases all do, so that alone makes
nothing a candidate. A class qualifies only when it is not a recognised model,
some class it inherits from (directly, or through classes in the project) is
imported from a module outside the project, or from one that matches several
project files, and it says something only a model says. A class whose base is spelled `Model`, `models.Model` or
`db.Model` but not shown to be an ORM's (above, #255) qualifies without either, and is a
model when it names its own table,
with the reason ``base `Model` is not shown to be an ORM's model base`` when no
base outside the tree explains it:

| Evidence | Counts | Does not count |
|---|---|---|
| a field assigned in its body | a `…Field` or `…ForeignKey` class from `django.db.models`, `django.contrib.postgres.fields`, `django.contrib.contenttypes.fields` or GeoDjango's models, however the module is bound: `models.CharField(…)` after `from django.db import models`, `pg.ArrayField(…)` after `from django.contrib.postgres import fields as pg`, `django.db.models.CharField(…)` after `import django.db.models`, `ForeignKey(…)` after `from django.db.models import ForeignKey` | `forms.CharField`, `serializers.CharField`, mongoengine's `StringField`, mptt's `TreeForeignKey` |
| an option in its own `Meta` | `db_table`, `db_tablespace`, `managed`, `proxy`, `app_label`, `indexes`, `constraints`, `unique_together`, `index_together`, `default_related_name`, `get_latest_by`, `order_with_respect_to`, `base_manager_name`, `default_manager_name` | `model`, `fields`, `ordering`, `abstract` (factory_boy's factories take it too), a bare `Meta` |
| `__tablename__` assigned in its body (#255) | reported as SQLAlchemy's | a class with a `__tablename__` and no base outside the tree |
| — | | `abstract = True` on the class itself: an abstract class never has a table, so it is not reported whatever else it declares. Read by value, as above: `abstract = False` or a non-literal leaves it reported |
| inheriting, through the project's imports, from a candidate | `class Child(AuditLogEntry)`, reported as the same ORM's unless it says otherwise itself | |
| a base whose import matches several project files, in one of which it is a model, a candidate or a declarative base | `class Order(Stamped): pass`, where two directories hold a `core/base.py` and `Stamped` is a model in either | the same class when `Stamped` is an ordinary class in both |

A module matches several project files here only when the importing file's own
place does not say which is meant ([import resolution](imports.md)): a copy of
`core/` under `docs/` leaves `shop/models.py` its own `core.base`. A base whose
module does is said to do so, not to be outside the tree, and the module named
is the one that is ambiguous, however many re-exports lie before it:

> base `Stamped` is imported from `core.base`, which matches more than one file
> in this project, so whether the class is a model, and its table, are unknown

A base that only another service's `core/base.py` could be, while the importing
file's own `core/` lacks it, is reported the same way: it `matches only a file
in another directory tree of this project`.

A subclass of an abstract class is judged on its own: `class Both(TimestampMixin): pass`
says nothing a model says and is not reported, while a subclass declaring a
field is. The exception is an abstract class with an ambiguous base that may be
a model: what inherits from it is reported. Use with `.objects` is not
evidence: mongoengine documents have it too. A base inside the project that
does not resolve to one class for another reason, such as an ambiguous star
import, is not named at all, and leaves no candidate by itself.

## Handler → model access

Only a call that names the model is an access.

| Pattern | Kind |
|---|---|
| `Order.objects.filter(…)` and every other method Django documents for a manager or queryset that reads: `get`, `all`, `order_by`, `select_related`, `prefetch_related`, `values`, `annotate`, `aggregate`, `using`, `raw`, … and the asynchronous `aget`, `acount`, … | `Query` |
| `Order.objects.create/update/delete/bulk_create/bulk_update/get_or_create/update_or_create`, and their asynchronous forms | `Persist` |
| `User.objects.create_user`, `create_superuser`, and their asynchronous forms, from Django's `UserManager` | `Persist` |
| `User.objects.get_by_natural_key`, `with_perm` | `Query` |
| `Order.objects.published()`: any other method on the manager of a Django model (#334) | `Unknown` |
| `get_object_or_404(Order, …)`, `get_list_or_404(Order, …)` and their asynchronous forms, from `django.shortcuts` or `rest_framework.generics`; the first argument may be the manager, `Order.objects` | `Query` |
| `select(Order)`, `select(Order.id, Customer.id)`, `exists`, `distinct`, `aliased`, `func.count(Order.id)`, imported from `sqlalchemy` or `sqlmodel`, or as `sa.select`, or on Flask-SQLAlchemy's module-level `db` | `Query` |
| `insert(Order)`, `update(Order)`, `delete(Order)`, the same way | `Persist` |
| `session.query(Order)`, `session.get(Order, pk)`, `session.get_one(…)`, `db.get_or_404(…)` | `Query` |
| `session.bulk_insert_mappings(Order, …)`, `bulk_update_mappings` | `Persist` |
| `.join(Customer)`, `.outerjoin`, `.select_from`, `.with_entities`, `.add_columns` on any of these queries | `Query` |
| `Order.query.filter_by(…)`, Flask-SQLAlchemy's, unless the model declares `query` itself | `Query`, or `Persist` for `delete` and `update` |
| `Order(...)` | `Persist` |
| `Order.model_validate(...)`, `model_validate_json`, `model_construct`, and the older `from_orm`, `parse_obj`, `parse_raw`, `construct`, on a SQLModel model, unless it or a base in the project declares that method itself (#321) | `Persist` |

`_default_manager` and `_base_manager` are read like `objects`. The model may
be written `models.Order`, through the import that binds `models`, or under
another name, `from shop.models import Order as OrderModel`. Several models in
one call are each an access. SQLAlchemy's calls take a SQLModel model as well as
one of its own, and `session.exec(select(Order))` is read by its `select`. A
column in SQLModel's `col` is the column: `select(col(Order.id))` (#321). A model
that is made is shown as `Persist` whether or not it is then saved; the
`session.add(order)` after it is not read.

**An argument alone proves nothing** (#309): `cache.get(Order, key)` and
`registry.query(Order)` read no table. The call has to be the ORM's. A function
has to be imported from it. A method has to be called on a session, which is
known by

- what the code says it holds: `s: Session`, `with SessionLocal() as s`,
  `s = Session(engine)`, `db = SQLAlchemy()` in this module or the one it is
  imported from. The last value before the call counts. A name for a type with
  something beside it is read by the type: `tx: DatabaseDep` is a session when
  this module, or the one that `DatabaseDep` is imported from, says
  `DatabaseDep = Annotated[Session, Depends(get_db)]`, and `db: RepoDep` is none
  when that type is a class of the project with a `get` of its own (#321);
- where nothing says, its name: one that ends in `session`, `db` or one ending
  in `_db`, on any object (`self._session`, `db.session`,
  `info.context["db"]`), or a call of a name with `session` in it,
  `get_session()`, `SessionLocal()`.

It is not one when the code says it holds a `dict` or the like, a cache, or a
class of the project that declares the method called. A name that a parameter,
a local or another import gives something else is not SQLAlchemy's `select`. The model has to be of the same ORM: a Django
model given to `session.query` is no access.

A manager method that Django does not have is the project's own. The call goes
through the manager of `Order`, so it is an access to `Order`. What the method
does is not read, so its kind is `Unknown`. A few of a manager's methods ask the
database nothing, and are no access: `normalize_email`, `make_random_password`,
`check`, `deconstruct`, `contribute_to_class`, `from_queryset`, `as_manager`. An
access on a non-model produces nothing. A module-scope access names no handler and produces no edge —
attributing it to one would be a guess.

**Shadowing disqualifies.** If anything at module scope binds the model's name
— a variable, a tuple, `for` or `with` target, or a `global` declaration in a
function — or a class-scope variable does, accesses in that file are dropped:
the analysis cannot tell which binding a call site sees. A tuple, `for` or
`with` target in a class body is an attribute of the class, which neither its
methods nor the code around the class see, so it hides the model only from the
class body's own statements, such as `queryset = Part.objects.all()`. A name
bound inside a
function shadows the model in all of that function, before the binding as well
as after, and in the functions nested in it, as Python's scoping does; accesses
elsewhere in the file are unaffected. That covers a `class` or `def` of the
name (#155) and an assignment (tuple, starred, annotated and augmented
included), a `for` target, a `with … as x`, `except … as x` or `case … as x`
target, a `:=` and a parameter
(#167). A `lambda`'s parameter and a comprehension's `for` target shadow it
inside that expression only (#343): `[Order(1) for Order in kinds]` calls what
`kinds` holds. The first iterable of a comprehension and the defaults of a
`lambda` are evaluated outside it and reach the model, as in
`[Order.id for Order in Order.objects.all()]`. So a Django migration test's
`Part = self.old_state.apps.get_model("part", "part")`, or
`apps.get_model("part", "Part")` in a migration's `RunPython` function, stops
the `Part.objects.create(...)` after it from being credited to the current
`Part` class. A shadowed access is dropped, not reported as a refusal: it is
not an access to any model the analysis knows. The historical model it does
reach is not resolved. An attribute (`self.Part = ...`) binds no name and
shadows nothing; neither does an import inside a function, which is resolved as
an import.

**A builtin's name is the builtin.** `raise Warning("…")` in a file that binds
no `Warning` raises Python's, although a model is called `Warning` (#266). Other
names that nothing in the file binds are still taken for the model, since a star
import may supply them. They are not when the star imports are known to bring
another class of the name: `User` after `from app.schemas import *`, where
`app/schemas.py` declares a `User` of its own (#321). For a builtin's name, the star import has to be one that
brings the model in. `Warning.objects.all()` is always the model's: the builtin
has no `objects`.

**Ambiguous names resolve to nothing.** Two classes claiming one name are
removed from the model set entirely and listed in `ambiguous` — 25 such names
in SQLAlchemy's own repository, 158 in Django's. The framework makes no
difference, nor does the spelling of the base: `class User(database.Model)` in
one service and `class User(Base)` in another are both refused.

There is one exception. When one class is a model of SQLAlchemy or Django and
every other class of the name is a SQLModel, as in a project on its way to
SQLModel, the one that is no SQLModel is used, and its links are drawn as if it
were alone (#321). Each SQLModel is listed with the possible models, with the
place of the other as the reason, and nothing reaches it: an import that leads to
it is no access to the other one either.

## Class-based views: `queryset` (#126) and `model` (#333)

A Django or DRF class-based view names its model on the class:

```python
class CompanyMixin:
    queryset = Company.objects.all()

class CompanyList(CompanyMixin, generics.ListAPIView):
    ...
```

The class is the accessor, and the edge starts at the class node, which is
the node a URL conf's `CompanyList.as_view()` resolves to. A request can then
be traced through the view to its table.

| Written on the class | Read as |
|---|---|
| `queryset = Company.objects.all()` | an access to `Company`, any manager method, `none()` included |
| `queryset = Company.objects.select_related("x").all()` | `Company`: the value starts with the manager call |
| `queryset = models.Company.objects.all()` | `Company`, through the import that binds `models` |
| `queryset = only_active(Company.objects.all())` | nothing: what `only_active` returns is not read |
| `queryset = build()`, or two assignments in one body | nothing, and the search stops here |
| `queryset = A.objects.all() if c else B.objects.all()` | nothing: a second manager call in the value that is not an argument of another call |
| `queryset = A.objects.prefetch_related(Prefetch("b", queryset=B.objects.all()))` | `A`: the second call is an argument of `Prefetch` |
| `queryset` under an `if` or `try`, bound by a tuple target, `+=` or the like, or a `queryset` method or property | nothing, and the search stops here |

Only module-level classes are read, and only a name declared once in its
file: Python binds the last of two `class V`, and the graph would merge them
into one node. A class inside a function keeps its call as the function's
access.

A class with no `queryset` of its own inherits one. It is looked up the way
Python looks it up, in C3 method resolution order. The first class in that
order whose body assigns `queryset` decides:

- a readable assignment gives the access, with evidence naming that class;
- an unreadable one gives nothing;
- one of Django's own classes known to have none is passed over:
  `LoginRequiredMixin` and the others of `django.contrib.auth.mixins`,
  `SuccessMessageMixin`, `View`, `TemplateView`;
- any other base the analysis cannot read (a library class such as DRF's
  `ListAPIView`, or a name that does not resolve) gives nothing. It may assign
  `queryset` itself, as `GenericAPIView` does (`queryset = None`), so
  `class V(ListAPIView, CompanyMixin)` does not inherit the mixin's queryset.

Bases are followed across files, through `from m import Mixin` and
`import m` / `m.Mixin`. A cycle, an order C3 cannot reconcile, or a chain
deeper than 24 classes gives nothing.

**Django's generic views may name the model instead** (#333):

```python
class OrderList(LoginRequiredMixin, ListView):
    model = Order
```

`ListView`, `DetailView`, `CreateView`, `UpdateView`, `DeleteView`, the date
views and the mixins they are made of (`SingleObjectMixin`,
`MultipleObjectMixin`, `ModelFormMixin`) build their query, or their form, from
`model` when there is no `queryset`. The evidence is the assignment, `model =
Order in OrderList`. In any other class a `model` is whatever the class makes of
it, as in an admin inline or a form's `Meta`, so it counts only where:

- the class inherits, to the end, from one of those, imported from
  `django.views.generic` or a module in it;
- `model` is the name of a Django model, `Order` or `models.Order`, assigned
  once and not under a condition. `get_user_model()`, a string and a setting are
  not read;
- no class before the generic view has a `queryset` other than `None`, which
  goes first. Nor has another view after it: in `class A(OrderMixin, Base)`,
  with `OrderMixin(SingleObjectMixin)` and `Base(DetailView)`, Python comes to
  `Base` before the library's own `queryset`;
- the `get_queryset` that runs, if the project has one, does not show another
  model. It is the first one in method resolution order, and the next one too
  where it calls `super()`. `return Customer.objects.all()` shows customers, and
  so does `qs = Customer.objects.all()` followed by `return qs.filter(...)`. One
  that queries another model still counts where something in it may come to
  `model`: a query of `model` itself, a call on `self`, a related manager
  (`customer.orders.all()`), or a manager method of the project's own. A helper
  function that is given the other model's rows is not read, and refuses;
  one that is given a single object, `Customer.objects.get(...)`, does not.

`model` is inherited as `queryset` is, from a mixin or a base view. A base from
another library that comes before the class with the `model` may have one itself,
and refuses. One that comes after it could only have a `queryset`, and the
evidence says that it is assumed to have none:
``assumes FilterMixin (outside the project) set no `queryset` ``.

Every access is a `Query`: the attribute names what the view works on, not what
it writes.

## Edges

Two distinct relationships, never conflated:

- **handler → model**, `OrmAccess`, evidenced by the call as written. The
  handler is a function or method, or a class whose `queryset` or `model` names
  the model.
- **model → table**, `Queries`, evidenced by the declaration that named it.

Both carry provenance `orm-resolution` and its prior (0.80), which remains
**uncalibrated** until M08. A model whose table is unresolved gets no table
edge — the access is still a fact, the table is not.

**A table is one node per name** (#327). Two services with a `users` table each,
in two databases, have one node, and what depends on it is what depends on
either. Nothing tells them apart for certain: two `Base` classes may share one
`MetaData`, and two projects one database. So the links are kept, and `blast` of
a table that more than one model names lists those models and says that they may
be different tables. A model that has its parent's table does not name it.

Repeated accesses from one handler produce **one** edge: the same fact stated
three times is one fact.

## Raw SQL

Not linked to models. A table name inside SQL text is not evidence of an ORM
relationship, and inferring `INSERT INTO orders` → `Order` would be a guess.
Raw SQL mapping is a possible future milestone.

## Known limitations

- A class-based view's `serializer_class` (its `Meta.model`) is not read, and
  neither is a `get_queryset()` method's body as the class's access. Calls in
  methods are accesses by the method, `OrderView.get_queryset`, and no edge joins
  the class to it.
- `queryset = Company.objects.all() if c else None` is read as `Company`, and so
  is `… else wrap(Contact.objects.all())`: only a second manager call standing
  on its own is noticed, not another branch.
- A `model` on a view that reaches Django's generic views only through another
  library, such as `django_filters`' `FilterView`, one given in the URL conf,
  `ListView.as_view(model=Order)`, and a `form_class` are not read.
- An access is attributed to the function that makes it. A view that reaches
  a model through a helper function is joined to it by a `Call` edge into the
  helper, never by an access edge of its own
  ([Python helper calls](python-calls.md)).
- A query is read where the model is named. `Order.query` or `Order.objects`
  kept in a variable or returned, with no call on it, is not an access, and
  neither is a call on such a variable, or on an instance (`order.save()`,
  `session.delete(order)`).
- A session under a name that says nothing (`tx.query(Order)`), with no
  annotation or value in its own function that does, is not recognised, and
  neither is a manager under another name than Django's own
  (`Order.published.filter(…)`).
- `session` and `db` are read by name: a class from outside the project, bound
  to such a name and asked for a model, `db.get(Order, key)`, is taken for a
  session.
- Only SQLAlchemy, SQLModel and Django. The models of Peewee, Tortoise, ormar,
  PynamoDB, cqlengine, umongo, Redis OM and other Python ORMs are not
  recognised, although several call their base `Model` or `models.Model`: no
  node, no access edge, and no table under Django's rules. A `db.Model`
  from a library that is neither known nor read is taken for Flask-SQLAlchemy's
  (above).
- Of SQLModel these are not read: what a `__tablename__` method of the project
  returns, such as one that makes snake case; `table` set in `model_config`
  rather than in the class statement; a model kept in a variable,
  `CRUDBase(User)` with `session.get(self.model, id)`; and queries whose `select`
  comes only from `from sqlmodel import *`.
- An alias of an alias, `Db = DatabaseDep`, a `type` statement, and an alias
  written with its module, `deps.DatabaseDep`, are not followed to the type of a
  session. Nor is the annotation of a parameter that is kept on an object:
  `self.tx = tx`.
- Django's default table is derived only from a literal `Meta.app_label` or
  from the `apps.py` of the model's own package (see above). An `apps.py` in a
  parent package is not used.
- The schema (`__table_args__`, `MetaData(schema=...)`), the database a session or `Base` is bound to,
  `__bind_key__` and Django's `managed = False` are not read: tables of one name
  are one node (see [Edges](#edges)).
- A base from outside the project (a library mixin) cannot be read. It is
  assumed to set no `app_label` or `db_table`, and the derived table's rule
  names it.
- An option is read only when its value *is* a string literal: the parser
  records the value's span, and the literal must cover it. Parentheses, an
  annotation (`db_table: str = "t"`) and a chained assignment are looked
  through; `N*"t"` and `PREFIX + "t"` are not literals.
- A base declared twice in its module (under `if`/`else`) refuses the table.
- A model is found through its bases only when each base resolves through
  imports to a class in this project. A base from a library other than
  `models.Model`, `AbstractUser` and `AbstractBaseUser` (for example
  `AbstractBaseSession`) makes nothing a model; the class is reported as an
  unresolved candidate when it declares a model field or a model-only `Meta`
  option (see above) and is not abstract, and is otherwise not reported.
  InvenTree's `InvenTreeTree(ContentTypeMixin, MPTTModel)`, which declares no
  field and sets `abstract = True`, is therefore not reported. On InvenTree
  `d96174c` the only class reported is `AuditLogEntry`
  (`audit/models.py:322`).
- A database object's `Model` under a bare name other than `Model`,
  `BaseModel = db.Model` with `class Order(BaseModel)`, makes nothing a model.
- What `declarative_base(cls=...)` or `declarative_base(metaclass=...)` is given is
  not read. One whose `__init_subclass__` or metaclass names tables gives a
  subclass of a model a table of its own, where the parent's is shown.
- `__tablename__ = None`, and a `@declared_attr` that returns `None`, ask
  SQLAlchemy for the parent's table. They are not read, and the table stays
  unresolved.
- Relationships between models (`ForeignKey`, `relationship(...)`, SQLModel's
  `Relationship(...)`, `foreign_key=` and `link_model=`) are not read. A link
  table that is a class of its own is a model.
- Shadow detection is file-wide rather than flow-sensitive, so it is
  conservative — it can drop a valid access.
- Inside a function, a `del` of the model's name, a capture pattern in a
  `match` statement and a `nonlocal` declaration are not seen as shadowing it
  (a `nonlocal` name is bound in the outer function, which is seen).
- A function's parameters shadow the model in the whole `def`, including its
  default values and decorators, although Python evaluates those in the
  enclosing scope. So `def f(Part, x=Part.objects.all())` drops the default's
  access. It errs towards hiding an access, never towards inventing one.
