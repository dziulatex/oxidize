<?php

declare(strict_types=1);

namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;

/** PHP that waits before answering; under Swoole with coroutine hooks, usleep() yields. */
#[AsRustService]
final class SlowGreeter
{
    public function greet(string $name, int $ms): string
    {
        usleep($ms * 1000);

        return \sprintf('Hello, %s! (slowly, by PHP)', $name);
    }
}
