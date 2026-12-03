<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Symfony\Component\Serializer\Exception\NotNormalizableValueException;
use Symfony\Component\Serializer\Exception\PartialDenormalizationException;
use Symfony\Component\Serializer\Normalizer\DenormalizerInterface;
use Symfony\Component\Validator\Constraints\Type;
use Symfony\Component\Validator\ConstraintViolationInterface;
use Symfony\Component\Validator\Validator\ValidatorInterface;

/**
 * `ctx.validate(&value, "App\\Dto\\X")`: denormalizes the data into the class with
 * the serializer, then validates the object against its constraints. Values of the
 * wrong type become violations (code Type::INVALID_TYPE_ERROR) instead of errors.
 */
final class ValidatorOps implements StateOps
{
    public function __construct(
        private readonly ?ValidatorInterface $validator = null,
        private readonly ?DenormalizerInterface $denormalizer = null,
    ) {
    }

    public function supports(string $op): bool
    {
        return 'validate' === $op;
    }

    /** @return list<array{path: string, message: string, code: ?string}> */
    public function run(string $op, array $args): array
    {
        if (null === $this->validator || null === $this->denormalizer) {
            throw new \LogicException('Install symfony/validator and symfony/serializer to validate from Rust.');
        }
        $class = (string) ($args[1] ?? '');
        if (!class_exists($class)) {
            throw new \InvalidArgumentException(\sprintf('Cannot validate against "%s": no such class.', $class));
        }
        $groups = $args[2] ?? null;
        try {
            $object = $this->denormalizer->denormalize($args[0] ?? [], $class, null, [
                DenormalizerInterface::COLLECT_DENORMALIZATION_ERRORS => true,
            ]);
        } catch (PartialDenormalizationException $e) {
            return array_map($this->typeError(...), $e->getErrors());
        } catch (NotNormalizableValueException $e) {
            return [$this->typeError($e)];
        }

        $violations = [];
        foreach ($this->validator->validate($object, null, \is_array($groups) && [] !== $groups ? $groups : null) as $v) {
            \assert($v instanceof ConstraintViolationInterface);
            $violations[] = ['path' => $v->getPropertyPath(), 'message' => (string) $v->getMessage(), 'code' => $v->getCode()];
        }

        return $violations;
    }

    /** @return array{path: string, message: string, code: ?string} */
    private function typeError(NotNormalizableValueException $e): array
    {
        $types = $e->getExpectedTypes() ?? [];

        return [
            'path' => (string) $e->getPath(),
            'message' => [] === $types ? $e->getMessage() : \sprintf('This value should be of type %s.', implode('|', $types)),
            'code' => Type::INVALID_TYPE_ERROR,
        ];
    }
}
