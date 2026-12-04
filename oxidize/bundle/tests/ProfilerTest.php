<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\DataCollector\OxidizeDataCollector;
use Oxidize\Bundle\DependencyInjection\ProfilerPass;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Profiler\ExtensionTraceSource;
use Oxidize\Bundle\Profiler\StopwatchKernel;
use Oxidize\Bundle\Profiler\TraceListener;
use Oxidize\Bundle\Profiler\TraceSource;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\HttpKernel\Profiler\Profiler;
use Symfony\Component\HttpKernel\Profiler\ProfilerStorageInterface;
use Symfony\Component\Stopwatch\Stopwatch;

final class ProfilerTest extends TestCase
{
    private function collected(FakeTraceSource $source, ?Request $request = null): OxidizeDataCollector
    {
        $collector = new OxidizeDataCollector($source);
        $collector->collect($request ?? Request::create('/'), new Response());
        $collector->lateCollect();

        return $collector;
    }

    public function testSummaryCountsCallsAndExclusiveTimes(): void
    {
        $c = $this->collected(new FakeTraceSource(FakeTraceSource::nested()));

        self::assertSame(['php_to_rust' => 2, 'rust_to_php' => 3, 'has_checks' => 1, 'shared' => 0, 'rust_us' => 545.0, 'php_us' => 455.0,
            'errors' => 1, 'panics' => 0, 'fatals' => 0, 'arg_bytes' => 60, 'result_bytes' => 120, 'max_depth' => 3], $c->getSummary());
        self::assertSame([295.0, 100.0, 5.0, 300.0, 250.0, 50.0], array_column($c->getEvents(), 'self_us'));
        self::assertSame(5, $c->getCallCount());
        self::assertTrue($c->hasProblems());
        self::assertFalse($c->hasContents());
    }

    public function testPanicsFatalsAndSharedStoreOperations(): void
    {
        $c = $this->collected(new FakeTraceSource([
            FakeTraceSource::event(0, null, 0, 'route', 'boom', 0, 10, 'panic', 'Rust handler for route "boom" panicked: x'),
            FakeTraceSource::event(1, null, 0, 'function', 'f', 20, 10, 'fatal'),
            FakeTraceSource::event(2, null, 0, 'command', 'c', 40, 10, 'exit'),
            FakeTraceSource::event(3, null, 0, 'shared', 'get k', 60, 2),
        ], dropped: 3));

        $s = $c->getSummary();
        self::assertSame([1, 2, 0, 1, 3], [$s['panics'], $s['fatals'], $s['errors'], $s['shared'], $s['php_to_rust']]);
        self::assertSame(32.0, $s['rust_us']);
        self::assertSame(3, $c->getDropped());
    }

    public function testRouteAttributesOfTheMatchedRustRoute(): void
    {
        $request = Request::create('/rust/greet/ann');
        $request->attributes->add(['_route' => 'rust_greet', '_oxidize_handler' => 'rust_greet', '_oxidize_is_granted' => ['ROLE_USER', 'ROLE_ADMIN'], '_oxidize_fast' => true]);
        $c = $this->collected(new FakeTraceSource(), $request);

        self::assertSame(['symfony_route' => 'rust_greet', 'handler' => 'rust_greet', 'is_granted' => ['ROLE_USER', 'ROLE_ADMIN'], 'fast' => true], $c->getRoute());
        self::assertNull($this->collected(new FakeTraceSource())->getRoute(), 'a PHP route has no Rust route');
    }

    public function testCollectedDataSurvivesTheProfileStorage(): void
    {
        $c = $this->collected(new FakeTraceSource(FakeTraceSource::nested()));
        $copy = unserialize(serialize($c));

        self::assertInstanceOf(OxidizeDataCollector::class, $copy);
        self::assertEquals($c->getEvents(), $copy->getEvents());
        self::assertSame($c->getSummary(), $copy->getSummary());
        self::assertTrue($copy->isAvailable());
    }

