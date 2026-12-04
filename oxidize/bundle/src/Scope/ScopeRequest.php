<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

use Symfony\Component\HttpFoundation\File\UploadedFile;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;

/**
 * Turns the php-fpm scope request (`PUT /_oxidize/scope`) back into the real
 * request Rust is serving: method, URI, query, content type, body, form
 * fields and uploads. Headers, cookies and credentials came as FastCGI
 * params already.
 */
final class ScopeRequest
{
    /**
     * @param array{method?: mixed, uri?: mixed, content_type?: mixed} $meta
     *
     * @return list<string> temp files of the uploads, to remove after the request
     */
    public static function rebuild(Request $request, array $meta, string $body): array
    {
        $method = strtoupper((string) ($meta['method'] ?? 'GET'));
        $uri = (string) ($meta['uri'] ?? '/');
        if ('' === $method || !str_starts_with($uri, '/')) {
            throw new \InvalidArgumentException('invalid request scope meta frame');
        }
        $server = $request->server->all();
        unset($server['HTTP_X_OXIDIZE_SCOPE'], $server['CONTENT_TYPE'], $server['CONTENT_LENGTH'], $server['HTTP_CONTENT_TYPE'], $server['HTTP_CONTENT_LENGTH']);
        $queryString = (string) (parse_url('http://localhost'.$uri, \PHP_URL_QUERY) ?? '');
        $server['REQUEST_METHOD'] = $method;
        $server['REQUEST_URI'] = $uri;
        $server['QUERY_STRING'] = $queryString;
        $type = \is_string($meta['content_type'] ?? null) ? $meta['content_type'] : '';
        if ('' !== $type) {
            $server['CONTENT_TYPE'] = $type;
        }
        $server['CONTENT_LENGTH'] = (string) \strlen($body);
        parse_str($queryString, $query);
        $fields = $files = $uploads = [];
        if ('GET' !== $method && 'HEAD' !== $method) {
            $lower = strtolower($type);
            if (str_starts_with($lower, 'application/x-www-form-urlencoded')) {
                parse_str($body, $fields);
            } elseif (str_starts_with($lower, 'multipart/form-data')) {
                [$fields, $files, $uploads] = self::multipart($type, $body);
                $body = ''; // like PHP: php://input is empty for multipart requests
            }
        }
        $request->initialize($query, $fields, [], $request->cookies->all(), $files, $server, $body);
        // Code reading the superglobals sees the real request too.
        $request->overrideGlobals();

        return $uploads;
    }

    /**
     * Whether Symfony sees another method than the one Rust routed and
     * evaluated `access_control` with: `X-HTTP-Method-Override`, or `_method`
     * (body or query) with `framework.http_method_override`, on a POST. The
     * firewall would then authorize, say, a PATCH while Rust runs its POST
     * handler (security review 2 HIGH 1): such a request is refused. An
     * override Symfony rejects as invalid counts as one.
     */
    public static function methodOverridden(Request $request): bool
    {
        try {
            return $request->getMethod() !== $request->getRealMethod();
        } catch (\Throwable) {
            return true;
        }
    }

    /** The refusal of a native request whose method is overridden (400). */
    public static function methodOverrideRefusal(): Response
    {
        return new Response(
            'HTTP method override (X-HTTP-Method-Override, _method) is not supported on native Rust routes',
            400,
            ['Content-Type' => 'text/plain; charset=utf-8'],
        );
    }

    /**
     * Parses a multipart/form-data body like PHP does for $_POST and $_FILES:
     * nested names (`a[b]`, `list[]`) work; uploads land in temp files.
     * PHP's limits apply as in PHP's own parser: `file_uploads`,
     * `max_file_uploads` (later files are ignored, no temp file) and
     * `upload_max_filesize` (UPLOAD_ERR_INI_SIZE, no temp file).
     *
     * @param int|null $maxFiles default: ini `max_file_uploads` (0 when `file_uploads` is off)
     * @param int|null $maxSize  bytes per file, 0 = no limit; default: ini `upload_max_filesize`
     *
     * @return array{0: array<string, mixed>, 1: array<string, mixed>, 2: list<string>}
     */
    public static function multipart(string $contentType, string $body, ?int $maxFiles = null, ?int $maxSize = null): array
    {
        if (!preg_match('/boundary="?([^";]+)"?/i', $contentType, $b)) {
            return [[], [], []];
        }
        $maxFiles ??= filter_var(\ini_get('file_uploads'), \FILTER_VALIDATE_BOOL) ? (int) \ini_get('max_file_uploads') : 0;
        $maxSize ??= self::iniBytes((string) \ini_get('upload_max_filesize'));
        $pairs = $filePairs = $uploaded = $paths = [];
        $fileParts = 0;
        foreach (explode('--'.$b[1], $body) as $part) {
            if ('' === trim($part) || str_starts_with($part, '--')) {
                continue;
            }
            $part = (string) preg_replace('/^\r\n/', '', $part, 1);
            $split = strpos($part, "\r\n\r\n");
            if (false === $split) {
                continue;
            }
            $content = substr($part, $split + 4);
            if (str_ends_with($content, "\r\n")) {
                $content = substr($content, 0, -2);
            }
            $headers = [];
            foreach (explode("\r\n", substr($part, 0, $split)) as $line) {
                [$k, $v] = array_map('trim', explode(':', $line, 2)) + [1 => ''];
                $headers[strtolower($k)] = $v;
            }
            $disposition = $headers['content-disposition'] ?? '';
            if (!preg_match('/\bname="([^"]*)"/i', $disposition, $n)) {
                continue;
            }
            if (preg_match('/\bfilename="([^"]*)"/i', $disposition, $f)) {
                if (++$fileParts > $maxFiles) {
                    continue; // like PHP: "Maximum number of allowable file uploads has been exceeded"
                }
                $type = $headers['content-type'] ?? 'application/octet-stream';
                if ($maxSize > 0 && \strlen($content) > $maxSize) {
                    $uploaded[] = new UploadedFile('', $f[1], $type, \UPLOAD_ERR_INI_SIZE, true);
                } else {
                    $path = (string) tempnam(sys_get_temp_dir(), 'oxs');
                    file_put_contents($path, $content);
                    $paths[] = $path;
                    $uploaded[] = new UploadedFile($path, $f[1], $type, \UPLOAD_ERR_OK, true);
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

        return [$fields, $files, $paths];
    }

    /** An ini size (`2M`, `512K`, `1G`, `100`) in bytes, as PHP reads it. */
    public static function iniBytes(string $value): int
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
}
