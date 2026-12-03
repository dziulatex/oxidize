<?php

declare(strict_types=1);

namespace App\Message\Interop;

/** Dispatched by the Rust side, handled by PHP (`messenger:consume interop_php`). */
final class InvoiceRequested
{
    public function __construct(
        public readonly string $orderId,
        public readonly int $totalCents,
        public readonly string $currency = 'EUR',
    ) {
    }
}
