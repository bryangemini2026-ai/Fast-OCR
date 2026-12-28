"""Compare two local single-sheet CLI exports against their synthetic drawing key."""
from argparse import ArgumentParser
from collections import Counter
import json
from pathlib import Path


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def score(truth, result):
    page, = load(result)["pages"]
    for key in ("width_px", "height_px", "page"):
        if truth[key] != page[key]:
            raise ValueError(f"{result}: wrong {key}")
    if "dpi" in truth and page.get("dpi") != [truth["dpi"]] * 2:
        raise ValueError(f"{result}: wrong resolution")
    rows = page["items"]
    found = {}
    unmatched = set(range(len(rows)))
    centers = [
        tuple(sum(p[k] for p in r["polygon"]) / len(r["polygon"]) for k in ("x", "y"))
        for r in rows
    ]
    for key in ("labels", "gdt"):
        for t in truth[key]:
            ids = {i for i, (x, y) in enumerate(centers)
                   if abs(x - t["x"]) <= t["width"] / 2 and abs(y - t["y"]) <= t["height"] / 2}
            if not ids <= unmatched:
                raise ValueError("overlapping truth regions")
            unmatched -= ids
            hit = [rows[i] for i in sorted(ids)]
            if not hit:
                outcome = "miss"
            elif len(hit) > 1:
                outcome = "split"
            elif key == "gdt":
                r = hit[0]
                ok = (r["kind"] == "GdtFrame" and r["gauge"] == t["expected_gauge"]
                      and r["status"] == "NeedsReview")
                outcome = "correct" if ok else "wrong"
            else:
                outcome = "equal" if hit[0]["raw_text"] == t["text"] else "different"
            found[key, t["id"]] = (outcome, hit)
    print(result, len(rows), "outside", len(unmatched),
          dict(Counter(r["status"] for r in rows)))
    for key in ("labels", "gdt"):
        print(key, dict(Counter(outcome for (k, _), (outcome, _) in found.items() if k == key)))
    print("boxes without review", [t["id"] for t in truth["labels"] if t.get("boxed") and
          not any(r["status"] == "NeedsReview" for r in found["labels", t["id"]][1])])
    return found, len(unmatched)


def compare(truth, before, after):
    a, extra_before = score(truth, before)
    b, extra_after = score(truth, after)
    regressions = []
    for key in ("labels", "gdt"):
        for t in truth[key]:
            i = key, t["id"]
            old, _ = a[i]
            new, results = b[i]
            if old != new or t["text"] in ("6", "9") or new in ("miss", "split", "wrong"):
                print(*i, t["text"], old, "->", new,
                      [(r["raw_text"], r["gauge"], r["status"]) for r in results])
            if key == "gdt":
                if new != "correct":
                    regressions.append(i)
                continue
            if new == "miss" or (old in ("miss", "equal") and new != "equal"):
                regressions.append(i)
                continue
            if new == "split" and old != "split":
                regressions.append(i)
            r = results[0]
            if old == "miss" and (r["kind"] != t["kind"] or r["nominal"] is None):
                regressions.append(i)
            if t["text"] in ("6", "9") and (
                    new != "equal" or r["nominal"] != int(t["text"])
                    or r["kind"] != "Length" or r["status"] != "NeedsReview"):
                regressions.append(i)
            if t.get("boxed") and (
                    r["status"] != "NeedsReview" or r["gauge"] == "줄자"
                    or "BoxedCritical" not in r["review_reasons"]):
                regressions.append(i)
    if extra_after > extra_before or regressions:
        raise SystemExit(f"Check outside candidates or regressions: {regressions}")


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    for name in ("truth", "before", "after"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    sheet, = load(args.truth)
    compare(sheet, args.before, args.after)
