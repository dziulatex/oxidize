<?php

// Copies the Symfony Demo fixtures database (30 posts) into a bigger one for the
// benchmark: php scale-db.php <source.sqlite> <target.sqlite> <posts>
// Extra posts repeat the fixture posts (title + " n", slug + "-n", the same
// tags and author), published one per 37 minutes before 2023-01-01, so every
// publishedAt stays unique (the listing orders by it) and all are in the past.

[, $source, $target, $posts] = $argv + [null, null, null, null];
if (null === $posts || !ctype_digit($posts) || (int) $posts < 30) {
    fwrite(STDERR, "usage: php scale-db.php <source.sqlite> <target.sqlite> <posts >= 30>\n");
    exit(2);
}
if (!copy($source, $target)) {
    exit(1);
}
$db = new PDO('sqlite:'.$target, null, null, [PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION]);
$fixtures = (int) $db->query('SELECT COUNT(*) FROM symfony_demo_post')->fetchColumn();
$maxId = (int) $db->query('SELECT MAX(id) FROM symfony_demo_post')->fetchColumn();
if (30 !== $fixtures || 30 !== $maxId) {
    fwrite(STDERR, "expected the 30 fixture posts with ids 1..30, got $fixtures (max id $maxId)\n");
    exit(1);
}
$extra = (int) $posts - $fixtures;
$db->exec('PRAGMA journal_mode = DELETE');
$db->beginTransaction();
$db->exec("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < $extra)
    INSERT INTO symfony_demo_post (id, author_id, title, slug, summary, content, published_at)
    SELECT 30 + seq.n, p.author_id, p.title || ' ' || seq.n, p.slug || '-' || seq.n, p.summary, p.content,
           datetime('2023-01-01 00:00:00', '-' || (seq.n * 37) || ' minutes')
    FROM seq JOIN symfony_demo_post p ON p.id = ((seq.n - 1) % 30) + 1");
$db->exec('INSERT INTO symfony_demo_post_tag (post_id, tag_id)
    SELECT p.id, pt.tag_id FROM symfony_demo_post p
    JOIN symfony_demo_post_tag pt ON pt.post_id = ((p.id - 31) % 30) + 1
    WHERE p.id > 30');
$db->commit();
$db->exec('VACUUM');
$db->exec('ANALYZE');
printf("%s: %d posts, %d post-tag links\n", $target,
    $db->query('SELECT COUNT(*) FROM symfony_demo_post')->fetchColumn(),
    $db->query('SELECT COUNT(*) FROM symfony_demo_post_tag')->fetchColumn());
