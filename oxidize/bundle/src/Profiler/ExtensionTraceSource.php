<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Profiler;

/**
 * The trace of the loaded extension; unavailable (records nothing) when the
 * extension is missing or older than the trace API.
 */
final class ExtensionTraceSource implements TraceSource
{
    public function isAvailable(): bool
    {
        return class_exists(\Oxidize\Kernel::class, false) && method_exists(\Oxidize\Kernel::class, 'traceStart');
    }

    public function start(bool $contents, int $maxContentBytes): void
    {
        if ($this->isAvailable()) {
            \Oxidize\Kernel::traceStart($contents, $maxContentBytes);
        }
    }

    public function drain(): array
    {
        if (!$this->isAvailable()) {
            return ['events' => [], 'dropped' => 0];
        }
        $trace = \Oxidize\Kernel::traceDrain();

        return ['events' => array_values((array) ($trace['events'] ?? [])), 'dropped' => (int) ($trace['dropped'] ?? 0)];
    }

    public function stop(): void
    {
        if ($this->isAvailable()) {
            \Oxidize\Kernel::traceStop();
        }
    }
}
