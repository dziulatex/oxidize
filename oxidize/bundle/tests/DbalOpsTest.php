<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Tests;

use Doctrine\DBAL\Connection;
use Doctrine\DBAL\DriverManager;
use Oxidize\Bundle\Bridge\Ops\DbalOps;
use Oxidize\Bundle\Bridge\ServiceBridge;
use PHPUnit\Framework\TestCase;
use Symfony\Component\DependencyInjection\ServiceLocator;

final class DbalOpsTest extends TestCase
{
    private Connection $conn;
    private ServiceBridge $bridge;

    protected function setUp(): void
    {
        $this->conn = DriverManager::getConnection(['driver' => 'pdo_sqlite', 'memory' => true]);
        $this->conn->executeStatement('CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT NOT NULL)');
        $this->bridge = new ServiceBridge(new ServiceLocator([]), ops: [new DbalOps($this->conn)]);
    }

    private function ok(string $op, array $args = []): mixed
    {
        $out = $this->bridge->state($op, $args);
        self::assertTrue($out['ok'], $out['error'] ?? '');

        return $out['value'];
    }

    public function testExecuteAndFetchWithPositionalAndNamedParams(): void
    {
        self::assertSame(1, $this->ok('dbal.execute', ['INSERT INTO notes (text) VALUES (?)', ['a']]));
        self::assertSame(1, $this->ok('dbal.execute', ['INSERT INTO notes (text) VALUES (:t)', ['t' => 'b']]));
        self::assertSame([['id' => 1, 'text' => 'a'], ['id' => 2, 'text' => 'b']], $this->ok('dbal.fetch_all', ['SELECT * FROM notes ORDER BY id', []]));
        self::assertSame([['text' => 'b']], $this->ok('dbal.fetch_all', ['SELECT text FROM notes WHERE id = ?', [2]]));
    }

    public function testTransactionsShareTheConnection(): void
    {
        $this->conn->beginTransaction(); // opened by PHP code
        self::assertTrue($this->ok('dbal.in_transaction'));
        $this->ok('dbal.execute', ['INSERT INTO notes (text) VALUES (?)', ['inside']]);
        self::assertSame(2, $this->ok('dbal.begin'), 'nested (savepoint)');
        self::assertSame(1, $this->ok('dbal.rollback'));
        $this->conn->rollBack();
        self::assertSame([], $this->ok('dbal.fetch_all', ['SELECT * FROM notes', []]));
        self::assertSame(1, $this->ok('dbal.begin'));
        $this->ok('dbal.execute', ['INSERT INTO notes (text) VALUES (?)', ['kept']]);
        self::assertSame(0, $this->ok('dbal.commit'));
        self::assertSame(1, (int) $this->conn->fetchOne('SELECT COUNT(*) FROM notes'));
    }

    public function testErrors(): void
    {
        self::assertStringContainsString('no such table', $this->bridge->state('dbal.execute', ['DELETE FROM nope', []])['error']);
        self::assertStringContainsString('Unknown DBAL operation', $this->bridge->state('dbal.nope', [])['error']);
        $bare = new ServiceBridge(new ServiceLocator([]), ops: [new DbalOps()]);
        self::assertStringContainsString('No DBAL connection', $bare->state('dbal.execute', ['SELECT 1', []])['error']);
    }
}
