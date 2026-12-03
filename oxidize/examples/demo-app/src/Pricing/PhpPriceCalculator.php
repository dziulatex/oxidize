<?php

declare(strict_types=1);

namespace App\Pricing;

/**
 * The original PHP implementation. Once the Rust `PriceCalculator` exists,
 * Oxidize aliases the interface to it and this class is no longer used.
 */
final class PhpPriceCalculator implements PriceCalculatorInterface
{
    public function quote(array $lines, string $country = 'PL'): Quote
    {
        $net = array_sum(array_map(static fn (array $l): float => $l['price'] * $l['qty'], $lines));
        $rate = ['PL' => 0.23, 'DE' => 0.19][$country] ?? 0.0;

        return new Quote(round($net, 2), round($net * $rate, 2), round($net * (1 + $rate), 2), 'php');
    }
}
