# Embed dev image: PHP 8.4 NTS as a library (libphp8.4-embed) + headers + Rust,
# for oxidize-embed (PHP embedded in a Rust process, no php-fpm).
# The official php images do not ship libphp, so this uses Ubuntu + the ondrej PPA.
FROM ubuntu:25.10
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        software-properties-common gpg-agent ca-certificates curl git unzip pkg-config \
        build-essential clang libclang-dev \
    && add-apt-repository -y ppa:ondrej/php \
    && apt-get update && apt-get install -y --no-install-recommends \
        php8.4-cli php8.4-dev libphp8.4-embed \
        php8.4-xml php8.4-mbstring php8.4-intl php8.4-opcache php8.4-sqlite3 \
    && rm -rf /var/lib/apt/lists/*
# ctype, iconv and tokenizer are built into php8.4-common on the PPA.
RUN php -r 'foreach (["xml","mbstring","intl","ctype","iconv","tokenizer","Zend OPcache"] as $e) { if (!extension_loaded($e)) { fwrite(STDERR, "missing $e\n"); exit(1); } }'
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1 \
    && rustup component add clippy rustfmt
RUN curl -sS https://getcomposer.org/installer | php -- --install-dir=/usr/local/bin --filename=composer
WORKDIR /work
