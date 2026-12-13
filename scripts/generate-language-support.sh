#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
input="$root/docs/language-support.tsv"
output=${1:-"$root/docs/generated/language-support.md"}

# The page is for readers of the language; the evidence column stays in the
# manifest, for those changing it.
awk -F'|' '
    $0 == "" || /^#/ { next }
    $2 != "implemented" && $2 != "partial" && $2 != "specified only" && $2 != "removed" {
        printf "unknown status \"%s\": %s\n", $2, $1 > "/dev/stderr"
        failed = 1
        exit 1
    }
    { count[$2]++; features[$2] = features[$2] "- " $1 "\n" }
    function section(status, title) {
        if (count[status]) printf "\n## %s\n\n%s", title, features[status]
    }
    END {
        if (failed) exit 1
        print "# Language Support Matrix"
        print ""
        print "What the current Rust implementation supports of the"
        print "[language documents](../language/README.md): " count["implemented"] + 0 " features are implemented,"
        print count["partial"] + 0 " partially, and " count["specified only"] + 0 " are specified only."
        section("partial", "Partially implemented")
        section("specified only", "Specified, not yet implemented")
        section("removed", "Removed")
        section("implemented", "Implemented")
    }
' "$input" > "$output"
