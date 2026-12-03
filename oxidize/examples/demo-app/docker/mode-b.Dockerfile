# Mode B production image: the Rust server in front (:8080), php-fpm behind it
# with the Oxidize extension for the routes and services that are still PHP.
#   docker build -f oxidize/examples/demo-app/docker/mode-b.Dockerfile -t demo-mode-b .
#   docker run -p 8080:8080 -e APP_SECRET=... -e OXIDIZE_SERVICE_SECRET=... demo-mode-b

FROM php:8.4-fpm AS rust
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev curl ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.97.1
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY weld weld
COPY oxidize/Cargo.toml oxidize/Cargo.lock oxidize/
COPY oxidize/crates oxidize/crates
COPY oxidize/examples/demo-app/rust oxidize/examples/demo-app/rust
RUN cd oxidize/examples/demo-app/rust && cargo build --release --lib --bin oxidize-demo-server \
 && cp target/release/liboxidize_demo.so target/release/oxidize-demo-server /

FROM composer:2 AS vendor
ENV COMPOSER_MIRROR_PATH_REPOS=1
WORKDIR /src/oxidize/examples/demo-app
COPY oxidize/bundle /src/oxidize/bundle
COPY oxidize/examples/demo-app/composer.json oxidize/examples/demo-app/composer.lock ./
RUN composer install --no-dev --no-scripts --no-interaction --prefer-dist --optimize-autoloader --ignore-platform-reqs

FROM php:8.4-fpm
RUN docker-php-ext-enable opcache \
 && mv "$PHP_INI_DIR/php.ini-production" "$PHP_INI_DIR/php.ini" \
 && { echo 'opcache.enable=1'; echo 'opcache.validate_timestamps=0'; echo 'opcache.memory_consumption=256'; \
      echo 'opcache.max_accelerated_files=20000'; } > "$PHP_INI_DIR/conf.d/zz-opcache.ini" \
 && echo 'extension=/usr/local/lib/php/oxidize/liboxidize_demo.so' > "$PHP_INI_DIR/conf.d/zz-oxidize.ini" \
 && { echo '[www]'; echo 'listen = 127.0.0.1:9000'; echo 'clear_env = no'; } > /usr/local/etc/php-fpm.d/zz-oxidize.conf
COPY --from=rust /liboxidize_demo.so /usr/local/lib/php/oxidize/liboxidize_demo.so
COPY --from=rust /oxidize-demo-server /usr/local/bin/oxidize-demo-server
WORKDIR /app
COPY oxidize/examples/demo-app /app
COPY --from=vendor /src/oxidize/examples/demo-app/vendor /app/vendor
ENV APP_ENV=prod APP_DEBUG=0 \
    OXIDIZE_LISTEN=0.0.0.0:8080 OXIDIZE_FPM=127.0.0.1:9000 OXIDIZE_FRONT_CONTROLLER=/app/public/index.php
RUN APP_SECRET=build-only php bin/console cache:warmup && chown -R www-data:www-data var
EXPOSE 8080
# php-fpm runs its workers as www-data; the Rust server needs no privileges either.
CMD ["sh", "-c", "php-fpm -D && exec su -s /bin/sh www-data -c /usr/local/bin/oxidize-demo-server"]
