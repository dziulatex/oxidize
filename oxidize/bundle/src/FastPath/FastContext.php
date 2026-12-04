<?php

declare(strict_types=1);

namespace Oxidize\Bundle\FastPath;

use Oxidize\Bundle\Bridge\ServiceBridge;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\HttpKernelInterface;
use Symfony\Component\HttpKernel\KernelInterface;
use Symfony\Component\HttpKernel\TerminableInterface;

/**
 * Per-request lazy Symfony: the kernel boots on first need, and every PHP call
 * of the fast request then shares one container, one Request and one session.
 */
final class FastContext
{
    private ?KernelInterface $kernel = null;
    private ?Request $request = null;
    private bool $entered = false;
    private bool $firewallRan = false;
    /** @var array{identifier: string, roles: list<string>}|null */
    private ?array $user = null;
    /** @var array{Request, Response}|null */
    private ?array $terminate = null;

    private bool $booted = false;

    /**
     * @param KernelInterface $unbooted  constructed by the front controller, booted on first need
     * @param string          $route     the fast route about to run: Symfony must match the same one
     * @param list<string>    $isGranted its #[is_granted] attributes
     */
    public function __construct(
        private readonly KernelInterface $unbooted,
        private readonly string $route = '',
        private readonly array $isGranted = [],
    ) {
    }

    public function kernel(): KernelInterface
    {
        if (!$this->booted) {
            $this->unbooted->boot();
            $this->kernel = $this->unbooted;
            $this->booted = true;
        }

        return $this->unbooted;
    }

    public function request(): Request
    {
        return $this->request ??= Request::createFromGlobals();
    }

    public function serviceBridge(): ServiceBridge
    {
        $bridge = $this->kernel()->getContainer()->get('oxidize.service_bridge');
        \assert($bridge instanceof ServiceBridge);
        if (!$this->entered) {
            $bridge->enterRequest($this->request());
            $this->entered = true;
        }

        return $bridge;
    }

    public function bridge(): LazyBridge
    {
        return new LazyBridge($this);
    }

    /**
     * Runs Symfony's router + firewall for the real request (AuthorizeListener
     * stops before the controller). Returns null when granted, or Symfony's
     * own denial response (401, 403, login redirect) to send as is.
     */
    public function authorize(): ?Response
    {
        $this->firewallRan = true;
        $request = $this->request()->duplicate();
        $request->attributes->set('_oxidize_authorize', true);
        // AuthorizeListener refuses when Symfony matches another route for this URL.
        $request->attributes->set('_oxidize_expected_route', $this->route);
        $request->attributes->set('_oxidize_expected_is_granted', $this->isGranted);
        $response = $this->kernel()->handle($request, HttpKernelInterface::MAIN_REQUEST, true);
        $this->terminate = [$request, $response];
        $data = 200 === $response->getStatusCode() ? json_decode((string) $response->getContent(), true) : null;
        // Only AuthorizeListener sets the attribute: no other 200 {"granted": true} counts.
        if (true === $request->attributes->get('_oxidize_granted') && \is_array($data) && true === ($data['granted'] ?? false)) {
            $this->user = $data['user'] ?? null;

            return null;
        }

        return $response;
    }

    public function firewallRan(): bool
    {
        return $this->firewallRan;
    }

    /** @return array{identifier: string, roles: list<string>}|null */
    public function knownUser(): ?array
    {
        return $this->user;
    }

    public function finish(): void
    {
        if ($this->entered && null !== $this->kernel) {
            $bridge = $this->kernel->getContainer()->get('oxidize.service_bridge');
            \assert($bridge instanceof ServiceBridge);
            $bridge->leaveRequest();
        }
        if (null !== $this->terminate && $this->kernel instanceof TerminableInterface) {
            $this->kernel->terminate(...$this->terminate);
        }
    }
}