    public function testTheMainRequestProfileGetsTheTraceNotTheSubRequestOne(): void
    {
        // Symfony saves the error page's sub-request profile first.
        $main = Request::create('/rust/panic');
        $sub = $main->duplicate();
        $stack = new RequestStack();
        $stack->push($main);
        $stack->push($sub);
        $source = new FakeTraceSource(FakeTraceSource::nested());
        $forSub = new OxidizeDataCollector($source, $stack);
        $forSub->collect($sub, new Response());
        $forMain = clone $forSub;
        $forMain->collect($main, new Response());

        $forSub->lateCollect();
        $forMain->lateCollect();

        self::assertTrue($forSub->isSubRequest());
        self::assertSame([], $forSub->getEvents());
        self::assertFalse($forMain->isSubRequest());
        self::assertCount(6, $forMain->getEvents());
    }

    public function testEmptyCollectorBeforeLateCollect(): void
    {
        $c = new OxidizeDataCollector(new FakeTraceSource(available: false));
        $c->collect(Request::create('/'), new Response());

        self::assertFalse($c->isAvailable());
        self::assertSame([], $c->getEvents());
        self::assertSame(0, $c->getCallCount());
        self::assertSame('oxidize', $c->getName());
    }

    private function profiler(bool $enabled): Profiler
    {
        $profiler = new Profiler($this->createStub(ProfilerStorageInterface::class));
        if (!$enabled) {
            $profiler->disable();
        }

        return $profiler;
    }

    private function request(int $type = HttpKernelInterface::MAIN_REQUEST): RequestEvent
    {
        return new RequestEvent($this->createStub(HttpKernelInterface::class), Request::create('/'), $type);
    }

    public function testListenerRecordsOnlyMainRequestsTheProfilerCollects(): void
    {
        $source = new FakeTraceSource();
        $listener = new TraceListener($source, $this->profiler(true), true, 64);

        $listener->onRequest($this->request(HttpKernelInterface::SUB_REQUEST));
        self::assertSame([], $source->starts, 'sub-requests are part of the main trace');

        $listener->onRequest($this->request());
        self::assertSame([[true, 64]], $source->starts);
        self::assertTrue($listener->isStarted());

        $listener->onTerminate();
        $listener->onTerminate();
        self::assertSame(1, $source->stops, 'stopped once');
        self::assertFalse($listener->isStarted());
    }

    public function testListenerRecordsNothingWhenProfilerIsDisabledOrMissing(): void
    {
        foreach ([[$this->profiler(false), true], [null, true], [$this->profiler(true), false]] as [$profiler, $available]) {
            $source = new FakeTraceSource(available: $available);
            $listener = new TraceListener($source, $profiler);
            $listener->onRequest($this->request());
            $listener->onTerminate();
            self::assertSame([], $source->starts);
            self::assertSame(0, $source->stops);
        }
    }

    public function testExtensionSourceWithoutTheExtensionIsUnavailable(): void
    {
        if (class_exists(\Oxidize\Kernel::class, false)) {
            self::markTestSkipped('The extension is loaded.');
        }
        $source = new ExtensionTraceSource();
        $source->start(false, 512);
        $source->stop();

        self::assertFalse($source->isAvailable());
        self::assertSame(['events' => [], 'dropped' => 0], $source->drain());
    }

    private function container(bool $profiler, bool $stopwatch): ContainerBuilder
    {
        $c = new ContainerBuilder();
        $c->setDefinition(RustKernel::class, new Definition(ExtensionKernel::class));
        $c->setDefinition(ServiceBridge::class, new Definition(ServiceBridge::class));
        if ($profiler) {
            $c->setDefinition('profiler', new Definition(Profiler::class));
        }
        if ($stopwatch) {
            $c->setDefinition('debug.stopwatch', new Definition(Stopwatch::class));
        }

        return $c;
    }

    public function testPassRegistersNothingWithoutTheProfiler(): void
    {
        $c = $this->container(false, true);
        (new ProfilerPass())->process($c);

        self::assertFalse($c->has(OxidizeDataCollector::class));
        self::assertFalse($c->has(TraceListener::class));
        self::assertFalse($c->has(StopwatchKernel::class));
        self::assertSame([], $c->getDefinition(ServiceBridge::class)->getMethodCalls());
    }

