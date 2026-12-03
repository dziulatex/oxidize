"""Compares the canonical dumps written by `app:orm-e2e dump` (PHP) and `orm-e2e dump` (Rust)."""
import json
import sys

php, rust = (json.load(open(p)) for p in sys.argv[1:3])
diffs = []
for table in sorted(set(php) | set(rust)):
    a, b = php.get(table, []), rust.get(table, [])
    if len(a) != len(b):
        diffs.append(f"{table}: PHP has {len(a)} rows, Rust {len(b)}")
    for x, y in zip(a, b):
        for k in sorted(set(x) | set(y)):
            if x.get(k) != y.get(k):
                diffs.append(f"{table} id={x.get('id')} {k}: PHP {x.get(k)!r} Rust {y.get(k)!r}")
for d in diffs:
    print("  " + d)
rows = sum(len(v) for v in php.values())
print(f"{'MISMATCH' if diffs else 'equal'}: {rows} rows compared ({sys.argv[3] if len(sys.argv) > 3 else ''})")
sys.exit(1 if diffs else 0)
