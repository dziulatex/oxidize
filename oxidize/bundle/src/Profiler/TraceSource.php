<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Profiler;

/**
 * Seam over the boundary trace of the Rust extension (`Oxidize\Kernel::traceStart()`).
 *
 * @phpstan-type TraceEvent array{id: int, parent: ?int, depth: int, kind: string, name: string,
 *     start_us: float, duration_us: float, arg_bytes: int, result_bytes: int, status: string,
 *     error: ?string, args: ?string, result: ?string, http_status: ?int}
 */
interface TraceSource
{
    /** Whether the loaded extension can record a trace. */
    public function isAvailable(): bool;

    /** Starts a fresh trace for this thread; `$contents` also keeps truncated argument/result previews. */
    public function start(bool $contents, int $maxContentBytes): void;

    /**
     * Events recorded since start() or the last drain (recording goes on).
     *
     * @return array{events: list<TraceEvent>, dropped: int}
     */
    public function drain(): array;

    /** Stops recording and discards what was not drained. */
    public function stop(): void;
}
