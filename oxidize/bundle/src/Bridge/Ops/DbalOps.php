<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Doctrine\DBAL\Connection;

/**
 * Doctrine DBAL from Rust (`ctx.dbal()`): SQL runs on the app's Connection object,
 * so in mode A it shares Doctrine's connection and open transaction. Parameters
 * are a list (`?`) or a map (`:name`).
 */
final class DbalOps implements StateOps
{
    public function __construct(private readonly ?Connection $connection = null)
    {
    }

    public function supports(string $op): bool
    {
        return str_starts_with($op, 'dbal.');
    }

    public function run(string $op, array $args): mixed
    {
        $c = $this->connection ?? throw new \LogicException('No DBAL connection: install doctrine/dbal (or the Doctrine bundle) and set oxidize.dbal_connection.');
        $params = \is_array($args[1] ?? null) ? $args[1] : [];

        return match ($op) {
            'dbal.execute' => $c->executeStatement((string) $args[0], $params),
            'dbal.fetch_all' => $c->fetchAllAssociative((string) $args[0], $params),
            'dbal.begin' => $this->begin($c),
            'dbal.commit' => $this->commit($c),
            'dbal.rollback' => $this->rollBack($c),
            'dbal.in_transaction' => $c->isTransactionActive(),
            default => throw new \InvalidArgumentException(\sprintf('Unknown DBAL operation "%s".', $op)),
        };
    }

    private function begin(Connection $c): int
    {
        $c->beginTransaction();

        return $c->getTransactionNestingLevel();
    }

    private function commit(Connection $c): int
    {
        $c->commit();

        return $c->getTransactionNestingLevel();
    }

    private function rollBack(Connection $c): int
    {
        $c->rollBack();

        return $c->getTransactionNestingLevel();
    }
}
