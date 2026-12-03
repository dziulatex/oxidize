<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\DependencyInjection\MessengerHandlersPass;
use Oxidize\Bundle\Messenger\RustMessageHandler;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Exception\InvalidArgumentException;

final class MessengerHandlersPassTest extends TestCase
{
    public function testRegistersTaggedHandlerPerRustHandler(): void
    {
        $c = new ContainerBuilder();
        (new MessengerHandlersPass(new FakeKernel([], [['name' => 'h1', 'message' => \stdClass::class]])))->process($c);
        $def = $c->getDefinition('oxidize.message_handler.h1');
        self::assertSame(RustMessageHandler::class, $def->getClass());
        self::assertSame([['handles' => \stdClass::class]], $def->getTag('messenger.message_handler'));
        self::assertSame('h1', $def->getArgument(0));
    }

    public function testUnknownMessageClassFailsTheBuild(): void
    {
        $this->expectException(InvalidArgumentException::class);
        $this->expectExceptionMessage('"App\Nope", but that class does not exist');
        (new MessengerHandlersPass(new FakeKernel([], [['name' => 'h', 'message' => 'App\Nope']])))->process(new ContainerBuilder());
    }

    public function testSkipsWhenExtensionIsNotLoaded(): void
    {
        $c = new ContainerBuilder();
        (new MessengerHandlersPass(new FakeKernel([], [['name' => 'h', 'message' => \stdClass::class]], false)))->process($c);
        self::assertFalse($c->hasDefinition('oxidize.message_handler.h'));
    }

    public function testRustMessageHandlerNormalizesWithoutSerializer(): void
    {
        $kernel = new FakeKernel();
        $bridge = new \Oxidize\Bundle\Bridge\ServiceBridge(new \Symfony\Component\DependencyInjection\ServiceLocator([]));
        $msg = new class { public string $name = 'x'; public int $n = 2; };
        self::assertSame(['handled' => 'h'], (new RustMessageHandler('h', $kernel, $bridge))($msg));
        self::assertSame(['name' => 'x', 'n' => 2], $kernel->calls[0][1]);
    }
}
