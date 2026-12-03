<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Resource;

use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\Config\Resource\SelfCheckingResourceInterface;

/**
 * Fingerprint of everything the extension registers (routes, Messenger
 * handlers, listeners, Rust services, functions). Attached to the route
 * collection and the container, so in debug mode Symfony rebuilds its cache by
 * itself when the Rust code changes: new routes appear without cache:clear.
 */
final class RustRegistryResource implements SelfCheckingResourceInterface
{
    private readonly string $fingerprint;

    public function __construct(?RustKernel $kernel = null)
    {
        $this->fingerprint = self::fingerprint($kernel ?? new ExtensionKernel());
    }

    public static function fingerprint(RustKernel $kernel): string
    {
        if (!$kernel->isLoaded()) {
            return 'not-loaded';
        }

        return hash('xxh128', serialize([
            $kernel->routes(), $kernel->messageHandlers(), $kernel->listeners(), $kernel->rustServices(), $kernel->functions(),
        ]));
    }

    public function isFresh(int $timestamp): bool
    {
        return self::fingerprint(new ExtensionKernel()) === $this->fingerprint;
    }

    public function __toString(): string
    {
        return 'oxidize.registry.'.$this->fingerprint;
    }

    public function getFingerprint(): string
    {
        return $this->fingerprint;
    }
}
