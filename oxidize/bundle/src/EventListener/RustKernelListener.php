<?php

declare(strict_types=1);

namespace Oxidize\Bundle\EventListener;

use Oxidize\Bundle\Bridge\RequestPacker;
use Oxidize\Bundle\Bridge\ServiceBridge;
use Oxidize\Bundle\Kernel\RustKernel;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Event\RequestEvent;
use Symfony\Component\HttpKernel\Event\ResponseEvent;

/**
 * One instance per Rust `#[listener]`, registered by ListenersPass. Main requests only.
 */
final class RustKernelListener
{
    public function __construct(
        private readonly string $name,
        private readonly RustKernel $kernel,
        private readonly ServiceBridge $bridge,
        private readonly RequestPacker $packer,
    ) {
    }

    public function onRequest(RequestEvent $event): void
    {
        // A request scope (oxidize-embed) serves a native Rust route: the Rust
        // server already ran the Rust listeners around it.
        if (!$event->isMainRequest() || $event->getRequest()->attributes->get('_oxidize_scope')) {
            return;
        }
        $res = $this->kernel->onRequest($this->name, $this->packer->request($event->getRequest()), $this->bridge);
        if (null !== $res) {
            $event->setResponse(new Response($res['body'], $res['status'], $res['headers']));
        }
    }

    public function onResponse(ResponseEvent $event): void
    {
        if (!$event->isMainRequest() || $event->getRequest()->attributes->get('_oxidize_scope')) {
            return;
        }
        $before = $this->packer->response($event->getResponse());
        if (null === $before) {
            return; // streamed or binary file responses are not passed to Rust
        }
        $after = $this->kernel->onResponse($this->name, $this->packer->request($event->getRequest()), $before, $this->bridge);
        $this->packer->apply($after, $before, $event->getResponse());
    }
}
