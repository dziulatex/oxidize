<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\EventOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\DependencyInjection\ListenersPass;
use Oxidize\Bundle\EventListener\RustEventListener;
use Oxidize\Bundle\EventListener\RustKernelListener;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\EventDispatcher\EventDispatcher;
use Symfony\Component\PropertyInfo\Extractor\ReflectionExtractor;
use Symfony\Component\Serializer\Normalizer\ObjectNormalizer;
use Symfony\Component\Serializer\Serializer;

final class OrderPlaced
{
    public string $status = 'new';
    /** @var list<string> */
    public array $tags = [];
    public readonly string $id;

    public function __construct(string $id = 'A1', public float $total = 0.0)
    {
        $this->id = $id;
    }
}

final class EventsBridgeTest extends TestCase
{
    private function serializer(): Serializer
    {
        return new Serializer([new ObjectNormalizer(propertyTypeExtractor: new ReflectionExtractor())]);
    }

    public function testPassRegistersEventClassListenersAndRejectsUnknownKernelEvents(): void
    {
        $c = new ContainerBuilder();
        (new ListenersPass(new FakeKernel(listeners: [
            ['name' => 'audit', 'event' => OrderPlaced::class, 'priority' => 5],
            ['name' => 'powered', 'event' => 'kernel.response', 'priority' => 0],
        ])))->process($c);
        $def = $c->getDefinition('oxidize.listener.audit');
        self::assertSame(RustEventListener::class, $def->getClass());
        self::assertSame([['event' => OrderPlaced::class, 'method' => 'onEvent', 'priority' => 5]], $def->getTag('kernel.event_listener'));
        self::assertSame(RustKernelListener::class, $c->getDefinition('oxidize.listener.powered')->getClass());

        $this->expectExceptionMessage('unsupported event "kernel.terminate"');
        (new ListenersPass(new FakeKernel(listeners: [['name' => 'x', 'event' => 'kernel.terminate', 'priority' => 0]])))->process(new ContainerBuilder());
    }

    public function testListenerAppliesChangesBestEffort(): void
    {
        $kernel = new FakeKernel();
        $bridge = new ServiceBridge(new ServiceLocator([]), $this->serializer());
        $event = new OrderPlaced('A1', 250.0);
        $event->tags = ['php'];
        $skipped = (new RustEventListener('change', $kernel, $bridge))->onEvent($event);
        self::assertSame('review', $event->status);
        self::assertSame(['php', 'rust'], $event->tags);
        self::assertSame(['missing'], $skipped, 'unknown property skipped');
        self::assertSame(['status' => 'new', 'tags' => ['php'], 'id' => 'A1', 'total' => 250.0], $kernel->calls[0][1]);
        self::assertSame([], (new RustEventListener('none', $kernel, $bridge))->onEvent($event));
    }

    public function testDispatchFromRust(): void
    {
        $dispatcher = new EventDispatcher();
        $dispatcher->addListener(OrderPlaced::class, static function (OrderPlaced $e): void {
            $e->tags[] = 'php-listener';
        });
        $bridge = new ServiceBridge(new ServiceLocator([]), $this->serializer(), ops: [new EventOps($dispatcher, $this->serializer())]);
        $out = $bridge->state('event.dispatch', [OrderPlaced::class, ['id' => 'B2', 'total' => 9.5, 'tags' => ['rust']]]);
        self::assertTrue($out['ok'], $out['error'] ?? '');
        self::assertSame(['status' => 'new', 'tags' => ['rust', 'php-listener'], 'id' => 'B2', 'total' => 9.5], $out['value']);
        self::assertStringContainsString('no such event class', $bridge->state('event.dispatch', ['App\Nope', []])['error']);
        self::assertSame('new', $bridge->state('event.dispatch', [OrderPlaced::class, []])['value']['status']);
    }
}
