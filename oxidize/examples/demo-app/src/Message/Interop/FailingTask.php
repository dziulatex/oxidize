<?php

declare(strict_types=1);

namespace App\Message\Interop;

/** Its handler always throws, on both sides: exercises retries and the failure transport. */
final class FailingTask
{
    public function __construct(
        public readonly string $id,
    ) {
    }
}
