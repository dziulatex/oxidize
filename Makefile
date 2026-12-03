# All PHP-extension work runs in the dev image (PHP 8.4 headers + Rust 1.97.1).
# Builds mount the repo root (the demo depends on weld/); runtime containers mount oxidize/ at /work.
DOCKER = docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker -v $(CURDIR):/repo -w /repo/oxidize oxidize-dev
CARGO_HOST = PATH=$(HOME)/.cargo/bin:$$PATH cargo
EXT = /work/target-docker/release/liboxidize_demo.so
# oxidize-embed: PHP as a library (libphp8.4-embed), Ubuntu + ondrej PPA image.
DOCKER_EMBED = docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/embed -v $(CURDIR):/repo -w /repo/oxidize oxidize-embed-dev

.PHONY: oxidize-demo-vendor oxidize-files oxidize-bench-realistic oxidize-scope dev oxidize-ext-zts oxidize-frankenphp image embed-image embed-test oxidize-server-embed oxidize-mode-b-embed oxidize-test oxidize-bundle-test oxidize-ext oxidize-server oxidize-e2e oxidize-mode-b weld-test check runtimes-image oxidize-swoole oxidize-roadrunner oxidize-messenger oxidize-scheduler oxidize-fpm-longrun oxidize-runtimes messenger-test messenger-e2e weld-orm-e2e

# Mode A dev loop: demo app on http://127.0.0.1:8000, Rust changes live in ~3-4 s.
dev:
	oxidize/dev/dev.sh

# ZTS build of the demo extension and its E2E on FrankenPHP (classic + worker mode).
oxidize-ext-zts:
	docker build -q -t oxidize-frankenphp-dev -f docker/frankenphp.Dockerfile docker >/dev/null
	docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/zts -v $(CURDIR):/repo -w /repo/oxidize/examples/demo-app/rust oxidize-frankenphp-dev cargo build -q --release --lib

oxidize-frankenphp: oxidize-ext-zts
	oxidize/tests/frankenphp_e2e.sh
	MODE=worker oxidize/tests/frankenphp_e2e.sh

# Realistic benchmark (Redis, Postgres, Doctrine): PHP vs Rust in modes A and B.
oxidize-bench-realistic: oxidize-ext oxidize-server
	cd oxidize && bench/realistic.sh

# Mode B request scopes on the embedded ZTS PHP pool (+ control API, uploads).
oxidize-scope:
	docker build -q -t oxidize-embed-zts -f docker/embed-zts.Dockerfile docker >/dev/null
	docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/embed-zts -v $(CURDIR):/repo -w /repo/oxidize/examples/demo-app/rust oxidize-embed-zts cargo build -q --release --features embed --bin oxidize-demo-server
	oxidize/tests/scope_e2e.sh

# Big files (CSV, XLSX): PHP vs Rust through the demo app.
oxidize-files: oxidize-ext
	oxidize/bench/files.sh

image:
	docker build -t oxidize-dev -f docker/dev.Dockerfile docker

# Long-running runtimes (oxidize/tests/*_e2e.sh, README "Runtimes"): PHP 8.4 NTS + swoole, redis, rr.
runtimes-image:
	docker build -q -t oxidize-runtimes -f docker/runtimes.Dockerfile docker >/dev/null

oxidize-swoole: oxidize-ext runtimes-image
	oxidize/tests/swoole_e2e.sh

oxidize-roadrunner: oxidize-ext runtimes-image
	oxidize/tests/roadrunner_e2e.sh

oxidize-messenger: oxidize-ext runtimes-image
	oxidize/tests/messenger_e2e.sh

oxidize-scheduler: oxidize-ext runtimes-image
	oxidize/tests/scheduler_e2e.sh

oxidize-fpm-longrun: oxidize-ext
	docker build -q -t oxidize-bench oxidize/bench >/dev/null
	docker build -q -t oxidize-fpm-longrun -f docker/fpm-longrun.Dockerfile docker >/dev/null
	oxidize/tests/fpm_longrun_e2e.sh

