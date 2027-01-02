# slug-net-mcp

A [Model Context Protocol](https://modelcontextprotocol.io) server that offers
tools to an AI agent, over standard input and output.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-mcp.clutch/modules/mcp.slug).

```slug check
val mcp = import("slug.net.mcp")

val projects = {api: "The HTTP API", site: "The website"}

mcp.serve(mcp.server({
    name: "projects",
    version: "1.0.0",
    instructions: "Facts about our projects.",
    tools: [
        mcp.tool({
            name: "get_project",
            description: "One project, by its id.",
            input: {
                type: "object",
                properties: {project: {type: "string", description: "Its id."}},
                required: ["project"],
            },
            readOnly: true,
            run: fn(arguments) {
                val id = arguments.project as str
                val about = projects[id] ?? mcp.refuse("no project is called ${id}")
                mcp.structured({id: id, about: about})
            },
        }),
    ],
}))
```

An MCP client runs the script: its command is `slug` and its argument the path
of the file.

## Tools

A tool is a name, a description, the schema of its arguments and the function
that answers it. Write each through `mcp.tool`, which gives `run` the type of
its parameter. `title`, `readOnly`, `destructive` and `openWorld` are
optional, and are told to the client.

`run` gets the arguments as a map and gives back one of:

| Result | What the client gets |
|---|---|
| `mcp.text(value)` | the text |
| `mcp.structured(value)` | the value as JSON text, and as structured content |

Clients of the versions before 2026-07-28 get structured content only for an
object.

## Arguments

They are checked against the schema before `run` is called. The schema's root
is an object, and these are the keywords understood:

- `type`: one of `object`, `array`, `string`, `number`, `integer`, `boolean`
  and `null`;
- `properties`, `required` and `additionalProperties` (true or false), of an
  object;
- `items`, of an array;
- `enum`;
- `minimum` and `maximum`, of a number;
- `description` and `default`, which are passed on and not checked.

Any other keyword is an error when the server is made, so that no constraint is
advertised and then ignored. **An object takes no properties but those
listed** unless it says `additionalProperties: true`. A `default` is not
filled in: an argument that was not given is absent.

## When something goes wrong

| What happened | What the client gets |
|---|---|
| Not JSON, not a request, an unknown method or tool | a protocol error |
| Arguments that fail the schema | a result marked as an error, naming the argument |
| A tool calls `mcp.refuse(message)` | a result marked as an error, with the message |
| A tool throws anything else | "internal error" and nothing more |

What a tool throws is written to standard error, and may hold secrets the
client should not see. To record it another way, make the server with
`onError: fn(name:str, error:any|nil) { .. }`.

## Standard output is the protocol's

A tool run by `serve` must not print: a line that is not a reply breaks the
client. Log with
[`slug.io.stderr`](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/docs/standard-error.md).
Calls are answered one at a time, so a slow tool holds up the next.

## Data that changes

`serve` takes one server for as long as it runs. A tool whose data changes
reads it when it is called.

To answer a message without `serve`, as a test does or another transport,
`mcp.handle(server, line)` gives the reply, or nil for a notification, and the
HTTP status it would take. It does no input or output.

```slug check
val mcp = import("slug.net.mcp")
val {assertEqual} = import("slug.test")

val server = mcp.server({name: "empty", version: "1", tools: []})
val line = "{\"jsonrpc\": \"2.0\", \"method\": \"notifications/initialized\"}"

assertEqual(mcp.handle(server, line), {reply: nil, status: 202})
```

## Versions

2026-07-28, and 2025-11-25, 2025-06-18 and 2024-11-05, which start with
`initialize`. 2025-03-26 requires batched messages, which are not served; a
client that asks for it is answered with 2025-11-25.

Only tools are offered: no resources, prompts, completion, streamed replies or
sessions. To serve over HTTP, use
[`slug-net-mcp-http`](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-mcp-http.clutch/docs/README.md).
