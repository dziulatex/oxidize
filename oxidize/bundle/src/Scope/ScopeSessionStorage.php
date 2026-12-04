<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Session\SessionBagInterface;
use Symfony\Component\HttpFoundation\Session\Storage\MetadataBag;
use Symfony\Component\HttpFoundation\Session\Storage\NativeSessionStorage;
use Symfony\Component\HttpFoundation\Session\Storage\SessionStorageInterface;

/**
 * The native session storage of a php-fpm request scope, where the response
 * headers went out with the first frame. Everything is delegated, except a
 * session id regeneration once the headers are sent: NativeSessionStorage
 * refuses it (`headers_sent()`), and PHP's session_regenerate_id() refuses it
 * too, even with `session.use_cookies=0`. Here it is done by hand: the data is
 * encoded, the old session destroyed (`migrate(true)`) or written and closed,
 * the session restarted under a new id and the data decoded into it, then the
 * bags are bound to the new `$_SESSION`. PHP sends no cookie (the scope runs
 * with `session.use_cookies=0`); Symfony's session listener sees the new id
 * and puts its cookie on the Response, which reaches the client through Rust.
 * A `$lifetime` given to regenerate() is not applied there (PHP refuses
 * session ini changes after the headers): the cookie keeps
 * `framework.session.cookie_lifetime`.
 */
final class ScopeSessionStorage implements SessionStorageInterface
{
    public function __construct(private readonly NativeSessionStorage $inner)
    {
    }

    public function inner(): NativeSessionStorage
    {
        return $this->inner;
    }

    /**
     * A scope Rust cut (OXIDIZE_SCOPE_MAX_MS, the graceful shutdown, a
     * dropped request: the channel ended without `end`) must not save what
     * the handler half did to the session: its final frame, with the
     * session cookie, never reaches the client, so a login in progress would
     * move the session to an id the client never learns (security review 2
     * LOW 7). The native session is aborted (PHP writes nothing, also at
     * shutdown); Symfony's session listener then saves nothing. Marks the
     * request with `_oxidize_scope_aborted`.
     */
    public static function discard(Request $request): void
    {
        $request->attributes->set('_oxidize_scope_aborted', true);
        if (\PHP_SESSION_ACTIVE === session_status()) {
            session_abort();
        }
    }

    public function regenerate(bool $destroy = false, ?int $lifetime = null): bool
    {
        if (\PHP_SESSION_ACTIVE !== session_status() || !headers_sent()
            || filter_var(\ini_get('session.use_cookies'), \FILTER_VALIDATE_BOOL)) {
            // Headers not sent yet (or PHP would send the cookie): the native way works.
            return $this->inner->regenerate($destroy, $lifetime);
        }
        if ($destroy) {
            $this->inner->getMetadataBag()->stampNew();
        }
        $data = session_encode();
        if (false === $data) {
            return false;
        }
        // session_create_id() asks the save handler whether an id is taken; a
        // handler without validateId() (\SessionHandler behind Symfony's proxy)
        // claims every id is, so it fails: then a random id of PHP's default form.
        $id = @session_create_id();
        if (false === $id) {
            $id = bin2hex(random_bytes(16));
        }
        if ($destroy ? !session_destroy() : !session_write_close()) {
            return false;
        }
        // A $lifetime is not applied: PHP refuses session ini changes once the
        // headers are sent (the cookie's lifetime is framework.session.cookie_lifetime).
        session_id($id);
        if (!session_start()) {
            return false;
        }
        session_decode($data);
        // The bags still reference the old $_SESSION: bind them to the new one
        // (NativeSessionStorage::loadSession() is protected).
        (fn () => $this->loadSession())->call($this->inner);

        return true;
    }

    public function start(): bool
    {
        return $this->inner->start();
    }

    public function isStarted(): bool
    {
        return $this->inner->isStarted();
    }

    public function getId(): string
    {
        return $this->inner->getId();
    }

    public function setId(string $id): void
    {
        $this->inner->setId($id);
    }

    public function getName(): string
    {
        return $this->inner->getName();
    }

    public function setName(string $name): void
    {
        $this->inner->setName($name);
    }

    public function save(): void
    {
        $this->inner->save();
    }

    public function clear(): void
    {
        $this->inner->clear();
    }

    public function getBag(string $name): SessionBagInterface
    {
        return $this->inner->getBag($name);
    }

    public function registerBag(SessionBagInterface $bag): void
    {
        $this->inner->registerBag($bag);
    }

    public function getMetadataBag(): MetadataBag
    {
        return $this->inner->getMetadataBag();
    }
}
