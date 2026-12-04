#!/usr/bin/env bash
# The extension builder (docker/builder.Dockerfile, oxidize-build) and the build step of
# the build-extension action (.github/actions/build-extension/build.sh), run here as on a
# runner: the starter crate (oxidize/templates/app-crate, path dependencies on this
# checkout) built for PHP 8.2 / 8.3 / 8.4 NTS, 8.4 ZTS, 8.4 Alpine (musl) and 8.3 on
# Debian bookworm; then every .so loaded by the PHP it is meant for (official images and
# distribution packages) and its Rust routes listed through Oxidize\Kernel::routes().
# Also: the --rootfs layout installs and enables the extension in php:8.4-fpm, a target
# directory reused across PHP versions rebuilds the bindings, and a wrong minor refuses
# to load. Needs network (images, crates.io, distro packages). Scratch files:
# oxidize/target-docker/builder-e2e (ignored).
# BUILDER_TARGETS overrides the target list (the release workflow tests the same list).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
W=$ROOT/oxidize/target-docker/builder-e2e
TARGETS=${BUILDER_TARGETS:-8.2 8.3 8.4 8.4-zts 8.4-alpine 8.3-bookworm}
U="$(id -u):$(id -g)"
trap 'echo "FAIL: line $LINENO: $BASH_COMMAND" >&2' ERR
FAIL=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAIL=1; }
step() { echo "== $*"; }

step "the starter crate with path dependencies on this checkout"
rm -rf "$W/crate" "$W/dist" "$W/rootfs"
mkdir -p "$W"
cp -r "$ROOT/oxidize/templates/app-crate" "$W/crate"
GH='git = "https://github.com/dziulatex/oxidize"'
sed -i -e "/^oxidize = /s|$GH|path = \"$ROOT/oxidize/crates/oxidize\"|" \
       -e "/^oxidize-php = /s|$GH|path = \"$ROOT/oxidize/crates/oxidize-php\"|" "$W/crate/Cargo.toml"
grep -q dziulatex "$W/crate/Cargo.toml" && { echo "FAIL: GitHub URL left in Cargo.toml"; exit 1; }

step "the action's build step: builder images from docker/builder.Dockerfile, one .so per target"
# The path dependencies live in this checkout: the action's docker run must see it, so
# wrap docker to add the mount (on a runner the crate's git dependencies need none).
mkdir -p "$W/bin"
cat > "$W/bin/docker" <<EOF
#!/bin/sh
if [ "\$1" = run ]; then shift; exec $(command -v docker) run -v "$ROOT:$ROOT:ro" "\$@"; fi
exec $(command -v docker) "\$@"
EOF
chmod +x "$W/bin/docker"
PATH="$W/bin:$PATH" CRATE="$W/crate" TARGETS="$TARGETS" OUT="$W/dist" CACHE="$W/cache" CARGO_ARGS=-q \
  GITHUB_OUTPUT="$W/github-output" "$ROOT/.github/actions/build-extension/build.sh" >"$W/action.log" 2>&1 \
  || { tail -40 "$W/action.log"; exit 1; }
grep -q "^dir=$W/dist\$" "$W/github-output" && ok "action output dir=$W/dist" || bad "action output dir"
(cd "$W/dist" && sha256sum -c --quiet SHA256SUMS) && ok "SHA256SUMS matches $(grep -c . "$W/dist/SHA256SUMS") files" || bad "SHA256SUMS"

so_for() { # target -> the file name oxidize-build --out gives it
  local t=$1 v=${1%%-*} ts=nts libc=glibc
  case $t in *zts*) ts=zts ;; esac
  local os=
  case $t in *alpine*) libc=musl ;; *bookworm*) os=-bookworm ;; *trixie*) os=-trixie ;; esac
  echo "libapp_rust-php$v-$ts-x86_64-linux-$libc$os.so"
}
# shellcheck disable=SC2016 # PHP code
LIST='echo PHP_VERSION, PHP_ZTS ? " zts" : " nts", " ", implode(",", array_column(Oxidize\Kernel::routes(), "name"));'
loads() { # what, image, .so name, php binary, setup
  local got
  got=$(docker run --rm -v "$W/dist:/dist:ro" "$2" sh -c "{ ${5:-true}; } >/dev/null 2>&1; $4 -d extension=/dist/$3 -r '$LIST' 2>&1")
  if grep -q 'rust_greet,rust_hello$' <<<"$got"; then ok "$1: $got"; else bad "$1 ($3):"; echo "$got" | head -8; fi
}

