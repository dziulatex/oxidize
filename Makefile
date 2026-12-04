# All PHP-extension work runs in the dev image (PHP headers + Rust 1.97.1).
# Builds mount the repo root (the demo depends on weld/); runtime containers mount oxidize/ at /work.
#
# PHP selects the PHP version of the dev image: 8.4 (default: image oxidize-dev, cargo target
# oxidize/target-docker, demo vendor/ in place), or 8.2 / 8.3 (image oxidize-dev:<PHP>, cargo
# target oxidize/target-docker/php<PHP>, and the demo app's vendor/, var/ and composer.lock
# replaced by mounts from oxidize/target-docker/php<PHP>/demo: a copy of composer.json resolved
# by `composer update` on that PHP, so the committed 8.4 lock and vendor/ stay untouched).
# `make php-matrix` runs the extension checks for every supported version.
PHP ?= 8.4
PHP_VERSIONS = 8.2 8.3 8.4
ifeq ($(PHP),8.4)
DEV_IMAGE = oxidize-dev
TARGET = target-docker
demo_mounts =
else
DEV_IMAGE = oxidize-dev:$(PHP)
TARGET = target-docker/php$(PHP)
DEMO_STATE = $(CURDIR)/oxidize/$(TARGET)/demo
# $(call demo_mounts,<where oxidize/ is mounted>)
demo_mounts = $(foreach f,vendor var composer.json composer.lock,-v $(DEMO_STATE)/$(f):$(1)/examples/demo-app/$(f))
endif
DOCKER = docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/$(TARGET) -v $(CURDIR):/repo -w /repo/oxidize $(DEV_IMAGE)
CARGO_HOST = PATH=$(HOME)/.cargo/bin:$$PATH cargo
EXT = /work/$(TARGET)/release/liboxidize_demo.so
# oxidize-embed: PHP as a library (libphp8.4-embed), Ubuntu + ondrej PPA image.
DOCKER_EMBED = docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/embed -v $(CURDIR):/repo -w /repo/oxidize oxidize-embed-dev

.PHONY: builder-image oxidize-builder-test oxidize-fuzz oxidize-fuzz-image php-matrix oxidize-php-test oxidize-php-gate oxidize-demo-vendor oxidize-files oxidize-bench-realistic oxidize-scope dev oxidize-ext-zts oxidize-frankenphp image embed-image embed-test oxidize-server-embed oxidize-mode-b-embed oxidize-test oxidize-bundle-test oxidize-ext oxidize-server oxidize-e2e oxidize-mode-b weld-test check runtimes-image oxidize-swoole oxidize-roadrunner oxidize-messenger oxidize-scheduler oxidize-fpm-longrun oxidize-runtimes messenger-test messenger-e2e weld-orm-e2e oxidize-onboarding oxidize-fatal case-study case-study-bench docs-check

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
	docker build -t $(DEV_IMAGE) --build-arg PHP_VERSION=$(PHP) -f docker/dev.Dockerfile docker

# The extension builder users run on their app crate (docker/builder.Dockerfile), tagged
# like the published ghcr.io/<owner>/oxidize-builder images: oxidize-builder:php$(PHP).
builder-image:
	docker build -t oxidize-builder:php$(PHP) --build-arg PHP_VERSION=$(PHP) -f docker/builder.Dockerfile docker

# The builder on PHP 8.2-8.4 NTS, 8.4 ZTS and 8.4 Alpine (musl): template crate built,
# output layout, then loaded by official and distro PHP (oxidize/tests/builder_e2e.sh).
oxidize-builder-test:
	oxidize/tests/builder_e2e.sh

# Fuzzing (oxidize/fuzz/README.md): every cargo-fuzz target for FUZZ_SECONDS each, in the
# oxidize-fuzz image (oxidize-dev + nightly + cargo-fuzz). FUZZ_TARGETS picks targets,
# FUZZ_JOBS runs that many libFuzzer processes per target. Crashes: oxidize/fuzz/artifacts/.
FUZZ_SECONDS ?= 60
FUZZ_JOBS ?= 1
FUZZ_TARGETS ?= request_path router scope_frames fastcgi_records shared_segment tree_de tree_ser
oxidize-fuzz-image: image
	docker build -t oxidize-fuzz -f oxidize/fuzz/Dockerfile oxidize/fuzz

oxidize-fuzz:
	docker image inspect oxidize-fuzz >/dev/null 2>&1 || $(MAKE) --no-print-directory oxidize-fuzz-image
	docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e FUZZ_JOBS=$(FUZZ_JOBS) \
		-v $(CURDIR):/repo -w /repo/oxidize oxidize-fuzz sh fuzz/run.sh $(FUZZ_SECONDS) $(FUZZ_TARGETS)

# Long-running runtimes (oxidize/tests/*_e2e.sh, docs/oxidize/deployment.md "Runtimes"): PHP 8.4 NTS + swoole, redis, rr.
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

# PHP fatal errors and exit() under Rust frames on nginx + php-fpm (oxidize_php::fatal).
oxidize-fatal: oxidize-ext oxidize-demo-vendor
	oxidize/tests/fatal_e2e.sh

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

oxidize-test: oxidize-php-test
	cd oxidize && $(CARGO_HOST) test -p oxidize-core -p oxidize-macros -p oxidize-server

