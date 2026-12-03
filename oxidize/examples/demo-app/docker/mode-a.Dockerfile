# Mode A production image: php-fpm 8.4 + opcache + the Oxidize extension.
# Build from the repo root:
#   docker build -f oxidize/examples/demo-app/docker/mode-a.Dockerfile -t demo-mode-a .
# Run behind any web server speaking FastCGI on :9000, with APP_SECRET set.

# 1. The extension, built against the same PHP as the runtime image (same API,
#    NTS, glibc): that is what makes the .so loadable.
FROM php:8.4-fpm AS ext
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY weld weld
COPY oxidize/Cargo.toml oxidize/Cargo.lock oxidize/
COPY oxidize/crates oxidize/crates
COPY oxidize/examples/demo-app/rust oxidize/examples/demo-app/rust
RUN cd oxidize/examples/demo-app/rust && cargo build --release --lib \
 && cp target/release/liboxidize_demo.so /liboxidize_demo.so

# 2. PHP dependencies (path repositories are mirrored, not symlinked).
FROM composer:2 AS vendor
ENV COMPOSER_MIRROR_PATH_REPOS=1
WORKDIR /src/oxidize/examples/demo-app
COPY oxidize/bundle /src/oxidize/bundle
COPY oxidize/examples/demo-app/composer.json oxidize/examples/demo-app/composer.lock ./
RUN composer install --no-dev --no-scripts --no-interaction --prefer-dist --optimize-autoloader --ignore-platform-reqs

# 3. Runtime.
FROM php:8.4-fpm
RUN docker-php-ext-enable opcache \
 && mv "$PHP_INI_DIR/php.ini-production" "$PHP_INI_DIR/php.ini" \
 && { echo 'opcache.enable=1'; echo 'opcache.validate_timestamps=0'; echo 'opcache.memory_consumption=256'; \
      echo 'opcache.max_accelerated_files=20000'; echo 'realpath_cache_size=4096K'; } > "$PHP_INI_DIR/conf.d/zz-opcache.ini" \
 && echo 'extension=/usr/local/lib/php/oxidize/liboxidize_demo.so' > "$PHP_INI_DIR/conf.d/zz-oxidize.ini"
COPY --from=ext /liboxidize_demo.so /usr/local/lib/php/oxidize/liboxidize_demo.so
WORKDIR /app
COPY oxidize/examples/demo-app /app
COPY --from=vendor /src/oxidize/examples/demo-app/vendor /app/vendor
ENV APP_ENV=prod APP_DEBUG=0
# Warm the cache WITH the extension loaded: routes, Messenger handlers, listeners
# and the PHP adapters of Rust services are read from it at this point.
RUN APP_SECRET=build-only php bin/console cache:warmup \
 && chown -R www-data:www-data var
USER www-data
