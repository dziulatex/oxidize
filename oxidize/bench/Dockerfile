# One container: nginx + php-fpm 8.4 (NTS, same API as the dev image) + opcache + the demo extension.
FROM php:8.4-fpm
RUN apt-get update && apt-get install -y --no-install-recommends nginx && rm -rf /var/lib/apt/lists/* \
 && docker-php-ext-enable opcache \
 && { echo 'opcache.enable=1'; echo 'opcache.validate_timestamps=0'; echo 'opcache.memory_consumption=256'; \
      echo 'opcache.max_accelerated_files=20000'; echo 'realpath_cache_size=4096K'; \
      echo 'extension=/work/target-docker/release/liboxidize_demo.so'; } > /usr/local/etc/php/conf.d/zz-bench.ini \
 && { echo '[www]'; echo 'pm = static'; echo 'pm.max_children = 8'; echo 'clear_env = no'; } > /usr/local/etc/php-fpm.d/zz-bench.conf
COPY nginx.conf /etc/nginx/sites-enabled/default
CMD ["sh", "-c", "php-fpm -D && nginx -g 'daemon off;'"]
