<?php

declare(strict_types=1);

namespace App\Controller;

use App\Service\FatalProbe;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Routing\Attribute\Route;

/** The PHP twin of `rust_fatal`: the same failure with no Rust frame on the stack. */
final class PhpFatalController
{
    #[Route('/php/fatal/{how}', name: 'php_fatal', methods: ['GET'])]
    public function __invoke(string $how, FatalProbe $probe): Response
    {
        return new Response($probe->die($how));
    }
}
