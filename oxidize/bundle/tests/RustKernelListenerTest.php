<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\DependencyInjection\ListenersPass;
use Oxidize\Bundle\EventListener\RustKernelListener;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\BinaryFileResponse;
use Symfony\Component\HttpFoundation\Cookie;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Event\ResponseEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;

final class RustKernelListenerTest extends TestCase
{
    private function listener(string $name, FakeKernel $kernel): RustKernelListener
    {
        return new RustKernelListener($name, $kernel, new ServiceBridge(new ServiceLocator([])), new RequestPacker());
    }

    private function httpKernel(): HttpKernelInterface
    {
        return $this->createStub(HttpKernelInterface::class);
    }

    public function testRequestListenerCanShortCircuit(): void
    {
        $event = new RequestEvent($this->httpKernel(), Request::create('/'), HttpKernelInterface::MAIN_REQUEST);
        $this->listener('block', new FakeKernel())->onRequest($event);
        self::assertSame(503, $event->getResponse()?->getStatusCode());
    }

    public function testRequestListenerCanPass(): void
    {
        $event = new RequestEvent($this->httpKernel(), Request::create('/'), HttpKernelInterface::MAIN_REQUEST);
        $this->listener('pass', new FakeKernel())->onRequest($event);
        self::assertFalse($event->hasResponse());
    }

    public function testSubRequestsAreIgnored(): void
    {
        $kernel = new FakeKernel();
        $this->listener('block', $kernel)->onRequest(new RequestEvent($this->httpKernel(), Request::create('/'), HttpKernelInterface::SUB_REQUEST));
        self::assertSame([], $kernel->calls);
    }

    public function testResponseListenerAppliesHeaderDiffAndKeepsCookies(): void
    {
        $response = new Response('body', 200, ['X-Remove-Me' => 'a', 'X-Keep' => 'b']);
        $response->headers->setCookie(Cookie::create('sid', 'secret'));
        $event = new ResponseEvent($this->httpKernel(), Request::create('/'), HttpKernelInterface::MAIN_REQUEST, $response);
        $this->listener('hdr', new FakeKernel())->onResponse($event);

        self::assertSame('yes', $response->headers->get('x-rust'));
        self::assertFalse($response->headers->has('x-remove-me'));
        self::assertSame('b', $response->headers->get('x-keep'));
        self::assertCount(1, $response->headers->getCookies());
        self::assertSame('body', $response->getContent());
    }

    public function testBinaryResponsesAreNotPassedToRust(): void
    {
        $kernel = new FakeKernel();
        $file = tempnam(sys_get_temp_dir(), 'ox');
        $event = new ResponseEvent($this->httpKernel(), Request::create('/'), HttpKernelInterface::MAIN_REQUEST, new BinaryFileResponse($file));
        $this->listener('hdr', $kernel)->onResponse($event);
        unlink($file);
        self::assertSame([], $kernel->calls);
    }

    public function testPassRegistersTaggedListeners(): void
    {
        $c = new ContainerBuilder();
        (new ListenersPass(new FakeKernel(listeners: [
            ['name' => 'a', 'event' => 'kernel.request', 'priority' => 32],
            ['name' => 'b', 'event' => 'kernel.response', 'priority' => -10],
        ])))->process($c);
        self::assertSame([['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => 32]], $c->getDefinition('oxidize.listener.a')->getTag('kernel.event_listener'));
        self::assertSame([['event' => 'kernel.response', 'method' => 'onResponse', 'priority' => -10]], $c->getDefinition('oxidize.listener.b')->getTag('kernel.event_listener'));
    }
}
