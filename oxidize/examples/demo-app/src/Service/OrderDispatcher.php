<?php

declare(strict_types=1);

namespace App\Service;

use App\Message\OrderPlaced;
use Oxidize\Bundle\Attribute\AsRustService;
use Symfony\Component\Messenger\MessageBusInterface;

/** Lets Rust dispatch a Messenger message: the bridge passes arrays, not objects (benchmark S3). */
#[AsRustService]
final class OrderDispatcher
{
    public function __construct(private readonly MessageBusInterface $bus)
    {
    }

    /** @param array{customer: string, item: string, amount: int} $data */
    public function dispatch(array $data): array
    {
        $this->bus->dispatch(new OrderPlaced((string) $data['customer'], (string) $data['item'], (int) $data['amount']));

        return ['dispatched' => true];
    }
}
