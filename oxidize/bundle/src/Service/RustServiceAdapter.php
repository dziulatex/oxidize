<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Service;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\Serializer\Normalizer\DenormalizerInterface;

/**
 * Base class of the generated adapters: forwards interface calls to a Rust
 * `#[rust_service]`, normalizing arguments and denormalizing object results.
 */
abstract class RustServiceAdapter
{
    public function __construct(
        private readonly RustKernel $kernel,
        private readonly ServiceBridge $bridge,
        private readonly ?DenormalizerInterface $denormalizer = null,
    ) {
    }

    abstract protected static function rustInterface(): string;

    /**
     * @param list<mixed> $args
     * @param class-string|null $returnClass set when the interface method returns an object
     */
    protected function callRust(string $method, array $args, ?string $returnClass = null): mixed
    {
        $result = $this->kernel->callService(static::rustInterface(), $method, array_map($this->bridge->normalize(...), $args), $this->bridge);
        if (null === $returnClass || null === $result) {
            return $result;
        }
        if (null === $this->denormalizer) {
            throw new \LogicException(\sprintf('%s::%s() returns %s; install symfony/serializer so Oxidize can build it from the Rust result.', static::rustInterface(), $method, $returnClass));
        }

        return $this->denormalizer->denormalize($result, $returnClass);
    }
}
