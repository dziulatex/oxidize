<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Console\RustCommand;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Registers a console command for every Rust `#[command]` (lazy: the tag carries
 * the name and description). Must run before AddConsoleCommandPass.
 */
final class CommandsPass implements CompilerPassInterface
{
    public function __construct(private readonly ?RustKernel $kernel = null)
    {
    }

    public function process(ContainerBuilder $container): void
    {
        $kernel = $this->kernel ?? new ExtensionKernel();
        if (!$kernel->isLoaded() || !class_exists(\Symfony\Component\Console\Command\Command::class)) {
            return;
        }
        foreach ($kernel->commands() as $c) {
            $container->setDefinition('oxidize.command.'.$c['name'], (new Definition(RustCommand::class))
                ->setArguments([$c, new Reference(RustKernel::class), new Reference(ServiceBridge::class)])
                ->addTag('console.command', ['command' => $c['name'], 'description' => $c['description']]));
        }
    }
}
