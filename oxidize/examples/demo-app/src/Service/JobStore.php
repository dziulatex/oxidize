<?php

declare(strict_types=1);

namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;
use Symfony\Component\DependencyInjection\Attribute\Autowire;

/**
 * What the Rust Messenger/Scheduler handlers did, in SQLite (plain PDO), so that
 * a test outside the worker process can check it. Used by tests/.
 */
#[AsRustService]
final class JobStore
{
    private ?\PDO $pdo = null;

    public function __construct(
        #[Autowire('%env(resolve:RUNTIMES_DB)%')] private readonly string $path,
    ) {
    }

    public function attempt(int $id): int
    {
        $this->db()->prepare('INSERT INTO attempts (id, n) VALUES (?, 1) ON CONFLICT(id) DO UPDATE SET n = n + 1')->execute([$id]);
        $q = $this->db()->prepare('SELECT n FROM attempts WHERE id = ?');
        $q->execute([$id]);

        return (int) $q->fetchColumn();
    }

    /** @param array<string, mixed> $result */
    public function save(int $id, array $result, int $pid): bool
    {
        return $this->db()->prepare('INSERT OR REPLACE INTO results (id, result, pid) VALUES (?, ?, ?)')
            ->execute([$id, json_encode($result, \JSON_THROW_ON_ERROR), $pid]);
    }

    public function tick(int $pid): int
    {
        $this->db()->prepare('INSERT INTO ticks (pid, at) VALUES (?, ?)')->execute([$pid, microtime(true)]);

        return (int) $this->db()->query('SELECT COUNT(*) FROM ticks')->fetchColumn();
    }

    /** @return array{results: int, attempts: int, ticks: int} */
    public function stats(): array
    {
        $count = fn (string $sql) => (int) $this->db()->query($sql)->fetchColumn();

        return [
            'results' => $count('SELECT COUNT(*) FROM results'),
            'attempts' => $count('SELECT COALESCE(SUM(n), 0) FROM attempts'),
            'ticks' => $count('SELECT COUNT(*) FROM ticks'),
        ];
    }

    /** @return array<int, array{result: array<string, mixed>, pid: int}> */
    public function results(): array
    {
        $out = [];
        foreach ($this->db()->query('SELECT id, result, pid FROM results ORDER BY id') as $row) {
            $out[(int) $row['id']] = ['result' => json_decode($row['result'], true), 'pid' => (int) $row['pid']];
        }

        return $out;
    }

    private function db(): \PDO
    {
        if (null === $this->pdo) {
            $this->pdo = new \PDO('sqlite:'.$this->path, options: [\PDO::ATTR_ERRMODE => \PDO::ERRMODE_EXCEPTION]);
            $this->pdo->exec('PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;
                CREATE TABLE IF NOT EXISTS attempts (id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS results (id INTEGER PRIMARY KEY, result TEXT NOT NULL, pid INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS ticks (pid INTEGER NOT NULL, at REAL NOT NULL);');
        }

        return $this->pdo;
    }
}
