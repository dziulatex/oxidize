<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\Compiler\ServiceLocatorTagPass;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Exception\InvalidArgumentException;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Builds the locator of services reachable from Rust: services tagged
 * `oxidize.rust_service` (via #[AsRustService]) plus ids from `oxidize.services`.
 */
final class RustServicesPass implements CompilerPassInterface
{
    public const TAG = 'oxidize.rust_service';
    public const CONFIG_PARAM = 'oxidize.services';

    public function process(ContainerBuilder $container): void
    {
        if (!$container->hasDefinition(ServiceBridge::class)) {
            return;
        }
        $refs = [];
        foreach ($container->findTaggedServiceIds(self::TAG) as $id => $tags) {
            foreach ($tags as $tag) {
                $refs[$tag['id'] ?? $id] = new Reference($id);
            }
        }
        foreach ($container->getParameter(self::CONFIG_PARAM) as $id) {
            if (!$container->has($id)) {
                throw new InvalidArgumentException(\sprintf('oxidize.services lists "%s", but no such service exists.', $id));
            }
            $refs[$id] = new Reference($id);
        }
        ksort($refs);
        $container->getDefinition(ServiceBridge::class)
            ->setArgument('$services', ServiceLocatorTagPass::register($container, $refs));
    }
}
