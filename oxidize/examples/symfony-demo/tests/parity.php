<?php

/*
 * Functional parity of the Symfony Demo case study: every ported endpoint is
 * requested on its PHP route (mode A front, the reference) and on its Rust
 * route in mode A, mode B (Doctrine via ctx.dbal()) and mode B with the native
 * SQLite reads; status, the headers that matter and the body must be
 * equivalent. Then the mode B session checks: login and CSRF through the PHP
 * fallback, a native route behind access_control, flash messages across both.
 *
 *   php parity.php            (bases from SDEMO_A, SDEMO_B, SDEMO_BN)
 *
 * Bodies are compared semantically: JSON decoded, XML canonicalized (the
 * channel's <pubDate> is "now" and is dropped), HTML through DOM after three
 * normalizations that follow from the Rust route having another route name than
 * its PHP twin (see normalize_html()). The `oxidize.replace` toggle, which
 * keeps the PHP route name, needs none of them.
 */

$bases = [
    'A' => getenv('SDEMO_A') ?: 'http://127.0.0.1:58189',
    'B' => getenv('SDEMO_B') ?: 'http://127.0.0.1:58190',
    'BN' => getenv('SDEMO_BN') ?: 'http://127.0.0.1:58191',
];
$failures = 0;
$gaps = 0;
$checks = 0;

function http(string $method, string $url, array $o = []): array
{
    $c = curl_init($url);
    $headers = $o['headers'] ?? [];
    curl_setopt_array($c, [
        CURLOPT_CUSTOMREQUEST => $method,
        CURLOPT_RETURNTRANSFER => true,
        CURLOPT_HEADER => true,
        CURLOPT_FOLLOWLOCATION => false,
        CURLOPT_TIMEOUT => 30,
        CURLOPT_HTTPHEADER => $headers,
    ]);
    if (isset($o['jar'])) {
        curl_setopt($c, CURLOPT_COOKIEFILE, $o['jar']);
        curl_setopt($c, CURLOPT_COOKIEJAR, $o['jar']);
    }
    if (isset($o['form'])) {
        curl_setopt($c, CURLOPT_POSTFIELDS, http_build_query($o['form']));
        // As a browser does: the Demo uses Symfony's stateless CSRF tokens, which
        // accept a same-origin Origin header (the JS double-submit cookie is not run here).
        $headers[] = 'Origin: '.preg_replace('#^(https?://[^/]+).*$#', '$1', $url);
        curl_setopt($c, CURLOPT_HTTPHEADER, $headers);
    }
    $raw = curl_exec($c);
    if (false === $raw) {
        throw new RuntimeException("$method $url: ".curl_error($c));
    }
    $size = curl_getinfo($c, CURLINFO_HEADER_SIZE);
    $status = curl_getinfo($c, CURLINFO_RESPONSE_CODE);
    $h = [];
    foreach (explode("\r\n", substr($raw, 0, $size)) as $line) {
        if (str_contains($line, ':')) {
            [$k, $v] = explode(':', $line, 2);
            $h[strtolower(trim($k))][] = trim($v);
        }
    }
    unset($c); // closes the handle and flushes the cookie jar

    return ['status' => $status, 'headers' => $h, 'body' => substr($raw, $size)];
}

function header_of(array $r, string $name): ?string
{
    return isset($r['headers'][$name]) ? unhost(implode(', ', $r['headers'][$name])) : null;
}

/** Absolute URLs carry the front's port (each front listens on its own). */
function unhost(string $s): string
{
    return preg_replace('#http://127\.0\.0\.1(:\d+)?#', 'http://HOST', $s);
}

function check(bool $ok, string $what, string $detail = ''): void
{
    global $failures, $checks;
    ++$checks;
    echo ($ok ? 'ok   ' : 'FAIL ').$what."\n";
    if (!$ok) {
        ++$failures;
        if ('' !== $detail) {
            echo '     '.str_replace("\n", "\n     ", rtrim($detail))."\n";
        }
    }
}

