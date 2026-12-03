<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Service\RustFunctions;
use Oxidize\Bundle\Twig\RustTwigExtension;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Twig\Environment;
use Twig\Loader\ArrayLoader;

final class RustFunctionsTest extends TestCase
{
    private function functions(FakeKernel $kernel): RustFunctions
    {
        return new RustFunctions($kernel, new ServiceBridge(new ServiceLocator([])));
    }

    public function testMagicAndExplicitCallsNormalizeArguments(): void
    {
        $kernel = new FakeKernel();
        $f = $this->functions($kernel);
        self::assertSame('slugify("Hi")', $f->slugify('Hi'));
        self::assertSame('money(5,"EUR")', $f->call('money', [5, 'EUR']));
        self::assertSame('plain("2026-12-03T00:00:00.000+00:00")', $f->plain(new \DateTimeImmutable('2026-12-03T00:00:00+00:00')));
        self::assertSame(['slugify', 'money', 'plain', 'csv_report'], $f->names());
    }

    public function testTwigFiltersAndFunctions(): void
    {
        $kernel = new FakeKernel();
        $twig = new Environment(new ArrayLoader(['t' => '{{ "Hi"|slugify }} {{ money(5, "EUR") }}']));
        $twig->addExtension(new RustTwigExtension($kernel, $this->functions($kernel)));
        self::assertSame('slugify(&quot;Hi&quot;) money(5,&quot;EUR&quot;)', $twig->render('t'));
    }

    public function testNoTwigNamesWithoutExtension(): void
    {
        $kernel = new FakeKernel(loaded: false);
        $ext = new RustTwigExtension($kernel, $this->functions($kernel));
        self::assertSame([], $ext->getFilters());
    }

    // Regression (bench/files.sh): `$rust->csvReport(...)` failed with
    // "No Rust function named csvReport"; the Rust function is csv_report.
    public function testPhpStyleNamesFindSnakeCaseFunctions(): void
    {
        $kernel = new FakeKernel();
        $f = $this->functions($kernel);
        self::assertSame('csv_report("data.csv")', $f->csvReport('data.csv'));
        self::assertSame('csv_report("data.csv")', $f->csv_report('data.csv'));
        self::assertSame('unknownThing()', $f->unknownThing(), 'unknown names pass through for Rust to report');
    }
}
