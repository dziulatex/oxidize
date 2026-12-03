<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Symfony\Component\Serializer\Normalizer\AbstractNormalizer;
use Symfony\Component\Serializer\SerializerInterface;
use Symfony\Component\Serializer\Normalizer\DenormalizerInterface;
use Symfony\Component\Serializer\Normalizer\NormalizerInterface;

/**
 * Symfony's serializer from Rust, so serialized output follows the PHP class
 * metadata (#[Groups], #[SerializedName], #[Ignore], name converters, encoders):
 *
 * - `serializer.serialize` [data, format, class|null, groups|null]: with a class, the
 *   data is first denormalized into it, then the object is serialized;
 * - `serializer.deserialize` [string, class, format, groups|null]: the object is
 *   normalized back (same groups) for Rust.
 */
final class SerializerOps implements StateOps
{
    public function __construct(private readonly ?SerializerInterface $serializer = null)
    {
    }

    public function supports(string $op): bool
    {
        return 'serializer.serialize' === $op || 'serializer.deserialize' === $op;
    }

    public function run(string $op, array $args): mixed
    {
        $serializer = $this->serializer;
        if (!$serializer instanceof NormalizerInterface || !$serializer instanceof DenormalizerInterface) {
            throw new \LogicException('Install symfony/serializer to serialize from Rust.');
        }
        if ('serializer.serialize' === $op) {
            [$data, $format, $class, $groups] = $args + [null, 'json', null, null];
            $context = self::context($groups);
            if (null !== $class && '' !== $class) {
                $data = $serializer->denormalize($data, self::assertClass($class), null, $context);
            }

            return $serializer->serialize($data, (string) $format, $context);
        }
        [$string, $class, $format, $groups] = $args + [null, null, 'json', null];
        $context = self::context($groups);
        $object = $serializer->deserialize((string) $string, self::assertClass($class), (string) $format, $context);

        return $serializer->normalize($object, null, $context);
    }

    /** @return array<string, mixed> */
    private static function context(mixed $groups): array
    {
        return \is_array($groups) && [] !== $groups ? [AbstractNormalizer::GROUPS => array_values($groups)] : [];
    }

    private static function assertClass(mixed $class): string
    {
        if (!\is_string($class) || !class_exists($class)) {
            throw new \InvalidArgumentException(\sprintf('Cannot (de)serialize as "%s": no such class.', \is_string($class) ? $class : get_debug_type($class)));
        }

        return $class;
    }
}
