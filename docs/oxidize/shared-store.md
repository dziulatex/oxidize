# Shared store

`oxidize::shared` (Rust) and `Oxidize\Shared` (PHP): get/set/update/increment
with TTL, in one store in a named POSIX shared memory segment for every process
of the app (php-fpm workers, CLI crons, Messenger consumers, RoadRunner/Swoole
workers, the mode B server) and for both languages.

Rust statics are per process in mode A: use this store for state that must be
consistent ([State and consistency](concepts.md#state-and-consistency-what-sees-what)).

## Docker and IPC namespaces

In Docker each container has its own IPC namespace and `/dev/shm`: processes
share the store within a container. Across containers (e.g. web and a Messenger
consumer) put them in one namespace (`--ipc=shareable` on one,
`--ipc=container:<name>` on the others; Compose `ipc: "service:web"`,
Kubernetes: containers of one pod), otherwise each container silently gets its
own store. Default `/dev/shm` is 64 MB; the default store takes ~34 MB.

## Name

`OXIDIZE_SHARED_NAME` if set (then opened in MINIT, before php-fpm forks).
Otherwise `/oxidize-<hash of the project directory>`, so two apps of one user on
a host never share a store by accident:

- OxidizeBundle passes `kernel.project_dir` at kernel boot (and the fast path
  before it);
- the mode B server uses the directory of `OXIDIZE_FRONT_CONTROLLER`;
- a process that never boots the kernel (`php -r`, a plain script) uses its
  working directory (php-fpm: the script's directory); from there the nearest
  ancestor with a `composer.json`, outside `vendor/`.

The path is resolved (`realpath`), so processes must see the project at the same
path: set `OXIDIZE_SHARED_NAME` when containers mount it at different paths, or to
keep one store across symlinked releases (each release directory otherwise gets
its own segment; remove old ones from `/dev/shm`).
`Oxidize\Shared::segmentName()` tells which one a process uses.

## Permissions

A new segment gets `OXIDIZE_SHARED_MODE` (octal, default `0600`). An existing one
is used only if it is owned by this user or root and has no write bit the
configured mode does not grant; one owned by another user only with a group mode
(`0660`) and a common group. Anything else is refused with a clear error (a local
user could otherwise pre-create the segment world-writable and read or poison the
store). So run every process of the app as one user (crons as the php-fpm
workers' user, not root), or use `0660` and a common group, the same value
everywhere. A mode with "other" bits (`0666`) is accepted but warned about on
stderr.

## Locks

Each stripe has a process-shared robust mutex: when a process dies holding one
(killed worker, `kill -9`), the next process takes it over and clears that stripe
(1/`OXIDIZE_SHARED_STRIPES` of the entries; the data may be half written). A live
holder is never robbed, however long its `update()` closure runs, and this holds
across PID namespaces (containers sharing `/dev/shm`).

All processes sharing a segment must use the same libc (glibc vs musl) and word
size; a mismatch, or a segment of an older Oxidize layout, is refused (remove it
from `/dev/shm`).

Robust mutexes are Linux-only: on macOS (development only) a process killed while
holding a stripe leaves that stripe locked until the segment is removed
(`Oxidize\Shared` / restart with a new `OXIDIZE_SHARED_NAME`, or delete the
segment). macOS caps names at 31 characters, so keep `OXIDIZE_SHARED_NAME` short
([Platforms](platforms.md#macos)).

Never call PHP from inside `shared::update` (refused).

## Corruption

Lengths read from the segment are checked against the layout; a slot that does
not fit is dropped (counted in `shared::stats()`), never read past.
