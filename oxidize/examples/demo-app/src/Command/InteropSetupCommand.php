<?php

declare(strict_types=1);

namespace App\Command;

use App\MessageHandler\Interop\InteropLog;
use Symfony\Component\Console\Attribute\AsCommand;

/** Creates the `interop_log` table (weld-messenger E2E). */
#[AsCommand('app:interop:setup', 'Create the interop_log table')]
final class InteropSetupCommand
{
    public function __construct(private readonly InteropLog $log)
    {
    }

    public function __invoke(): int
    {
        $this->log->setup();

        return 0;
    }
}
