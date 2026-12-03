<?php

declare(strict_types=1);

namespace App\Service;

use Symfony\Component\DependencyInjection\Attribute\Autowire;

/** phpredis with a persistent connection per php-fpm worker (benchmark S1). */
final class QueueClient
{
    public const KEY = 'oxidize:bench:queue';

    private ?\Redis $redis = null;

    public function __construct(#[Autowire(env: 'REDIS_URL')] private readonly string $url)
    {
    }

    public function push(string $payload): int
    {
        if (null === $this->redis) {
            $parts = parse_url($this->url);
            $this->redis = new \Redis();
            $this->redis->pconnect($parts['host'] ?? '127.0.0.1', $parts['port'] ?? 6379);
        }

        return (int) $this->redis->lPush(self::KEY, $payload);
    }
}
