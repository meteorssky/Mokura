#!/usr/bin/env python3
"""搜尋品質評測：前 10 筆命中率。

查詢檔每行「查詢<TAB>應該找到的筆記路徑」（可多個，用 | 分隔），# 開頭是註解。
連線用環境變數 MOKURA_URL 與 MOKURA_TOKEN（唯讀 token 即可）。

    python scripts/eval_search.py queries.tsv [--threshold 0.9]
"""

import argparse
import json
import os
import sys
import urllib.parse
import urllib.request


def parse(text):
    cases = []
    for number, line in enumerate(text.splitlines(), 1):
        line = line.lstrip("﻿").rstrip()
        if not line or line.startswith("#"):
            continue
        query, tab, expected = line.partition("\t")
        if not tab or not query.strip() or not expected.strip():
            sys.exit(f"第 {number} 行格式不對（查詢<TAB>路徑）")
        cases.append((query.strip(), [p.strip() for p in expected.split("|")]))
    return cases


def search(url, token, query):
    request = urllib.request.Request(
        f"{url}/api/v1/search?limit=10&q={urllib.parse.quote(query)}",
        headers={"authorization": f"Bearer {token}"},
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return [hit["path"] for hit in json.load(response)["results"]]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("queries")
    parser.add_argument("--threshold", type=float, default=0.9)
    args = parser.parse_args()
    url = os.environ.get("MOKURA_URL", "").rstrip("/")
    token = os.environ.get("MOKURA_TOKEN", "")
    if not url or not token:
        sys.exit("請設定 MOKURA_URL 與 MOKURA_TOKEN")
    with open(args.queries, encoding="utf-8") as file:
        cases = parse(file.read())
    if not cases:
        sys.exit("查詢檔是空的")
    hits = 0
    for query, expected in cases:
        found = search(url, token, query)
        rank = next((i + 1 for i, path in enumerate(found) if path in expected), None)
        hits += rank is not None
        print(f"{'ok ' if rank else '漏 '} {rank or '-':>2}  {query}")
    rate = hits / len(cases)
    print(f"\n前 10 筆命中 {hits}/{len(cases)}（{rate:.0%}），門檻 {args.threshold:.0%}")
    sys.exit(0 if rate >= args.threshold else 1)


if __name__ == "__main__":
    main()
