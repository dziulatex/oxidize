<?php

declare(strict_types=1);

namespace App\MessageHandler\Interop;

use App\Message\Interop\FailingTask;
use Symfony\Component\Messenger\Attribute\AsMessageHandler;

/** Records every attempt (one row each), then fails. */
#[AsMessageHandler]
final class FailingTaskHandler
{
    public function __construct(private readonly InteropLog $log)
    {
    }

    public function __invoke(FailingTask $message): void
    {
        $this->log->record('FailingTask', ['id' => $message->id]);

        throw new \RuntimeException(\sprintf('php handler failed for task "%s"', $message->id));
    }
}
