# The bench image (nginx + php-fpm 8.4 NTS + opcache + the demo extension, built
# from oxidize/bench/Dockerfile as oxidize-bench) plus ab and ps, for
# oxidize/tests/fpm_longrun_e2e.sh. FPM_MAX_REQUESTS sets pm.max_requests.
FROM oxidize-bench
RUN apt-get update && apt-get install -y --no-install-recommends apache2-utils procps && rm -rf /var/lib/apt/lists/* \
 && { echo '[www]'; echo 'pm.max_requests = ${FPM_MAX_REQUESTS}'; } > /usr/local/etc/php-fpm.d/zz-longrun.conf
