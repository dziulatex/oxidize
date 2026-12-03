<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Kernel\RustKernel;

/** In-memory RustKernel: records calls, returns canned data. */
final class FakeKernel implements RustKernel
{
    /** @var list<array{string, array<string, mixed>, ?object}> */
    public array $calls = [];

    /**
     * @param list<array{name: string, path: string, methods: list<string>, is_granted: list<string>}> $routes
     * @param list<array{name: string, message: string}> $handlers
     */
    public function __construct(private array $routes = [], private array $handlers = [], private bool $loaded = true, private array $listeners = [], private array $services = [])
    {
    }

    public function isLoaded(): bool
    {
        return $this->loaded;
    }

    public function routes(): array
    {
        return $this->routes;
    }

    public function handle(string $route, array $request, ?object $services): array
    {
        $this->calls[] = [$route, $request, $services];

        return ['status' => 201, 'headers' => ['x-rust' => '1'], 'body' => 'ok:'.$route];
    }

    public function messageHandlers(): array
    {
        return $this->handlers;
    }

    public function handleMessage(string $name, array $message, ?object $services): mixed
    {
        $this->calls[] = [$name, $message, $services];

        return ['handled' => $name];
    }

    public function listeners(): array
    {
        return $this->listeners;
    }

    public function onRequest(string $name, array $request, ?object $services): ?array
    {
        $this->calls[] = [$name, $request, $services];

        return 'block' === $name ? ['status' => 503, 'headers' => [], 'body' => 'down'] : null;
    }

    public function onResponse(string $name, array $request, array $response, ?object $services): array
    {
        $this->calls[] = [$name, $request, $services];
        $response['headers']['x-rust'] = 'yes';
        unset($response['headers']['x-remove-me']);

        return $response;
    }

    public function onEvent(string $name, array $payload, ?object $services): ?array
    {
        $this->calls[] = [$name, $payload, $services];

        return match ($name) {
            'change' => ['status' => 'review', 'tags' => array_merge($payload['tags'] ?? [], ['rust']), 'missing' => 1],
            default => null,
        };
    }

    /** @var list<array<string, mixed>> */
    public array $commands = [];

    public function commands(): array
    {
        return $this->commands;
    }

    public function runCommand(string $name, array $input, ?object $services): array
    {
        $this->calls[] = [$name, $input, $services];

        return 'fail' === ($input['arguments']['month'] ?? null)
            ? ['code' => 1, 'output' => "partial\n", 'error' => 'no such month']
            : ['code' => 0, 'output' => 'ran '.json_encode($input)."\n", 'error' => null];
    }

    public function rustServices(): array
    {
        return $this->services;
    }

    public function callService(string $implements, string $method, array $args, ?object $services): mixed
    {
        $this->calls[] = [$implements.'::'.$method, $args, $services];

        return match ($method) {
            'money' => ['amount' => 12.5, 'currency' => 'EUR'],
            'nothing', 'maybe' => null,
            default => ['echo' => $args],
        };
    }

    public function functions(): array
    {
        return [['name' => 'slugify', 'twig' => 'filter'], ['name' => 'money', 'twig' => 'function'], ['name' => 'plain', 'twig' => ''], ['name' => 'csv_report', 'twig' => '']];
    }

    public function callFunction(string $name, array $args, ?object $services): mixed
    {
        $this->calls[] = [$name, $args, $services];

        return $name.'('.implode(',', array_map('json_encode', $args)).')';
    }
}
