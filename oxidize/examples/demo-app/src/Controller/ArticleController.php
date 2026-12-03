<?php

declare(strict_types=1);

namespace App\Controller;

use Oxidize\Bundle\Service\RustFunctions;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Routing\Attribute\Route;
use Twig\Environment;

/** PHP code and Twig templates calling Rust functions. */
final class ArticleController
{
    public function __construct(private readonly RustFunctions $rust, private readonly Environment $twig)
    {
    }

    #[Route('/php/slug/{title}', name: 'php_slug', methods: ['GET'])]
    public function slug(string $title): JsonResponse
    {
        return new JsonResponse(['slug' => $this->rust->slugify($title)]);
    }

    #[Route('/php/article', name: 'php_article', methods: ['GET'])]
    public function article(): Response
    {
        return new Response($this->twig->render('article.html.twig', ['title' => 'Rust Inside Symfony!', 'cents' => 1999]));
    }
}