# The PHP glue against the dev image's PHP (PHP=8.2|8.3|8.4): clippy, then the zval tests,
# which run PHP in-process (embed SAPI; libphp.so lives in /usr/local/lib).
oxidize-php-test:
	$(DOCKER) cargo clippy -q -p oxidize-php -- -D warnings
	$(DOCKER) env LIBRARY_PATH=/usr/local/lib cargo test -q -p oxidize-php

# oxidize-php refuses PHP < 8.2 at build time (build/php_version.rs): a build against
# PHP 8.1 headers must fail with that message, not with a Rust type error.
oxidize-php-gate:
	docker build -q -t oxidize-dev:8.1 --build-arg PHP_VERSION=8.1 -f docker/dev.Dockerfile docker >/dev/null
	docker run --rm -u $(shell id -u):$(shell id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/php8.1 -v $(CURDIR):/repo -w /repo/oxidize oxidize-dev:8.1 \
		sh -c 'if cargo check -p oxidize-php > /tmp/out 2>&1; then echo "PHP 8.1 build passed, expected the gate to refuse it"; exit 1; fi; \
			grep -q "oxidize-php needs PHP >= 8.2, found PHP 8.1" /tmp/out || { cat /tmp/out; exit 1; }; echo "PHP 8.1 refused as expected"'

# Extension checks on every supported PHP: image, PHP glue tests, demo build, mode A demo E2E.
php-matrix:
	set -e; for v in $(PHP_VERSIONS); do $(MAKE) --no-print-directory image oxidize-php-test oxidize-e2e PHP=$$v; done

oxidize-bundle-test:
	cd oxidize/bundle && (test -d vendor || composer install -q) && vendor/bin/phpunit

oxidize-ext:
	$(DOCKER) sh -c 'cd examples/demo-app/rust && cargo build -q --release'

oxidize-server:
	$(DOCKER) sh -c 'cd examples/demo-app/rust && cargo build -q --release --bin oxidize-demo-server'

oxidize-mode-b: oxidize-ext oxidize-server oxidize-demo-vendor
	oxidize/tests/mode_b_e2e.sh

# "Getting started" (docs/oxidize/getting-started.md) followed on a fresh Symfony skeleton, with this
# checkout in place of GitHub; needs network. SOURCE=git: Cargo git + Composer vcs (last commit).
# Builds the extension with the builder image and a php:8.4-fpm image from the Dockerfile stage.
oxidize-onboarding:
	$(MAKE) --no-print-directory builder-image PHP=8.4
	oxidize/tests/onboarding_e2e.sh

# Demo app dependencies, installed in the dev image (a fresh clone has no vendor/).
# gd, zip (XLSX) and sockets (RoadRunner) are not in the dev image and not used by these E2E tests.
DEMO_IGNORE = --ignore-platform-req=ext-gd --ignore-platform-req=ext-sockets --ignore-platform-req=ext-zip
ifeq ($(PHP),8.4)
oxidize-demo-vendor:
	test -f oxidize/examples/demo-app/vendor/autoload.php || $(DOCKER) sh -c 'COMPOSER_HOME=/tmp/composer composer install -q --no-interaction $(DEMO_IGNORE) -d examples/demo-app'
else
# The committed lock targets PHP 8.4: resolve the same composer.json afresh on this PHP.
oxidize-demo-vendor:
	# The mount points must exist and be ours, or Docker creates them as root.
	mkdir -p $(DEMO_STATE)/vendor $(DEMO_STATE)/var oxidize/examples/demo-app/vendor oxidize/examples/demo-app/var
	cp oxidize/examples/demo-app/composer.json $(DEMO_STATE)/composer.json
	test -f $(DEMO_STATE)/composer.lock || cp oxidize/examples/demo-app/composer.lock $(DEMO_STATE)/composer.lock
	test -f $(DEMO_STATE)/vendor/autoload.php || docker run --rm -u $(shell id -u):$(shell id -g) -v $(CURDIR):/repo $(call demo_mounts,/repo/oxidize) -w /repo/oxidize $(DEV_IMAGE) \
		sh -c 'COMPOSER_HOME=/tmp/composer composer update -q --no-interaction $(DEMO_IGNORE) -d examples/demo-app'
endif

oxidize-e2e: oxidize-ext oxidize-demo-vendor
	docker run --rm -u $(shell id -u):$(shell id -g) -v $(CURDIR)/oxidize:/work $(call demo_mounts,/work) -w /work/examples/demo-app $(DEV_IMAGE) \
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

# Case study on the official Symfony Demo (docs/case-study-symfony-demo.md): clone the pinned
# release, apply oxidize/examples/symfony-demo, build, then the PHP vs Rust parity tests in
# mode A and mode B. Needs network and the oxidize-dev image (make image).
case-study:
	oxidize/examples/symfony-demo/setup.sh
	oxidize/examples/symfony-demo/tests/parity.sh

# Its benchmark (~8 min per run): default SQLite settings, then PRAGMA mmap_size for PHP and Rust alike.
case-study-bench: case-study
	oxidize/examples/symfony-demo/bench/bench.sh
	SDEMO_SQLITE_MMAP=268435456 oxidize/examples/symfony-demo/bench/bench.sh

# Relative links and anchors in every *.md, and the Dockerfile stage of "Getting started"
# against oxidize/templates/php-fpm.Dockerfile (no Docker, no network; CI job `docs`).
docs-check:
	scripts/docs-check.sh

# Local, unpublished targets (optional).
-include Makefile.local
