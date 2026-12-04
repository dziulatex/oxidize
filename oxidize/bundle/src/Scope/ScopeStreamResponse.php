<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

use Symfony\Component\HttpFoundation\Response;

/**
 * The response of a php-fpm request scope once its stream started (see
 * FpmScopeListener): the headers went out with the first frame and the final
 * status and headers travel in the `finished` frame, so sending headers again
 * is skipped. Symfony's Response::sendHeaders() would call header() after
 * the headers were sent: a deprecation on Symfony 7.4 and a PHP warning
 * ("headers already sent") on Symfony 8, once per native request.
 */
final class ScopeStreamResponse extends Response
{
    public function sendHeaders(?int $statusCode = null): static
    {
        return $this;
    }
}
