<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Service;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;

/**
 * Calls `#[rust_fn]` functions from any PHP code: `$rust->slugify('Hello')`.
 * Autowire it like any service.
 */
final class RustFunctions
{
    public function __construct(private readonly RustKernel $kernel, private readonly ServiceBridge $bridge)
    {
    }

    /** @var array<string, true>|null */
    private ?array $known = null;

    /** @param list<mixed> $args */
    public function call(string $name, array $args = []): mixed
    {
        return $this->kernel->callFunction($this->resolve($name), array_map($this->bridge->normalize(...), array_values($args)), $this->bridge);
    }

    /**
     * Rust functions keep their Rust (snake_case) names; PHP code may call them
     * in PHP style: `$rust->csvReport()` finds `csv_report`.
     */
    private function resolve(string $name): string
    {
        $this->known ??= array_fill_keys($this->names(), true);
        if (isset($this->known[$name])) {
            return $name;
        }
        $snake = strtolower((string) preg_replace('/(?<!^)[A-Z]/', '_$0', $name));

        return isset($this->known[$snake]) ? $snake : $name;
    }

    /** @param list<mixed> $args */
    public function __call(string $name, array $args): mixed
    {
        return $this->call($name, $args);
    }

    /** @return list<string> */
    public function names(): array
    {
        return array_column($this->kernel->functions(), 'name');
    }
}
