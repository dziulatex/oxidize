# ZTS embed dev image: thread-safe PHP 8.4 as a library (libphp.so built with
# --enable-embed --enable-zts, from the official FrankenPHP image) + headers +
# Rust, for oxidize-embed's PHP thread pool (one engine context per thread).
FROM dunglas/frankenphp:1-php8.4
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev curl ca-certificates git unzip \
        pkg-config libicu-dev \
    && docker-php-ext-install intl \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1 \
    && rustup component add clippy
RUN curl -sS https://getcomposer.org/installer | php -- --install-dir=/usr/local/bin --filename=composer
# The embed SAPI reads no php.ini of its own: point it at the image's.
RUN cp /usr/local/etc/php/php.ini-production /usr/local/etc/php/php.ini
# libphp.so lives in /usr/local/lib, which rustc does not search by itself.
ENV RUSTFLAGS="-L native=/usr/local/lib"
WORKDIR /work
