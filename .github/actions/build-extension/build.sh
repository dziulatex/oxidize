#!/usr/bin/env bash
# The build step of the build-extension action (action.yml), runnable outside GitHub:
#   CRATE=rust TARGETS="8.3 8.4 8.4-zts" OUT=dist .github/actions/build-extension/build.sh
#
# TARGETS   PHP targets, each <X.Y>[-zts][-alpine|-bookworm|-trixie] (the builder image tags
#           without "php": 8.4, 8.4-zts, 8.4-alpine, 8.3-bookworm, 8.4-zts-alpine)
# CRATE     the extension crate (directory with Cargo.toml)
# OUT       where the .so files and SHA256SUMS go: <lib>-php<X.Y>-<nts|zts>-<arch>-linux-<glibc|musl>[-bookworm|-trixie].so
# IMAGE     builder image repository to pull (<IMAGE>:<TAG_PREFIX>php<target>); empty =
#           build docker/builder.Dockerfile from this checkout (works before any release)
# TAG_PREFIX  e.g. "0.1.0-" to pin a release of the published images
# CARGO_ARGS  extra cargo build arguments (e.g. --locked)
# CACHE     cargo home and per-target target directories (kept between runs)
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
DOCKER_DIR=$HERE/../../../docker
CRATE=${CRATE:-rust}
TARGETS=${TARGETS:-8.4}
OUT=${OUT:-dist}
IMAGE=${IMAGE:-}
TAG_PREFIX=${TAG_PREFIX:-}
CARGO_ARGS=${CARGO_ARGS:-}
CACHE=${CACHE:-${RUNNER_TEMP:-/tmp}/oxidize-cache}

[ -f "$CRATE/Cargo.toml" ] || { echo "::error::no Cargo.toml in '$CRATE' (input crate)"; exit 1; }
CRATE=$(cd "$CRATE" && pwd)
mkdir -p "$OUT" "$CACHE/cargo-home"
OUT=$(cd "$OUT" && pwd)
CACHE=$(cd "$CACHE" && pwd)

# 8.4-zts-alpine -> PHP_VERSION=8.4 PHP_FLAVOUR=zts PHP_OS=-alpine
parse() {
  local t=$1 part
  VERSION=${t%%-*}; FLAVOUR=cli; OS=
  [[ $VERSION =~ ^8\.[2-9]$ ]] || { echo "::error::target '$t': expected <X.Y>[-zts][-alpine|-bookworm|-trixie], X.Y >= 8.2"; exit 1; }
  local rest=${t#"$VERSION"}
  for part in ${rest//-/ }; do
    case $part in
      zts) FLAVOUR=zts ;;
      nts) FLAVOUR=cli ;;
      alpine|bookworm|trixie) OS=-$part ;;
      *) echo "::error::target '$t': unknown part '$part'"; exit 1 ;;
    esac
  done
}

# ${TARGETS} may be space-, comma- or newline-separated.
for t in ${TARGETS//,/ }; do
  parse "$t"
  if [ -n "$IMAGE" ]; then
    img=$IMAGE:${TAG_PREFIX}php$t
    echo "::group::pull $img"
    docker pull -q "$img"
  else
    img=oxidize-builder:php$t
    echo "::group::build $img from docker/builder.Dockerfile"
    docker build -q -t "$img" --build-arg PHP_VERSION="$VERSION" --build-arg PHP_FLAVOUR="$FLAVOUR" \
      --build-arg PHP_OS="$OS" -f "$DOCKER_DIR/builder.Dockerfile" "$DOCKER_DIR"
  fi
  echo "::endgroup::"
  echo "::group::build the extension for PHP $t"
  # One target directory per PHP target: no rebuild of the bindings between targets.
  mkdir -p "$CACHE/target-php$t"
  rm -rf "$CACHE/out"; mkdir -p "$CACHE/out"
  # shellcheck disable=SC2086 # CARGO_ARGS is a list of arguments
  docker run --rm -u "$(id -u):$(id -g)" -v "$CRATE:/src" -v "$CACHE/out:/out" \
    -e CARGO_HOME=/cargo-home -v "$CACHE/cargo-home:/cargo-home" \
    -e CARGO_TARGET_DIR=/cargo-target -v "$CACHE/target-php$t:/cargo-target" \
    "$img" oxidize-build --out /out -- $CARGO_ARGS
  # <lib>-php8.4-nts-x86_64-linux-glibc.so; a pinned Debian release is added (-bookworm)
  # so that 8.4 and 8.4-bookworm do not overwrite each other.
  case $OS in -alpine) suffix= ;; *) suffix=$OS ;; esac
  for f in "$CACHE"/out/*.so; do
    mv "$f" "$OUT/$(basename "$f" .so)$suffix.so"
  done
  echo "::endgroup::"
done

(cd "$OUT" && sha256sum -- *.so > SHA256SUMS && cat SHA256SUMS)
[ -n "${GITHUB_OUTPUT:-}" ] && echo "dir=$OUT" >> "$GITHUB_OUTPUT"
exit 0
