<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Controller\RustController;
use Oxidize\Bundle\Routing\RustRouteLoader;
use PHPUnit\Framework\TestCase;

final class RustRouteLoaderTest extends TestCase
{
    public function testSupportsOnlyOxidizeType(): void
    {
        $loader = new RustRouteLoader(new FakeKernel());
        self::assertTrue($loader->supports('.', 'oxidize'));
        self::assertFalse($loader->supports('.', 'attribute'));
        self::assertFalse($loader->supports('.', null));
    }

    public function testRoutesCarryHandlerMethodsAndSecurity(): void
    {
        $loader = new RustRouteLoader(new FakeKernel([
            ['name' => 'a', 'path' => '/a/{id}', 'methods' => ['GET'], 'is_granted' => ['ROLE_X']],
            ['name' => 'b', 'path' => '/b', 'methods' => [], 'is_granted' => []],
        ]));
        $routes = $loader->load('.', 'oxidize');
        self::assertCount(2, $routes);
        $a = $routes->get('a');
        self::assertSame('/a/{id}', $a->getPath());
        self::assertSame(['GET'], $a->getMethods());
        self::assertSame(RustController::class, $a->getDefault('_controller'));
        self::assertSame('a', $a->getDefault('_oxidize_handler'));
        self::assertSame(['ROLE_X'], $a->getDefault('_oxidize_is_granted'));
        self::assertSame([], $routes->get('b')->getMethods());
    }

    // Regression: PHP-only images (messenger/orm E2E) rebuilt the
    // demo container without the extension and the loader threw.
    public function testCliWithoutExtensionBuildsNoRustRoutes(): void
    {
        $routes = (new RustRouteLoader(new FakeKernel([['name' => 'a', 'path' => '/a', 'methods' => [], 'is_granted' => []]], [], false), null, false, true))->load('.', 'oxidize');
        self::assertCount(0, $routes);
    }

    public function testWebWithoutExtensionStillFailsLoudly(): void
    {
        $kernel = new \Oxidize\Bundle\Kernel\ExtensionKernel();
        if ($kernel->isLoaded()) {
            self::markTestSkipped('extension loaded in this process');
        }
        $this->expectException(\LogicException::class);
        (new RustRouteLoader($kernel, null, false, false))->load('.', 'oxidize');
    }
}
