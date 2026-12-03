<?php

declare(strict_types=1);

namespace App\MessageHandler\Interop;

use Doctrine\DBAL\Connection;
use Doctrine\DBAL\Platforms\PostgreSQLPlatform;

/**
 * The `interop_log` table: one row per handled message, written by PHP and Rust handlers alike,
 * so the E2E can check who handled what.
 */
final class InteropLog
{
    public function __construct(private readonly Connection $connection)
    {
    }

    public function setup(): void
    {
        $id = $this->connection->getDatabasePlatform() instanceof PostgreSQLPlatform
            ? 'id SERIAL PRIMARY KEY'
            : 'id INTEGER PRIMARY KEY AUTOINCREMENT';
        $this->connection->executeStatement(<<<SQL
            CREATE TABLE IF NOT EXISTS interop_log (
                {$id},
                handled_by VARCHAR(16) NOT NULL,
                message VARCHAR(255) NOT NULL,
                payload TEXT NOT NULL,
                retry_count INTEGER NOT NULL DEFAULT 0,
                created_at VARCHAR(32) NOT NULL
            )
            SQL);
    }

    public function record(string $message, array $payload, int $retryCount = 0): void
    {
        $this->connection->insert('interop_log', [
            'handled_by' => 'php',
            'message' => $message,
            'payload' => json_encode($payload, \JSON_THROW_ON_ERROR | \JSON_UNESCAPED_SLASHES),
            'retry_count' => $retryCount,
            'created_at' => (new \DateTimeImmutable('now', new \DateTimeZone('UTC')))->format('Y-m-d H:i:s.v'),
        ]);
    }
}
