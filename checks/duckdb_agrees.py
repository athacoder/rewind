"""Is the plain evaluator right? It judges the engine, so DuckDB judges it.

    cargo build --release && python checks/duckdb_agrees.py 4000
"""

import json
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import duckdb

EXE = Path(__file__).parent.parent / "target/release/rewind"
SCHEMA = {
    "customers": "id BIGINT, city VARCHAR, tier BIGINT",
    "products": "id BIGINT, kind VARCHAR, price BIGINT",
    "orders": "id BIGINT, customer BIGINT, product BIGINT, qty BIGINT, day BIGINT, paid BOOLEAN",
}


def check(span: tuple[int, int]) -> tuple[int, int, list[str]]:
    out = subprocess.run([EXE, "cases", *map(str, span)], capture_output=True, check=True, encoding="utf-8").stdout
    con = duckdb.connect(config={"threads": 1})
    # A live result cannot stop for one row, so the engine gives NULL. DuckDB can do the same.
    con.execute("SET error_on_division_by_zero = false")
    for name, cols in SCHEMA.items():
        con.execute(f"CREATE TABLE {name} ({cols})")
    n = filled = 0
    wrong = []
    for line in out.splitlines():
        case = json.loads(line)
        for (name, cols), rows in zip(SCHEMA.items(), case["tables"], strict=True):
            con.execute(f"DELETE FROM {name}")
            if rows:
                con.executemany(f"INSERT INTO {name} VALUES ({', '.join('?' * (cols.count(',') + 1))})", rows)
        ours = Counter(tuple(r) for r in case["answer"])
        theirs = Counter(con.execute(case["sql"]).fetchall())
        n += 1
        filled += len(ours) > 1
        if ours != theirs:
            wrong.append(f"{case['sql']}\n  ours   {ours - theirs}\n  duckdb {theirs - ours}")
    return n, filled, wrong


if __name__ == "__main__":
    total = int(sys.argv[1]) if len(sys.argv) > 1 else 4000
    spans = [(i, min(i + 250, total)) for i in range(0, total, 250)]
    with ThreadPoolExecutor(8) as pool:
        done = list(pool.map(check, spans))
    wrong = [w for d in done for w in d[2]]
    print(f"DuckDB {duckdb.__version__}: {sum(d[0] for d in done)} questions, "
          f"{sum(d[1] for d in done)} with several rows, {len(wrong)} different")
    print("\n".join(wrong[:5]))
    sys.exit(bool(wrong))
