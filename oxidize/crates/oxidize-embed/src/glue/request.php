<?php
// Building Symfony requests from Rust's request description and reading
// responses back. Part of the worker glue (see worker.php).

trait RequestGlue
{
    /** Temp files of the current request's uploads, removed after it. */
    private array $uploads = [];

    /** @param array{method: string, uri: string, headers: list<array{0: string, 1: string}>, remote_addr: string, https: bool} $m */
    private function buildRequest(array $m, string $body): object
    {
        [$server, $cookies] = $this->server($m);
        $parameters = $files = [];
        $type = (string) ($server['CONTENT_TYPE'] ?? '');
        if ('GET' !== $m['method'] && 'HEAD' !== $m['method']) {
            if (str_starts_with(strtolower($type), 'application/x-www-form-urlencoded')) {
                parse_str($body, $parameters);
            } elseif (str_starts_with(strtolower($type), 'multipart/form-data')) {
                [$parameters, $files] = $this->multipart($type, $body);
                $body = ''; // like PHP: php://input is empty for multipart requests
            }
        }
        $class = 'Symfony\Component\HttpFoundation\Request';
        // Request::create() parses the URI with parse_url(): `//evil/_oxidize/x`
        // would become host "evil" and path "/_oxidize/x" (security review 2
        // LOW 3). php-fpm keeps such a REQUEST_URI as the path, so parse a
        // single-slash form and give Symfony the raw REQUEST_URI, as php-fpm
        // would (read lazily: nothing has computed the path yet).
        $uri = (string) $m['uri'];
        $parsable = (string) preg_replace('#^/{2,}#', '/', $uri);
        $request = $class::create($parsable, $m['method'], $parameters, $cookies, $files, $server, $body);
        if ($parsable !== $uri) {
            $request->server->set('REQUEST_URI', $uri);
        }

        return $request;
    }

    /**
     * Parses a multipart/form-data body like PHP does for $_POST and $_FILES:
     * nested names (`a[b]`, `list[]`) work; uploads land in temp files.
     *
     * @return array{0: array<string, mixed>, 1: array<string, mixed>}
     */
    private function multipart(string $contentType, string $body): array
    {
        if (!preg_match('/boundary="?([^";]+)"?/i', $contentType, $b)) {
            return [[], []];
        }
        $fields = $files = [];
        $pairs = $filePairs = [];
        $uploaded = [];
        // PHP's own limits, as its multipart parser applies them.
        $maxFiles = filter_var(\ini_get('file_uploads'), \FILTER_VALIDATE_BOOL) ? (int) \ini_get('max_file_uploads') : 0;
        $maxSize = self::iniBytes((string) \ini_get('upload_max_filesize'));
        $fileParts = 0;
        foreach (explode('--'.$b[1], $body) as $part) {
            if ('' === trim($part) || str_starts_with($part, '--')) {
                continue;
            }
            $part = preg_replace('/^\r\n/', '', $part, 1);
            $split = strpos($part, "\r\n\r\n");
            if (false === $split) {
                continue;
            }
            $rawHeaders = substr($part, 0, $split);
            $content = substr($part, $split + 4);
            if (str_ends_with($content, "\r\n")) {
                $content = substr($content, 0, -2);
            }
            $headers = [];
            foreach (explode("\r\n", $rawHeaders) as $line) {
                [$k, $v] = array_map('trim', explode(':', $line, 2)) + [1 => ''];
                $headers[strtolower($k)] = $v;
            }
            $disposition = $headers['content-disposition'] ?? '';
            if (!preg_match('/\bname="([^"]*)"/i', $disposition, $n)) {
                continue;
            }
            if (preg_match('/\bfilename="([^"]*)"/i', $disposition, $f)) {
                if (++$fileParts > $maxFiles) {
                    continue; // max_file_uploads: later files are ignored, as by PHP
                }
                $type = $headers['content-type'] ?? 'application/octet-stream';
                if ($maxSize > 0 && \strlen($content) > $maxSize) {
                    // upload_max_filesize: an error entry and no temp file, as by PHP.
                    $uploaded[] = new \Symfony\Component\HttpFoundation\File\UploadedFile('', $f[1], $type, \UPLOAD_ERR_INI_SIZE, true);
                } else {
                    $path = tempnam(sys_get_temp_dir(), 'oxu');
                    file_put_contents($path, $content);
                    $this->uploads[] = $path;
                    $uploaded[] = new \Symfony\Component\HttpFoundation\File\UploadedFile($path, $f[1], $type, \UPLOAD_ERR_OK, true);
                }
                $filePairs[] = rawurlencode($n[1]).'='.(\count($uploaded) - 1);
            } else {
                $pairs[] = rawurlencode($n[1]).'='.rawurlencode($content);
            }
        }
        // parse_str() builds the nested arrays from the field names, as PHP does.
        parse_str(implode('&', $pairs), $fields);
        parse_str(implode('&', $filePairs), $files);
        array_walk_recursive($files, static function (&$index) use ($uploaded) {
            $index = $uploaded[(int) $index];
        });

        return [$fields, $files];
    }

    /** An ini size (`2M`, `512K`, `1G`, `100`) in bytes. */
    private static function iniBytes(string $value): int
    {
        $value = trim($value);
        $n = (int) $value;

        return match (strtolower(substr($value, -1))) {
            'g' => $n * 1024 ** 3,
            'm' => $n * 1024 ** 2,
            'k' => $n * 1024,
            default => $n,
        };
    }

