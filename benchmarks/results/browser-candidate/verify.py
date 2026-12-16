#!/usr/bin/env python3
"""Check the recorded local browser comparison offline with the Python standard library."""
import json
import math
from collections import Counter
from pathlib import Path
from statistics import median

BASE = Path(__file__).resolve().parent
if not __debug__:
    raise SystemExit("Run without -O to enable consistency checks")


def read(name):
    return json.loads((BASE / (name + ".json")).read_text(encoding="utf-8"))


def percentile(values, q):
    ordered = sorted(values)
    lo, part = divmod((len(values) - 1) * q, 1)
    a, b = ordered[int(lo)], ordered[math.ceil(lo + part)]
    return a + part * (b - a)


conditions = read("conditions")
reports = {}
groups = {}
for name, count in (("interaction-pairs", 24), ("startup-pairs", 12), ("release-pairs", 12)):
    group = read(name)
    assert len(group) == count
    groups[name] = group
    for item in group:
        key = item["run"]
        assert key not in reports
        reports[key] = item["report"]
    for i in range(0, count, 2):
        a, b = (conditions[g["run"]] for g in group[i:i + 2])
        assert a["end"] <= b["start"] and a["source"] != b["source"]
    assert len({conditions[o["run"]]["source"] for o in group}) == 2
    assert len(set(Counter(conditions[g["run"]]["source"] for g in group[::2]).values())) == 1
    assert len({conditions[g["run"]]["source"] for g in group[::2]}) == 2

assert len(conditions) == 61 and set(reports) <= conditions.keys()
for key in conditions.keys() - reports.keys():
    reports[key] = read(key)

digests = {}
for key, row in reports.items():
    c = conditions[key]
    assert c["label"] == key and c["chrome"] == "Google Chrome 159.0.8154.59"
    pair = (c["cliSha256"], c["daemonSha256"])
    assert digests.setdefault(c["source"], pair) == pair
    assert all(len(bytes.fromhex(value)) == 32 for value in pair)
    assert c["exitCode"] == int(row.get("summary", {}).get("overallStatus") == "FAIL")
    if "rows" in row:
        assert all(r["observed"]["viewport"] == "1280x713" for r in row["rows"])
        continue
    if "gates" in row:
        assert c["runner"].startswith(row["gitSha"]) and row["mode"] == "live-daemon"
        continue
    m = row["metadata"]
    assert c["runner"].startswith(m["gitSha"]) and not m["gitDirty"]
    assert m["viewport"] == "1280x713" and m["tokenizer"] == "o200k_base"
    for x in row["b2ColdStart"] + row["b4InteractionLatency"]:
        samples = x["samplesMs"]
        assert x["status"] == "OK" and all(math.isfinite(t) and t > 0 for t in samples)
        assert len(samples) == m["rounds"] * m["blocks"]
        assert math.isclose(median(samples), x["summaryMs"]["p50"])
        assert math.isclose(percentile(samples, 0.95), x["summaryMs"]["p95"])
    assert all(x["verifiedMutation"] for x in row["b4InteractionLatency"])
    for x in row["b5MemoryFootprint"]:
        if x["status"] == "OK" and "eco" not in x["contender"]:
            assert [e["page"] for e in x["storageAtLoad"]] == [1, 2, 3, 4, 5]

matrix = reports["matrix-actions"]["rows"] + reports["matrix-targets"]["rows"]
assert len({(x["task"], x["tool"]) for x in matrix}) == len(matrix) == 56
scores = Counter(x["tool"] for x in matrix if x["verdict"] == "pass")
assert scores == {"Sahasra": 14, "Playwright MCP": 13, "Chrome DevTools MCP": 7, "agent-browser": 12}
for build in ("boot", "cast"):
    cases = reports["actions-" + build]["rows"] + reports["targets-" + build]["rows"]
    assert len({r["task"] for r in cases}) == len(cases) == 14
    assert all(r["tool"] == "Sahasra" and r["verdict"] == "pass" for r in cases)
    gated = reports["live-gates-" + build]["gates"]
    assert len(gated) == 8
    assert Counter(c["status"] for g in gated for c in g["checks"]) == {"PASS": 30, "SKIP": 5}
    comparison = reports["comparison-" + build]
    assert [len(comparison[k]) for k in ("b2ColdStart", "b4InteractionLatency")] == [7, 6]
    assert all(x["status"] == "OK" for x in comparison["b5MemoryFootprint"][:5])

for incident in read("interrupted"):
    assert incident["run"] not in reports
    assert (incident["conditions"]["exitCode"] != 0) == ("error" in incident)
    assert ("report" in incident) != ("error" in incident)

print(f"{len(reports)} run records verified. Page effects out of 14: {dict(scores)}")
print("Full Chromium. Installed and candidate medians, then pairs with lower candidate readings")
for label, get in (
    ("cold ms", lambda r: r["b2ColdStart"][2]["samplesMs"]),
    ("one call ms", lambda r: r["b4InteractionLatency"][0]["samplesMs"]),
    ("five sessions MiB", lambda r: [r["b5MemoryFootprint"][0]["fiveSessions"]["rssMb"]]),
):
    buckets = {"release": [], "screencast": []}
    for trial in groups["release-pairs"]:
        buckets[conditions[trial["run"]]["product"]].append(get(trial["report"]))
    a, b = buckets.values()
    assert len(a) == len(b) == 6
    print(label, median(sum(a, [])), median(sum(b, [])),
          sum(median(y) < median(x) for x, y in zip(a, b)), "of 6")
