<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\DependencyInjection\RustServiceAdaptersPass;
use Oxidize\Bundle\Tests\Fixtures\PricingInterface;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Exception\InvalidArgumentException;

require_once __DIR__.'/Fixtures/Interfaces.php';

final class RustServiceAdaptersPassTest extends TestCase
{
    private string $cache;

    protected function setUp(): void
    {
        $this->cache = sys_get_temp_dir().'/oxidize-test-'.bin2hex(random_bytes(4));
    }

    protected function tearDown(): void
    {
        array_map('unlink', glob($this->cache.'/oxidize/*') ?: []);
        @rmdir($this->cache.'/oxidize');
        @rmdir($this->cache);
    }

    private function container(): ContainerBuilder
    {
        $c = new ContainerBuilder();
        $c->setParameter('kernel.cache_dir', $this->cache);
        $c->register('php_pricing', \stdClass::class);
        $c->setAlias(PricingInterface::class, 'php_pricing'); // what autowiring would use

        return $c;
    }

    public function testInterfaceIsAliasedToGeneratedAdapter(): void
    {
        $c = $this->container();
        (new RustServiceAdaptersPass(new FakeKernel(services: [
            ['implements' => PricingInterface::class, 'rust_type' => 'Pricing', 'methods' => ['total', 'money', 'nothing', 'maybe']],
        ])))->process($c);

        $id = 'oxidize.rust_service.'.PricingInterface::class;
        self::assertSame($id, (string) $c->getAlias(PricingInterface::class));
        $def = $c->getDefinition($id);
        self::assertFileExists($def->getFile());
        self::assertStringContainsString('implements \\'.PricingInterface::class, (string) file_get_contents($def->getFile()));
        self::assertStringStartsWith('OxidizeRustAdapter_', $def->getClass());
    }

    public function testIncompleteRustServiceFailsTheBuild(): void
    {
        $this->expectException(InvalidArgumentException::class);
        $this->expectExceptionMessage('does not implement');
        (new RustServiceAdaptersPass(new FakeKernel(services: [
            ['implements' => PricingInterface::class, 'rust_type' => 'Pricing', 'methods' => ['total']],
        ])))->process($this->container());
    }

    public function testUnknownInterfaceFailsTheBuild(): void
    {
        $this->expectExceptionMessage('"App\Missing", but that interface does not exist');
        (new RustServiceAdaptersPass(new FakeKernel(services: [
            ['implements' => 'App\Missing', 'rust_type' => 'X', 'methods' => []],
        ])))->process($this->container());
    }
}
