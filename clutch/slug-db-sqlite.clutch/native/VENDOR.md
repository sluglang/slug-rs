# SQLite on Windows

macOS and Linux link the system's SQLite. Windows has none, so
`stage-prerequisites.sh` downloads SQLite's amalgamation
(`sqlite-autoconf-3550000.tar.gz`, SQLite 3.55.0, from sqlite.org), checks its
SHA-256, and compiles `sqlite3.c` into `native/windows-x86_64/sqlite3.o`, with
`sqlite3.h` beside it for the shim. SQLite is in the public domain.

Nothing is committed: the download is checked against the hash in the script.
To update, change `version`, `year`, and `sha256` there; the hash is that of
the tarball, as `shasum -a 256` gives it.

Compiled with `SQLITE_THREADSAFE=1`, `SQLITE_ENABLE_FTS5`, and
`SQLITE_OMIT_LOAD_EXTENSION`.
