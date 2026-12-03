<?php

declare(strict_types=1);

namespace App\Controller;

use App\Event\OrderPlaced;
use Psr\EventDispatcher\EventDispatcherInterface;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/** PHP dispatches an event; the Rust #[listener] for it runs too. */
final class PhpOrderController
{
    #[Route('/php/order/{total}', methods: ['POST'])]
    public function __invoke(float $total, EventDispatcherInterface $dispatcher): JsonResponse
    {
        $event = $dispatcher->dispatch(new OrderPlaced('P-1', $total));

        return new JsonResponse(['status' => $event->status, 'notes' => $event->notes]);
    }
}
