<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\DataCollector\OxidizeDataCollector;
use PHPUnit\Framework\TestCase;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Response;
use Twig\Environment;
use Twig\Loader\FilesystemLoader;
use Twig\TwigFilter;
use Twig\TwigFunction;

/**
 * Renders the toolbar, menu and panel blocks of the collector template on top
 * of WebProfilerBundle's real layout (its helper functions stubbed).
 */
final class ProfilerTemplateTest extends TestCase
{
    private function render(string $block, OxidizeDataCollector $collector): string
    {
        $views = \dirname(__DIR__).'/vendor/symfony/web-profiler-bundle/Resources/views';
        if (!is_dir($views)) {
            self::markTestSkipped('symfony/web-profiler-bundle is not installed.');
        }
        $loader = new FilesystemLoader();
        $loader->addPath($views, 'WebProfiler');
        $loader->addPath(\dirname(__DIR__).'/templates', 'Oxidize');
        $twig = new Environment($loader, ['strict_variables' => true]);
        $twig->registerUndefinedFunctionCallback(static fn (string $name) => new TwigFunction($name, static fn () => ''));
        $twig->registerUndefinedFilterCallback(static fn (string $name) => new TwigFilter($name, static fn ($v) => $v));

        return $twig->load(OxidizeDataCollector::getTemplate())->renderBlock($block, [
            'collector' => $collector, 'profiler_url' => '/_profiler/abc', 'token' => 'abc', 'name' => 'oxidize',
        ]);
    }

    private function collector(FakeTraceSource $source, ?Request $request = null): OxidizeDataCollector
    {
        $c = new OxidizeDataCollector($source);
        $c->collect($request ?? Request::create('/'), new Response());
        $c->lateCollect();

        return $c;
    }

    public function testToolbarShowsCountsTimesAndProblems(): void
    {
        $html = $this->render('toolbar', $this->collector(new FakeTraceSource(FakeTraceSource::nested())));

        self::assertStringContainsString('sf-toolbar-status-yellow', $html, 'an error, no panic');
        self::assertMatchesRegularExpression('/PHP &rarr; Rust calls<\/b>\s*<span class="sf-toolbar-status">2</', $html);
        self::assertMatchesRegularExpression('/Rust &rarr; PHP calls<\/b>\s*<span class="sf-toolbar-status">3</', $html);
        self::assertStringContainsString('0.55 ms', $html); // time in Rust: 545 µs
        self::assertStringContainsString('0.46 ms', $html); // time in PHP callbacks: 455 µs
    }

    public function testToolbarIsRedOnPanicAndHiddenWithoutCalls(): void
    {
        $html = $this->render('toolbar', $this->collector(new FakeTraceSource([
            FakeTraceSource::event(0, null, 0, 'route', 'boom', 0, 10, 'panic', 'panicked: x'),
        ])));
        self::assertStringContainsString('sf-toolbar-status-red', $html);
        self::assertStringContainsString('Panics', $html);

        self::assertSame('', trim($this->render('toolbar', $this->collector(new FakeTraceSource()))));
    }

    public function testPanelListsCallsWithNestingRouteAndErrors(): void
    {
        $request = Request::create('/rust/greet/ann');
        $request->attributes->add(['_route' => 'rust_greet', '_oxidize_handler' => 'rust_greet', '_oxidize_is_granted' => ['ROLE_USER']]);
        $html = $this->render('panel', $this->collector(new FakeTraceSource(FakeTraceSource::nested()), $request));

        self::assertStringContainsString('<code>ROLE_USER</code>', $html);
        self::assertStringContainsString('normal (Symfony kernel)', $html);
        foreach (['rust_greet', 'greeter::greet', 'slugify', 'clock::now'] as $name) {
            self::assertStringContainsString('<strong>'.$name.'</strong>', $html);
        }
        self::assertStringContainsString('padding-left: 48px', $html, 'depth 3 is indented');
        self::assertStringContainsString('<code>clock: down</code>', $html);
        self::assertStringContainsString('Rust &rarr; PHP', $html);
        self::assertStringContainsString('oxidize.profiler.contents: true', $html);
        self::assertStringContainsString('<span class="badge">200</span>', $html);
    }

    public function testPanelShowsContentsWhenRecorded(): void
    {
        $event = FakeTraceSource::event(0, null, 0, 'php.service', 'greeter::greet', 0, 10);
        $event['args'] = '["ann"]';
        $event['result'] = '"Hello <ann>"';
        $html = $this->render('panel', $this->collector(new FakeTraceSource([$event])));

        self::assertStringContainsString('args: <code>[&quot;ann&quot;]</code>', $html);
        self::assertStringContainsString('result: <code>&quot;Hello &lt;ann&gt;&quot;</code>', $html, 'escaped');
        self::assertStringNotContainsString('oxidize.profiler.contents: true', $html);
    }

    public function testPanelAndMenuWithoutExtensionOrCalls(): void
    {
        self::assertStringContainsString('not loaded', $this->render('panel', $this->collector(new FakeTraceSource(available: false))));
        self::assertStringContainsString('Nothing crossed', $this->render('panel', $this->collector(new FakeTraceSource())));
        $stack = new RequestStack();
        $stack->push(Request::create('/'));
        $sub = new OxidizeDataCollector(new FakeTraceSource(FakeTraceSource::nested()), $stack);
        $sub->collect(Request::create('/_error'), new Response());
        $sub->lateCollect();
        self::assertStringContainsString('listed in the main request', $this->render('panel', $sub));
        $menu = $this->render('menu', $this->collector(new FakeTraceSource()));
        self::assertStringContainsString('disabled', $menu);
        self::assertStringContainsString('<strong>Rust</strong>', $menu);
        $menu = $this->render('menu', $this->collector(new FakeTraceSource(FakeTraceSource::nested())));
        self::assertStringContainsString('label-status-warning', $menu);
        self::assertStringContainsString('<span class="count"><span>1</span></span>', $menu);
    }
}
