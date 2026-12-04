<?php
// Loads the demo extension without Symfony and calls into Rust: the platform
// check for native builds (CI jobs "Native Linux" and "macOS").
//   php -d extension=/path/to/liboxidize_demo.{so,dylib} oxidize/tests/extension_smoke.php
declare(strict_types=1);

function check(bool $ok, string $what): void
{
    echo ($ok ? 'ok   ' : 'FAIL ') . $what . "\n";
    if (!$ok) {
        exit(1);
    }
}

check(extension_loaded('oxidize-demo'), 'extension oxidize-demo is loaded (PHP ' . PHP_VERSION . ', ' . PHP_OS_FAMILY . ')');
check(class_exists(Oxidize\Kernel::class), 'class Oxidize\\Kernel exists');
check(Oxidize\Kernel::version() !== '', 'Kernel::version() = ' . Oxidize\Kernel::version());

$routes = array_column(Oxidize\Kernel::routes(), 'path', 'name');
check(($routes['rust_hello'] ?? null) === '/rust/hello/{name}', 'Kernel::routes() lists rust_hello');

$lines = Oxidize\Kernel::callFunction('sample_lines', [3], null);
check($lines === [
    ['price' => 1.5, 'qty' => 1],
    ['price' => 2.5, 'qty' => 2],
    ['price' => 3.5, 'qty' => 3],
], 'Kernel::callFunction(sample_lines, [3]) returns the rows Rust built');

try {
    Oxidize\Kernel::callFunction('no_such_function', [], null);
    check(false, 'an unknown function throws');
} catch (Oxidize\RustHandlerException $e) {
    check(true, 'an unknown function throws Oxidize\\RustHandlerException');
}
echo "extension smoke test passed\n";
