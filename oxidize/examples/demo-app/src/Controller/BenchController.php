<?php

declare(strict_types=1);

namespace App\Controller;

use App\Message\OrderPlaced;
use App\Service\OrderService;
use App\Service\QueueClient;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Messenger\MessageBusInterface;
use Symfony\Component\Routing\Attribute\Route;

/** PHP twins of the Rust routes in `rust/src/bench.rs` (oxidize/bench/realistic.sh). */
final class BenchController
{
    /** S1: push a message to a Redis list. */
    #[Route('/php/queue/{name}', name: 'php_queue', methods: ['POST'])]
    public function queue(string $name, QueueClient $queue): JsonResponse
    {
        $length = $queue->push(json_encode(['event' => 'signup', 'name' => $name], \JSON_THROW_ON_ERROR));

        return new JsonResponse(['queued' => $length]);
    }

    /** S2: Doctrine insert + last 10 orders. */
    #[Route('/php/orders/{customer}/{item}/{amount}', name: 'php_orders', methods: ['POST'], requirements: ['amount' => '\d+'])]
    public function orders(string $customer, string $item, int $amount, OrderService $orders): JsonResponse
    {
        return new JsonResponse($orders->placeAndList($customer, $item, $amount));
    }

    /** S3: dispatch a Messenger message (Redis transport). */
    #[Route('/php/dispatch/{customer}/{item}/{amount}', name: 'php_dispatch', methods: ['POST'], requirements: ['amount' => '\d+'])]
    public function dispatch(string $customer, string $item, int $amount, MessageBusInterface $bus): JsonResponse
    {
        $bus->dispatch(new OrderPlaced($customer, $item, $amount));

        return new JsonResponse(['dispatched' => true]);
    }
}
