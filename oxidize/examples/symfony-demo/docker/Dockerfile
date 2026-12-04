# Runtime of the case study: php-fpm 8.4 (NTS, the API the extension is built
# against in oxidize-dev) + opcache + preload + intl, nginx for mode A, Composer
# for the setup and wrk for the benchmark. The app (/app) and the build output
# (/ext: the extension and the mode B server) are mounted, not copied: see
# compose.yaml. Everything runs as the host user (`user:` in compose), so no
# root-owned files land in the checkout and php-fpm needs no preload_user.
FROM php:8.4-fpm
RUN apt-get update && apt-get install -y --no-install-recommends \
        nginx wrk curl git unzip libicu-dev \
 && docker-php-ext-install intl \
 && docker-php-ext-enable opcache \
 && rm -rf /var/lib/apt/lists/* \
 && mv "$PHP_INI_DIR/php.ini-production" "$PHP_INI_DIR/php.ini"
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
COPY php.ini /usr/local/etc/php/conf.d/zz-case-study.ini
COPY fpm.conf /usr/local/etc/php-fpm.d/zzz-case-study.conf
COPY nginx.conf /etc/nginx/nginx.conf
ENV COMPOSER_HOME=/tmp/composer COMPOSER_MIRROR_PATH_REPOS=1
WORKDIR /app
