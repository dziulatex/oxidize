# PHP side of the weld-messenger interop E2E: PHP 8.4 CLI + pdo_sqlite (built in) + pdo_pgsql + phpredis.
# Runs with --network host (Docker networks are exhausted on the dev machine).
FROM php:8.6-cli
RUN apt-get update && apt-get install -y --no-install-recommends libpq-dev $PHPIZE_DEPS \
 && docker-php-ext-install pdo_pgsql \
 && pecl install redis-6.2.0 && docker-php-ext-enable redis \
 && apt-get purge -y --auto-remove $PHPIZE_DEPS && rm -rf /var/lib/apt/lists/* /tmp/pear \
 && apt-get update && apt-get install -y --no-install-recommends libpq5 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
