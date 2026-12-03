<?php

declare(strict_types=1);

namespace App\Controller;

use App\Service\Greeter;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/**
 * The original PHP endpoint. `oxidize.replace` maps this route to the Rust
 * handler `rust_greet`, so this controller no longer runs; remove the mapping
 * and it serves again. Same URL, same response shape.
 */
final class LegacyGreetController
{
    public function __construct(private readonly Greeter $greeter)
    {
    }

    #[Route('/legacy/greet/{name}', name: 'legacy_greet', methods: ['GET'])]
    public function __invoke(string $name): JsonResponse
    {
        return new JsonResponse(['text' => $this->greeter->greet($name), 'engine' => 'php']);
    }
}
