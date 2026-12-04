# Oxidize extension builder: the official php image's PHP headers + Rust + libclang, and
# `oxidize-build`, which builds the extension crate mounted at /src. The ABI matches the
# official php:<PHP_VERSION>-fpm / -cli / -apache images of the same flavour and libc
# (the extension API is per minor version, NTS or ZTS).
#
#   PHP_VERSION   8.2, 8.3 or 8.4 (default)
#   PHP_FLAVOUR   cli (NTS: php-fpm, CLI, apache; default) or zts (FrankenPHP, php:<v>-zts)
#   PHP_OS        "" (the official images' default Debian), -bookworm, -trixie, -alpine (musl)
#
# Build from a checkout (context: docker/):
#   docker build -t oxidize-builder:php8.4 -f docker/builder.Dockerfile docker
#   docker build -t oxidize-builder:php8.3-zts --build-arg PHP_VERSION=8.3 --build-arg PHP_FLAVOUR=zts -f docker/builder.Dockerfile docker
# or straight from Git:
#   docker build -t oxidize-builder:php8.4 -f builder.Dockerfile https://github.com/dziulatex/oxidize.git#main:docker
# Use (from the app root; the .so lands in rust/target/release/):
#   docker run --rm -u "$(id -u):$(id -g)" -v "$PWD/rust:/src" oxidize-builder:php8.4
# Multi-arch: docker buildx build --platform linux/amd64,linux/arm64 ... (rustup picks the host target).
ARG PHP_VERSION=8.4
ARG PHP_FLAVOUR=cli
ARG PHP_OS=
FROM php:${PHP_VERSION}-${PHP_FLAVOUR}${PHP_OS}
ARG RUST_TOOLCHAIN=1.97.1
# Package mirrors fail now and then (the first v0.1.0 release run lost an Alpine
# mirror mid-build): three attempts before giving up.
RUN set -eux; \
    for attempt in 1 2 3; do \
        if command -v apk >/dev/null; then \
            apk add --no-cache clang clang-dev gcc musl-dev git curl ca-certificates && break; \
        else \
            { apt-get update && apt-get install -y --no-install-recommends clang libclang-dev git curl ca-certificates; } && break; \
        fi; \
        [ "$attempt" = 3 ] && exit 1; sleep $((attempt * 10)); \
    done; \
    rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:$PATH
RUN set -eux; \
    curl -sSf https://sh.rustup.rs | CARGO_HOME=/usr/local/cargo sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_TOOLCHAIN"; \
    rustc --version
# musl: Rust links musl statically by default, which rules out a cdylib and bindgen's
# dlopen of libclang; link it dynamically, as PHP itself is on Alpine. Cargo reads
# /.cargo/config.toml for any crate under /; the sections match only the musl targets.
COPY builder/cargo-config.toml /.cargo/config.toml
COPY builder/oxidize-build /usr/local/bin/oxidize-build
# Any uid can build: the registry and git checkouts are cached in /src/.cargo (gitignored
# by the starter crate); a docker build stage can point CARGO_HOME at a cache mount.
ENV CARGO_HOME=/src/.cargo
WORKDIR /src
CMD ["oxidize-build"]
