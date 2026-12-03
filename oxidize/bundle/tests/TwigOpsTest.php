<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Oxidize\Bundle\Bridge\Ops\TwigOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;
use Twig\Environment;
use Twig\Loader\ArrayLoader;

final class TwigOpsTest extends TestCase
{
    private function bridge(?Environment $twig): ServiceBridge
    {
        return new ServiceBridge(new ServiceLocator([]), ops: [new TwigOps($twig)]);
    }

    public function testRendersWithContext(): void
    {
        $twig = new Environment(new ArrayLoader(['hi.html.twig' => 'Hi {{ name }}{% for t in tags %} #{{ t }}{% endfor %}']));
        self::assertSame(
            ['ok' => true, 'value' => 'Hi Ann #a #b'],
            $this->bridge($twig)->state('twig.render', ['hi.html.twig', ['name' => 'Ann', 'tags' => ['a', 'b']]]),
        );
    }

    public function testErrorsBecomeEnvelopes(): void
    {
        $out = $this->bridge(new Environment(new ArrayLoader([])))->state('twig.render', ['missing.html.twig', []]);
        self::assertFalse($out['ok']);
        self::assertStringContainsString('Twig\Error\LoaderError', $out['error']);
        $out = $this->bridge(null)->state('twig.render', ['x', []]);
        self::assertStringContainsString('Install symfony/twig-bundle', $out['error']);
    }

    public function testUnknownOperationsStillFail(): void
    {
        self::assertSame(
            ['ok' => false, 'error' => 'InvalidArgumentException: Unknown state operation "nope".'],
            $this->bridge(null)->state('nope', []),
        );
    }
}
