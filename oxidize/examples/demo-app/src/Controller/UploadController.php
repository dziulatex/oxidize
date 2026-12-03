<?php

declare(strict_types=1);

namespace App\Controller;

use Symfony\Component\HttpFoundation\File\UploadedFile;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Routing\Attribute\Route;

/** Echoes a multipart upload (oxidize-embed's multipart support). */
final class UploadController
{
    #[Route('/php/upload', name: 'php_upload', methods: ['POST'])]
    public function __invoke(Request $request): JsonResponse
    {
        $files = [];
        $all = $request->files->all();
        array_walk_recursive($all, static function (mixed $file, string|int $key) use (&$files): void {
            if ($file instanceof UploadedFile) {
                $files[] = ['field' => $key, 'name' => $file->getClientOriginalName(), 'type' => $file->getClientMimeType(),
                    'size' => $file->getSize(), 'sha1' => sha1_file($file->getPathname()), 'valid' => $file->isValid()];
            }
        });

        return new JsonResponse(['fields' => $request->request->all(), 'files' => $files, 'keys' => array_keys($all)]);
    }
}
