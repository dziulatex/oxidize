<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Bridge\Ops;

use Twig\Environment;

/** `ctx.render(template, context)`: renders a Twig template with the app's environment. */
final class TwigOps implements StateOps
{
    public function __construct(private readonly ?Environment $twig = null)
    {
    }

    public function supports(string $op): bool
    {
        return 'twig.render' === $op;
    }

    public function run(string $op, array $args): mixed
    {
        if (null === $this->twig) {
            throw new \LogicException('Install symfony/twig-bundle to render templates from Rust.');
        }
        $context = $args[1] ?? [];

        return $this->twig->render((string) $args[0], \is_array($context) ? $context : []);
    }
}
