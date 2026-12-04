#!/usr/bin/env bash
# Follows "Getting started" (docs/oxidize/getting-started.md) on a fresh Symfony 7.4 skeleton:
# copy oxidize/templates/app-crate, build the extension with the builder image
# (docker/builder.Dockerfile), install the bundle with Composer, add the routes and
# the config, check debug:router and the Rust routes over HTTP (php -S), then build
# a php:8.4-fpm image with the Dockerfile stage (oxidize/templates/php-fpm.Dockerfile)
# and send the same requests through nginx to its php-fpm.
#
# This checkout stands in for GitHub:
#   SOURCE=path (default)  Cargo path dependencies + a Composer `path` repository
#   SOURCE=git             Cargo `git = "file://<repo>"` + a Composer `vcs` repository:
#                          the same resolution as the GitHub URLs, on the last commit
# Scratch files live in oxidize/target-docker/onboarding (ignored). Needs network
# (Packagist, crates.io), the oxidize-dev image (`make image`) for PHP + Composer and
# the builder image oxidize-builder:php8.4 (`make builder-image`).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SOURCE=${SOURCE:-path}
W=$ROOT/oxidize/target-docker/onboarding
APP=$W/app
BUILDER=oxidize-builder:php8.4
FPM_IMAGE=oxidize-onboarding-fpm
NAME=oxidize-onboarding-e2e-$$
U="$(id -u):$(id -g)"
# The checkout, mounted at its own path (path dependencies, Composer's symlink);
# for SOURCE=git also the repository's .git (a worktree's .git points there).
SRC_MOUNTS=(-v "$ROOT:$ROOT:ro")
GIT_COMMON=$(git -C "$ROOT" rev-parse --path-format=absolute --git-common-dir)
[ "$SOURCE" = git ] && case "$GIT_COMMON" in "$ROOT"/*) ;; *) SRC_MOUNTS+=(-v "$GIT_COMMON:$GIT_COMMON:ro") ;; esac
mkdir -p "$W/composer-home" "$W/cargo-home" "$W/cargo-target"
trap 'docker rm -f "$NAME" "$NAME-fpm" "$NAME-nginx" >/dev/null 2>&1 || true' EXIT
trap 'echo "FAIL: line $LINENO: $BASH_COMMAND" >&2' ERR

# PHP + Composer for the app, as in the app's own environment. The checkout is
# mounted at its own path, so the Composer path repository symlink resolves.
php_run() {
  docker run --rm -u "$U" -e HOME=/tmp -e COMPOSER_HOME=/composer -e PHP_INI_SCAN_DIR=:/app/php \
    -v "$W/composer-home:/composer" -v "$APP:/app" "${SRC_MOUNTS[@]}" -w /app oxidize-dev "$@"
}
step() { echo "== $*"; }

step "Getting started shows oxidize/templates/php-fpm.Dockerfile verbatim"
awk '/^```dockerfile$/{f=1;next} /^```$/{if(f)exit} f' "$ROOT/docs/oxidize/getting-started.md" | diff - "$ROOT/oxidize/templates/php-fpm.Dockerfile"

step "the two bundle manifests agree (root composer.json is for vcs installs)"
docker run --rm -v "$ROOT:/r:ro" oxidize-dev php -r '
  $a = json_decode(file_get_contents("/r/composer.json"), true);
  $b = json_decode(file_get_contents("/r/oxidize/bundle/composer.json"), true);
  foreach (["name", "type", "require"] as $k) { if ($a[$k] !== $b[$k]) { fwrite(STDERR, "composer.json and oxidize/bundle/composer.json differ in $k\n"); exit(1); } }'

step "fresh Symfony 7.4 skeleton"
rm -rf "$APP"
docker run --rm -u "$U" -e HOME=/tmp -e COMPOSER_HOME=/composer -v "$W/composer-home:/composer" -v "$W:/w" -w /w \
  oxidize-dev composer create-project -q --no-interaction symfony/skeleton:"7.4.*" app

step "1. the Rust crate (template)"
cp -r "$ROOT/oxidize/templates/app-crate" "$APP/rust"
GH='git = "https://github.com/dziulatex/oxidize"'
if [ "$SOURCE" = git ]; then
  sed -i "s|$GH|git = \"file://$ROOT\"|" "$APP/rust/Cargo.toml"
else
  sed -i -e "/^oxidize = /s|$GH|path = \"$ROOT/oxidize/crates/oxidize\"|" \
         -e "/^oxidize-php = /s|$GH|path = \"$ROOT/oxidize/crates/oxidize-php\"|" "$APP/rust/Cargo.toml"
fi
grep -q dziulatex "$APP/rust/Cargo.toml" && { echo "FAIL: GitHub URL left in Cargo.toml"; exit 1; }

step "2. build the extension (builder image)"
mkdir -p "$APP/rust/target"   # mount point owned by us, not by root
# As in the guide, plus: the checkout (path/file:// dependencies) and caches kept across runs.
docker run --rm -u "$U" -v "$APP/rust:/src" "${SRC_MOUNTS[@]}" \
  -e CARGO_HOME=/cargo-home -v "$W/cargo-home:/cargo-home" -v "$W/cargo-target:/src/target" \
  "$BUILDER" oxidize-build -q
# The target dir is a separate mount (kept across runs): put the .so where the guide has it.
mkdir -p "$APP/rust/target/release"
cp "$W/cargo-target/release/libapp_rust.so" "$APP/rust/target/release/"
SO=/app/rust/target/release/libapp_rust.so

step "3. load it (php.ini)"
mkdir -p "$APP/php"
echo "extension=$SO" > "$APP/php/oxidize.ini"
# The module is named after the package; a .so that fails to load only warns.
php_run php -m 2>&1 | grep -x app-rust

step "4. the bundle (Composer)"
if [ "$SOURCE" = git ]; then
  php_run composer config repositories.oxidize vcs "$ROOT"
  REQ="oxidize/oxidize-bundle:dev-$(git -C "$ROOT" branch --show-current)"
else
  php_run composer config repositories.oxidize path "$ROOT/oxidize/bundle"
  REQ="oxidize/oxidize-bundle:@dev"
fi
php_run composer require -q --no-interaction "$REQ"
# Symfony Flex registers a symfony-bundle package by itself (no recipe needed).
grep -q 'Oxidize\\Bundle\\OxidizeBundle::class' "$APP/config/bundles.php"

step "5. routes, config, the PHP service"
cat > "$APP/config/routes/oxidize.yaml" <<'YAML'
oxidize:
    resource: .
    type: oxidize
YAML
cat > "$APP/config/packages/oxidize.yaml" <<'YAML'
oxidize:
    # Mode B: lets the native Rust server call PHP services (empty = disabled).
    service_endpoint_secret: '%env(OXIDIZE_SERVICE_SECRET)%'
YAML
printf '\nOXIDIZE_SERVICE_SECRET=\n' >> "$APP/.env"
mkdir -p "$APP/src/Service"
cat > "$APP/src/Service/Greeter.php" <<'PHP'
<?php

namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;

#[AsRustService]
final class Greeter
{
    public function greet(string $name): string
    {
        return "Hello, $name! (greeted by PHP)";
    }
}
PHP

step "6. verify"
FAIL=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; FAIL=1; }
php_run php bin/console cache:clear -q
ROUTES=$(php_run php bin/console debug:router)
echo "$ROUTES" | grep -E 'rust_|oxidize'
grep -qE 'rust_hello +GET .* /rust/hello/\{name\}' <<<"$ROUTES" && ok "debug:router lists rust_hello" || bad "debug:router lists rust_hello"
docker run -d --name "$NAME" -u "$U" -e HOME=/tmp -e PHP_INI_SCAN_DIR=:/app/php -p 127.0.0.1::8000 \
  -v "$APP:/app" "${SRC_MOUNTS[@]}" -w /app oxidize-dev php -S 0.0.0.0:8000 -t public >/dev/null
PORT=$(docker port "$NAME" 8000/tcp | head -1 | sed 's/.*://')
B=http://127.0.0.1:$PORT
for _ in $(seq 50); do curl -s -o /dev/null "$B/" && break; sleep 0.2; done
check() {
  local name=$1 want=$2 url=$3 got
  got=$(curl -s -i "$url" | tr -d '\r')
  if grep -qF -- "$want" <<<"$got"; then ok "$name"; else bad "$name: expected '$want' in:"; echo "$got" | head -20; fi
}
check "Rust route"            '{"from":"rust","hello":"Ann"}'      "$B/rust/hello/Ann"
check "PHP service from Rust" 'Hello, Ann! (greeted by PHP)'       "$B/rust/greet/Ann"
check "PHP routes untouched"  'HTTP/1.1 404'                       "$B/no-such-page"
# Mode B: the native server calls PHP services through /_oxidize/services with the secret.
call() {
  curl -s -i -X POST -H "x-oxidize-secret: $1" -H "x-oxidize-protocol: 1" -H 'content-type: application/json' \
    -d '{"op":"call","id":"App\\Service\\Greeter","method":"greet","args":["Bob"]}' "$B/_oxidize/services" | tr -d '\r'
}
grep -q 'HTTP/1.1 403' <<<"$(call '')" && ok "service endpoint refused while the secret is empty" \
  || bad "service endpoint refused while the secret is empty"
SECRET=0123456789abcdef0123456789abcdef
echo "OXIDIZE_SERVICE_SECRET=$SECRET" > "$APP/.env.local"
got=$(call "$SECRET")
if grep -qF 'Hello, Bob! (greeted by PHP)' <<<"$got"; then ok "mode B service call with OXIDIZE_SERVICE_SECRET"
else bad "mode B service call with OXIDIZE_SERVICE_SECRET"; echo "$got" | head -20; fi
grep -q 'HTTP/1.1 403' <<<"$(call wrong)" && ok "wrong secret refused" || bad "wrong secret refused"

step "7. production image: the Dockerfile stage on php:8.4-fpm, requests through nginx"
# The checkout stands in for GitHub inside `docker build` too: staged at its own path
# (path dependencies; tracked and untracked files, as in the working tree) or as a bare
# clone there (file:// git, last commit), added to the stage by one test-only line.
STAGE=$W/checkout
rm -rf "$STAGE"; mkdir -p "$STAGE"
if [ "$SOURCE" = git ]; then
  git clone -q --bare "$ROOT" "$STAGE"
else
  git -C "$ROOT" ls-files -co --exclude-standard -z oxidize/Cargo.toml oxidize/crates \
    | tar -C "$ROOT" --null --ignore-failed-read -T - -cf - | tar -C "$STAGE" -xf -
fi
cp "$ROOT/oxidize/templates/php-fpm.Dockerfile" "$APP/Dockerfile"
printf 'rust/target\nrust/.cargo\n' >> "$APP/.dockerignore"
sed "/ AS oxidize-ext\$/a COPY --from=oxidize-checkout / $ROOT/" "$APP/Dockerfile" > "$W/Dockerfile.test"
grep -q "^COPY --from=oxidize-checkout" "$W/Dockerfile.test"
docker build -q -t "$FPM_IMAGE" -f "$W/Dockerfile.test" --build-context oxidize-checkout="$STAGE" \
  --build-arg OXIDIZE_BUILDER=oxidize-builder "$APP" >/dev/null
# grep without -q: an early exit would SIGPIPE php and fail the pipe (pipefail).
docker run --rm "$FPM_IMAGE" php-fpm -m | grep -x app-rust >/dev/null && ok "php-fpm -m lists app-rust" || bad "php-fpm -m lists app-rust"
docker run --rm "$FPM_IMAGE" php -m | grep -x app-rust >/dev/null && ok "php -m lists app-rust (CLI of the fpm image)" || bad "php -m lists app-rust"
# The app from the host (the image above has only the extension), php-fpm as our uid
# (the pool's user is ignored then) and nginx in its network namespace.
cat > "$W/nginx.conf" <<'NGINX'
server {
    listen 80;
    location / {
        include fastcgi_params;
        fastcgi_param SCRIPT_FILENAME /var/www/html/public/index.php;
        fastcgi_param SCRIPT_NAME /index.php;
        fastcgi_pass 127.0.0.1:9000;
    }
}
NGINX
docker run -d --name "$NAME-fpm" -u "$U" -e HOME=/tmp -p 127.0.0.1::80 -v "$APP:/var/www/html" "${SRC_MOUNTS[@]}" \
  "$FPM_IMAGE" >/dev/null
docker exec -w /var/www/html "$NAME-fpm" php bin/console cache:clear -q
docker run -d --name "$NAME-nginx" --network "container:$NAME-fpm" -v "$W/nginx.conf:/etc/nginx/conf.d/default.conf:ro" \
  nginx:1.27-alpine >/dev/null
PORT=$(docker port "$NAME-fpm" 80/tcp | head -1 | sed 's/.*://')
B=http://127.0.0.1:$PORT
for _ in $(seq 50); do curl -s -o /dev/null "$B/" && break; sleep 0.2; done
check "php-fpm: Rust route"            '{"from":"rust","hello":"Ann"}' "$B/rust/hello/Ann"
check "php-fpm: PHP service from Rust" 'Hello, Ann! (greeted by PHP)'  "$B/rust/greet/Ann"
echo "SOURCE=$SOURCE"
exit $FAIL
