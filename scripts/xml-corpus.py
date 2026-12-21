#!/usr/bin/env python3
"""Writes clutch/slug-core.clutch/tests/xml_corpus.slug from the W3C XML
Conformance Test Suite, so slug.fmt.xml is checked against documents its
authors did not write.

    python3 -I scripts/xml-corpus.py PATH/TO/xmlconf > clutch/slug-core.clutch/tests/xml_corpus.slug

PATH is the unpacked suite (https://www.w3.org/XML/Test/, xmlts20130923.tar.gz,
which holds an `xmlconf` directory). It is run by hand when the corpus is
renewed; it is not part of the build.

Each document the suite calls well-formed ("valid" or "invalid") must parse,
and each it calls "not-wf" must be refused. The suite's canonical form of a
well-formed document (its OUTPUT file) is parsed too, and must give the same
tree. What this reader does not support is left out, and counted on stderr:
documents in other encodings, XML 1.1, namespace and early-edition tests, and
documents that need a DTD to be read (an external entity, or an entity or a
default attribute that a DOCTYPE would declare). A document whose DOCTYPE has an
internal subset must be refused, whatever the suite calls it.
"""

import collections
import os
import re
import sys

TEST = re.compile(r"""<TEST\s((?:[^>"']|"[^"]*"|'[^']*')*?)/?>|<TESTCASES\s((?:[^>"']|"[^"]*"|'[^']*')*)>|</TESTCASES>""", re.S)
ATTRIBUTE = re.compile(r"""([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')""")


def attribute_pairs(text):
    return {name: double if double or not single else single for name, double, single in ATTRIBUTE.findall(text)}


def literal(text):
    """A Slug double-quoted string for `text`."""
    out = ['"']
    for c in text:
        code = ord(c)
        if c == "\\":
            out.append("\\\\")
        elif c == '"':
            out.append('\\"')
        elif c == "$":
            out.append("\\$")
        elif c == "\n":
            out.append("\\n")
        elif c == "\r":
            out.append("\\r")
        elif c == "\t":
            out.append("\\t")
        elif code < 32 or code == 127:
            out.append("\\%03o" % code)
        else:
            out.append(c)
    out.append('"')
    return "".join(out)


def tests(catalog):
    """The TEST elements of one catalogue file: attribute dictionaries, with
    `path` the document's location."""
    directory = os.path.dirname(catalog)
    with open(catalog, encoding="utf-8") as handle:
        text = handle.read()
    bases = [""]
    for found in TEST.finditer(text):
        if found.group(0).startswith("</TESTCASES"):
            bases.pop()
        elif found.group(2) is not None:
            base = attribute_pairs(found.group(2)).get("xml:base", "")
            bases.append(bases[-1] + base)
        else:
            attributes = attribute_pairs(found.group(1))
            base = bases[-1]
            attributes["path"] = os.path.normpath(os.path.join(directory, base, attributes["URI"]))
            if "OUTPUT" in attributes:
                attributes["output"] = os.path.normpath(
                    os.path.join(directory, base, attributes["OUTPUT"])
                )
            yield attributes


def read(path):
    """The text of a UTF-8 document, or None."""
    try:
        with open(path, "rb") as handle:
            data = handle.read()
        if data[:2] in (b"\xff\xfe", b"\xfe\xff"):
            return None
        return data.decode("utf-8")
    except (OSError, UnicodeDecodeError):
        return None


DECLARATION = re.compile(r"^﻿?<\?xml\s[^>]*?encoding\s*=\s*[\"']([^\"']*)[\"']")
DOCTYPE = re.compile(r"<!DOCTYPE\b", re.I)


def prolog_doctype(text):
    """The text after `<!DOCTYPE` when the document's prolog has one, else None.
    Comments and processing instructions before it are skipped, so a `[` inside
    one is not taken for a subset."""
    k = 1 if text.startswith("\ufeff") else 0
    while True:
        while k < len(text) and text[k] in " \t\r\n":
            k += 1
        if text.startswith("<?", k):
            k = text.find("?>", k)
        elif text.startswith("<!--", k):
            k = text.find("-->", k)
        else:
            break
        if k < 0:
            return None
        k += 2 if text[k] == "?" else 3
    if text.startswith("<!DOCTYPE", k):
        return text[k + 9:]
    return None


def has_internal_subset(text):
    """Whether the DOCTYPE, if any, opens an internal subset: a `[` before the
    first `>` outside quotes."""
    rest = prolog_doctype(text)
    if rest is None:
        return False
    quote = None
    for c in rest:
        if quote:
            if c == quote:
                quote = None
        elif c in "\"'":
            quote = c
        elif c == "[":
            return True
        elif c == ">":
            return False
    return False