function normalize_json(string $body): string
{
    return json_encode(json_decode($body, true, 512, JSON_THROW_ON_ERROR), JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
}

function normalize_xml(string $body): string
{
    $d = new DOMDocument();
    $d->preserveWhiteSpace = false;
    if (!$d->loadXML($body)) {
        return "<not XML>\n".$body;
    }
    foreach (iterator_to_array((new DOMXPath($d))->query('/rss/channel/pubDate')) as $n) {
        $n->parentNode->removeChild($n);
    }
    $d->formatOutput = true;

    return $d->saveXML($d->documentElement);
}

/**
 * The page is the same template with the same data; what differs follows from
 * the current route (`app.current_route`) being the Rust one:
 *  1. the Demo's "show source code" panel shows the controller of the current
 *     route (RustController in mode A): dropped;
 *  2. the navigation marks its item "active" by route name: the class is dropped;
 *  3. the language selector links to the current route in other locales:
 *     /xx/rust/... is mapped back to /xx/....
 * CSRF token values (the logout link) are random per session: masked. HTML
 * comments are dropped (the ESI sidebar says when it was rendered, to the second).
 */
function normalize_html(string $body): string
{
    $d = new DOMDocument();
    libxml_use_internal_errors(true);
    $d->loadHTML('<?xml encoding="UTF-8">'.$body, LIBXML_NOBLANKS);
    libxml_clear_errors();
    $x = new DOMXPath($d);
    foreach (iterator_to_array($x->query("//div[contains(concat(' ', normalize-space(@class), ' '), ' source-code ')]")) as $n) {
        $n->parentNode->removeChild($n);
    }
    foreach (iterator_to_array($x->query('//comment()')) as $n) {
        $n->parentNode->removeChild($n);
    }
    foreach (iterator_to_array($x->query('//*[@class]')) as $n) {
        $classes = array_filter(preg_split('/\s+/', trim($n->getAttribute('class'))), fn ($c) => 'active' !== $c || !str_contains($n->getAttribute('class'), 'nav-link'));
        $n->setAttribute('class', implode(' ', $classes));
    }
    foreach (iterator_to_array($x->query('//a[@href]')) as $n) {
        $n->setAttribute('href', preg_replace('#^/([A-Za-z_]+)/rust/#', '/$1/', $n->getAttribute('href')));
    }
    foreach (iterator_to_array($x->query('//input[@name="_csrf_token" or @name="_token"]')) as $n) {
        $n->setAttribute('value', 'TOKEN');
    }
    $html = $d->saveHTML($d->documentElement);
    // Whitespace between tags is template indentation, not content.
    $html = preg_replace('/>\s+</', ">\n<", $html);
    $html = preg_replace('/[ \t]+/', ' ', $html);
    $html = preg_replace('/_token=[A-Za-z0-9_\-.]+/', '_token=TOKEN', $html);

    return trim($html);
}

function short_diff(string $want, string $got): string
{
    $a = explode("\n", $want);
    $b = explode("\n", $got);
    for ($i = 0, $n = max(count($a), count($b)); $i < $n; ++$i) {
        if (($a[$i] ?? null) !== ($b[$i] ?? null)) {
            $from = max(0, $i - 2);

            return "first difference at line ".($i + 1).":\n--- PHP\n".implode("\n", array_slice($a, $from, 6))
                ."\n+++ Rust\n".implode("\n", array_slice($b, $from, 6));
        }
    }

    return '';
}

/**
 * Known gap, reported but not failed (case study, "Bugs and gaps"): in mode B a
 * native response keeps the headers Rust set; what Symfony's kernel.response
 * listeners change in the request scope is not applied (only Set-Cookie is
 * relayed). The Demo's pages touch the session (is_granted() in the layout),
 * so Symfony's session listener turns `public, s-maxage=10` into `private`.
 */
function known_gap(string $label, string $h, array $want, array $got): bool
{
    global $gaps;
    if ('cache-control' !== $h || !str_starts_with(trim($label), 'B') || !str_contains((string) header_of($want, $h), 'private')) {
        return false;
    }
    ++$gaps;
    echo "gap  $label: cache-control ".var_export(header_of($want, $h), true).' (PHP) vs '.var_export(header_of($got, $h), true)." (native)\n";

    return true;
}

/** Compares a Rust response with the PHP reference. */
function same(string $label, array $want, array $got, string $kind, array $headers): void
{
    $problems = [];
    if ($want['status'] !== $got['status']) {
        $problems[] = "status {$want['status']} != {$got['status']}";
    }
    foreach ($headers as $h) {
        if (header_of($want, $h) !== header_of($got, $h) && !known_gap($label, $h, $want, $got)) {
            $problems[] = "$h: ".var_export(header_of($want, $h), true).' != '.var_export(header_of($got, $h), true);
        }
    }
    if ('status' !== $kind && $want['status'] < 300) {
        $norm = 'normalize_'.$kind;
        $a = $norm(unhost($want['body']));
        $b = $norm(unhost($got['body']));
        if ($a !== $b) {
            $problems[] = short_diff($a, $b);
        }
    }
    check([] === $problems, $label, implode("\n", $problems));
}

function login(string $base, string $user, string $password, string $jar, ?string $token = null): array
{
    $page = http('GET', "$base/en/login", ['jar' => $jar]);
    preg_match('/name="_csrf_token"[^>]*value="([^"]*)"/', $page['body'], $m);

    return http('POST', "$base/en/login", ['jar' => $jar, 'form' => [
        '_username' => $user, '_password' => $password, '_csrf_token' => $token ?? ($m[1] ?? ''),
    ]]);
}

// ---------------------------------------------------------------------------
// 1. Parity: PHP route on the mode A front vs the Rust twin on every front.

$A = $bases['A'];
$cases = [
    // [PHP path, Rust path, body kind, headers that must match]
    ['/en/blog/search.json?q=lorem', '/en/rust/blog/search.json?q=lorem', 'json', ['content-type']],
    ['/en/blog/search.json?q=ipsum+dolor', '/en/rust/blog/search.json?q=ipsum+dolor', 'json', ['content-type']],
    ['/en/blog/search.json?q=%20a%20%20b', '/en/rust/blog/search.json?q=%20a%20%20b', 'json', ['content-type']],
    ['/fr/blog/search.json?q=vitae%20nonexistentword', '/fr/rust/blog/search.json?q=vitae%20nonexistentword', 'json', ['content-type']],
    ['/en/blog/search.json', '/en/rust/blog/search.json', 'json', ['content-type']],
    ['/en/blog/rss.xml', '/en/rust/blog/rss.xml', 'xml', ['content-type', 'cache-control']],
    ['/fr/blog/rss.xml', '/fr/rust/blog/rss.xml', 'xml', ['content-type', 'cache-control']],
    ['/en/blog/rss.xml?tag=ipsum', '/en/rust/blog/rss.xml?tag=ipsum', 'xml', ['content-type', 'cache-control']],
    ['/en/blog/rss.xml?tag=no-such-tag', '/en/rust/blog/rss.xml?tag=no-such-tag', 'xml', ['content-type', 'cache-control']],
    ['/en/blog/', '/en/rust/blog/', 'html', ['content-type', 'cache-control']],
    ['/en/blog/page/2', '/en/rust/blog/page/2', 'html', ['content-type', 'cache-control']],
    ['/en/blog/page/3', '/en/rust/blog/page/3', 'html', ['content-type', 'cache-control']],
    ['/en/blog/page/9', '/en/rust/blog/page/9', 'html', ['content-type', 'cache-control']],
    ['/fr/blog/page/2', '/fr/rust/blog/page/2', 'html', ['content-type', 'cache-control']],
    ['/de/blog/page/1?tag=lorem', '/de/rust/blog/page/1?tag=lorem', 'html', ['content-type', 'cache-control']],
    ['/en/blog/page/0', '/en/rust/blog/page/0', 'status', []],
    ['/en/blog/page/x', '/en/rust/blog/page/x', 'status', []],
    // access_control on the Rust admin, #[IsGranted] on the PHP one: anonymous -> login.
    ['/en/admin/post/', '/en/rust/admin/post/', 'status', ['location']],
];
echo "== parity: PHP route (mode A front) vs Rust route\n";
foreach ($cases as [$php, $rust, $kind, $headers]) {
    $want = http('GET', $A.$php);
    if ('status' !== $kind && 200 !== $want['status']) {
        check(false, "PHP reference $php", "status {$want['status']}");
        continue;
    }
    foreach (['A', 'B', 'BN'] as $mode) {
        same(sprintf('%-2s %s', $mode, $rust), $want, http('GET', $bases[$mode].$rust), $kind, $headers);
    }
}

echo "== the PHP routes through the mode B front (php-fpm fallback)\n";
foreach (['/en/blog/rss.xml' => 'xml', '/en/blog/page/2' => 'html', '/en/blog/search.json?q=lorem' => 'json'] as $php => $kind) {
    $want = http('GET', $A.$php);
    same("B  $php", $want, http('GET', $bases['B'].$php), $kind, ['content-type']);
}

echo "== admin page, logged in (PHP vs Rust, same user)\n";
foreach (['jane_admin' => 200, 'john_user' => 403] as $user => $status) {
    $jarA = tempnam(sys_get_temp_dir(), 'jar');
    login($A, $user, 'kitten', $jarA);
    $want = http('GET', "$A/en/admin/post/", ['jar' => $jarA]);
    check($status === $want['status'], "PHP /en/admin/post/ as $user: $status", "got {$want['status']}");
    foreach (['A', 'B', 'BN'] as $mode) {
        $jar = tempnam(sys_get_temp_dir(), 'jar');
        login($bases[$mode], $user, 'kitten', $jar);
        same(sprintf('%-2s /en/rust/admin/post/ as %s', $mode, $user), $want,
            http('GET', $bases[$mode].'/en/rust/admin/post/', ['jar' => $jar]), 200 === $status ? 'html' : 'status', ['content-type']);
    }
}

// ---------------------------------------------------------------------------
// 2. Mode B: Symfony's session, CSRF and flash messages across the fallback
//    and native routes.

foreach (['B', 'BN'] as $mode) {
    $base = $bases[$mode];
    echo "== mode B session checks ($mode, $base)\n";
    $jar = tempnam(sys_get_temp_dir(), 'jar');

    $r = login($base, 'jane_admin', 'kitten', $jar, 'forged-token');
    check(302 === $r['status'] && str_ends_with((string) header_of($r, 'location'), '/en/login'),
        'login with a forged CSRF token goes back to the login form', "status {$r['status']}, location ".header_of($r, 'location'));
    $page = http('GET', "$base/en/login", ['jar' => $jar]);
    check(str_contains($page['body'], 'Invalid CSRF token.'), 'the login form shows "Invalid CSRF token."');

    $r = login($base, 'jane_admin', 'kitten', $jar);
    check(302 === $r['status'] && null !== header_of($r, 'set-cookie'), 'login through the PHP fallback sets the session cookie',
        "status {$r['status']}");

    $r = http('GET', "$base/en/rust/admin/post/", ['jar' => $jar]);
    check(200 === $r['status'] && str_contains($r['body'], 'Jane Doe'), 'native admin route sees the logged-in user', "status {$r['status']}");

    // A flash message added by a PHP controller, shown by the native route.
    $edit = http('GET', "$base/en/profile/edit", ['jar' => $jar]);
    $form = [];
    if (preg_match_all('/<input[^>]*name="(user\[[^"]+\])"[^>]*>/', $edit['body'], $inputs, PREG_SET_ORDER)) {
        foreach ($inputs as [$tag, $name]) {
            preg_match('/value="([^"]*)"/', $tag, $v);
            $form[$name] = html_entity_decode($v[1] ?? '');
        }
    }
    check(isset($form['user[_token]']), 'profile form has a CSRF token', substr($edit['body'], 0, 300));
    $r = http('POST', "$base/en/profile/edit", ['jar' => $jar, 'form' => $form]);
    check(303 === $r['status'], 'profile saved through the PHP fallback (303)', "status {$r['status']}");
    $r = http('GET', "$base/en/rust/admin/post/", ['jar' => $jar]);
    check(str_contains($r['body'], 'User updated successfully!'), 'the flash message shows on the native route');
    $r = http('GET', "$base/en/rust/admin/post/", ['jar' => $jar]);
    check(200 === $r['status'] && !str_contains($r['body'], 'User updated successfully!'), 'and only once (consumed in the shared session)');

    // The French admin page through the native route: the scope's locale.
    $r = http('GET', "$base/fr/rust/admin/post/", ['jar' => $jar]);
    $want = http('GET', "$A/fr/admin/post/", ['jar' => (function () use ($A) { $j = tempnam(sys_get_temp_dir(), 'jar'); login($A, 'jane_admin', 'kitten', $j); return $j; })()]);
    same("$mode /fr/rust/admin/post/ (locale from the path)", $want, $r, 'html', ['content-type']);

    $r = http('GET', "$base/en/rust/admin/post/");
    check(302 === $r['status'] && str_ends_with((string) header_of($r, 'location'), '/en/login'),
        'anonymous: access_control redirects the native route to the login form', "status {$r['status']}, location ".header_of($r, 'location'));
}

echo "\n$checks checks, $failures failed, $gaps known gaps (reported above)\n";
exit($failures > 0 ? 1 : 0);
