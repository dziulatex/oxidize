<?php

declare(strict_types=1);

namespace App\Controller;

use App\Pricing\PriceCalculatorInterface;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/** A plain PHP controller; it neither knows nor cares that the calculator is Rust. */
final class QuoteController
{
    public function __construct(private readonly PriceCalculatorInterface $calculator)
    {
    }

    #[Route('/php/quote/{country}', name: 'php_quote', methods: ['GET'])]
    public function __invoke(string $country): JsonResponse
    {
        $quote = $this->calculator->quote([['price' => 10.0, 'qty' => 3], ['price' => 2.5, 'qty' => 2]], $country);

        return new JsonResponse(['class' => $quote::class, 'quote' => (array) $quote]);
    }
}
