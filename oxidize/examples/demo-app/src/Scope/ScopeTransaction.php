<?php

declare(strict_types=1);

namespace App\Scope;

use Doctrine\DBAL\Connection;
use Doctrine\DBAL\DriverManager;
use Oxidize\Bundle\Attribute\AsRustService;
use Symfony\Component\DependencyInjection\Attribute\Autowire;
use Symfony\Contracts\Service\ResetInterface;

/**
 * A DBAL transaction spread over several calls of one Rust request (sqlite,
 * so the test needs no database server). A transaction left open when the
 * request ends is rolled back by the services reset.
 */
#[AsRustService]
final class ScopeTransaction implements ResetInterface
{
    private ?Connection $connection = null;

    public function __construct(#[Autowire('%kernel.project_dir%/var/scope-test.sqlite')] private readonly string $path)
    {
    }

    private function db(): Connection
    {
        if (null === $this->connection) {
            $this->connection = DriverManager::getConnection(['driver' => 'pdo_sqlite', 'path' => $this->path]);
            $this->connection->executeStatement('CREATE TABLE IF NOT EXISTS scope_rows (v TEXT NOT NULL)');
        }

        return $this->connection;
    }

    public function begin(): bool
    {
        $this->db()->beginTransaction();

        return true;
    }

    public function insert(string $value): int
    {
        return (int) $this->db()->insert('scope_rows', ['v' => $value]);
    }

    public function inTransaction(): bool
    {
        return null !== $this->connection && $this->connection->isTransactionActive();
    }

    public function rollback(): bool
    {
        $this->db()->rollBack();

        return true;
    }

    public function commit(): bool
    {
        $this->db()->commit();

        return true;
    }

    public function count(string $value): int
    {
        return (int) $this->db()->fetchOne('SELECT COUNT(*) FROM scope_rows WHERE v = ?', [$value]);
    }

    public function reset(): void
    {
        if ($this->inTransaction()) {
            $this->connection->rollBack();
        }
    }
}
