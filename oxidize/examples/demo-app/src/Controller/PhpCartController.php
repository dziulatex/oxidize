<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Routing\Attribute\Route;

/** Reads the cart that the Rust route `rust_cart_add` writes to the session. */
final class PhpCartController
{
    #[Route('/php/cart', name: 'php_cart', methods: ['GET'])]
    public function __invoke(Request $request): JsonResponse
    {
        return new JsonResponse(['cart' => $request->getSession()->get('cart', [])]);
    }
}
