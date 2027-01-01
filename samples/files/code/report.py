#!/usr/bin/env python3
"""Sum the sales by region."""
import csv
import sys
from collections import defaultdict


def main(path: str) -> None:
    totals: dict[str, float] = defaultdict(float)
    with open(path, newline="", encoding="utf-8") as f:
        for row in csv.DictReader(f):
            totals[row["region"]] += float(row["total"])
    for region, total in sorted(totals.items(), key=lambda kv: -kv[1]):
        print(f"{region:<10} {total:>12,.2f}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "sales.csv")
