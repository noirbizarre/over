# ADR-043: The default source branch is configurable

## Status

Accepted. Amends [ADR-042](042-each-virtual-checkout-tracks-its-own-source-branch.md).

## Context

An overlay without an `over switch` choice tracks `origin/HEAD`, or the checked-out
branch. Some repositories want another branch on every machine. See
[issue #537](https://github.com/noirbizarre/over/issues/537).

## Decision

1. The top-level `branch` setting is inherited through the descriptor cascade. It applies after
   an `over switch` choice and before `origin/HEAD`.
2. A configured branch that is missing, or that lacks the overlay's directory, is an
   error. Falling back would synchronize against a branch nobody asked for.
3. Desired entries carry their overlay's `branch`, because opening a
   source repository from a path alone cannot tell where the descriptor cascade
   ends.
4. `over init --branch` checks the branch out and points `origin/HEAD` to it. It
   records no per-overlay choice and rewrites no existing descriptor.
5. No `over clone` command is added: `over init <SOURCE>` already clones.

## Consequences

- The setting is a top-level `branch` key, not `defaults.branch` as issue #537
  proposed, because `defaults` is a removed key that still warns.
- Git commands that read `origin/HEAD` see the branch chosen with
  `over init --branch`.