    public function testPassRegistersCollectorListenerAndStopwatch(): void
    {
        $c = $this->container(true, true);
        $c->setParameter(ProfilerPass::CONTENTS_PARAM, true);
        $c->setParameter(ProfilerPass::MAX_CONTENT_PARAM, 100);
        (new ProfilerPass())->process($c);

        $tag = $c->getDefinition(OxidizeDataCollector::class)->getTag('data_collector')[0];
        self::assertSame('oxidize', $tag['id']);
        self::assertSame('@Oxidize/Collector/oxidize.html.twig', $tag['template']);
        self::assertSame(ExtensionTraceSource::class, $c->getDefinition(TraceSource::class)->getClass());

        $listener = $c->getDefinition(TraceListener::class);
        self::assertSame([true, 100], \array_slice($listener->getArguments(), 2));
        $events = array_column($listener->getTag('kernel.event_listener'), 'priority', 'event');
        self::assertSame(['kernel.request' => TraceListener::PRIORITY, 'kernel.terminate' => TraceListener::TERMINATE_PRIORITY], $events);

        self::assertSame([RustKernel::class, null, 0], $c->getDefinition(StopwatchKernel::class)->getDecoratedService());
        self::assertSame('setStopwatch', $c->getDefinition(ServiceBridge::class)->getMethodCalls()[0][0]);
    }

    public function testPassWithoutStopwatchStillCollects(): void
    {
        $c = $this->container(true, false);
        (new ProfilerPass())->process($c);

        self::assertTrue($c->has(OxidizeDataCollector::class));
        self::assertSame([false, 512], \array_slice($c->getDefinition(TraceListener::class)->getArguments(), 2));
        self::assertFalse($c->has(StopwatchKernel::class));
    }

    public function testStopwatchKernelTimesCallsIntoRust(): void
    {
        $stopwatch = new Stopwatch();
        $stopwatch->openSection();
        $inner = new FakeKernel();
        $kernel = new StopwatchKernel($inner, $stopwatch);

        self::assertSame('ok:hello', $kernel->handle('hello', [], null)['body']);
        self::assertSame(['echo' => [1]], $kernel->callService('App\\Pricing', 'quote', [1], null));
        self::assertSame('slugify(1)', $kernel->callFunction('slugify', [1], null));
        $stopwatch->stopSection('s');

        $events = $stopwatch->getSectionEvents('s');
        foreach (['rust: route hello', 'rust: service App\\Pricing::quote', 'rust: function slugify'] as $name) {
            self::assertArrayHasKey($name, $events);
            self::assertSame(StopwatchKernel::CATEGORY, $events[$name]->getCategory());
            self::assertFalse($events[$name]->isStarted(), $name.' stopped');
        }
        self::assertCount(3, $inner->calls);
    }

    public function testStopwatchKernelStopsTheEventWhenRustThrows(): void
    {
        $stopwatch = new Stopwatch();
        $inner = $this->createStub(RustKernel::class);
        $inner->method('handle')->willThrowException(new \RuntimeException('panicked'));
        $kernel = new StopwatchKernel($inner, $stopwatch);
        try {
            $kernel->handle('boom', [], null);
            self::fail('no exception');
        } catch (\RuntimeException) {
        }

        self::assertFalse($stopwatch->isStarted('rust: route boom'));
    }

    public function testServiceBridgeTimesCallsFromRust(): void
    {
        $stopwatch = new Stopwatch();
        $bridge = new ServiceBridge(new ServiceLocator(['math' => static fn () => new class {
            public function add(int $a, int $b): int
            {
                return $a + $b;
            }
        }]));
        $bridge->setStopwatch($stopwatch);

        self::assertSame(['ok' => true, 'value' => 5], $bridge->call('math', 'add', [2, 3]));
        self::assertFalse($bridge->state('nope', [])['ok']);
        $events = $stopwatch->getSectionEvents('__root__');
        self::assertArrayHasKey('php: math::add', $events);
        self::assertArrayHasKey('php: state nope', $events);
        self::assertSame('oxidize', $events['php: math::add']->getCategory());
    }
}
