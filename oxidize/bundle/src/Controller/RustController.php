<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Controller;

use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Security\Core\Exception\AccessDeniedException;

/**
 * Generic controller for every Rust route: security check, request packing, dispatch.
 */
final class RustController
{
    public function __construct(
        private readonly RustKernel $kernel,
        private readonly ServiceBridge $bridge,
        private readonly RequestPacker $packer,
        private readonly ?AuthorizationCheckerInterface $authorization = null,
    ) {
    }

    public function __invoke(Request $request): Response
    {
        $route = (string) $request->attributes->get('_oxidize_handler');
        $required = (array) $request->attributes->get('_oxidize_is_granted', []);
        $this->denyUnlessGranted($required);

        $result = $this->kernel->handle($route, $this->packer->request($request), $this->bridge);

        return new Response($result['body'], $result['status'], $result['headers']);
    }

    /** @param list<string> $attributes */
    private function denyUnlessGranted(array $attributes): void
    {
        if ([] === $attributes) {
            return;
        }
        if (null === $this->authorization) {
            throw new \LogicException('A Rust route uses #[is_granted], install symfony/security-bundle.');
        }
        foreach ($attributes as $attribute) {
            if (!$this->authorization->isGranted($attribute)) {
                $e = new AccessDeniedException();
                $e->setAttributes([$attribute]);
                throw $e;
            }
        }
    }
}
