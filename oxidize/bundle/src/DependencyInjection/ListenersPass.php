<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\EventListener\RustEventListener;
use Oxidize\Bundle\EventListener\RustKernelListener;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Registers a `kernel.event_listener` service for every Rust `#[listener]`: kernel
 * events through RustKernelListener, PHP event classes through RustEventListener.
 * Must run before RegisterListenersPass.
 */
final class ListenersPass implements CompilerPassInterface
{
    private const METHODS = ['kernel.request' => 'onRequest', 'kernel.response' => 'onResponse'];

    public function __construct(private readonly ?RustKernel $kernel = null)
    {
    }

    public function process(ContainerBuilder $container): void
    {
        $kernel = $this->kernel ?? new ExtensionKernel();
        if (!$kernel->isLoaded()) {
            return;
        }
        foreach ($kernel->listeners() as $l) {
            if (!isset(self::METHODS[$l['event']])) {
                if (str_starts_with($l['event'], 'kernel.')) {
                    throw new \LogicException(\sprintf('Rust listener "%s" uses unsupported event "%s".', $l['name'], $l['event']));
                }
                $this->registerEventListener($container, $l);
                continue;
            }
            $method = self::METHODS[$l['event']];
            $container->setDefinition('oxidize.listener.'.$l['name'], (new Definition(RustKernelListener::class))
                ->setArguments([
                    $l['name'],
                    new Reference(RustKernel::class),
                    new Reference(ServiceBridge::class),
                    new Reference(RequestPacker::class),
                ])
                ->addTag('kernel.event_listener', ['event' => $l['event'], 'method' => $method, 'priority' => $l['priority']]));
        }
    }

    /** @param array{name: string, event: string, priority: int} $l */
    private function registerEventListener(ContainerBuilder $container, array $l): void
    {
        $container->setDefinition('oxidize.listener.'.$l['name'], (new Definition(RustEventListener::class))
            ->setArguments([
                $l['name'],
                new Reference(RustKernel::class),
                new Reference(ServiceBridge::class),
                new Reference('property_accessor', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                new Reference('logger', ContainerInterface::NULL_ON_INVALID_REFERENCE),
            ])
            ->addTag('kernel.event_listener', ['event' => $l['event'], 'method' => 'onEvent', 'priority' => $l['priority']]));
    }
}
