# regex-corpus

Writes `clutch/slug-core.clutch/tests/regex_corpus.slug` from the test data of
Rust's [`regex`](https://github.com/rust-lang/regex) crate (`testdata/*.toml`,
MIT OR Apache-2.0), so `slug.text.regex` is checked against a suite its authors
did not write. It is run by hand when the corpus is renewed; it is not part of
the build.

```sh
cd scripts/regex-corpus
cargo run --release -- /path/to/regex/testdata > ../../clutch/slug-core.clutch/tests/regex_corpus.slug
```

The crate's source, with `testdata/`, is in the cargo registry after
`cargo fetch` of any project that depends on `regex`
(`~/.cargo/registry/src/*/regex-<version>/testdata`).

It converts the byte offsets the corpus gives to character positions, turns the
expected spans into group texts, and drops what the dialect does not cover,
printing how many cases of each kind it dropped:

- `\p{…}` classes, `\b{start}` and the other word-boundary kinds;
- Unicode-aware `\w`, `\d`, `\s`, `\b` and case folding over non-ASCII text, which
  are ASCII here;
- the `u`, `U` and `R` flags, and counts above 1,000;
- searches that are not "the leftmost-first matches": overlapping, earliest,
  all-matches, bounded or anchored-many searches, regex sets, and tests with
  their own line terminator or escaped haystacks.

It also writes the cases whose pattern must be refused as a second test.
