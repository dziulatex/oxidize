<?php

declare(strict_types=1);

namespace App\Message\Interop;

/**
 * Dispatched by PHP, handled by the Rust worker (weld-messenger interop E2E).
 *
 * The Rust side declares the same shape with `#[message(php = "App\\Message\\Interop\\OrderPlaced")]`.
 */
final class OrderPlaced
{
    /**
     * @param list<string> $items
     */
    public function __construct(
        public readonly string $orderId,
        public readonly int $amountCents,
        public readonly array $items = [],
        public readonly ?string $note = null,
    ) {
    }
}