step "official images of each target load its .so"
for t in $TARGETS; do
  v=${t%%-*}
  case $t in
    *zts*alpine*) img=php:$v-zts-alpine ;;
    *zts*) img=php:$v-zts ;;
    *alpine*) img=php:$v-fpm-alpine ;;
    *bookworm*) img=php:$v-fpm-bookworm ;;
    *) img=php:$v-fpm ;;
  esac
  [ -f "$W/dist/$(so_for "$t")" ] || { bad "$t: no $(so_for "$t") in dist"; continue; }
  loads "$t in $img" "$img" "$(so_for "$t")" php
done

step "distribution PHP of the same minor and libc"
has() { case " $TARGETS " in *" $1 "*) return 0 ;; esac; return 1; }
has 8.4 && loads "Debian 13 php8.4 (apt)" debian:trixie "$(so_for 8.4)" php8.4 \
  "apt-get update && apt-get install -y --no-install-recommends php8.4-cli"
has 8.3-bookworm && loads "Ubuntu 24.04 php8.3 (apt), built on bookworm" ubuntu:24.04 "$(so_for 8.3-bookworm)" php8.3 \
  "apt-get update && apt-get install -y --no-install-recommends php8.3-cli"
# Rust's unwinder needs libgcc_s, which the official Alpine images have and plain Alpine not.
has 8.4-alpine && loads "Alpine 3.22 php84 + libgcc (apk)" alpine:3.22 "$(so_for 8.4-alpine)" php84 \
  "apk add --no-cache php84 libgcc"
if has 8.4 && has 8.3-bookworm; then
  got=$(docker run --rm -v "$W/dist:/dist:ro" php:8.3-cli php -d extension="/dist/$(so_for 8.4)" -m 2>&1 || true)
  grep -q 'module API=20240924' <<<"$got" && ok "a PHP 8.4 build refuses to load in PHP 8.3 (module API mismatch)" \
    || { bad "PHP 8.4 build in PHP 8.3"; echo "$got" | head -5; }
fi

if has 8.4; then
  step "--rootfs: COPY --from=<stage> /out/ / installs and enables it in php:8.4-fpm"
  docker run --rm -u "$U" -v "$W/crate:/src" -v "$ROOT:$ROOT:ro" -v "$W:/w" \
    -e CARGO_HOME=/w/cache/cargo-home -e CARGO_TARGET_DIR=/w/cache/target-php8.4 \
    oxidize-builder:php8.4 oxidize-build -q --rootfs /w/rootfs >/dev/null
  find "$W/rootfs" -type f | sed "s|^$W/rootfs||" | sort
  printf 'FROM php:8.4-fpm\nCOPY rootfs/ /\n' | docker build -q -t oxidize-builder-e2e-fpm -f - "$W" >/dev/null
  docker run --rm oxidize-builder-e2e-fpm php-fpm -m | grep -x app-rust >/dev/null && ok "php-fpm -m lists app-rust" || bad "php-fpm -m lists app-rust"
  docker run --rm oxidize-builder-e2e-fpm cat /usr/local/etc/php/conf.d/docker-php-ext-app-rust.ini | grep -qx 'extension=libapp_rust.so' \
    && ok "conf.d/docker-php-ext-app-rust.ini enables libapp_rust.so" || bad "docker-php-ext-app-rust.ini"
  docker rmi -f oxidize-builder-e2e-fpm >/dev/null
fi

if has 8.4 && has 8.3; then
  step "one target directory for PHP 8.4, then 8.3, then 8.4"
  # Without the stamp in oxidize-build the second build links the 8.4 bindings and PHP 8.3
  # refuses the module ("Module compiled with module API=20240924").
  for img in oxidize-builder:php8.4 oxidize-builder:php8.3 oxidize-builder:php8.4; do
    out=$(docker run --rm -u "$U" -v "$W/crate:/src" -v "$ROOT:$ROOT:ro" -v "$W:/w" \
      -e CARGO_HOME=/w/cache/cargo-home -e CARGO_TARGET_DIR=/w/cache/target-shared \
      "$img" oxidize-build -q 2>&1) && ok "$img in a shared target directory: $(grep -c rebuilding <<<"$out") rebuild(s) of the bindings" \
      || { bad "$img in a shared target directory"; echo "$out" | tail -8; }
  done
fi
exit $FAIL
