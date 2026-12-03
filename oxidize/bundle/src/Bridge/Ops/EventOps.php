<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Psr\EventDispatcher\EventDispatcherInterface;
use Symfony\Component\Serializer\Normalizer\DenormalizerInterface;

/**
 * `ctx.dispatch_event("App\\Event\\X", payload)`: the payload is denormalized into the
 * event class, dispatched (PHP and Rust listeners run) and the event is returned
 * (ServiceBridge normalizes it for Rust).
 */
final class EventOps implements StateOps
{
    public function __construct(
        private readonly ?EventDispatcherInterface $dispatcher = null,
        private readonly ?DenormalizerInterface $denormalizer = null,
    ) {
    }

    public function supports(string $op): bool
    {
        return 'event.dispatch' === $op;
    }

    public function run(string $op, array $args): object
    {
        $class = (string) ($args[0] ?? '');
        if (!class_exists($class)) {
            throw new \InvalidArgumentException(\sprintf('Cannot dispatch "%s": no such event class.', $class));
        }
        if (null === $this->dispatcher) {
            throw new \LogicException('No event dispatcher is available.');
        }
        $payload = $args[1] ?? [];
        $event = match (true) {
            [] === $payload || null === $payload => new $class(),
            null !== $this->denormalizer => $this->denormalizer->denormalize($payload, $class),
            default => throw new \LogicException('Install symfony/serializer to dispatch events with a payload from Rust.'),
        };

        return $this->dispatcher->dispatch($event);
    }
}
