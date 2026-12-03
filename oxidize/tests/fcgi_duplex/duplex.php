<?php
// Prototype: one FastCGI request used as a bidirectional channel. The client
// keeps STDIN open and sends one JSON call per line; PHP answers each line
// right away (flush() sends a STDOUT record) and keeps its state in between.
while (ob_get_level() > 0) {
    ob_end_flush();
}
header('Content-Type: application/x-ndjson');
$in = fopen('php://input', 'rb');
$state = ['count' => 0, 'pid' => getmypid()];
echo json_encode(['ready' => true, 'pid' => $state['pid']]), "\n";
flush();
while (false !== ($line = fgets($in))) {
    $call = json_decode($line, true);
    if (($call['op'] ?? '') === 'end') {
        break;
    }
    ++$state['count'];
    echo json_encode(['op' => $call['op'] ?? null, 'count' => $state['count'], 'pid' => $state['pid']]), "\n";
    flush();
}
echo json_encode(['bye' => $state['count']]), "\n";
