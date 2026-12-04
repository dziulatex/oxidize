# PHP 8.4 NTS (same ABI as the dev image, so the same liboxidize_demo.so loads)
# plus what the long-running runtime tests need (oxidize/tests/{swoole,roadrunner,messenger,scheduler}_e2e.sh):
#   swoole  - built but NOT enabled by default: pass `-d extension=swoole`;
#   redis   - Messenger's Redis transport;
#   sockets - RoadRunner workers (spiral/goridge);
#   pcntl   - graceful stop of messenger:consume;
#   rr      - the RoadRunner server binary.
FROM php:8.6-cli
RUN apt-get update && apt-get install -y --no-install-recommends libssl-dev libcurl4-openssl-dev procps unzip git $PHPIZE_DEPS \
 && docker-php-ext-install sockets pcntl \
 && pecl install redis-6.2.0 && docker-php-ext-enable redis \
 && pecl install -D 'enable-sockets="no" enable-openssl="yes" enable-mysqlnd="no" enable-swoole-curl="no" enable-cares="no" enable-brotli="no" enable-zstd="no" enable-swoole-pgsql="no" with-swoole-odbc="no" with-swoole-oracle="no" enable-swoole-sqlite="no" enable-iouring="no" enable-swoole-thread="no"' swoole-6.1.4 \
 && apt-get purge -y --auto-remove $PHPIZE_DEPS && rm -rf /var/lib/apt/lists/* /tmp/pear
COPY --from=ghcr.io/roadrunner-server/roadrunner:2025.1.5 /usr/bin/rr /usr/local/bin/rr
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
WORKDIR /work
