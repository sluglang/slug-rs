# slug-net-tcp

TCP servers and clients over IPv4 and IPv6. Waiting parks only the calling
task.

[TCP networking](networking.md) describes listening, connecting, reading,
writing, closing, and errors.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-tcp.clutch/modules/tcp.slug).

```text
listen = fn(host:str, port:num, backlog:num = 128):Listener
localPort = fn(listener:Listener):num
accept = fn(listener:Listener, timeout:num|nil = nil):Connection|nil
connect = fn(host:str, port:num, timeout:num = 10000):Connection
read = fn(connection:Connection, timeout:num|nil = nil):bytes|nil
chunks = fn(connection:Connection):source<bytes|num>
write = fn(connection:Connection, data:bytes|str):nil
setWriteTimeout = fn(connection:Connection, milliseconds:num):nil
shutdownWrite = fn(connection:Connection):nil
peer = fn(connection:Connection):str
close = fn(value:Listener|Connection):nil
```
