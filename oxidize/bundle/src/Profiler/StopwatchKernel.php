<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Profiler;

use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\Stopwatch\Stopwatch;

/**
 * Decorates RustKernel in debug mode (with the profiler): each call into
 * Rust becomes a Stopwatch event of category "oxidize", so it shows in the
 * profiler's Performance timeline. Calls back into PHP are timed by
 * ServiceBridge (ServiceBridge::setStopwatch()) and nest inside.
 */
final class StopwatchKernel implements RustKernel
{
    public const CATEGORY = 'oxidize';

    public function __construct(private readonly RustKernel $inner, private readonly Stopwatch $stopwatch)
    {
    }

    /**
     * @template T
     * @param \Closure(): T $call
     * @return T
     */
    private function timed(string $name, \Closure $call): mixed
    {
        $event = 'rust: '.$name;
        $this->stopwatch->start($event, self::CATEGORY);
        try {
            return $call();
        } finally {
            if ($this->stopwatch->isStarted($event)) {
                $this->stopwatch->stop($event);
            }
        }
    }

    public function isLoaded(): bool
    {
        return $this->inner->isLoaded();
    }

    public function routes(): array
    {
        return $this->inner->routes();
    }

    public function handle(string $route, array $request, ?object $services): array
    {
        return $this->timed('route '.$route, fn () => $this->inner->handle($route, $request, $services));
    }

    public function messageHandlers(): array
    {
        return $this->inner->messageHandlers();
    }

    public function handleMessage(string $name, array $message, ?object $services): mixed
    {
        return $this->timed('message '.$name, fn () => $this->inner->handleMessage($name, $message, $services));
    }

    public function listeners(): array
    {
        return $this->inner->listeners();
    }

    public function onRequest(string $name, array $request, ?object $services): ?array
    {
        return $this->timed('listener '.$name, fn () => $this->inner->onRequest($name, $request, $services));
    }

    public function onResponse(string $name, array $request, array $response, ?object $services): array
    {
        return $this->timed('listener '.$name, fn () => $this->inner->onResponse($name, $request, $response, $services));
    }

    public function onEvent(string $name, array $payload, ?object $services): ?array
    {
        return $this->timed('listener '.$name, fn () => $this->inner->onEvent($name, $payload, $services));
    }

    public function commands(): array
    {
        return $this->inner->commands();
    }

    public function runCommand(string $name, array $input, ?object $services): array
    {
        return $this->timed('command '.$name, fn () => $this->inner->runCommand($name, $input, $services));
    }

    public function rustServices(): array
    {
        return $this->inner->rustServices();
    }

    public function callService(string $implements, string $method, array $args, ?object $services): mixed
    {
        return $this->timed('service '.$implements.'::'.$method, fn () => $this->inner->callService($implements, $method, $args, $services));
    }

    public function functions(): array
    {
        return $this->inner->functions();
    }

    public function callFunction(string $name, array $args, ?object $services): mixed
    {
        return $this->timed('function '.$name, fn () => $this->inner->callFunction($name, $args, $services));
    }
}
