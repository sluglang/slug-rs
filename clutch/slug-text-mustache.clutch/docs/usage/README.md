# slug-text-mustache

Mustache templates.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-text-mustache.clutch/modules/mustache.slug).

```text
type Template = {mustache: list<Node>}
parse = fn(template:str):Template
render = fn(template:str|Template, data:any|nil, partials:map<str, str> = {}):str
```

`parse(template)` checks a template's syntax and returns it parsed;
`render(template, data, partials)` renders a template, given as text or
parsed, against `data`, with `partials` naming the templates its partial
and parent tags use.

```slug
val mustache = import("slug.text.mustache")

val page = mustache.parse("<h1>{{title}}</h1>{{#items}}<li>{{.}}</li>{{/items}}")
mustache.render(page, {title: "Pack", items: ["mace", "ring mail"]})
```

It implements the Mustache specification (v1.4) for variables, sections,
inverted sections, comments, partials, set delimiters, and inheritance
(parent and block tags), with every standalone-line rule; it does not
implement lambdas, dynamic names, or the reindentation of block arguments.

Data is maps with string keys, lists, strings, numbers, booleans, and
`nil`. `nil`, `false`, and an empty list are falsy; every other value,
including `""`, `0`, and `{}`, is truthy. A name is found in the topmost
map on the context stack that has its key, even when the key's value is
`nil`; a dotted name's later parts are looked up only in the value before
them. `{{name}}` escapes `&`, `<`, `>`, and `"`; numbers and booleans
render as `"" + value` does.

Partials are parsed when first rendered, with `{{` `}}` delimiters, and a
missing one renders as nothing. A parent tag's block arguments yield to
those its caller was given, so the outermost template's argument wins; an
argument holding a block of its own name renders that block's contents.
A malformed template throws a `mustache.syntax` error whose `data.line` is
the line of the offending tag.
