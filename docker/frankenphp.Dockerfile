# FrankenPHP (PHP 8.4 ZTS embedded in Go) + Rust, to build and test the
# Oxidize extension against thread-safe PHP.
FROM dunglas/frankenphp:1-php8.4
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev curl ca-certificates git unzip \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1
