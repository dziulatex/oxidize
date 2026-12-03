<?php

declare(strict_types=1);

namespace App\Pricing;

final class Quote
{
    public function __construct(
        public float $net = 0.0,
        public float $vat = 0.0,
        public float $gross = 0.0,
        public string $engine = '',
    ) {
    }
}
