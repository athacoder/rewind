"""How long after a small change is the answer right again? Rewind keeps it up to date, DuckDB
computes it anew. Both get the same rows, both save them to disk, and both must end with the same answer.

    cargo build --release && python checks/speed.py results/speed.json
"""

import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import duckdb

EXE = Path(__file__).parent.parent / "target/release/rewind"
QUESTION = ("SELECT c.city, COUNT(*), SUM(o.qty)::BIGINT FROM orders o "
            "JOIN customers c ON o.customer = c.id GROUP BY c.city")
ORDER = "id BIGINT, customer BIGINT, product BIGINT, qty BIGINT, day BIGINT, paid BOOLEAN"
WORKERS = 4
BATCHES, BATCH = 40, 1000


def middle(times: list[float]) -> dict:
    ms = sorted(t * 1000 for t in times)
    return {"median": round(statistics.median(ms), 2), "low": round(ms[len(ms) // 10], 2), "high": round(ms[-len(ms) // 10], 2)}


def in_duckdb(folder: Path) -> tuple[list[float], list[float], list]:
    con = duckdb.connect(str(folder / "rows.duckdb"))
    con.execute("CREATE TABLE customers (id BIGINT, city VARCHAR, tier BIGINT)")
    con.execute(f"CREATE TABLE orders ({ORDER})")
    con.execute(f"CREATE TEMP TABLE batches (n BIGINT, w BIGINT, {ORDER})")
    for t in ("customers", "orders", "batches"):
        con.execute(f"COPY {t} FROM '{(folder / t).as_posix()}.csv' (HEADER false)")
    # An order can change twice in one batch. Only the last version is to be inserted.
    con.execute("CREATE TEMP TABLE net AS SELECT n, sum(w)::BIGINT AS w, * EXCLUDE (n, w) FROM batches GROUP BY ALL HAVING sum(w) <> 0")
    con.execute("CHECKPOINT")
    con.execute(QUESTION).fetchall()
    both, asking = [], []
    for n in range(BATCHES):
        start = time.perf_counter()
        con.execute("BEGIN")
        con.execute("DELETE FROM orders WHERE id IN (SELECT id FROM net WHERE n = ? AND w = -1)", [n])
        con.execute("INSERT INTO orders SELECT * EXCLUDE (n, w) FROM net WHERE n = ? AND w = 1", [n])
        con.execute("COMMIT")
        saved = time.perf_counter()
        rows = con.execute(QUESTION).fetchall()
        end = time.perf_counter()
        both.append(end - start)
        asking.append(end - saved)
    con.close()
    return both, asking, rows


def one(orders: int) -> dict:
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
        args = [EXE, "bench", d, *map(str, (orders, WORKERS, BATCHES, BATCH))]
        ours = json.loads(subprocess.run(args, capture_output=True, check=True).stdout)
        both, asking, rows = in_duckdb(Path(d))
    if sorted(map(tuple, ours["answer"])) != sorted(rows):
        sys.exit(f"{orders} orders: the answers differ")
    r = {"orders": orders, "rewind": middle(ours["times"]), "duckdb": middle(both), "duckdbQuery": middle(asking),
         "loadSeconds": round(ours["load"], 2), "restartSeconds": round(ours["restart"], 2)}
    print(r, flush=True)
    return r


if __name__ == "__main__":
    sizes = [int(a) for a in sys.argv[2:]] or [10_000, 100_000, 300_000, 1_000_000, 3_000_000]
    out = {"duckdb": duckdb.__version__, "workers": WORKERS, "batch": BATCH, "batches": BATCHES, "sizes": [one(n) for n in sizes]}
    Path(sys.argv[1]).parent.mkdir(exist_ok=True)
    Path(sys.argv[1]).write_text(json.dumps(out, indent=1))
