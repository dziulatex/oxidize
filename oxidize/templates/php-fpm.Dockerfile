# syntax=docker/dockerfile:1
# Production image: a stage builds the extension from rust/ against the same PHP as
# the final image, and one COPY installs and enables it. Paste the oxidize-ext stage
# and the COPY into your app's Dockerfile; keep rust/target and rust/.cargo out of the
# build context (.dockerignore). Pin a release tag of the builder (e.g. 0.1.0-php8.4)
# for reproducible images. ZTS (FrankenPHP): builder tag php8.4-zts; Alpine: php8.4-alpine
# with php:8.4-fpm-alpine.
ARG PHP_VERSION=8.4
ARG OXIDIZE_BUILDER=ghcr.io/dziulatex/oxidize-builder

FROM ${OXIDIZE_BUILDER}:php${PHP_VERSION} AS oxidize-ext
COPY rust/ /src/
# Caches: crates in /cargo-home, compiled code in /src/target (oxidize-build rebuilds the
# PHP bindings itself when one cache serves several PHP versions).
RUN --mount=type=cache,target=/cargo-home --mount=type=cache,target=/src/target,sharing=locked \
    CARGO_HOME=/cargo-home oxidize-build --rootfs /out

FROM php:${PHP_VERSION}-fpm
# The .so into the extension dir, docker-php-ext-<module>.ini into conf.d.
COPY --from=oxidize-ext /out/ /
# ... the rest of your image: extensions, composer install, COPY . /var/www/html, ...
