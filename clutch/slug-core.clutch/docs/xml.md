# XML

`slug.fmt.xml`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/xml.slug).

```text
type Element = {| name: str, attributes: map<str, str>, children: list<Node> |}
type Node = Element|str
DEFAULT_MAX_DEPTH = 1000
type Options = {maxDepth: num|nil, keepWhitespace: bool|nil}
parse = fn(text:str, options:Options = {}):Element
stringify = fn(root:Element, indent:num = 0, declaration:bool = false):str
```

Reads and writes XML 1.0 documents as plain data, the way `slug.fmt.json` does
for JSON.

`parse` returns the root element. An element is a closed record with its `name`
as written (a prefix is part of it: `atom:link`), its `attributes` as a map, and
its `children` in order, each an element or a `str` of text. Text and CDATA are
both text, adjacent pieces are one string, the five predefined entities
(`&lt; &gt; &amp; &apos; &quot;`) and character references (`&#65;`, `&#x1F600;`)
are replaced, and line ends are `\n`. Whitespace in an attribute value becomes a
space. Comments, processing instructions and the XML declaration are dropped.

Whitespace-only text between an element's child elements is dropped, so
indented documents read as their structure; text beside elements, such as
`<p>a <b>b</b> c</p>`, is kept as written. `{keepWhitespace: true}` keeps all
of it.

```slug
val xml = import("slug.fmt.xml")

val feed = xml.parse("<feed><entry id='1'><title>A &amp; B</title></entry></feed>")
match feed.children[0] {
    {name: "entry", attributes: {id: id}, children: [{children: [title]}]} => "$id: $title"
    _ => "not an entry with a title"
}
```

`stringify` writes an element as canonical XML: text and attribute values
escaped, attributes in ascending order of name, and `<a/>` for an element with
no children. With `indent` above 0, an element whose children are all elements
is written one child to a line, indented that many spaces a level; an element
with text is never indented, so no whitespace is added inside text. With
`declaration` true the text starts with `<?xml version="1.0" encoding="UTF-8"?>`.
An empty string is no text node: it is not written and reads back as nothing.

## What it refuses

`parse` is a strict, non-validating reader for untrusted documents, and it
cannot read a file, reach the network or expand an entity.

- A `<!DOCTYPE …>` with no internal subset (`<!DOCTYPE html>`, or one with
  `PUBLIC` or `SYSTEM` identifiers) is skipped, and what it names is never
  opened. One with an internal subset (`[ … ]`) is an error, which is where
  entities (billion laughs, XXE) are declared.
- Any entity other than the five and numeric references is an error naming it:
  `the entity &nbsp; is not defined`, including one an external DTD would define.
- A document that is not well-formed is an error: a mismatched or unclosed tag,
  a repeated or unquoted attribute, `<` in an attribute, two roots, text outside
  the root, a character XML does not allow, `]]>` in text, `--` in a comment, a
  bad name, a character reference that is not a character, or a document that ends
  early.
- XML 1.1 and encodings other than UTF-8 in the declaration are refused: `parse`
  reads text, which is Unicode.

An invalid document throws an `Error` whose `type` is `xml.parse` and whose
`data` is `{line, column, offset}` of the first place the text can no longer be
valid XML, counted from 1 for `line` and `column` and from 0 for `offset`, in
characters.

A document with more than 1000 elements open at once throws `xml.limit`, since
reading one costs memory for every level; `maxDepth` raises or lowers it. Bad
options throw `xml.options`.

`stringify` throws `xml.type` for an element or attribute name XML does not
allow, and for text it cannot hold (a control character other than tab and
newline), and `xml.options` for an `indent` that is not a whole number of
spaces.

Namespaces are not resolved: `xmlns` is an attribute like any other and a
prefix stays in the name.

## Cost

`parse` reads about 500,000 characters a second and `stringify` writes about
900,000 (release build, a feed of short entries), and cost grows in proportion to
the text.

The reader is checked against the W3C XML Conformance Test Suite: the well-formed
documents it supports are read, and the not-well-formed ones are refused. What
the suite tests that this reader does not do (a DTD, entities declared in one,
other encodings, XML 1.1) is left out of the checked cases.
