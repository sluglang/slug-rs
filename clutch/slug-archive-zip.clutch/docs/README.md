# slug-archive-zip

Zip archives of any size: reading, extracting, and writing them.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-archive-zip.clutch/modules/zip.slug).

```text
open = fn(path:str, options = {}):Archive
openBytes = fn(data:bytes, options = {}):Archive
find = fn(archive:Archive, name:str):Entry|nil
read = fn(archive:Archive, entry:str|Entry, options = {}):bytes
stream = fn(archive:Archive, entry:Entry):Reader
next = fn(reader:Reader):bytes|nil
extract = fn(archive:Archive, directory:str, options = {}):nil
create = fn(path:str, options = {}):Writer
add = fn(writer:Writer, name:str, content:str|bytes|fn():bytes|nil, options = {}):nil
addFrom = fn(writer:Writer, archive:Archive, entry:Entry):nil
finish = fn(writer:Writer):nil
close = fn(opened:Archive|Reader|Writer):nil
```

Close what you open with `defer`. One task uses an archive's readers, and a
writer, at a time.

## Reading

```slug check
val zip = import("slug.archive.zip")
val {map} = import("slug.std")

val archive = zip.open("backup.zip")
defer zip.close(archive)
map(archive.entries, fn(entry) { println("${entry.name} ${entry.size}") })
println(zip.read(archive, "manifest.json"))
```

`open` reads the directory and none of the data. `extract` writes every entry
below a directory:

```slug ignore
zip.extract(archive, "restored", {maxSize: 1073741824})
```

The directory must be empty or not there. Every entry is checked before
anything is written, and these throw: a name that is not a relative path
staying below the directory, a symbolic link or special file, an encrypted
entry, a method other than stored or deflate, and, with `maxSize`, more data
in all than that. On Windows, so does a name it would read as something else,
such as `nul.txt`, `a:b`, or one ending in a dot. Two entries that would be
one file throw when the second is reached. A failure leaves the files already
written, each complete and checked.

A file or directory that has an entry gets the entry's time, and on Unix the
permissions a Unix or macOS writer recorded, without setuid, setgid, or the
sticky bit. They are taken as recorded, whatever the program's umask. An entry
with no time, as `add` writes without `modifiedMs`, leaves the time as it is.
Directories made only to hold other entries are left as made. A filesystem
that refuses a permission or time, as FAT can on Linux, makes `extract`
throw.
What a writer adds as ordinary entries comes out as files, such as the `._`
files macOS's `ditto` writes.

`read` returns all of one
entry, up to `maxSize`, 64 MiB unless given. For more, take it a chunk at a
time, which holds little in memory whatever its size:

```slug ignore
val fs = import("slug.io.fs")

val save = fn(archive:zip.Archive, entry:zip.Entry, path:str) {
    val reader = zip.stream(archive, entry)
    defer zip.close(reader)
    val out = fs.openWrite(path)
    defer fs.close(out)
    val pump = fn() {
        match zip.next(reader) {
            nil => nil
            chunk => {
                fs.write(out, chunk)
                recur()
            }
        }
    }
    pump()
}
```

An entry's size and checksum are checked when its data ends, so `next` throws
there instead of returning nil, and what came before is unverified until then.

The directory is held in memory, so it grows with the number of entries;
`open` refuses one over `maxDirectoryBytes`, 64 MiB unless given.

An `Entry` has `name`, `size`, `compressedSize`, `method`, `crc`,
`modifiedMs`, `stamped`, `directory`, and `encrypted`, and further fields that `addFrom`
keeps. `stamped` says that the time came from a UTC field rather than the zip's
own. **A name is what the archive says, and is not safe to use as a path**:
it may be absolute or hold `..`. `extract` checks it; check it yourself before
writing a file by it. `find`
throws when more than one entry has the name.

## Writing

```slug ignore
val input = fs.openRead("video.mov")
defer fs.close(input)

val writer = zip.create("out.zip")
defer zip.close(writer)
zip.add(writer, "hello.txt", "hi")
zip.add(writer, "video.mov", fn() { fs.read(input, 65536) })
zip.finish(writer)
```

The archive is written beside its path and put there by `finish`, replacing
what is there; `close` without `finish` discards it. A call that fails leaves
the writer unable to finish. A program that is killed leaves the partial file,
named `<path>.part-…`.

`add` takes a relative `/`-separated name that no other entry has, ending in
`/` for a directory. Its options are `store`, to not compress; `level`, from 0
to 9, 6 unless given; `modifiedMs`, 1980-01-01 unless given, so that the
same input makes the same archive; and `permissions`, the Unix mode's low nine
bits, `0x1a4` (`rw-r--r--`) unless given, or `0x1ed` for a directory.

To change an archive, write another and keep what is unchanged with
`addFrom`, which copies an entry without decompressing it:

```slug ignore
val old = zip.open("app.zip")
defer zip.close(old)
val new = zip.create("app.zip")
defer zip.close(new)
map(old.entries, fn(entry) {
    if (entry.name != "config.toml") { zip.addFrom(new, old, entry) }
})
zip.add(new, "config.toml", "port = 8080\n")
zip.finish(new)
```

## What is supported

- Stored and deflate entries. Encrypted entries and other methods are listed,
  and reading one throws; `addFrom` keeps an entry of another method, not an
  encrypted one.
- Zip64, read and written where an archive needs it. `create`'s `zip64From`
  lowers the size, offset, or count from which it is written, to try what
  reads the archive.
- Names in UTF-8 or code page 437; they are written in UTF-8.
- Times from 1980 to 2107. A zip's own time names no zone and keeps two
  seconds. Most tools also record a UTC time to the second, which is used when
  there; `add` writes it, up to 2038, when given `modifiedMs`. Without it the
  zip's time is taken as UTC, so one written as local time is off by the zone.
- Bytes before an archive, as a `#!` line or a program, are accepted when
  reading.

Not supported: encryption, archives spanning disks, symbolic links as such,
and changing an archive in place. `add` takes one entry at a time, not a
directory tree. Owners, access and creation times, and the times Windows tools
record in their own field are not read.

## Errors

`Error` values of type `zip.invalid` (not a zip, damaged, or failing its
checks), `zip.unsupported`, `zip.limit`, `zip.missing` (`read` by a name that
is not there), and `zip.argument`. Files throw
[`slug.io.fs`](https://sluglang.org/clutches/slug-io-fs/filesystem/)'s errors.

## Installation

A project pins the clutch with `slug add slug-archive-zip`. In a source
checkout, `make stage-native-clutches` builds its library for the current
platform, which needs `cargo`.
