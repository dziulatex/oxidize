<?php

declare(strict_types=1);

namespace App\Controller;

use Doctrine\DBAL\Connection;
use Oxidize\Bundle\Service\RustFunctions;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\Attribute\Route;

/**
 * One transaction across PHP and Rust (mode A): PHP opens it, a Rust #[rust_fn]
 * inserts through ctx.dbal() on the same connection, PHP rolls it back.
 */
final class PhpNotesController
{
    #[Route('/php/notes/shared-rollback/{text}', methods: ['POST'])]
    public function __invoke(string $text, Connection $db, RustFunctions $rust): JsonResponse
    {
        $rust->call('ensure_notes_table');
        $db->beginTransaction();
        $rust->call('add_note', [$text]);
        $inside = (int) $db->fetchOne('SELECT COUNT(*) FROM notes WHERE text = ?', [$text]);
        $db->rollBack();
        $after = (int) $db->fetchOne('SELECT COUNT(*) FROM notes WHERE text = ?', [$text]);

        return new JsonResponse(['inside_transaction' => $inside, 'after_rollback' => $after]);
    }
}
