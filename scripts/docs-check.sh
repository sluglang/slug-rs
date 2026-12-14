#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
language_index="$root/docs/language/README.md"
generated="$root/docs/generated/language-support.md"
temporary=$(mktemp "${TMPDIR:-/tmp}/slug-language-support.XXXXXX")
trap 'rm -f "$temporary"' EXIT HUP INT TERM

for file in \
    "$root/docs/README.md" \
    "$root/docs/engineering/architecture.md" \
    "$root/docs/reference/compatibility.md" \
    "$root/docs/engineering/development.md" \
    "$root/docs/engineering/testing.md" \
    "$root/docs/language/language-specification.md" \
    "$root/docs/language/runtime-requirements.md" \
    "$root/docs/language/slug.ebnf" \
    "$root/docs/language-support.tsv" \
    "$generated"; do
    test -f "$file"
done

# The language handoff guide names these as mandatory repository contents.
# Keep its paths actionable when the fixture layout changes.
for directory in \
    "$root/docs/language" \
    "$root/lib/slug" \
    "$root/tests/conformance"; do
    test -d "$directory"
done

test -f "$root/docs/reference/conformance-fixtures.md"

for file in "$root"/docs/language/*; do
    name=$(basename "$file")
    test "$name" = 'README.md' || grep -F "\`$name\`" "$language_index" >/dev/null
done

# A clutch's pages are copied out of the repository, so each folder starts at a
# README.md, and a link that leaves the folder is a full URL.
clutch_docs=$(find "$root"/clutch/*/docs -maxdepth 0 -type d 2>/dev/null)
for folder in $clutch_docs; do
    test -f "$folder/README.md"
done
outside=$(for folder in $clutch_docs; do
    find "$folder" -name '*.md' -type f | while IFS= read -r file; do
        # Links in code are examples, not links.
        awk '/^```/ { code = !code; next } !code' "$file" |
            sed -e 's/`[^`]*`//g' |
            grep -o -E '\]\([^)[:space:]]+\)' |
            sed -e 's/^](//' -e 's/)$//' -e 's/#.*//' |
            grep -v -E '^(https?:|mailto:|$)' |
            while IFS= read -r target; do
                case $target in
                    (/*|../*|*/../*) printf '%s: %s\n' "${file#"$root"/}" "$target" ;;
                    (*) test -e "$(dirname -- "$file")/$target" || printf '%s: %s\n' "${file#"$root"/}" "$target" ;;
                esac
            done
    done
done)
if test -n "$outside"; then
    printf '%s\n' "$outside" >&2
    printf '%s\n' 'clutch pages link outside their folder, or to nothing' >&2
    exit 1
fi

# Every relative Markdown link to a file or directory must resolve. Links
# outside `docs/` (in source files) are not checked.
broken=$(find "$root/docs" -name '*.md' -type f | while IFS= read -r file; do
    directory=$(dirname -- "$file")
    grep -o -E '\]\([^)[:space:]]+\)' "$file" |
        sed -e 's/^](//' -e 's/)$//' -e 's/#.*//' |
        grep -v -E '^(https?:|mailto:|$)' |
        grep -E '(\.[A-Za-z]+|/)$' |
        while IFS= read -r target; do
            path=$directory/$target
            test -e "$path" || printf '%s: %s\n' "${file#"$root"/}" "$target"
        done
done)
if test -n "$broken"; then
    printf '%s\n' "$broken" >&2
    printf '%s\n' 'documentation contains broken relative links' >&2
    exit 1
fi

if grep -R -I -n -E '[[:blank:]]+$' "$root/docs" $clutch_docs; then
    printf '%s\n' 'documentation contains trailing whitespace' >&2
    exit 1
fi

sh "$root/scripts/generate-language-support.sh" "$temporary"
diff -u "$generated" "$temporary"

python3 -I "$root/scripts/generate-clutch-index.py" "$temporary"
diff -u "$root/agent-docs/slug-lang/clutches.md" "$temporary"
