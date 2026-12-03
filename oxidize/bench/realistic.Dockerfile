# The bench image (bench/Dockerfile) + pdo_pgsql + phpredis + wrk, for bench/realistic.sh.
# Runs with --network host (Docker networks are exhausted on the dev machine),
# so nginx and php-fpm listen on non-default ports: 58089 and 59000.
FROM oxidize-bench
RUN apt-get update && apt-get install -y --no-install-recommends libpq-dev $PHPIZE_DEPS \
 && docker-php-ext-install pdo_pgsql \
 && pecl install redis-6.2.0 && docker-php-ext-enable redis \
 && apt-get purge -y --auto-remove $PHPIZE_DEPS && rm -rf /var/lib/apt/lists/* /tmp/pear \
 && apt-get update && apt-get install -y --no-install-recommends libpq5 wrk && rm -rf /var/lib/apt/lists/* \
 && { echo '[www]'; echo 'listen = 127.0.0.1:59000'; \
      echo '; workers run as the host user (FPM_UID/FPM_GID), so no www-data files land in the repo'; \
      echo 'user = ${FPM_UID}'; echo 'group = ${FPM_GID}'; } > /usr/local/etc/php-fpm.d/zz-realistic.conf
COPY realistic-nginx.conf /etc/nginx/sites-enabled/default
