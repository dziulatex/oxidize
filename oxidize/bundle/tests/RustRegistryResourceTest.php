<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Resource\RustRegistryResource;
use Oxidize\Bundle\Routing\RustRouteLoader;
use PHPUnit\Framework\TestCase;

final class RustRegistryResourceTest extends TestCase
{
    public function testFingerprintChangesWithTheRegistry(): void
    {
        $a = RustRegistryResource::fingerprint(new FakeKernel([['name' => 'a', 'path' => '/a', 'methods' => [], 'is_granted' => []]]));
        $b = RustRegistryResource::fingerprint(new FakeKernel([['name' => 'b', 'path' => '/b', 'methods' => [], 'is_granted' => []]]));
        self::assertNotSame($a, $b);
        self::assertSame($a, RustRegistryResource::fingerprint(new FakeKernel([['name' => 'a', 'path' => '/a', 'methods' => [], 'is_granted' => []]])));
        self::assertSame('not-loaded', RustRegistryResource::fingerprint(new FakeKernel(loaded: false)));
    }

    public function testRouteCollectionCarriesTheResource(): void
    {
        $routes = (new RustRouteLoader(new FakeKernel()))->load('.', 'oxidize');
        $resources = array_filter($routes->getResources(), static fn ($r) => $r instanceof RustRegistryResource);
        self::assertCount(1, $resources);
    }

    public function testIsStaleWhenTheExtensionDiffers(): void
    {
        // Built from a fake registry; the real extension is not loaded here, so it is stale.
        $r = new RustRegistryResource(new FakeKernel());
        self::assertFalse($r->isFresh(time()));
    }
}
