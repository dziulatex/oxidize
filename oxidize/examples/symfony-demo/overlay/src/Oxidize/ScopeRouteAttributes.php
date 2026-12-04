<?php

namespace App\Oxidize;

use Oxidize\Bundle\Attribute\AsRustService;
use Symfony\Component\HttpFoundation\RequestStack;
use Symfony\Component\Translation\LocaleSwitcher;

/**
 * Workaround for a mode B gap, called by the Rust handlers before they render
 * (handlers.rs, restore_route_attributes()): the php-fpm request scope presets
 * `_controller` and `_route`, so Symfony's router never matches the request and
 * it has no `_route_params`, no `_locale`, and the LocaleListener keeps the
 * default locale. Templates that link to the current route (the Demo's
 * language selector) then fail, and pages render in the default locale.
 * This puts back what the router and the LocaleListener would have set.
 * Added by the Oxidize case study overlay.
 */
#[AsRustService]
final class ScopeRouteAttributes
{
    public function __construct(
        private readonly RequestStack $requests,
        private readonly LocaleSwitcher $locales,
    ) {
    }

    /**
     * @param array<string, string> $params the route placeholders, without _locale
     *
     * @return bool whether the request is a mode B request scope (mode A: nothing to do)
     */
    public function restore(string $locale, array $params): bool
    {
        $request = $this->requests->getMainRequest();
        if (true !== $request?->attributes->get('_oxidize_scope')) {
            return false;
        }
        $params['_locale'] = $locale;
        $request->attributes->add($params);
        $request->attributes->set('_route_params', $params);
        $request->setLocale($locale);
        $this->locales->setLocale($locale);

        return true;
    }
}
