# Dev image: PHP NTS with headers (phpize/php-config) + Rust + libclang for ext-php-rs.
# PHP_VERSION selects the official php:<version>-cli base: 8.2, 8.3 or 8.4 (default).
# `make image` tags 8.4 as oxidize-dev; `make image PHP=8.2` tags oxidize-dev:8.2.
# The extension needs PHP >= 8.2: oxidize-php refuses older headers at compile time.
ARG PHP_VERSION=8.4
FROM php:${PHP_VERSION}-cli
RUN apt-get update && apt-get install -y --no-install-recommends \
        clang libclang-dev git unzip curl ca-certificates pkg-config python3 \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1 \
    && rustup component add clippy rustfmt
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
WORKDIR /work
