<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/** The PHP twin of the `rust_hello` route, for comparison. */
final class PhpHelloController
{
    #[Route('/php/hello/{name}', name: 'php_hello', methods: ['GET'])]
    public function __invoke(string $name): JsonResponse
    {
        return new JsonResponse(['from' => 'php', 'hello' => $name]);
    }
}