EXTERNAL = re.compile(r"""\b(?:SYSTEM|PUBLIC\s+(?:"[^"]*"|'[^']*'))\s*(?:"([^"]*)"|'([^']*)')""")


def external_dtd_exists(text, directory):
    """Whether the DOCTYPE names a DTD file that is in the suite, which is then
    where a not-well-formed document's fault is, and this reader does not load it."""
    rest = prolog_doctype(text)
    if rest is None:
        return False
    found = EXTERNAL.search(rest.split(">", 1)[0])
    if not found:
        return False
    name = found.group(1) or found.group(2)
    return os.path.exists(os.path.join(directory, name))


def main():
    root = sys.argv[1]
    catalogs = []
    for directory, _, files in os.walk(root):
        for name in files:
            if name.endswith(".xml") and name not in ("xmlconf.xml",):
                path = os.path.join(directory, name)
                with open(path, encoding="utf-8", errors="replace") as handle:
                    if "<TESTCASES" in handle.read(4000):
                        catalogs.append(path)
    catalogs.sort()

    skipped = collections.Counter()
    reads, rejects = [], []
    seen = set()
    for catalog in catalogs:
        for test in tests(catalog):
            kind = test.get("TYPE")
            ident = os.path.relpath(test["path"], root)
            if ident in seen:
                continue
            seen.add(ident)
            recommendation = test.get("RECOMMENDATION", "XML1.0")
            if kind == "error":
                skipped["error (optional)"] += 1
            elif "1.1" in test.get("VERSION", "1.0").split() and "1.0" not in test.get("VERSION", "1.0").split():
                skipped["XML 1.1"] += 1
            elif recommendation.startswith("NS") or recommendation == "XML1.1":
                skipped["namespaces or XML 1.1"] += 1
            elif "EDITION" in test and "5" not in test["EDITION"].split():
                skipped["earlier edition"] += 1
            else:
                text = read(test["path"])
                if text is None:
                    skipped["not UTF-8"] += 1
                    continue
                declared = DECLARATION.match(text)
                if declared and declared.group(1).replace("-", "").lower() != "utf8":
                    skipped["other encoding"] += 1
                    continue
                subset = has_internal_subset(text)
                needs_dtd = test.get("ENTITIES", "none") != "none"
                if kind == "not-wf" and not subset and external_dtd_exists(text, os.path.dirname(test["path"])):
                    skipped["not well-formed in an external DTD"] += 1
                elif kind == "not-wf" or subset:
                    rejects.append((ident, text))
                elif needs_dtd:
                    skipped["needs a DTD"] += 1
                else:
                    canonical = ""
                    if "output" in test:
                        canonical = read(test["output"]) or ""
                    reads.append((ident, text, canonical))

    print(
        "// Cases from the W3C XML Conformance Test Suite (xmlconf, 2013-09-23), converted by\n"
        "// scripts/xml-corpus.py; do not edit by hand. The suite's licence is in its\n"
        "// documentation at https://www.w3.org/XML/Test/. Each of `reads` is a document the suite\n"
        "// calls well-formed, with the parse of its canonical form (or \"\"), and each of\n"
        "// `rejects` a document the suite calls not well-formed or one with a DOCTYPE internal\n"
        "// subset.\n"
    )
    print('val xml = import("slug.fmt.xml")')
    print('val {assertEqual, assertThrows} = import("slug.test")\n')
    print("@testWith(")
    for ident, text, canonical in reads:
        print("    // %s\n    [%s, %s], true," % (ident, literal(text), literal(canonical)))
    print(
        ")\n"
        "val reads = fn(document:str, canonical:str):bool {\n"
        "    val tree = xml.parse(document, {keepWhitespace: true})\n"
        "    if (canonical != \"\") {\n"
        "        assertEqual(tree, xml.parse(canonical, {keepWhitespace: true}))\n"
        "    }\n"
        "    true\n"
        "}\n"
    )
    print("@testWith(")
    for ident, text in rejects:
        print("    // %s\n    [%s], true," % (ident, literal(text)))
    print(
        ")\n"
        "val rejects = fn(document:str):bool {\n"
        "    assertThrows(fn() { xml.parse(document) })\n"
        "    true\n"
        "}"
    )
    sys.stderr.write("reads %d, rejects %d\n" % (len(reads), len(rejects)))
    for why, count in skipped.most_common():
        sys.stderr.write("  skipped, %s: %d\n" % (why, count))


main()
