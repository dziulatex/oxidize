<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Psr\Log\LoggerInterface;
use Symfony\Component\PropertyAccess\PropertyAccess;
use Symfony\Component\PropertyAccess\PropertyAccessorInterface;

/**
 * One instance per Rust `#[listener]` of a PHP event class (ListenersPass). The event
 * is normalized for Rust; the changes Rust returns (property path => value) are
 * written back with the property accessor. Best effort: a change that cannot be
 * written (no such property, read-only, wrong type) is skipped and logged.
 */
final class RustEventListener
{
    private readonly PropertyAccessorInterface $accessor;

    public function __construct(
        private readonly string $name,
        private readonly RustKernel $kernel,
        private readonly ServiceBridge $bridge,
        ?PropertyAccessorInterface $accessor = null,
        private readonly ?LoggerInterface $logger = null,
    ) {
        $this->accessor = $accessor ?? PropertyAccess::createPropertyAccessor();
    }

    /** @return list<string> the changes that could not be applied */
    public function onEvent(object $event): array
    {
        $payload = $this->bridge->normalize($event);
        $changes = $this->kernel->onEvent($this->name, \is_array($payload) ? $payload : [], $this->bridge);
        $skipped = [];
        foreach ($changes ?? [] as $path => $value) {
            try {
                $this->accessor->setValue($event, (string) $path, $value);
            } catch (\Throwable $e) {
                $skipped[] = (string) $path;
                $this->logger?->warning('Rust listener "{name}" could not change "{path}" on {event}: {error}', [
                    'name' => $this->name, 'path' => $path, 'event' => $event::class, 'error' => $e->getMessage(),
                ]);
            }
        }

        return $skipped;
    }
}
