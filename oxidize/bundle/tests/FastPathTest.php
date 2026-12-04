<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\EventListener\ReplaceRoutesListener;
use Oxidize\Bundle\FastPath\FastPath;
use Oxidize\Bundle\FastPath\FastRoutesWarmer;
use Oxidize\Bundle\Controller\RustController;
use PHPUnit\Framework\TestCase;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\Routing\Route;
use Symfony\Component\Routing\RouteCollection;
use Symfony\Component\Routing\RouterInterface;

final class FastPathTest extends TestCase
{
    private function router(): RouterInterface
    {
        $c = new RouteCollection();
        $c->add('rust_fast', new Route('/r/fast/{id}', ['_oxidize_handler' => 'rust_fast', '_oxidize_fast' => true, '_oxidize_is_granted' => []], ['id' => '\\d+'], methods: ['GET']));
        $c->add('rust_listed', new Route('/r/listed', ['_oxidize_handler' => 'rust_listed', '_oxidize_fast' => false, '_oxidize_is_granted' => ['ROLE_X']]));
        $c->add('rust_plain', new Route('/r/plain', ['_oxidize_handler' => 'rust_plain', '_oxidize_fast' => false]));
        $c->add('php_hello', new Route('/php/hello/{name}', ['_controller' => 'App\\Hello', 'name' => 'world'], methods: ['GET']));
        $c->add('php_other', new Route('/php/other'));
        $c->add('rust_host', new Route('/r/host', ['_oxidize_handler' => 'rust_host', '_oxidize_fast' => true], host: 'api.example.com'));
        $router = $this->createStub(RouterInterface::class);
        $router->method('getRouteCollection')->willReturn($c);

        return $router;
    }

    private function table(): array
    {
        return (new FastRoutesWarmer($this->router(), ['rust_list*'], ['php_hello' => 'rust_hello'], ['rust_hello' => ['ROLE_USER']]))->table();
    }

    public function testTableSelection(): void
    {
        $names = array_column($this->table(), 'name');
        self::assertSame(['rust_fast', 'rust_listed', 'php_hello'], $names, 'attribute, glob and replace; plain and host-bound routes excluded');
        $byName = array_column($this->table(), null, 'name');
        self::assertSame('rust_hello', $byName['php_hello']['handler']);
        self::assertSame(['ROLE_USER'], $byName['php_hello']['is_granted'], 'replaced routes use the Rust handler security');
        self::assertSame(['ROLE_X'], $byName['rust_listed']['is_granted']);
    }

    public function testMatchingUsesSymfonySemantics(): void
    {
        $t = $this->table();
        self::assertSame(['name' => 'rust_fast', 'handler' => 'rust_fast', 'is_granted' => [], 'params' => ['id' => '42']], FastPath::match($t, 'GET', '/r/fast/42'));
        self::assertNull(FastPath::match($t, 'GET', '/r/fast/abc'), 'requirements apply');
        self::assertNull(FastPath::match($t, 'POST', '/r/fast/42'), 'methods apply');
        self::assertSame('rust_fast', FastPath::match($t, 'HEAD', '/r/fast/42')['handler']);
        self::assertSame(['name' => 'Zoë'], FastPath::match($t, 'GET', '/php/hello/Zo%C3%AB')['params'], 'decoded path');
        self::assertSame(['name' => 'world'], FastPath::match($t, 'GET', '/php/hello')['params'] ?? null, 'defaults fill optional params');
        self::assertNull(FastPath::match($t, 'GET', '/php/other'));
    }

    public function testReplaceListenerSwitchesTheController(): void
    {
        $r = Request::create('/php/hello/x');
        $r->attributes->set('_route', 'php_hello');
        $r->attributes->set('_controller', 'App\\Hello');
        (new ReplaceRoutesListener(['php_hello' => 'rust_hello'], ['rust_hello' => ['ROLE_USER']]))
            ->onRequest(new RequestEvent($this->createStub(HttpKernelInterface::class), $r, HttpKernelInterface::MAIN_REQUEST));
        self::assertSame(RustController::class, $r->attributes->get('_controller'));
        self::assertSame('rust_hello', $r->attributes->get('_oxidize_handler'));
        self::assertSame(['ROLE_USER'], $r->attributes->get('_oxidize_is_granted'));
    }
}
