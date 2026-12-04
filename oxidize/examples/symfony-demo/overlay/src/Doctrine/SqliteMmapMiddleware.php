<?php

namespace App\Doctrine;

use Doctrine\Bundle\DoctrineBundle\Attribute\AsMiddleware;
use Doctrine\DBAL\Driver;
use Doctrine\DBAL\Driver\Connection;
use Doctrine\DBAL\Driver\Middleware;
use Doctrine\DBAL\Driver\Middleware\AbstractDriverMiddleware;
use Symfony\Component\DependencyInjection\Attribute\Autowire;

/**
 * `PRAGMA mmap_size` on every SQLite connection when SQLITE_MMAP_SIZE > 0 (off
 * by default). The case study's benchmark runs once without and once with it,
 * for PHP (here) and for the mode B server's native SQLite reads (store.rs reads
 * the same variable), so both sides always get the same SQLite tuning.
 * Added by the Oxidize case study overlay.
 */
#[AsMiddleware]
final class SqliteMmapMiddleware implements Middleware
{
    public function __construct(
        #[Autowire('%env(int:SQLITE_MMAP_SIZE)%')]
        private readonly int $mmapSize,
    ) {
    }

    public function wrap(Driver $driver): Driver
    {
        if ($this->mmapSize <= 0) {
            return $driver;
        }

        return new class($driver, $this->mmapSize) extends AbstractDriverMiddleware {
            public function __construct(Driver $driver, private readonly int $mmapSize)
            {
                parent::__construct($driver);
            }

            public function connect(array $params): Connection
            {
                $connection = parent::connect($params);
                if (str_contains((string) ($params['driver'] ?? ''), 'sqlite')) {
                    $connection->exec('PRAGMA mmap_size = '.$this->mmapSize);
                }

                return $connection;
            }
        };
    }
}