# Every runtime E2E above (about 2 minutes).
oxidize-runtimes: oxidize-swoole oxidize-roadrunner oxidize-messenger oxidize-scheduler oxidize-fpm-longrun

embed-image:
	docker build -t oxidize-embed-dev -f docker/embed.Dockerfile docker

# One engine per process, so the integration tests share a worker and run serially.
oxidize-server-embed:
	$(DOCKER_EMBED) sh -c 'cd examples/demo-app/rust && cargo build -q --release --features embed --bin oxidize-demo-server'

oxidize-mode-b-embed: oxidize-server-embed
	PHP_MODE=embed oxidize/tests/mode_b_e2e.sh

embed-test:
	$(DOCKER_EMBED) sh -c '(test -f examples/demo-app/vendor/autoload.php || composer install -q -d examples/demo-app) && cargo test -p oxidize-embed -- --test-threads=1 --nocapture'

oxidize-test:
	cd oxidize && $(CARGO_HOST) test -p oxidize-core -p oxidize-macros -p oxidize-server
	$(DOCKER) cargo clippy -q -p oxidize-php -- -D warnings
	# zval tests run PHP in-process (embed SAPI; libphp.so lives in /usr/local/lib).
	$(DOCKER) env LIBRARY_PATH=/usr/local/lib cargo test -q -p oxidize-php

oxidize-bundle-test:
	cd oxidize/bundle && (test -d vendor || composer install -q) && vendor/bin/phpunit

oxidize-ext:
	$(DOCKER) sh -c 'cd examples/demo-app/rust && cargo build -q --release'

oxidize-server:
	$(DOCKER) sh -c 'cd examples/demo-app/rust && cargo build -q --release --bin oxidize-demo-server'

oxidize-mode-b: oxidize-ext oxidize-server oxidize-demo-vendor
	oxidize/tests/mode_b_e2e.sh

# Demo app dependencies, installed in the dev image (a fresh clone has no vendor/).
# gd, zip (XLSX) and sockets (RoadRunner) are not in the dev image and not used by these E2E tests.
oxidize-demo-vendor:
	test -f oxidize/examples/demo-app/vendor/autoload.php || $(DOCKER) sh -c 'COMPOSER_HOME=/tmp/composer composer install -q --no-interaction --ignore-platform-req=ext-gd --ignore-platform-req=ext-sockets --ignore-platform-req=ext-zip -d examples/demo-app'

oxidize-e2e: oxidize-ext oxidize-demo-vendor
	docker run --rm -u $(shell id -u):$(shell id -g) -v $(CURDIR)/oxidize:/work -w /work/examples/demo-app oxidize-dev \
		php -d extension=$(EXT) vendor/bin/phpunit

weld-test:
	cd weld && $(CARGO_HOST) test --workspace

# weld-messenger: unit/property tests (live PostgreSQL/Redis tests run when
# WELD_MESSENGER_PG_URL / WELD_MESSENGER_REDIS_DSN are set), then the PHP <-> Rust interop E2E
# (Doctrine on SQLite and Redis; PHP in docker/messenger.Dockerfile).
messenger-test:
	cd weld && $(CARGO_HOST) test -p weld-messenger -p weld-messenger-macros -p weld-messenger-bundle -p messenger-interop
	cd weld && $(CARGO_HOST) clippy -q -p weld-messenger -p weld-messenger-macros -p weld-messenger-bundle -p messenger-interop --all-targets -- -D warnings

messenger-e2e:
	weld/crates/weld-messenger/tests/interop/e2e.sh

# weld-orm <-> Doctrine interop on PostgreSQL (container on 127.0.0.1:55433) and SQLite.
weld-orm-e2e:
	weld/examples/orm-demo/e2e.sh

check: oxidize-test oxidize-bundle-test oxidize-e2e oxidize-mode-b weld-test weld-orm-e2e

# Local, unpublished targets (optional).
-include Makefile.local
