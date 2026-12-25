# slug-io-fs

Files and directories, and watching a directory for changes.

- [Files and directories](filesystem.md): opening, reading, writing, paths, and errors.
- [Watching](filesystem-watch.md): change notifications, on macOS.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-io-fs.clutch/modules/fs.slug).

```text
resource File
type Watcher // Opaque directory subscription.
type WatchBatch = {paths: list<str>, rescan: bool}
type Stat = {kind: str, size: num, modifiedMs: num}
openRead = fn(path:str):File
openWrite = fn(path:str):File
openAppend = fn(path:str):File
readLine = fn(file:File):str|nil
read = fn(file:File, maxBytes:num = 65536):bytes|nil
write = fn(file:File, content:str|bytes):num
readAt = fn(file:File, offset:num, maxBytes:num = 65536):bytes|nil
writeAt = fn(file:File, offset:num, content:str|bytes):num
size = fn(file:File):num
sync = fn(file:File):nil
close = fn(file:File|Watcher):nil
stat = fn(path:str):Stat|nil
list = fn(directory:str):list<str>
makeDirectory = fn(path:str, parents:bool = false):nil
rename = fn(from:str, to:str):nil
remove = fn(path:str):nil
removeAll = fn(path:str):nil
temporaryDirectory = fn(prefix:str = "slug-"):str
separator:str
join = fn(parts:list<str>):str
watch = fn(directory:str, recursive:bool = false, exclude:list<str> = []):Watcher
ready = fn(watcher:Watcher):source<bool>
drain = fn(watcher:Watcher):WatchBatch|nil
```

Paths are relative to the shell's working directory unless absolute. `join`
joins path components; it does not show that a path stays inside a directory.
