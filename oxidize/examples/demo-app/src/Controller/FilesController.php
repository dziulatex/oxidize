<?php

declare(strict_types=1);

namespace App\Controller;

use Oxidize\Bundle\Service\RustFunctions;
use PhpOffice\PhpSpreadsheet\Spreadsheet;
use PhpOffice\PhpSpreadsheet\Writer\Xlsx;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\Routing\Attribute\Route;

/**
 * Big files (CSV, XLSX): the same jobs in PHP and through Rust, for bench/files.sh.
 * Rust gets the upload's temp path, never the data as a PHP array.
 * `x-peak-memory` reports PHP's peak memory for the request (bytes).
 */
final class FilesController
{
    public function __construct(private readonly RustFunctions $rust)
    {
    }

    #[Route('/files/csv-report', name: 'files_csv_report', methods: ['POST'])]
    public function csvReport(Request $request): JsonResponse
    {
        $file = $request->files->get('file');
        $report = $this->rust->csvReport($file->getPathname(), 'region', 'amount');

        return $this->measured(new JsonResponse($report));
    }

    #[Route('/files/csv-report-php', name: 'files_csv_report_php', methods: ['POST'])]
    public function csvReportPhp(Request $request): JsonResponse
    {
        $f = fopen($request->files->get('file')->getPathname(), 'r');
        $head = fgetcsv($f, escape: '');
        [$g, $s] = [array_search('region', $head, true), array_search('amount', $head, true)];
        $groups = [];
        $rows = 0;
        while (($row = fgetcsv($f, escape: '')) !== false) {
            $v = (float) $row[$s];
            $e = &$groups[$row[$g]];
            $e ??= ['rows' => 0, 'sum' => 0.0, 'min' => \PHP_FLOAT_MAX, 'max' => -\PHP_FLOAT_MAX];
            ++$e['rows'];
            $e['sum'] += $v;
            $e['min'] = min($e['min'], $v);
            $e['max'] = max($e['max'], $v);
            unset($e);
            ++$rows;
        }
        ksort($groups);
        foreach ($groups as &$e) {
            $e['sum'] = round($e['sum'], 2);
        }

        return $this->measured(new JsonResponse(['rows' => $rows, 'groups' => $groups, 'engine' => 'php']));
    }

    #[Route('/files/export-php.xlsx', name: 'files_export_php', methods: ['GET'])]
    public function exportPhp(Request $request): Response
    {
        $rows = min((int) $request->query->get('rows', 10000), 1048575);
        $sheet = (new Spreadsheet())->getActiveSheet();
        $sheet->fromArray(['id', 'region', 'amount', 'date', 'customer']);
        $regions = ['north', 'south', 'east', 'west', 'central'];
        for ($i = 1; $i <= $rows; ++$i) {
            $sheet->fromArray([$i, $regions[$i % 5], ($i % 100000) / 100, \sprintf('2026-%02d-%02d', $i % 12 + 1, $i % 28 + 1), 'Customer '.($i % 9973)], null, 'A'.($i + 1));
        }
        $tmp = tempnam(sys_get_temp_dir(), 'xlsx');
        (new Xlsx($sheet->getParent()))->save($tmp);
        $body = (string) file_get_contents($tmp);
        unlink($tmp);

        return $this->measured(new Response($body, 200, ['content-type' => 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet']));
    }

    /** @template T of Response @param T $response @return T */
    private function measured(Response $response): Response
    {
        $response->headers->set('x-peak-memory', (string) memory_get_peak_usage(true));

        return $response;
    }
}
