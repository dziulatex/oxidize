<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Profiler\TraceSource;

/** In-memory TraceSource: records start/stop, hands out canned events once. */
final class FakeTraceSource implements TraceSource
{
    /** @var list<array{bool, int}> */
    public array $starts = [];
    public int $stops = 0;

    /** @param list<array<string, mixed>> $events */
    public function __construct(public array $events = [], public int $dropped = 0, private readonly bool $available = true)
    {
    }

    public function isAvailable(): bool
    {
        return $this->available;
    }

    public function start(bool $contents, int $maxContentBytes): void
    {
        $this->starts[] = [$contents, $maxContentBytes];
    }

    public function drain(): array
    {
        $out = ['events' => $this->events, 'dropped' => $this->dropped];
        $this->events = [];
        $this->dropped = 0;

        return $out;
    }

    public function stop(): void
    {
        ++$this->stops;
    }

    /**
     * A trace event as the extension returns it.
     *
     * @return array<string, mixed>
     */
    public static function event(int $id, ?int $parent, int $depth, string $kind, string $name, float $start, float $duration, string $status = 'ok', ?string $error = null, int $args = 10, int $result = 20, ?int $http = null): array
    {
        return ['id' => $id, 'parent' => $parent, 'depth' => $depth, 'kind' => $kind, 'name' => $name,
            'start_us' => $start, 'duration_us' => $duration, 'arg_bytes' => $args, 'result_bytes' => $result,
            'status' => $status, 'error' => $error, 'args' => null, 'result' => null, 'http_status' => $http];
    }

    /**
     * PHP -> route -> (state user, has, PHP service -> Rust function -> PHP service).
     *
     * @return list<array<string, mixed>>
     */
    public static function nested(): array
    {
        return [
            self::event(0, null, 0, 'route', 'rust_greet', 0.0, 1000.0, http: 200),
            self::event(1, 0, 1, 'php.state', 'user', 10.0, 100.0),
            self::event(2, 0, 1, 'php.has', 'greeter', 120.0, 5.0),
            self::event(3, 0, 1, 'php.service', 'greeter::greet', 130.0, 600.0),
            self::event(4, 3, 2, 'function', 'slugify', 200.0, 300.0),
            self::event(5, 4, 3, 'php.service', 'clock::now', 250.0, 50.0, 'error', 'clock: down'),
        ];
    }
}
