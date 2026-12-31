# slug-db-sqlite

SQLite databases, prepared statements, and transactions. On macOS and Linux it
links the system's SQLite; on Windows, which has none, staging builds SQLite's
amalgamation (3.55.0), as `native/VENDOR.md` describes.

## `slug.db.sqlite`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-db-sqlite.clutch/modules/sqlite.slug):

```text
resource Database
type Value = num|str|bytes|nil
type Row = map<str, Value>
open = fn(path:str):Database
close = fn(database:Database):num
exec = fn(database:Database, sql:str, ...parameters:any|nil):num
query = fn(database:Database, sql:str, ...parameters:any|nil):list<Row>
```

`open(":memory:")` creates an in-memory database. `exec` executes one statement
and returns affected rows; `query` returns all rows as column-name maps.
`exec` throws `sqlite.error`, without running it, for a statement with result
columns, as `SELECT`, `PRAGMA journal_mode = WAL`, or a `RETURNING` clause
has: use `query` for those.
Convert them to the row type you expect with `as`, which checks each row:

```slug ignore
val rows = sqlite.query(db, "SELECT id, name FROM t") as list<{id: num, name: str}>
val counts = sqlite.query(db, "SELECT count(*) AS n FROM t") as list<{n: num}>
```

Name a row type that is used more than once. A callback over the rows then
needs no annotation, since its parameter's type comes from the list:

```slug ignore
val {map} = import("slug.std")

type Guild = {id: str, name: str, created_at: num}

val guilds = sqlite.query(db, "SELECT id, name, created_at FROM guild") as list<Guild>
val names = guilds /> map(fn(guild) { guild.name })
```

A row that does not match throws `annotation_mismatch` at the `as`. Give a
nullable column `|nil`, as `{note: str|nil}`; unconverted rows are
`sqlite.Row`, whose values are `sqlite.Value`.

A row type like `Guild` lists the columns it checks and allows others, so a
value of it is not `json.Json` and may not be passed where one is wanted.
Write the row type closed, `{| ... |}`, to list every column: its values then
are `Json` when its fields are (`num`, `str`, `bool`, `nil`, and lists and
records of them, but not `bytes`), with no cast:

```slug ignore
val json = import("slug.fmt.json")

type Guild = {| id: str, name: str, created_at: num |}

val guilds = sqlite.query(db, "SELECT id, name, created_at FROM guild") as list<Guild>
val payload:json.Json = guilds
val body = json.stringify(payload)
```

A closed `as` also refuses a row with a column the type does not list, so a
`SELECT *` that gains a column fails where it is converted, naming the column.
That catches a schema change, and costs a query that selects columns it does
not use; select the columns you list, or keep the open row type for those.
Bind values to `?` placeholders by passing positional parameters after SQL;
do not interpolate application data into SQL. Supported bindings are `nil`,
numbers, strings, and bytes. Rows map SQL NULL to `nil`, integer/real to
`num`, text to `str`, and blobs to `bytes`. Failures throw `sqlite.error`
or `sqlite.bind`. Close prepared statements before their database.

`open` creates the file, not its parent directories: opening `data/app.db`
fails until `data/` exists. Columns keep their SQL names in a row, so a row
type spells them as the query does, as `created_at`; give a computed column a
name with `AS`. To take the first row, or `nil` when there is none:

```slug ignore
val first = match guilds {
    [guild, ..._] => guild
    _ => nil
}
```

### Migrations

There is no migration tool. SQLite's `user_version` can count the statements
already applied, each in a transaction with the count:

```slug ignore
val {transaction} = import("slug.db.sqlite.transaction")

// In order. Add to the end; never change one that has shipped.
val migrations = [
    "CREATE TABLE guild (id TEXT PRIMARY KEY, name TEXT NOT NULL)",
    "ALTER TABLE guild ADD COLUMN motto TEXT",
]

val migrate = fn(db:sqlite.Database):nil {
    val rows = sqlite.query(db, "PRAGMA user_version") as list<{user_version: num}>
    val apply = fn(version:num):nil {
        if (version >= len(migrations)) { return nil }
        transaction(db, fn(db) {
            sqlite.exec(db, migrations[version])
            sqlite.exec(db, "PRAGMA user_version = ${version + 1}")
        })
        recur(version + 1)
    }
    apply(rows[0].user_version)
}
```

## `slug.db.sqlite.statement`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-db-sqlite.clutch/modules/statement.slug):

```text
resource Statement
prepare = fn(database:sqlite.Database, sql:str):Statement
close = fn(statement:Statement):num
exec = fn(statement:Statement, ...parameters:any|nil):num
query = fn(statement:Statement, ...parameters:any|nil):list<sqlite.Row>
```

Prepared statements can be reused; execution resets them and clears their
bindings. Register statement cleanup after preparation and database cleanup
after opening. Closed handles cannot be reused.

## `slug.db.sqlite.transaction`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-db-sqlite.clutch/modules/transaction.slug):

```text
begin = fn(db:sqlite.Database):num
commit = fn(db:sqlite.Database):num
rollback = fn(db:sqlite.Database):num
transaction = fn<T>(db:sqlite.Database, work:fn(sqlite.Database):T):T
```

`transaction` begins, calls `work(db)`, commits, and returns its result. On a
work failure it attempts rollback and rethrows. A rollback failure can replace
the active failure under the ordinary deferred-error rules.

## Example

Requires the existing SQLite clutch and its native dependency. Run as a source
program with the configured release runner; the database lives only in memory.

```slug
val sqlite = import("slug.db.sqlite")
val test = import("slug.test")

val main = fn() {
    val database = sqlite.open(":memory:")
    defer { sqlite.close(database) }
    sqlite.exec(database, "CREATE TABLE greeting (name TEXT)")
    sqlite.exec(database, "INSERT INTO greeting (name) VALUES (?)", "Slug")
    test.assertEqual(sqlite.query(database, "SELECT name FROM greeting"), [{name: "Slug"}])
    println("SQLite API example passed")
}
```
