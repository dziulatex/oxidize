<?php

declare(strict_types=1);

namespace Oxidize\Bundle\Scope;

use Symfony\Component\HttpFoundation\File\UploadedFile;
use Symfony\Component\HttpFoundation\Request;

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
     * Parses a multipart/form-data body like PHP does for $_POST and $_FILES:
     * nested names (`a[b]`, `list[]`) work; uploads land in temp files.
     *
     * @return array{0: array<string, mixed>, 1: array<string, mixed>, 2: list<string>}
     */
    public static function multipart(string $contentType, string $body): array
    {
        if (!preg_match('/boundary="?([^";]+)"?/i', $contentType, $b)) {
            return [[], [], []];
        }
        $pairs = $filePairs = $uploaded = $paths = [];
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
                $path = (string) tempnam(sys_get_temp_dir(), 'oxs');
                file_put_contents($path, $content);
                $paths[] = $path;
                $uploaded[] = new UploadedFile($path, $f[1], $headers['content-type'] ?? 'application/octet-stream', \UPLOAD_ERR_OK, true);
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
}
