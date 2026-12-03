<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Kernel;

/**
 * Seam over the native `Oxidize\Kernel` class of the Rust extension.
 */
interface RustKernel
{
    public function isLoaded(): bool;

    /** @return list<array{name: string, path: string, methods: list<string>, is_granted: list<string>, fast?: bool}> */
    public function routes(): array;

    /**
     * @param array<string, mixed> $request
     * @return array{status: int, headers: array<string, string>, body: string}
     */
    public function handle(string $route, array $request, ?object $services): array;

    /** @return list<array{name: string, message: string}> */
    public function messageHandlers(): array;

    /** @param array<string, mixed> $message */
    public function handleMessage(string $name, array $message, ?object $services): mixed;

    /** @return list<array{name: string, event: string, priority: int}> */
    public function listeners(): array;

    /**
     * @param array<string, mixed> $request
     * @return array{status: int, headers: array<string, string>, body: string}|null
     */
    public function onRequest(string $name, array $request, ?object $services): ?array;

    /**
     * @param array<string, mixed> $request
     * @param array{status: int, headers: array<string, string>, body: string} $response
     * @return array{status: int, headers: array<string, string>, body: string}
     */
    public function onResponse(string $name, array $request, array $response, ?object $services): array;

    /**
     * Runs a Rust listener of a PHP event class.
     *
     * @param array<string, mixed> $payload the normalized event
     * @return array<string, mixed>|null property path => new value
     */
    public function onEvent(string $name, array $payload, ?object $services): ?array;

    /**
     * @return list<array{name: string, description: string,
     *     arguments: list<array{name: string, mode: string, description: string, default: ?string}>,
     *     options: list<array{name: string, shortcut: ?string, mode: string, description: string, default: ?string}>}>
     */
    public function commands(): array;

    /**
     * @param array{arguments: array<string, mixed>, options: array<string, mixed>} $input
     * @return array{code: int, output: string, error: ?string}
     */
    public function runCommand(string $name, array $input, ?object $services): array;

    /** @return list<array{implements: string, rust_type: string, methods: list<string>}> */
    public function rustServices(): array;

    /** @param list<mixed> $args */
    public function callService(string $implements, string $method, array $args, ?object $services): mixed;

    /** @return list<array{name: string, twig: string}> */
    public function functions(): array;

    /** @param list<mixed> $args */
    public function callFunction(string $name, array $args, ?object $services): mixed;
}
