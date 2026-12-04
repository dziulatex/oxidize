<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DataCollector;

use Oxidize\Bundle\Profiler\TraceSource;
use Symfony\Bundle\FrameworkBundle\DataCollector\AbstractDataCollector;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\DataCollector\LateDataCollectorInterface;

/**
 * Web profiler panel "Rust": every PHP <-> Rust crossing of the request, in
 * order, with nesting, timing, sizes and errors (from the extension's trace,
 * read at the end of the request so terminate listeners are included).
 */
final class OxidizeDataCollector extends AbstractDataCollector implements LateDataCollectorInterface
{
    public const NAME = 'oxidize';

    /** Kinds of events PHP makes into Rust (everything else is Rust -> PHP or the shared store). */
    private const RUST_TO_PHP = ['php.service', 'php.state'];

    public function __construct(private readonly TraceSource $source, private readonly ?RequestStack $requests = null)
    {
    }

    public function collect(Request $request, Response $response, ?\Throwable $exception = null): void
    {
        // Sub-requests (the error page of an exception, fragments) get profiles
        // of their own, saved before the main one: the whole trace goes to the
        // main request's profile.
        $main = $this->requests?->getMainRequest();
        $this->data['sub_request'] = null !== $main && $main !== $request;
        $handler = $request->attributes->get('_oxidize_handler');
        $this->data['route'] = null === $handler ? null : [
            'symfony_route' => (string) $request->attributes->get('_route', ''),
            'handler' => (string) $handler,
            'is_granted' => array_values(array_map('strval', (array) $request->attributes->get('_oxidize_is_granted', []))),
            'fast' => true === $request->attributes->get('_oxidize_fast'),
        ];
        $this->data['available'] = $this->source->isAvailable();
    }

    public function lateCollect(): void
    {
        $trace = ($this->data['sub_request'] ?? false) ? ['events' => [], 'dropped' => 0] : $this->source->drain();
        $this->data['dropped'] = $trace['dropped'];
        $this->data['events'] = self::withSelfTime($trace['events']);
        $this->data['summary'] = self::summarize($this->data['events']);
    }

    /**
     * Adds `self_us`: the event's duration minus that of its direct children.
     *
     * @param list<array<string, mixed>> $events
     * @return list<array<string, mixed>>
     */
    public static function withSelfTime(array $events): array
    {
        $children = [];
        foreach ($events as $e) {
            if (null !== ($e['parent'] ?? null)) {
                $children[$e['parent']] = ($children[$e['parent']] ?? 0.0) + (float) $e['duration_us'];
            }
        }
        foreach ($events as $i => $e) {
            $events[$i]['self_us'] = max(0.0, (float) $e['duration_us'] - ($children[$e['id']] ?? 0.0));
        }

        return $events;
    }

    /**
     * @param list<array<string, mixed>> $events
     * @return array{php_to_rust: int, rust_to_php: int, has_checks: int, shared: int, rust_us: float, php_us: float,
     *     errors: int, panics: int, fatals: int, arg_bytes: int, result_bytes: int, max_depth: int}
     */
    public static function summarize(array $events): array
    {
        $s = ['php_to_rust' => 0, 'rust_to_php' => 0, 'has_checks' => 0, 'shared' => 0, 'rust_us' => 0.0, 'php_us' => 0.0,
            'errors' => 0, 'panics' => 0, 'fatals' => 0, 'arg_bytes' => 0, 'result_bytes' => 0, 'max_depth' => 0];
        foreach ($events as $e) {
            $kind = (string) $e['kind'];
            $self = (float) ($e['self_us'] ?? $e['duration_us']);
            if ('php.has' === $kind) {
                ++$s['has_checks'];
                $s['php_us'] += $self;
            } elseif (\in_array($kind, self::RUST_TO_PHP, true)) {
                ++$s['rust_to_php'];
                $s['php_us'] += $self;
            } elseif ('shared' === $kind) {
                ++$s['shared'];
                $s['rust_us'] += $self;
            } else {
                ++$s['php_to_rust'];
                $s['rust_us'] += $self;
            }
            match ($e['status']) {
                'error' => ++$s['errors'],
                'panic' => ++$s['panics'],
                'fatal', 'exit' => ++$s['fatals'],
                default => null,
            };
            $s['arg_bytes'] += (int) $e['arg_bytes'];
            $s['result_bytes'] += (int) $e['result_bytes'];
            $s['max_depth'] = max($s['max_depth'], (int) $e['depth']);
        }

        return $s;
    }

    public static function getTemplate(): ?string
    {
        return '@Oxidize/Collector/oxidize.html.twig';
    }

    public function getName(): string
    {
        return self::NAME;
    }

    public function isSubRequest(): bool
    {
        return (bool) ($this->data['sub_request'] ?? false);
    }

    public function isAvailable(): bool
    {
        return (bool) ($this->data['available'] ?? false);
    }

    /** @return array{symfony_route: string, handler: string, is_granted: list<string>, fast: bool}|null */
    public function getRoute(): ?array
    {
        return $this->data['route'] ?? null;
    }

    /** @return list<array<string, mixed>> */
    public function getEvents(): array
    {
        return $this->data['events'] ?? [];
    }

    /** @return array<string, int|float> */
    public function getSummary(): array
    {
        return $this->data['summary'] ?? self::summarize([]);
    }

    public function getDropped(): int
    {
        return (int) ($this->data['dropped'] ?? 0);
    }

    public function getCallCount(): int
    {
        $s = $this->getSummary();

        return (int) $s['php_to_rust'] + (int) $s['rust_to_php'];
    }

    public function hasProblems(): bool
    {
        $s = $this->getSummary();

        return $s['errors'] + $s['panics'] + $s['fatals'] > 0;
    }

    /** Whether any event kept an argument/result preview (oxidize.profiler.contents). */
    public function hasContents(): bool
    {
        foreach ($this->getEvents() as $e) {
            if (null !== ($e['args'] ?? null) || null !== ($e['result'] ?? null)) {
                return true;
            }
        }

        return false;
    }
}
