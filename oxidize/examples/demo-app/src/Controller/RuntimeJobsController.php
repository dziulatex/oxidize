<?php

declare(strict_types=1);

namespace App\Controller;

use App\Message\RuntimeJob;
use App\Service\JobStore;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\Messenger\MessageBusInterface;
use Symfony\Component\Routing\Attribute\Route;

/** Producer side of tests/messenger_e2e.sh: dispatches RuntimeJob messages to the async transport. */
final class RuntimeJobsController
{
    public function __construct(private readonly MessageBusInterface $bus, private readonly JobStore $store)
    {
    }

    #[Route('/php/jobs', name: 'php_jobs_dispatch', methods: ['POST'])]
    public function dispatch(Request $request): JsonResponse
    {
        $start = $request->query->getInt('start', 1);
        $count = min($request->query->getInt('count', 1), 10_000);
        $mode = $request->query->getString('mode', 'ok');
        for ($id = $start; $id < $start + $count; ++$id) {
            $this->bus->dispatch(new RuntimeJob($id, $mode, 'payload-'.$id));
        }

        return new JsonResponse(['dispatched' => $count]);
    }

    #[Route('/php/jobs', name: 'php_jobs_stats', methods: ['GET'])]
    public function stats(Request $request): JsonResponse
    {
        $out = $this->store->stats();
        // Incremented by the Rust handler in the consumer process (oxidize::shared).
        $out['shared_handled'] = (int) (\Oxidize\Shared::get('runtimes:jobs-handled') ?? 0);
        if ($request->query->getBoolean('results')) {
            $out['rows'] = $this->store->results();
        }

        return new JsonResponse($out);
    }
}
