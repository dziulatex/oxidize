<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\DataCollector\OxidizeDataCollector;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Profiler\ExtensionTraceSource;
use Oxidize\Bundle\Profiler\StopwatchKernel;
use Oxidize\Bundle\Profiler\TraceListener;
use Oxidize\Bundle\Profiler\TraceSource;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Profiler integration, only where the `profiler` service exists (dev/test
 * with framework.profiler): the "Rust" collector, the listener that turns the
 * extension's trace on for profiled requests, and Stopwatch events for the
 * Performance panel. Without the profiler nothing is registered and the
 * extension records nothing.
 *
 * Runs before FrameworkBundle's ProfilerPass (same type, priority 0), which
 * collects the `data_collector` tags.
 */
final class ProfilerPass implements CompilerPassInterface
{
    public const CONTENTS_PARAM = 'oxidize.profiler.contents';
    public const MAX_CONTENT_PARAM = 'oxidize.profiler.max_content_bytes';

    public function process(ContainerBuilder $container): void
    {
        if (!$container->has('profiler')) {
            return;
        }
        $contents = $container->hasParameter(self::CONTENTS_PARAM) && (bool) $container->getParameter(self::CONTENTS_PARAM);
        $max = $container->hasParameter(self::MAX_CONTENT_PARAM) ? (int) $container->getParameter(self::MAX_CONTENT_PARAM) : 512;

        if (!$container->has(TraceSource::class)) {
            $container->setDefinition(TraceSource::class, new Definition(ExtensionTraceSource::class));
        }
        $container->setDefinition(OxidizeDataCollector::class, (new Definition(OxidizeDataCollector::class))
            ->setArguments([new Reference(TraceSource::class), new Reference('request_stack', ContainerInterface::NULL_ON_INVALID_REFERENCE)])
            ->addTag('data_collector', [
                'id' => OxidizeDataCollector::NAME,
                'template' => OxidizeDataCollector::getTemplate(),
                'priority' => 240,
            ]));
        $container->setDefinition(TraceListener::class, (new Definition(TraceListener::class))
            ->setArguments([new Reference(TraceSource::class), new Reference('profiler'), $contents, $max])
            ->addTag('kernel.event_listener', ['event' => 'kernel.request', 'method' => 'onRequest', 'priority' => TraceListener::PRIORITY])
            ->addTag('kernel.event_listener', ['event' => 'kernel.terminate', 'method' => 'onTerminate', 'priority' => TraceListener::TERMINATE_PRIORITY])
            ->addTag('kernel.reset', ['method' => 'onTerminate']));

        if ($container->has('debug.stopwatch')) {
            if ($container->hasDefinition(RustKernel::class)) {
                $container->setDefinition(StopwatchKernel::class, (new Definition(StopwatchKernel::class))
                    ->setDecoratedService(RustKernel::class)
                    ->setArguments([new Reference('.inner'), new Reference('debug.stopwatch')]));
            }
            if ($container->hasDefinition(ServiceBridge::class)) {
                $container->getDefinition(ServiceBridge::class)
                    ->addMethodCall('setStopwatch', [new Reference('debug.stopwatch')]);
            }
        }
    }
}
