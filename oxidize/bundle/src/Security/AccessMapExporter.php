<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Security;

use Symfony\Component\HttpFoundation\ChainRequestMatcher;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\RequestMatcher\MethodRequestMatcher;
use Symfony\Component\HttpFoundation\RequestMatcher\PathRequestMatcher;
use Symfony\Component\HttpFoundation\RequestMatcherInterface;
use Symfony\Component\Security\Http\AccessMap;

/**
 * Mode B: the `access_control` rules, for the Rust server to decide which
 * native requests must pass Symfony's firewall before their handler runs.
 *
 * Each rule becomes `{path: ?regex, methods: list, uncertain: bool, public:
 * bool}` in Symfony's order (the first matching rule decides). `path` is the
 * PathRequestMatcher regex (matched against the rawurldecoded path),
 * `methods` the MethodRequestMatcher methods. Anything the Rust server cannot
 * evaluate (host, ips, port, scheme, attributes, request_matcher services,
 * expressions, a custom access map) makes the rule `uncertain`: Rust then
 * treats it as matching, so it fails closed. A rule is `public` only when
 * every attribute is PUBLIC_ACCESS and it requires no channel (the legacy
 * IS_AUTHENTICATED_ANONYMOUSLY has no voter since Symfony 6: Symfony denies
 * it, so it is not public).
 *
 * `dotall` says whether this Symfony's PathRequestMatcher matches with the
 * `s` flag (`.` matches a newline): newer 7.4 releases do, older ones do not,
 * so it is probed on the installed matcher rather than assumed.
 */
final class AccessMapExporter
{
    private const PUBLIC = ['PUBLIC_ACCESS'];

    public function __construct(private readonly ?object $accessMap = null, private readonly ?bool $dotall = null)
    {
    }

    /** @return array{version: int, dotall: bool, rules: list<array{path: ?string, methods: list<string>, uncertain: bool, public: bool}>} */
    public function export(): array
    {
        $dotall = $this->dotall ?? self::probeDotall();
        if (null === $this->accessMap) {
            return ['version' => 1, 'dotall' => $dotall, 'rules' => []]; // no security: nothing to enforce
        }
        if (!$this->accessMap instanceof AccessMap) {
            return ['version' => 1, 'dotall' => $dotall, 'rules' => [self::uncertain()]];
        }
        $rules = [];
        foreach ((fn () => $this->map)->call($this->accessMap) as [$matcher, $attributes, $channel]) {
            $rule = self::matcher($matcher);
            $rule['public'] = null === $channel && [] !== $attributes
                && [] === array_filter($attributes, static fn ($a) => !\is_string($a) || !\in_array($a, self::PUBLIC, true));
            $rules[] = $rule;
        }

        return ['version' => 1, 'dotall' => $dotall, 'rules' => $rules];
    }

    /**
     * Whether a PathRequestMatcher (of this class) lets `.` match a newline.
     *
     * @param class-string<PathRequestMatcher> $matcher
     */
    public static function probeDotall(string $matcher = PathRequestMatcher::class): bool
    {
        return (new $matcher('^/a.b$'))->matches(Request::create('/a%0Ab'));
    }

    /** @return array{path: ?string, methods: list<string>, uncertain: bool} */
    private static function matcher(?RequestMatcherInterface $matcher): array
    {
        $rule = ['path' => null, 'methods' => [], 'uncertain' => false];
        if (null === $matcher) {
            return $rule; // matches every request
        }
        $parts = $matcher instanceof ChainRequestMatcher ? (fn () => $this->matchers)->call($matcher) : [$matcher];
        foreach ($parts as $part) {
            if ($part instanceof PathRequestMatcher && null === $rule['path']) {
                $rule['path'] = (string) (fn () => $this->regexp)->call($part);
            } elseif ($part instanceof MethodRequestMatcher) {
                $rule['methods'] = array_values(array_map('strtoupper', (fn () => $this->methods)->call($part)));
            } else {
                $rule['uncertain'] = true;
            }
        }

        return $rule;
    }

    /** @return array{path: null, methods: list<string>, uncertain: true, public: false} */
    private static function uncertain(): array
    {
        return ['path' => null, 'methods' => [], 'uncertain' => true, 'public' => false];
    }
}
