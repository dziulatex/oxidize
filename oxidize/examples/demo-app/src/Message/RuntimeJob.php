<?php

declare(strict_types=1);

namespace App\Message;

/** Handled by the Rust `runtime_job` handler in a `messenger:consume` worker (tests/messenger_e2e.sh). */
final class RuntimeJob
{
    /** @param 'ok'|'fail-twice'|'fail'|'panic' $mode */
    public function __construct(
        public readonly int $id,
        public readonly string $mode,
        public readonly string $payload,
    ) {
    }
}
