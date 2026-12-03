# Roadmap

Deferred work, with the reason it is deferred. Done items live in the git log.

## Oxidize

- Nothing deferred right now; see "Limits" in `oxidize/README.md` for known gaps.

## Weld

- **Autowiring by generic arguments**: `dyn Handler<A>` and `dyn Handler<B>`
  are one trait to Weld (matched by path; see "Known limitations" in
  `weld/README.md`). Needs trait ids that carry canonical type arguments through
  aliases, autoconfiguration and tags; no Symfony counterpart, so it waits for a
  real use case.

## Naming and publishing

"Oxidize" and "Weld" are working names. Check crates.io and Packagist before
publishing; "Symfony" must not appear in project names (trademark), "for
Symfony" in descriptions is fine.
