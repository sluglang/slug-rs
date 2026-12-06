# Preserve live exports across module initialization retries

## Context

A module in an import cycle can finish initializing while another module in
that cycle is still running. If the latter fails, the successful module can
retain live references to its exports. Allocating new export cells on retry
leaves those references connected to the failed attempt.

## Decision

Extend [shared module binding cells](2026-08-23-module-binding-cells.md) to
cover retries. When a provisional export map has been handed to another
module, clear its cells on initialization failure and reuse them on the next
attempt. Each attempt gets fresh private bindings. Apply this rule to the
source and compiled artifact hosts.

## Consequences

A module that finished initialization keeps its state. Code holding live
exports sees an uninitialized binding after failure and sees the retried
module populate those same cells. Side effects and values already read during
initialization retain their ordinary behavior.

## Migration

None.
