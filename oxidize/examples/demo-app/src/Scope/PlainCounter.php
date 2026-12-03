<?php

declare(strict_types=1);

namespace App\Scope;

use Oxidize\Bundle\Attribute\AsRustService;

/** A counter without ResetInterface: survives services_resetter, not a kernel reboot. */
#[AsRustService]
final class PlainCounter
{
    private int $count = 0;

    public function increment(): int
    {
        return ++$this->count;
    }
}
