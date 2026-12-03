<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Psr\Cache\CacheItemPoolInterface;
use Psr\Container\ContainerInterface;
use Symfony\Component\Cache\Adapter\TagAwareAdapterInterface;
use Symfony\Contracts\Cache\ItemInterface;

/**
 * Symfony cache pools from Rust (`ctx.cache("cache.app")`). Values are stored as
 * plain data. Pools come from a locator of every `cache.pool` service (CachePoolsPass).
 */
final class CacheOps implements StateOps
{
    private const OPS = ['cache.get', 'cache.set', 'cache.delete', 'cache.invalidate_tags', 'cache.clear'];

    public function __construct(private readonly ?ContainerInterface $pools = null)
    {
    }

    public function supports(string $op): bool
    {
        return \in_array($op, self::OPS, true);
    }

    public function run(string $op, array $args): mixed
    {
        $pool = $this->pool((string) ($args[0] ?? ''));
        $key = static fn (): string => (string) ($args[1] ?? '');

        return match ($op) {
            'cache.get' => ($item = $pool->getItem($key()))->isHit() ? ['hit' => true, 'value' => $item->get()] : ['hit' => false, 'value' => null],
            'cache.set' => $this->set($pool, (string) $args[0], $key(), $args[2] ?? null, $args[3] ?? null, $args[4] ?? []),
            'cache.delete' => $pool->deleteItem($key()),
            'cache.invalidate_tags' => $this->taggable($pool, (string) $args[0])->invalidateTags(array_values((array) ($args[1] ?? []))),
            'cache.clear' => $pool->clear(),
        };
    }

    /** @param list<string> $tags */
    private function set(CacheItemPoolInterface $pool, string $name, string $key, mixed $value, mixed $ttl, mixed $tags): bool
    {
        $item = $pool->getItem($key)->set($value)->expiresAfter(null === $ttl ? null : (int) $ttl);
        if (\is_array($tags) && [] !== $tags) {
            $this->taggable($pool, $name);
            \assert($item instanceof ItemInterface);
            $item->tag(array_values($tags));
        }

        return $pool->save($item);
    }

    private function taggable(CacheItemPoolInterface $pool, string $name): TagAwareAdapterInterface
    {
        if (!$pool instanceof TagAwareAdapterInterface) {
            throw new \LogicException(\sprintf('Cache pool "%s" is not tag-aware; use "cache.app.taggable" or a pool with "tags: true".', $name));
        }

        return $pool;
    }

    private function pool(string $name): CacheItemPoolInterface
    {
        if (null === $this->pools || !$this->pools->has($name)) {
            throw new \InvalidArgumentException(\sprintf('Unknown cache pool "%s".', $name));
        }

        return $this->pools->get($name);
    }
}
