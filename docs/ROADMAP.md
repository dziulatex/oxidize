# Roadmap

Deferred work, with the reason it is deferred. Done items live in the git log.

## Oxidize

- **Embedded PHP: more than one PHP thread** (ZTS build, one engine context per thread) and multipart uploads.
- **Faster boundary, part 2**: array keys are still copied into `String` by the ext-php-rs iterator (a 1000-row argument costs ~310 µs); borrow keys from the zend_string, and serialize results straight to zvals.
- **DB transactions in mode B over php-fpm**: `ctx.dbal().transaction()` shares Doctrine's transaction in mode A and inside an embedded request scope; over php-fpm each call is a separate internal request.

## Weld

- Remaining items reported by the Weld work as "deviations from Symfony" in
  `weld/README.md` (eager iterators, `Option` instead of exceptions from
  locators, generic element types not resolved through `use`).

## Naming and publishing

"Oxidize" and "Weld" are working names. Check crates.io and Packagist before
publishing; "Symfony" must not appear in project names (trademark), "for
Symfony" in descriptions is fine.
