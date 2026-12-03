<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Messenger\RustMessageHandler;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Exception\InvalidArgumentException;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Registers a `messenger.message_handler` service for every Rust handler.
 * Must run before Messenger's own pass (registered with a higher priority).
 */
final class MessengerHandlersPass implements CompilerPassInterface
{
    public function __construct(private readonly ?RustKernel $kernel = null)
    {
    }

    public function process(ContainerBuilder $container): void
    {
        $kernel = $this->kernel ?? new ExtensionKernel();
        if (!$kernel->isLoaded()) {
            return; // routes fail loudly at runtime; the container itself can still be built (e.g. composer scripts)
        }
        foreach ($kernel->messageHandlers() as $h) {
            if (!class_exists($h['message']) && !interface_exists($h['message'])) {
                throw new InvalidArgumentException(\sprintf('Rust message handler "%s" handles "%s", but that class does not exist.', $h['name'], $h['message']));
            }
            $container->setDefinition('oxidize.message_handler.'.$h['name'], (new Definition(RustMessageHandler::class))
                ->setArguments([
                    $h['name'],
                    new Reference(RustKernel::class),
                    new Reference(ServiceBridge::class),
                    new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                ])
                ->addTag('messenger.message_handler', ['handles' => $h['message']]));
        }
    }
}
