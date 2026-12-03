<?php

declare(strict_types=1);

namespace App\MessageHandler\Interop;

use App\Message\Interop\InvoiceRequested;
use Symfony\Component\Messenger\Attribute\AsMessageHandler;

#[AsMessageHandler]
final class InvoiceRequestedHandler
{
    public function __construct(private readonly InteropLog $log)
    {
    }

    public function __invoke(InvoiceRequested $message): string
    {
        $this->log->record('InvoiceRequested', [
            'orderId' => $message->orderId,
            'totalCents' => $message->totalCents,
            'currency' => $message->currency,
        ]);

        return 'invoice-'.$message->orderId;
    }
}
