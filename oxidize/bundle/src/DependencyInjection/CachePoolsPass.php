<?php

declare(strict_types=1);

namespace Oxidize\Bundle\DependencyInjection;

use Oxidize\Bundle\Bridge\Ops\CacheOps;
use Symfony\Component\DependencyInjection\Compiler\CompilerPassInterface;
use Symfony\Component\DependencyInjection\Compiler\ServiceLocatorTagPass;
use Symfony\Component\DependencyInjection\ContainerBuilder;
use Symfony\Component\DependencyInjection\Reference;

/**
 * Gives CacheOps a locator of every concrete cache pool: `cache.pool` and
 * `cache.taggable` services (`cache.app`, `cache.app.taggable`, custom pools) and
 * their aliases.
 */
final class CachePoolsPass implements CompilerPassInterface
{
    public function process(ContainerBuilder $container): void
    {
        if (!$container->hasDefinition(CacheOps::class)) {
            return;
        }
        $refs = [];
        foreach (['cache.pool', 'cache.taggable'] as $tag) {
            foreach ($container->findTaggedServiceIds($tag) as $id => $_) {
                if (!$container->getDefinition($id)->isAbstract()) {
                    $refs[$id] = new Reference($id);
                }
            }
        }
        // Aliases of pools (e.g. `cache.app.taggable` when cache.app is itself tag-aware).
        foreach ($container->getAliases() as $alias => $target) {
            if (isset($refs[(string) $target]) && !str_contains($alias, '\\')) {
                $refs[$alias] = new Reference((string) $target);
            }
        }
        ksort($refs);
        $container->getDefinition(CacheOps::class)->setArgument(0, ServiceLocatorTagPass::register($container, $refs));
    }
}
