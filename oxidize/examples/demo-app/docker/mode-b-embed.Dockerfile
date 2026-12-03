# Mode B with PHP embedded in the Rust server: one process, no php-fpm, no .so.
#   docker build -f oxidize/examples/demo-app/docker/mode-b-embed.Dockerfile -t demo-mode-b-embed .
#   docker run -p 8080:8080 -e APP_SECRET=... -e OXIDIZE_SERVICE_SECRET=... demo-mode-b-embed
# Limits: one PHP thread per process (PHP work is serialized).

FROM ubuntu:24.04 AS rust
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends software-properties-common gpg-agent curl ca-certificates \
 && add-apt-repository -y ppa:ondrej/php \
 && apt-get update && apt-get install -y --no-install-recommends php8.4-dev libphp8.4-embed clang libclang-dev build-essential pkg-config \
 && rm -rf /var/lib/apt/lists/* \
 && curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY weld weld
COPY oxidize/Cargo.toml oxidize/Cargo.lock oxidize/
COPY oxidize/crates oxidize/crates
COPY oxidize/examples/demo-app/rust oxidize/examples/demo-app/rust
RUN cd oxidize/examples/demo-app/rust && cargo build --release --features embed --bin oxidize-demo-server \
 && cp target/release/oxidize-demo-server /

FROM composer:2 AS vendor
ENV COMPOSER_MIRROR_PATH_REPOS=1
WORKDIR /src/oxidize/examples/demo-app
COPY oxidize/bundle /src/oxidize/bundle
COPY oxidize/examples/demo-app/composer.json oxidize/examples/demo-app/composer.lock ./
RUN composer install --no-dev --no-scripts --no-interaction --prefer-dist --optimize-autoloader --ignore-platform-reqs

FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends software-properties-common gpg-agent ca-certificates \
 && add-apt-repository -y ppa:ondrej/php \
 && apt-get update && apt-get install -y --no-install-recommends libphp8.4-embed php8.4-xml php8.4-mbstring php8.4-intl php8.4-opcache \
 && apt-get purge -y software-properties-common gpg-agent && apt-get autoremove -y && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /app app
COPY --from=rust /oxidize-demo-server /usr/local/bin/oxidize-demo-server
WORKDIR /app
COPY oxidize/examples/demo-app /app
COPY --from=vendor /src/oxidize/examples/demo-app/vendor /app/vendor
# The Symfony cache is built at startup, inside the embedded engine, where the
# Oxidize module is registered.
RUN mkdir -p var && chown -R app:app var
ENV APP_ENV=prod APP_DEBUG=0 OXIDIZE_PHP=embed \
    OXIDIZE_LISTEN=0.0.0.0:8080 OXIDIZE_FRONT_CONTROLLER=/app/public/index.php
USER app
EXPOSE 8080
CMD ["/usr/local/bin/oxidize-demo-server"]
