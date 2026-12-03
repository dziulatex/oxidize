# Dev image: PHP 8.4 NTS with headers (phpize/php-config) + Rust + libclang for ext-php-rs.
FROM php:8.4-cli
RUN apt-get update && apt-get install -y --no-install-recommends \
        clang libclang-dev git unzip curl ca-certificates pkg-config python3 \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1 \
    && rustup component add clippy rustfmt
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
WORKDIR /work
