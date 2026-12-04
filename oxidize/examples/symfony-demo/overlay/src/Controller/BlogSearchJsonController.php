<?php

namespace App\Controller;

use App\Repository\PostRepository;
use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Routing\Attribute\Route;

/**
 * The JSON post search of earlier Symfony Demo versions (BlogController::search()
 * answered XHR requests with this JSON before the Live Component replaced it),
 * restored as the PHP twin of the Rust route `rust_blog_search`.
 * Added by the Oxidize case study overlay.
 */
final class BlogSearchJsonController extends AbstractController
{
    #[Route('/blog/search.json', name: 'blog_search_json', methods: ['GET'])]
    public function __invoke(Request $request, PostRepository $posts): JsonResponse
    {
        $results = [];
        foreach ($posts->findBySearchQuery((string) $request->query->get('q', '')) as $post) {
            $results[] = [
                'title' => $post->getTitle(),
                'date' => $post->getPublishedAt()->format('M d, Y'),
                'author' => $post->getAuthor()->getFullName(),
                'summary' => $post->getSummary(),
                'url' => $this->generateUrl('blog_post', ['slug' => $post->getSlug()]),
            ];
        }

        return $this->json($results);
    }
}
