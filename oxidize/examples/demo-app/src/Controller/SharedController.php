<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/** PHP side of the shared store: the counter Rust increments. */
final class SharedController
{
    #[Route('/php/shared', name: 'php_shared', methods: ['GET'])]
    public function get(): JsonResponse
    {
        return new JsonResponse(['visits' => \Oxidize\Shared::get('demo:visits')]);
    }

    #[Route('/php/shared/incr', name: 'php_shared_incr', methods: ['POST'])]
    public function incr(): JsonResponse
    {
        return new JsonResponse(\Oxidize\Shared::increment('demo:visits'));
    }
}
