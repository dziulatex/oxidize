# PHP 8.4 CLI with pdo_pgsql + pdo_sqlite: runs the demo app's Doctrine side of the weld-orm E2E.
# phpredis too: the demo app also defines Redis Messenger transports (benchmark, runtime
# tests), and Doctrine's schema commands instantiate every transport to check its type.
FROM php:8.6-cli
RUN apt-get update && apt-get install -y --no-install-recommends libpq-dev \
    && docker-php-ext-install pdo_pgsql \
    && pecl install redis-6.2.0 && docker-php-ext-enable redis \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /work
