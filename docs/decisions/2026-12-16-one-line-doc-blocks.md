# One-line documentation blocks

Status: Accepted

## Context

Every non-empty line of a doc block had to begin with `*`, so `/** The limit. */`
failed to parse. It is the form people and agents write first, and it is valid
in the languages that share the syntax. Building a first application hit it
three times.

## Decision

A doc block on one line is its text. A block over several lines keeps the rule:
every non-empty content line begins with `*`, including any text on the line of
the opening `/**`.

## Consequences

`describe` gives a one-line block's text without markers, as for any block.

## Migration

None. Only source that failed to parse changes meaning.
