<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\ValidatorOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\PropertyInfo\Extractor\ReflectionExtractor;
use Symfony\Component\Serializer\Normalizer\ObjectNormalizer;
use Symfony\Component\Serializer\Serializer;
use Symfony\Component\Validator\Constraints as Assert;
use Symfony\Component\Validator\Validation;

final class SignupDto
{
    #[Assert\NotBlank]
    #[Assert\Email]
    public string $email = '';

    #[Assert\Range(min: 18, groups: ['Default', 'adult'])]
    public int $age = 0;

    #[Assert\Length(min: 3, groups: ['strict'])]
    public string $nick = '';
}

final class ValidatorOpsTest extends TestCase
{
    private function bridge(): ServiceBridge
    {
        $serializer = new Serializer([new ObjectNormalizer(propertyTypeExtractor: new ReflectionExtractor())]);
        $validator = Validation::createValidatorBuilder()->enableAttributeMapping()->getValidator();

        return new ServiceBridge(new ServiceLocator([]), ops: [new ValidatorOps($validator, $serializer)]);
    }

    /** @return list<array{path: string, message: string, code: ?string}> */
    private function validate(array $data, ?array $groups = null): array
    {
        $out = $this->bridge()->state('validate', [$data, SignupDto::class, $groups]);
        self::assertTrue($out['ok'], $out['error'] ?? '');

        return $out['value'];
    }

    public function testValidDataHasNoViolations(): void
    {
        self::assertSame([], $this->validate(['email' => 'a@b.cd', 'age' => 30, 'nick' => 'x']));
    }

    public function testConstraintViolationsWithPathsAndCodes(): void
    {
        $v = $this->validate(['email' => 'nope', 'age' => 12]);
        self::assertSame(['email', 'age'], array_column($v, 'path'));
        self::assertSame(Assert\Email::INVALID_FORMAT_ERROR, $v[0]['code']);
        self::assertStringContainsString('18', $v[1]['message']);
    }

    public function testGroups(): void
    {
        self::assertSame(['nick'], array_column($this->validate(['email' => 'nope', 'nick' => 'ab'], ['strict']), 'path'));
    }

    public function testWrongTypesBecomeViolations(): void
    {
        $v = $this->validate(['email' => 'a@b.cd', 'age' => 'old']);
        self::assertSame([['path' => 'age', 'message' => 'This value should be of type int.', 'code' => Assert\Type::INVALID_TYPE_ERROR]], $v);
    }

    public function testUnknownClassAndMissingComponents(): void
    {
        self::assertStringContainsString('no such class', $this->bridge()->state('validate', [[], 'App\Nope'])['error']);
        $bare = new ServiceBridge(new ServiceLocator([]), ops: [new ValidatorOps()]);
        self::assertStringContainsString('Install symfony/validator', $bare->state('validate', [[], SignupDto::class])['error']);
    }
}
