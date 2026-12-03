<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Service\AdapterGenerator;
use Oxidize\Bundle\Tests\Fixtures\ByRefInterface;
use Oxidize\Bundle\Tests\Fixtures\Mode;
use Oxidize\Bundle\Tests\Fixtures\Money;
use Oxidize\Bundle\Tests\Fixtures\PricingInterface;
use Oxidize\Bundle\Tests\Fixtures\StaticInterface;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\Serializer\Normalizer\ObjectNormalizer;
use Symfony\Component\Serializer\Serializer;

require_once __DIR__.'/Fixtures/Interfaces.php';

final class AdapterGeneratorTest extends TestCase
{
    private const METHODS = ['total', 'money', 'nothing', 'maybe'];

    /** @return array{0: PricingInterface, 1: FakeKernel} */
    private function adapter(): array
    {
        $gen = (new AdapterGenerator())->generate(PricingInterface::class, 'Pricing', self::METHODS);
        if (!class_exists($gen['class'], false)) {
            eval(substr($gen['code'], 5)); // strip "<?php"
        }
        $kernel = new FakeKernel();
        $serializer = new Serializer([new ObjectNormalizer()]);
        $adapter = new $gen['class']($kernel, new ServiceBridge(new ServiceLocator([])), $serializer);
        self::assertInstanceOf(PricingInterface::class, $adapter);

        return [$adapter, $kernel];
    }

    public function testGeneratedSignaturesMatchTheInterface(): void
    {
        $code = (new AdapterGenerator())->generate(PricingInterface::class, 'Pricing', self::METHODS)['code'];
        self::assertStringContainsString('public function total(array $lines, float $vat = \Oxidize\Bundle\Tests\Fixtures\PricingInterface::DEFAULT_VAT, ?string $coupon = NULL): array', $code);
        self::assertStringContainsString('public function money(int|float $amount, \Oxidize\Bundle\Tests\Fixtures\Mode $mode = \Oxidize\Bundle\Tests\Fixtures\Mode::Fast): \Oxidize\Bundle\Tests\Fixtures\Money', $code);
        self::assertStringContainsString('public function nothing(string ...$tags): void', $code);
        self::assertStringContainsString('public function maybe(): ?\Oxidize\Bundle\Tests\Fixtures\Money', $code);
    }

    public function testClassNameIsStablePerInterface(): void
    {
        $g = new AdapterGenerator();
        self::assertSame($g->generate(PricingInterface::class, 'A', self::METHODS)['class'], $g->generate(PricingInterface::class, 'B', self::METHODS)['class']);
    }

    public function testCallsForwardNormalizedArgumentsWithDefaults(): void
    {
        [$adapter, $kernel] = $this->adapter();
        self::assertSame(['echo' => [[['price' => 1.0]], 0.23, null]], $adapter->total([['price' => 1.0]]));
        self::assertSame(PricingInterface::class.'::total', $kernel->calls[0][0]);
    }

    public function testEnumArgumentsAreNormalizedAndObjectResultsDenormalized(): void
    {
        [$adapter, $kernel] = $this->adapter();
        $money = $adapter->money(5, Mode::Fast);
        self::assertInstanceOf(Money::class, $money);
        self::assertSame([12.5, 'EUR'], [$money->amount, $money->currency]);
        self::assertSame([5, 'fast'], $kernel->calls[0][1]);
    }

    public function testVoidAndVariadicAndNullableObject(): void
    {
        [$adapter, $kernel] = $this->adapter();
        $adapter->nothing('a', 'b');
        self::assertSame(['a', 'b'], $kernel->calls[0][1]);
        self::assertTrue((bool) (new \ReflectionMethod($adapter, 'maybe'))->getReturnType()?->allowsNull());
        self::assertNull($adapter->maybe(), 'null result is not denormalized');
    }

    public function testMissingRustMethodsAreListed(): void
    {
        $this->expectException(\InvalidArgumentException::class);
        $this->expectExceptionMessage('Rust service Pricing does not implement money(), maybe() of interface '.PricingInterface::class.' (Rust methods: total, nothing).');
        (new AdapterGenerator())->generate(PricingInterface::class, 'Pricing', ['total', 'nothing']);
    }

    public function testStaticMethodsAreRejected(): void
    {
        $this->expectExceptionMessage('create() is static');
        (new AdapterGenerator())->generate(StaticInterface::class, 'S', ['create']);
    }

    public function testByReferenceParametersAreRejected(): void
    {
        $this->expectExceptionMessage('by-reference parameter $out');
        (new AdapterGenerator())->generate(ByRefInterface::class, 'B', ['fill']);
    }

    public function testNonInterfaceIsRejected(): void
    {
        $this->expectExceptionMessage('which is not an interface');
        (new AdapterGenerator())->generate(Money::class, 'M', []);
    }
}
