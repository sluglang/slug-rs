# slug-text-markdown

Markdown to safe HTML, and a typed document tree.

[Markdown documents](markdown-documents.md) describes the typed tree: parsing,
transforming, rendering, and extracting text.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-text-markdown.clutch/modules/markdown.slug).

```text
type HtmlOptions = {links: list<str>|nil, images: list<str>|nil, rel: str|nil, maxBytes: num|nil, maxDepth: num|nil}
type DocumentOptions = {maxBytes: num|nil, maxDepth: num|nil, maxNodes: num|nil}
type RenderOptions = {links, images, rel, maxBytes, maxDepth, maxNodes, maxOutputBytes: each optional}
toHtml = fn(source:str, options:HtmlOptions = {}):str
parse = fn(source:str, options:DocumentOptions = {}):Document
transform = fn(document:Document, rewrite:fn<Node, Node>, options:DocumentOptions = {}):Document
render = fn(document:Document, options:RenderOptions = {}):str
toText = fn(document:Document, options:DocumentOptions = {}):str
```

## Rendering HTML

`toHtml(source, options)` renders Markdown as an HTML fragment that is
safe to place in a page: it holds only the elements and attributes listed
below, every text and attribute value is escaped, and every link and image
URL has passed the policy's allowlist.

```slug
val markdown = import("slug.text.markdown")

markdown.toHtml("# Notes\n\nSee *the* [guide](/guide).")
// <h1>Notes</h1>\n<p>See <em>the</em> <a href="/guide">guide</a>.</p>\n
```

The dialect is CommonMark 0.31.2 with GitHub's tables, strikethrough
(`~one~` or `~~two~~` tildes), and extended autolinks (`www.`, `http://`,
`https://`, and `ftp://` links, `mailto:` and `xmpp:` addresses, and email
addresses, in text outside links), with one change: raw
HTML is not HTML. A line that would start an HTML block is paragraph
text, and an inline tag, comment, or declaration is shown as the text it
is, escaped, with no Markdown read inside it. Code spans and code blocks
are always escaped text.

The output uses only `p`, `h1`–`h6` (`id` only when assigned in a typed
tree), `blockquote`, `ul`, `ol` (`start`),
`li`, `pre`, `code` (`class="language-…"` on a fenced block's), `hr`,
`br`, `em`, `strong`, `del`, `a` (`href`, `title`, `rel`), `img` (`src`,
`alt`, `title`), `table`, `thead`, `tbody`, `tr`, `th` and `td` (`align`).
Text is escaped for `&`, `<`, `>`, and `"`; a URL is percent-encoded
outside a safe set of characters, with `&` and `'` escaped as well.

Link and image URLs are classified after Markdown's escapes and entities
are resolved, as a browser would read them: leading and trailing control
characters and spaces are removed, and tabs and line endings anywhere,
and then the scheme is the letters, digits, `+`, `-`, and `.` before the
first `:`, if the first is a letter, lowercased. A URL with another control
character is refused. A URL with no scheme is `relative`, unless it starts
with two slashes or backslashes, which make it a network-path reference
to another host: allowed only where both `http` and `https` are. A link
whose URL the policy refuses is rendered as its text, and an image as its
description. A link inside a link is rendered as its text.

Options, all optional:

- `links`: the schemes links may use, and `"relative"` for relative URLs;
  default `["relative", "http", "https", "mailto"]`.
- `images`: the same for images; default `["relative"]`, so a page does
  not fetch images from other hosts. `[]` shows every image as its
  description.
- `rel`: a `rel` attribute for links that are not relative, such as
  `"nofollow noopener"`; default none.
- `maxBytes`: the most UTF-8 bytes the source may have; default 65536.
- `maxDepth`: how deep blocks (block quotes, lists, and items) and,
  separately, inline elements (emphasis, links, and strikethrough) may
  nest; default 32.

`javascript`, `vbscript`, `data`, and `file` are never allowed. A bad
value throws a `markdown.options` error; options are records, so an
unknown one does not compile. Source over
`maxBytes`, or nesting deeper than `maxDepth`, throws a `markdown.limit`
error whose `data` is `{limit: "bytes"|"depth", max}`. Every other input
renders; the parser's time is linear in the source's length.

Rendering reads nothing but its arguments: no files, network, or clock.
The source is not changed; the HTML is a view of it.
