<?php

declare(strict_types=1);

namespace Oxidize\Bundle\FastPath;

/** Loads the table written by FastRoutesWarmer (opcache keeps it in memory). */
final class FastRoutes
{
    /** @return list<array{name: string, regex: string, methods: list<string>, handler: string, is_granted: list<string>, defaults: array<string, string>}> */
    public static function load(string $cacheDir): array
    {
        $file = $cacheDir.'/'.FastRoutesWarmer::FILE;
        if (!is_file($file)) {
            return []; // not warmed yet: everything takes the normal Symfony path
        }
        $table = include $file;

        return \is_array($table) ? $table : [];
    }
}
