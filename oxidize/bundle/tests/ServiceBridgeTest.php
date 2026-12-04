<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;

enum Color: string
{
    case Red = 'red';
}

final class ServiceBridgeTest extends TestCase
{
    private function bridge(): ServiceBridge
    {
        $svc = new class {
            public function add(int $a, int $b): int
            {
                return $a + $b;
            }

            public function fail(): never
            {
                throw new \DomainException('nope');
            }

            /** @return array<string, mixed> */
            public function rich(): array
            {
                return ['color' => Color::Red, 'at' => new \DateTimeImmutable('2026-12-02T10:00:00+00:00'),
                    'obj' => new class { public int $x = 1; private int $hidden = 2; }];
            }

            private function secret(): void
            {
            }
        };

        return new ServiceBridge(new ServiceLocator(['svc' => static fn () => $svc]));
    }

    public function testHas(): void
    {
        self::assertTrue($this->bridge()->has('svc'));
        self::assertFalse($this->bridge()->has('other'));
    }

    public function testCallReturnsValueEnvelope(): void
    {
        self::assertSame(['ok' => true, 'value' => 5], $this->bridge()->call('svc', 'add', [2, 3]));
    }

    public function testExceptionsBecomeErrorEnvelope(): void
    {
        self::assertSame(['ok' => false, 'error' => 'DomainException: nope'], $this->bridge()->call('svc', 'fail', []));
    }

    public function testMissingOrPrivateMethodIsAnError(): void
    {
        self::assertFalse($this->bridge()->call('svc', 'missing', [])['ok']);
        self::assertFalse($this->bridge()->call('svc', 'secret', [])['ok']);
    }

    // Security review LOW 13: any public method, magic ones included, was
    // callable from Rust (`__call` dispatched any name, `__invoke`, statics).
    public function testMagicStaticAndCallDispatchedMethodsAreRefused(): void
    {
        $svc = new class {
            public function __call(string $name, array $args): string
            {
                return 'dispatched '.$name;
            }

            public function __invoke(): string
            {
                return 'invoked';
            }

            public static function make(): string
            {
                return 'static';
            }

            public function real(): string
            {
                return 'real';
            }
        };
        $bridge = new ServiceBridge(new ServiceLocator(['svc' => static fn () => $svc]));
        foreach (['anything', '__call', '__invoke', '__destruct', 'make', ''] as $method) {
            self::assertFalse($bridge->call('svc', $method, ['x', []])['ok'], $method);
        }
        self::assertSame(['ok' => true, 'value' => 'real'], $bridge->call('svc', 'real', []));
        self::assertSame(['ok' => true, 'value' => 5], $this->bridge()->call('svc', 'add', [2, 3]), 'plain public methods still work');
    }

    public function testUnknownServiceIsAnError(): void
    {
        $r = $this->bridge()->call('other', 'x', []);
        self::assertFalse($r['ok']);
    }

    public function testValuesAreNormalizedToPlainData(): void
    {
        $r = $this->bridge()->call('svc', 'rich', []);
        self::assertSame(['color' => 'red', 'at' => '2026-12-02T10:00:00.000+00:00', 'obj' => ['x' => 1]], $r['value']);
    }
}
