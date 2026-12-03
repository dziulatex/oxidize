<?php

declare(strict_types=1);

namespace App\Pricing;

interface PriceCalculatorInterface
{
    /** @param list<array{price: float, qty: int}> $lines */
    public function quote(array $lines, string $country = 'PL'): Quote;
}
