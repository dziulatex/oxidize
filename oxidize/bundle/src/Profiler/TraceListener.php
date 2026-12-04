<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Profiler;

use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Profiler\Profiler;

/**
 * Turns the extension's boundary trace on for main requests the profiler
 * collects, and off when the request terminates (after the profiler saved
 * the profile). Registered only when the `profiler` service exists, so
 * production records nothing.
 */
final class TraceListener
{
    /** Before Symfony's own and the usual Rust `kernel.request` listeners. */
    public const PRIORITY = 3000;
    /** After ProfilerListener::onKernelTerminate (-1024), which drains the trace. */
    public const TERMINATE_PRIORITY = -2048;

    private bool $started = false;

    public function __construct(
        private readonly TraceSource $source,
        private readonly ?Profiler $profiler,
        private readonly bool $contents = false,
        private readonly int $maxContentBytes = 512,
    ) {
    }

    public function onRequest(RequestEvent $event): void
    {
        if (!$event->isMainRequest() || null === $this->profiler || !$this->profiler->isEnabled() || !$this->source->isAvailable()) {
            return;
        }
        $this->source->start($this->contents, $this->maxContentBytes);
        $this->started = true;
    }

    public function onTerminate(): void
    {
        if ($this->started) {
            $this->started = false;
            $this->source->stop();
        }
    }

    public function isStarted(): bool
    {
        return $this->started;
    }
}
