<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Kernel;

/**
 * Calls the native extension. Fails with an actionable message when it is not loaded.
 */
final class ExtensionKernel implements RustKernel
{
    public function isLoaded(): bool
    {
        return class_exists(\Oxidize\Kernel::class, false);
    }

    public function routes(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::routes();
    }

    public function handle(string $route, array $request, ?object $services): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::handle($route, $request, $services);
    }

    public function messageHandlers(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::messageHandlers();
    }

    public function handleMessage(string $name, array $message, ?object $services): mixed
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::handleMessage($name, $message, $services);
    }

    public function listeners(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::listeners();
    }

    public function onRequest(string $name, array $request, ?object $services): ?array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::onRequest($name, $request, $services);
    }

    public function onResponse(string $name, array $request, array $response, ?object $services): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::onResponse($name, $request, $response, $services);
    }

    public function onEvent(string $name, array $payload, ?object $services): ?array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::onEvent($name, $payload, $services);
    }

    public function commands(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::commands();
    }

    public function runCommand(string $name, array $input, ?object $services): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::runCommand($name, $input, $services);
    }

    public function rustServices(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::rustServices();
    }

    public function callService(string $implements, string $method, array $args, ?object $services): mixed
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::callService($implements, $method, $args, $services);
    }

    public function functions(): array
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::functions();
    }

    public function callFunction(string $name, array $args, ?object $services): mixed
    {
        $this->assertLoaded();

        return \Oxidize\Kernel::callFunction($name, $args, $services);
    }

    private function assertLoaded(): void
    {
        if (!$this->isLoaded()) {
            throw new \LogicException('The Oxidize Rust extension is not loaded. Build your extension crate and add "extension=/path/to/lib<name>.so" to php.ini (CLI and FPM).');
        }
    }
}
