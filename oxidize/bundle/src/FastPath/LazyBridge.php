<?php

declare(strict_types=1);

namespace Oxidize\Bundle\FastPath;

/**
 * The bridge Rust calls on the fast path: same contract as ServiceBridge, but
 * Symfony boots only on the first call.
 */
final class LazyBridge
{
    public function __construct(private readonly FastContext $context)
    {
    }

    public function has(string $id): bool
    {
        return $this->context->serviceBridge()->has($id);
    }

    /** @param list<mixed> $args */
    public function call(string $id, string $method, array $args): array
    {
        return $this->context->serviceBridge()->call($id, $method, $args);
    }

    /** @param list<mixed> $args */
    public function state(string $op, array $args): array
    {
        // The user comes from Symfony's firewall: run it once, on demand.
        if (\in_array($op, ['user', 'is_granted'], true) && !$this->context->firewallRan()) {
            $this->context->authorize();
        }

        return $this->context->serviceBridge()->state($op, $args);
    }
}
