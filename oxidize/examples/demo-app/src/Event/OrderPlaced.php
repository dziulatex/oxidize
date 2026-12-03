<?php

declare(strict_types=1);

namespace App\Event;

/** Dispatched by PHP (/php/order) and from Rust (/rust/order); listened to by both. */
final class OrderPlaced
{
    public string $status = 'new';

    /** @var list<string> */
    public array $notes = [];

    public function __construct(public string $orderId = '', public float $total = 0.0)
    {
    }
}
