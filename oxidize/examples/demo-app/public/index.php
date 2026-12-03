<?php

use App\Kernel;
use Oxidize\Bundle\FastPath\FastPath;

require_once dirname(__DIR__).'/vendor/autoload_runtime.php';

return static function (array $context) {
    $kernel = static fn (): Kernel => new Kernel($context['APP_ENV'], (bool) $context['APP_DEBUG']);

    // Oxidize fast path: `#[route(.., fast)]` Rust routes are answered here,
    // before the kernel boots; Symfony boots lazily only if the handler calls PHP.
    if (FastPath::handle($kernel)) {
        return static fn (): int => 0;
    }

    return $kernel();
};
