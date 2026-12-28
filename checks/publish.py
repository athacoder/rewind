"""Puts all results into the one file that the page reads."""

import json
from pathlib import Path

root = Path(__file__).parent.parent
read = lambda name: json.loads((root / "results" / name).read_text())  # noqa: E731
parts = [read(f"bugs{i}.json") for i in range(3)]
# Part i holds every third mistake, starting with number i.
bugs = [parts[i % 3][i // 3] for i in range(sum(map(len, parts)))]
study = {"clean": read("clean.json"), "bugs": bugs, "speed": read("speed.json"), "real": read("real.json")}
(root / "web/public/study.json").write_text(json.dumps(study))
print(len(bugs), "mistakes,", sum(c["crashes"] for c in study["clean"]), "crashes")
