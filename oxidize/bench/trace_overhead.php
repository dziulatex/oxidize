<?php

declare(strict_types=1);

/*
 * Cost of the profiler trace (Oxidize\Kernel::traceStart()) per boundary call,
 * in a CLI loop against the demo extension:
 *
 *   php -d extension=.../liboxidize_demo.so oxidize/bench/trace_overhead.php [rounds] [calls]
 *
 * "off" is how every production request runs (the trace is never started);
 * "on" is a request the Symfony profiler collects: recording only, and
 * "drain" the share of handing the events to PHP (every 500 calls, as the
 * collector does once per request). Rounds are interleaved, the median is
 * printed. An extension built without the trace API runs "off" only, as
 * the baseline.
 */

final class BenchBridge
{
    public function has(string $id): bool
    {
        return 'App\Service\Greeter' === $id;
    }

    /** @param list<mixed> $args */
    public function call(string $id, string $method, array $args): array
    {
        return ['ok' => true, 'value' => 'Hello, '.$args[0].'!'];
    }

    /** @param list<mixed> $args */
    public function state(string $op, array $args): array
    {
        return ['ok' => true, 'value' => null];
    }
}

$rounds = (int) ($argv[1] ?? 7);
$calls = (int) ($argv[2] ?? 20000);
$bridge = new BenchBridge();
$request = static fn (string $path, string $name): array => [
    'method' => 'GET', 'path' => $path, 'query' => [], 'headers' => ['accept' => '*/*', 'user-agent' => 'bench'],
    'body' => '', 'params' => ['name' => $name], 'user' => null,
];
$hello = $request('/rust/hello/Ann', 'Ann');
$greet = $request('/rust/greet/Ann', 'Ann');
$fast = $request('/fast/hello/Ann', 'Ann');

$cases = [
    'handle, no PHP call' => static fn () => Oxidize\Kernel::handle('rust_hello', $hello, $bridge),
    'handle, one PHP service call' => static fn () => Oxidize\Kernel::handle('rust_greet', $greet, $bridge),
    'fastHandle, no PHP call' => static fn () => Oxidize\Kernel::fastHandle('fast_hello', $fast, null),
];
$traced = method_exists(Oxidize\Kernel::class, 'traceStart');
$modes = $traced ? ['off', 'on'] : ['off'];

$samples = [];
for ($r = 0; $r < $rounds; ++$r) {
    foreach ($cases as $label => $case) {
        foreach ($modes as $mode) {
            if ('on' === $mode) {
                Oxidize\Kernel::traceStart();
            }
            $drain = 0;
            $t = hrtime(true);
            for ($i = 1; $i <= $calls; ++$i) {
                $case();
                if ('on' === $mode && 0 === $i % 500) {
                    $d = hrtime(true);
                    Oxidize\Kernel::traceDrain();
                    $drain += hrtime(true) - $d;
                }
            }
            $samples[$label][$mode][] = (hrtime(true) - $t - $drain) / $calls;
            if ('on' === $mode) {
                $samples[$label]['drain'][] = $drain / $calls;
            }
            if ('on' === $mode) {
                Oxidize\Kernel::traceStop();
            }
        }
    }
}

$median = static function (array $xs): float {
    sort($xs);

    return $xs[intdiv(\count($xs), 2)];
};
printf("%s, %d rounds x %d calls, median ns per call\n", $traced ? 'trace API present' : 'no trace API (baseline)', $rounds, $calls);
foreach ($samples as $label => $byMode) {
    $line = sprintf('%-32s', $label);
    foreach ($byMode as $mode => $xs) {
        $line .= sprintf('  %s %8.0f', $mode, $median($xs));
    }
    echo $line, "\n";
}
