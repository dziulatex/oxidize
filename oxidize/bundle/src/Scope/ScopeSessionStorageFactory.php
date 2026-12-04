<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Session\Storage\NativeSessionStorage;
use Symfony\Component\HttpFoundation\Session\Storage\SessionStorageFactoryInterface;
use Symfony\Component\HttpFoundation\Session\Storage\SessionStorageInterface;

/**
 * Decorates `session.storage.factory`: in a php-fpm request scope (the main
 * request carries `_oxidize_scope_fpm`) a native storage is wrapped in
 * ScopeSessionStorage, so `migrate()` / `regenerate()` work after the scope
 * sent its headers. Every other request gets the inner factory's storage as is.
 */
final class ScopeSessionStorageFactory implements SessionStorageFactoryInterface
{
    public function __construct(private readonly SessionStorageFactoryInterface $inner)
    {
    }

    public function createStorage(?Request $request): SessionStorageInterface
    {
        $storage = $this->inner->createStorage($request);
        if (true === $request?->attributes->get('_oxidize_scope_fpm') && $storage instanceof NativeSessionStorage) {
            return new ScopeSessionStorage($storage);
        }

        return $storage;
    }
}
