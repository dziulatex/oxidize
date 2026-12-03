<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/** The PHP twin of `rust_stats`: same generator, same output. */
final class PhpStatsController
{
    #[Route('/php/stats/{n}', name: 'php_stats', methods: ['GET'], requirements: ['n' => '\d+'])]
    public function __invoke(int $n): JsonResponse
    {
        return new JsonResponse(self::compute($n));
    }

    /** @return array<string, mixed> */
    public static function compute(int $n): array
    {
        $seed = 42;
        $byRegion = array_fill(0, 8, 0.0);
        $amounts = [];
        for ($i = 0; $i < $n; ++$i) {
            $seed = $seed * 48271 % 2147483647; // minstd (Park–Miller), identical in Rust
            $region = $seed % 8;
            $amount = ($seed % 100000) / 100.0;
            $byRegion[$region] += $amount;
            $amounts[] = $amount;
        }
        sort($amounts);
        $total = array_sum($amounts);

        return ['n' => $n, 'total' => round($total, 2), 'median' => 0 === $n ? 0.0 : $amounts[intdiv($n, 2)],
            'by_region' => array_map(static fn (float $v): float => round($v, 2), $byRegion)];
    }
}
