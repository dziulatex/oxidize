<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\ExtensionKernel;
use Oxidize\Bundle\Kernel\RustKernel;
use Oxidize\Bundle\Service\AdapterGenerator;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\ContainerInterface;
use Symfony\Component\DependencyInjection\Definition;
use Symfony\Component\DependencyInjection\Exception\InvalidArgumentException;
use Symfony\Component\DependencyInjection\Reference;

/**
 * For every Rust `#[rust_service]`: generates the adapter class into the
 * cache dir, registers it, and aliases the PHP interface to it (replacing a
 * PHP implementation that autowiring would otherwise pick).
 */
final class RustServiceAdaptersPass implements CompilerPassInterface
{
    public function __construct(
        private readonly ?RustKernel $kernel = null,
        private readonly AdapterGenerator $generator = new AdapterGenerator(),
    ) {
    }

    public function process(ContainerBuilder $container): void
    {
        $kernel = $this->kernel ?? new ExtensionKernel();
        if (!$kernel->isLoaded()) {
            return;
        }
        $dir = $container->getParameterBag()->resolveValue('%kernel.cache_dir%').'/oxidize';
        foreach ($kernel->rustServices() as $svc) {
            $interface = $svc['implements'];
            if (!interface_exists($interface)) {
                throw new InvalidArgumentException(\sprintf('Rust service %s implements "%s", but that interface does not exist.', $svc['rust_type'], $interface));
            }
            try {
                $adapter = $this->generator->generate($interface, $svc['rust_type'], $svc['methods']);
            } catch (\InvalidArgumentException $e) {
                throw new InvalidArgumentException($e->getMessage(), 0, $e);
            }
            if (!is_dir($dir) && !mkdir($dir, 0777, true) && !is_dir($dir)) {
                throw new \RuntimeException(\sprintf('Cannot create "%s".', $dir));
            }
            $file = $dir.'/'.$adapter['class'].'.php';
            file_put_contents($file, $adapter['code']);

            $id = 'oxidize.rust_service.'.$interface;
            $container->setDefinition($id, (new Definition($adapter['class']))
                ->setFile($file)
                ->setArguments([
                    new Reference(RustKernel::class),
                    new Reference(ServiceBridge::class),
                    new Reference('serializer', ContainerInterface::NULL_ON_INVALID_REFERENCE),
                ]));
            $container->setAlias($interface, $id)->setPublic(true);
        }
    }
}