    /** @return array{0: array<string, mixed>, 1: array<string, string>} */
    private function server(array $m): array
    {
        $server = [
            'REMOTE_ADDR' => $m['remote_addr'],
            'REMOTE_PORT' => (int) ($m['remote_port'] ?? 0),
            'SERVER_PROTOCOL' => 'HTTP/1.1',
            'REQUEST_TIME' => time(),
            'REQUEST_TIME_FLOAT' => microtime(true),
        ];
        if ($m['https']) {
            $server['HTTPS'] = 'on';
        }
        foreach ($m['headers'] as [$name, $value]) {
            $lower = strtolower($name);
            if ('proxy' === $lower) {
                continue; // httpoxy
            }
            $key = match ($lower) {
                'content-type' => 'CONTENT_TYPE',
                'content-length' => 'CONTENT_LENGTH',
                default => 'HTTP_'.strtoupper(str_replace('-', '_', $lower)),
            };
            $server[$key] = isset($server[$key]) ? $server[$key].('cookie' === $lower ? '; ' : ', ').$value : $value;
        }
        if (isset($server['HTTP_HOST'])) {
            $host = $server['HTTP_HOST'];
            $port = null;
            if (preg_match('/^(.*):(\d+)$/', $host, $parts)) {
                [, $host, $port] = $parts;
            }
            $server['SERVER_NAME'] = $host;
            $server['SERVER_PORT'] = (int) ($port ?? ($m['https'] ? 443 : 80));
        }
        // HTTP basic credentials, as the SAPI would expose them.
        if (isset($server['HTTP_AUTHORIZATION']) && 0 === stripos($server['HTTP_AUTHORIZATION'], 'basic ')) {
            $decoded = base64_decode(substr($server['HTTP_AUTHORIZATION'], 6), true);
            if (false !== $decoded && str_contains($decoded, ':')) {
                [$server['PHP_AUTH_USER'], $server['PHP_AUTH_PW']] = explode(':', $decoded, 2);
            }
        }
        $cookies = [];
        foreach (explode(';', $server['HTTP_COOKIE'] ?? '') as $pair) {
            $pair = explode('=', trim($pair), 2);
            if ('' !== $pair[0]) {
                $cookies[urldecode($pair[0])] = urldecode($pair[1] ?? '');
            }
        }

        return [$server, $cookies];
    }

    /** Status, headers (Symfony's plus header()-level ones) and the captured body. */
    private function reply(object $response, string $content, array $extra = []): string
    {
        $headers = self::mergeNative(self::headersOf($response), headers_list());
        header_remove();

        return $this->head($response->getStatusCode(), $headers, $extra)."\n".$content;
    }

    /**
     * Response headers as name/value pairs; every cookie is its own
     * `Set-Cookie` entry.
     *
     * @return list<array{0: string, 1: string}>
     */
    public static function headersOf(object $response): array
    {
        $headers = [];
        foreach ($response->headers->allPreserveCaseWithoutCookies() as $name => $values) {
            foreach ($values as $value) {
                $headers[] = [(string) $name, (string) $value];
            }
        }
        foreach ($response->headers->getCookies() as $cookie) {
            $headers[] = ['Set-Cookie', (string) $cookie];
        }

        return $headers;
    }

    /**
     * Adds the `header()`-level headers that Symfony's response does not
     * already carry: a `Set-Cookie` is skipped when the response sets a cookie
     * of the same name, any other header when the response has that name.
     *
     * @param list<array{0: string, 1: string}> $headers
     * @param list<string>                      $native  `headers_list()` lines
     *
     * @return list<array{0: string, 1: string}>
     */
    public static function mergeNative(array $headers, array $native): array
    {
        $names = $cookies = [];
        foreach ($headers as [$name, $value]) {
            if (0 === strcasecmp($name, 'Set-Cookie')) {
                $cookies[trim(explode('=', $value, 2)[0])] = true;
            } else {
                $names[strtolower($name)] = true;
            }
        }
        foreach ($native as $line) {
            $parts = explode(':', $line, 2);
            $name = trim($parts[0]);
            $value = trim($parts[1] ?? '');
            if ('' === $name) {
                continue;
            }
            if (0 === strcasecmp($name, 'Set-Cookie')) {
                $cookie = trim(explode('=', $value, 2)[0]);
                if (isset($cookies[$cookie])) {
                    continue;
                }
                $cookies[$cookie] = true;
            } elseif (isset($names[strtolower($name)])) {
                continue;
            }
            $headers[] = [$name, $value];
        }

        return $headers;
    }

    /**
     * Per-request global state the worker must not carry over (what
     * FrankenPHP and the Symfony Runtime workers reset): the native session,
     * the session id, `$_SESSION`, the cookie superglobal, pending `header()`
     * headers and upload temp files. Runs after every request and,
     * defensively, before.
     */
    private function resetRequestState(): void
    {
        if (\PHP_SESSION_ACTIVE === session_status()) {
            session_write_close();
        }
        if (\PHP_SESSION_ACTIVE !== session_status() && '' !== session_id()) {
            session_id('');
        }
        $_SESSION = [];
        $_COOKIE = [];
        header_remove();
        foreach ($this->uploads as $path) {
            if (is_file($path)) {
                @unlink($path);
            }
        }
        $this->uploads = [];
    }

    private function head(int $status, array $headers, array $extra = []): string
    {
        return $this->json(['status' => $status, 'headers' => $headers] + $extra);
    }

    private function json(mixed $value): string
    {
        $flags = \JSON_THROW_ON_ERROR | \JSON_PRESERVE_ZERO_FRACTION | \JSON_UNESCAPED_SLASHES
            | \JSON_UNESCAPED_UNICODE | \JSON_INVALID_UTF8_SUBSTITUTE;
        try {
            return json_encode($value, $flags);
        } catch (\JsonException $e) {
            return json_encode(['ok' => false, 'error' => 'JSON encoding failed: '.$e->getMessage()], $flags);
        }
    }
}
