<?php

// Front controller for the Swoole HTTP server (runtime/swoole), used by
// oxidize/tests/swoole_e2e.sh:
//   php -d extension=swoole -d extension=<oxidize .so> public/swoole.php
// SWOOLE_HOST / SWOOLE_PORT pick the address; SWOOLE_WORKERS the worker count;
// SWOOLE_HOOKS=all enables every coroutine hook (SWOOLE_HOOK_ALL).

use App\Kernel;

$_SERVER['APP_RUNTIME'] = Runtime\Swoole\Runtime::class;
$settings = ['worker_num' => (int) ($_SERVER['SWOOLE_WORKERS'] ?? 2)];
if ('all' === ($_SERVER['SWOOLE_HOOKS'] ?? '')) {
    $settings['hook_flags'] = SWOOLE_HOOK_ALL;
}
$_SERVER['APP_RUNTIME_OPTIONS'] = ['settings' => $settings];

require_once dirname(__DIR__).'/vendor/autoload_runtime.php';

return static function (array $context) {
    return new Kernel($context['APP_ENV'], (bool) $context['APP_DEBUG']);
};
