<?php

declare(strict_types=1);

namespace App\Command;

use App\Message\Interop\FailingTask;
use App\Message\Interop\InvoiceRequested;
use App\Message\Interop\OrderPlaced;
use Symfony\Component\Console\Attribute\Argument;
use Symfony\Component\Console\Attribute\AsCommand;
use Symfony\Component\Console\Attribute\Option;
use Symfony\Component\Console\Style\SymfonyStyle;
use Symfony\Component\Messenger\MessageBusInterface;
use Symfony\Component\Messenger\Stamp\DelayStamp;
use Symfony\Component\Messenger\Stamp\TransportMessageIdStamp;
use Symfony\Component\Messenger\Stamp\TransportNamesStamp;

/** Dispatches one interop message from PHP (weld-messenger E2E). */
#[AsCommand('app:interop:dispatch', 'Dispatch an interop message (order|invoice|failing)')]
final class InteropDispatchCommand
{
    public function __construct(private readonly MessageBusInterface $bus)
    {
    }

    public function __invoke(
        SymfonyStyle $io,
        #[Argument('order, invoice or failing')] string $type,
        #[Argument('Message id')] string $id,
        #[Option('Delay in milliseconds')] int $delay = 0,
        #[Option('Send to these transports instead of the routing')] ?string $transport = null,
    ): int {
        $message = match ($type) {
            'order' => new OrderPlaced($id, 4250, ['book', 'pen / ink', 'zażółć'], 'gift "wrap"'),
            'invoice' => new InvoiceRequested($id, 4250, 'EUR'),
            'failing' => new FailingTask($id),
            default => throw new \InvalidArgumentException(\sprintf('Unknown message type "%s".', $type)),
        };

        $stamps = [];
        if ($delay > 0) {
            $stamps[] = new DelayStamp($delay);
        }
        if (null !== $transport) {
            $stamps[] = new TransportNamesStamp(explode(',', $transport));
        }

        $envelope = $this->bus->dispatch($message, $stamps);
        $io->writeln(\sprintf('dispatched %s %s id=%s', $message::class, $id, $envelope->last(TransportMessageIdStamp::class)?->getId() ?? '-'));

        return 0;
    }
}
