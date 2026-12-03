<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge;

use Psr\Container\ContainerInterface;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\HttpFoundation\Session\SessionFactoryInterface;
use Symfony\Component\HttpFoundation\Session\FlashBagAwareSessionInterface;
use Symfony\Component\Security\Core\Authentication\Token\Storage\TokenStorageInterface;
use Symfony\Component\Security\Core\Authorization\AuthorizationCheckerInterface;
use Symfony\Component\Serializer\Normalizer\NormalizerInterface;

/**
 * The object Rust calls back into. Never lets an exception escape: Rust gets
 * an envelope, so no PHP exception is left pending inside native code.
 */
final class ServiceBridge
{
    public function __construct(
        private readonly ContainerInterface $services,
        private readonly ?NormalizerInterface $normalizer = null,
        private readonly ?RequestStack $requests = null,
        private readonly ?TokenStorageInterface $tokens = null,
        private readonly ?AuthorizationCheckerInterface $authorization = null,
        private readonly ?SessionFactoryInterface $sessionFactory = null,
        /** @var iterable<Ops\StateOps> */
        private readonly iterable $ops = [],
    ) {
    }

    private ?Request $entered = null;

    /**
     * Fast path: makes `$request` the current request (with a session) for the
     * PHP calls of one Rust handler, outside Symfony's HttpKernel.
     */
    public function enterRequest(Request $request): void
    {
        if (!$request->hasSession() && null !== $this->sessionFactory) {
            $request->setSession($this->sessionFactory->createSession());
        }
        $this->requests?->push($request);
        $this->entered = $request;
    }

    /** Saves a started session and leaves the request entered by enterRequest(). */
    public function leaveRequest(): void
    {
        if (null === $this->entered) {
            return;
        }
        if ($this->entered->hasSession() && $this->entered->getSession()->isStarted()) {
            $this->entered->getSession()->save();
        }
        $this->requests?->pop();
        $this->entered = null;
    }

    /**
     * Access to the state of the current PHP request from Rust: session,
     * request attributes, user, security checks, flash messages.
     *
     * @param list<mixed> $args
     * @return array{ok: bool, value?: mixed, error?: string}
     */
    public function state(string $op, array $args): array
    {
        try {
            return ['ok' => true, 'value' => $this->normalize($this->stateOp($op, $args))];
        } catch (\Throwable $e) {
            return ['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()];
        }
    }

    /** @param list<mixed> $args */
    private function stateOp(string $op, array $args): mixed
    {
        $request = $this->requests?->getCurrentRequest();
        $session = static function () use ($request) {
            if (null === $request || !$request->hasSession()) {
                throw new \LogicException('There is no session for the current request.');
            }

            return $request->getSession();
        };

        return match ($op) {
            'session.get' => $session()->get((string) $args[0], $args[1] ?? null),
            'session.set' => $session()->set((string) $args[0], $args[1] ?? null),
            'session.remove' => $session()->remove((string) $args[0]),
            'session.all' => $session()->all(),
            'attributes.get' => $request?->attributes->get((string) $args[0]),
            'attributes.set' => $request?->attributes->set((string) $args[0], $args[1] ?? null),
            'user' => $this->user(),
            'is_granted' => $this->authorization?->isGranted((string) $args[0], $args[1] ?? null)
                ?? throw new \LogicException('Install symfony/security-bundle to use is_granted from Rust.'),
            'flash.add' => ($s = $session()) instanceof FlashBagAwareSessionInterface
                ? $s->getFlashBag()->add((string) $args[0], $args[1] ?? '')
                : throw new \LogicException('The session has no flash bag.'),
            default => $this->extraOp($op, $args),
        };
    }

    /** @param list<mixed> $args */
    private function extraOp(string $op, array $args): mixed
    {
        foreach ($this->ops as $ops) {
            if ($ops->supports($op)) {
                return $ops->run($op, $args);
            }
        }

        throw new \InvalidArgumentException(\sprintf('Unknown state operation "%s".', $op));
    }

    /** @return array{identifier: string, roles: list<string>}|null */
    public function user(): ?array
    {
        $user = $this->tokens?->getToken()?->getUser();

        return null === $user ? null : ['identifier' => $user->getUserIdentifier(), 'roles' => array_values($user->getRoles())];
    }

    public function has(string $id): bool
    {
        return $this->services->has($id);
    }

    /**
     * @param list<mixed> $args
     * @return array{ok: bool, value?: mixed, error?: string}
     */
    public function call(string $id, string $method, array $args): array
    {
        try {
            $service = $this->services->get($id);
            if (!\is_callable([$service, $method])) {
                return ['ok' => false, 'error' => \sprintf('Method %s::%s() does not exist or is not public', get_debug_type($service), $method)];
            }

            return ['ok' => true, 'value' => $this->normalize($service->$method(...$args))];
        } catch (\Throwable $e) {
            return ['ok' => false, 'error' => get_debug_type($e).': '.$e->getMessage()];
        }
    }

    /** Converts a PHP value to plain data (arrays and scalars) for Rust. */
    public function normalize(mixed $value): mixed
    {
        if (\is_array($value)) {
            return array_map($this->normalize(...), $value);
        }
        if ($value instanceof \BackedEnum) {
            return $value->value;
        }
        if ($value instanceof \DateTimeInterface) {
            return $value->format(\DateTimeInterface::RFC3339_EXTENDED);
        }
        if ($value instanceof \JsonSerializable) {
            return $this->normalize($value->jsonSerialize());
        }
        if (\is_object($value)) {
            return $this->normalizer?->normalize($value) ?? $this->normalize(get_object_vars($value));
        }

        return $value;
    }
}
