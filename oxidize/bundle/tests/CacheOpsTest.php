<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\CacheOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\DependencyInjection\CachePoolsPass;
use PHPUnit\Framework\TestCase;
use Symfony\Component\Cache\Adapter\ArrayAdapter;
use Symfony\Component\Cache\Adapter\TagAwareAdapter;
use Symfony\Component\DependencyInjection\Argument\ServiceClosureArgument;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Reference;
use Symfony\Component\DependencyInjection\ServiceLocator;

final class CacheOpsTest extends TestCase
{
    private ServiceBridge $bridge;

    protected function setUp(): void
    {
        $plain = new ArrayAdapter();
        $tagged = new TagAwareAdapter(new ArrayAdapter());
        $this->bridge = new ServiceBridge(new ServiceLocator([]), ops: [new CacheOps(new ServiceLocator([
            'cache.app' => static fn () => $plain,
            'cache.app.taggable' => static fn () => $tagged,
        ]))]);
    }

    private function ok(string $op, array $args): mixed
    {
        $out = $this->bridge->state($op, $args);
        self::assertTrue($out['ok'], $out['error'] ?? '');

        return $out['value'];
    }

    public function testGetSetDeleteClear(): void
    {
        self::assertSame(['hit' => false, 'value' => null], $this->ok('cache.get', ['cache.app', 'k']));
        self::assertTrue($this->ok('cache.set', ['cache.app', 'k', ['n' => 1], 60, []]));
        self::assertSame(['hit' => true, 'value' => ['n' => 1]], $this->ok('cache.get', ['cache.app', 'k']));
        self::assertTrue($this->ok('cache.delete', ['cache.app', 'k']));
        self::assertFalse($this->ok('cache.get', ['cache.app', 'k'])['hit']);
        $this->ok('cache.set', ['cache.app', 'a', 1, null, []]);
        self::assertTrue($this->ok('cache.clear', ['cache.app']));
        self::assertFalse($this->ok('cache.get', ['cache.app', 'a'])['hit']);
    }

    public function testExpiredItemsAreMisses(): void
    {
        $this->ok('cache.set', ['cache.app', 'k', 'v', -1, []]);
        self::assertFalse($this->ok('cache.get', ['cache.app', 'k'])['hit']);
    }

    public function testTags(): void
    {
        $this->ok('cache.set', ['cache.app.taggable', 'p1', 'x', null, ['products']]);
        $this->ok('cache.set', ['cache.app.taggable', 'u1', 'y', null, ['users']]);
        self::assertTrue($this->ok('cache.invalidate_tags', ['cache.app.taggable', ['products']]));
        self::assertFalse($this->ok('cache.get', ['cache.app.taggable', 'p1'])['hit']);
        self::assertTrue($this->ok('cache.get', ['cache.app.taggable', 'u1'])['hit']);
        self::assertStringContainsString('is not tag-aware', $this->bridge->state('cache.set', ['cache.app', 'k', 1, null, ['t']])['error']);
    }

    public function testErrors(): void
    {
        self::assertStringContainsString('Unknown cache pool "nope"', $this->bridge->state('cache.get', ['nope', 'k'])['error']);
    }

    public function testPassCollectsConcretePools(): void
    {
        $c = new ContainerBuilder();
        $c->register(CacheOps::class)->setArguments([null]);
        $c->register('cache.app', ArrayAdapter::class)->addTag('cache.pool');
        $c->register('cache.adapter.array', ArrayAdapter::class)->setAbstract(true)->addTag('cache.pool');
        $c->register('cache.app.taggable', TagAwareAdapter::class)->addTag('cache.taggable', ['pool' => 'cache.app']);
        $c->setAlias('my.pool', 'cache.app');
        $c->setAlias(TagAwareAdapter::class, 'cache.app.taggable');
        (new CachePoolsPass())->process($c);
        $locator = $c->getDefinition((string) $c->getDefinition(CacheOps::class)->getArgument(0));
        $refs = $locator->getArgument(0);
        self::assertSame(['cache.app', 'cache.app.taggable', 'my.pool'], array_keys($refs));
        self::assertInstanceOf(ServiceClosureArgument::class, $refs['cache.app']);
        self::assertEquals(new Reference('cache.app'), $refs['cache.app']->getValues()[0]);
        unset($refs, $locator);
        self::assertInstanceOf(Definition::class, $c->getDefinition(CacheOps::class));
    }
}
