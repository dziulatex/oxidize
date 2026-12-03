<?php

declare(strict_types=1);

namespace App\Message;

/** Benchmark S3: routed to the Redis transport. */
final class OrderPlaced
{
    public function __construct(
        public readonly string $customer,
        public readonly string $item,
        public readonly int $amount,
    ) {
    }
}
