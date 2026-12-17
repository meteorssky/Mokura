#!/usr/bin/env python3
"""監看檢查：服務存活、推送失敗、磁碟空間、備份新鮮度。

有問題時逐行印出並以非零結束，可接到既有的通知管道，例如：

    MOKURA_URL=http://127.0.0.1:8787 MOKURA_TOKEN=... \
      python3 healthcheck.py --data /opt/mokura/data --backups /opt/mokura/backups || notify

token 用唯讀的使用者 token。
"""

import argparse
import json
import os
import shutil
import sys
import time
import urllib.error
import urllib.request


def check(url, token, data=None, backups=None, min_free_gb=2.0, max_backup_hours=36, now=None):
    problems = []
    now = now or time.time()
    try:
        with urllib.request.urlopen(f"{url}/healthz", timeout=10):
            pass
    except urllib.error.HTTPError as error:
        reason = "資料庫連不上" if error.code == 503 else "健康檢查失敗"
        return [f"服務回報不可用（HTTP {error.code}，{reason}）"]
    except OSError as error:
        return [f"服務沒有回應：{error}"]
    try:
        request = urllib.request.Request(
            f"{url}/api/v1/status", headers={"authorization": f"Bearer {token}"}
        )
        with urllib.request.urlopen(request, timeout=30) as response:
            status = json.load(response)
        push = status.get("push") or {}
        if push.get("last_error"):
            problems.append(f"推送失敗（連續 {push.get('failures')} 次），待推送 {status['unpushed_commits']}")
    except OSError as error:
        problems.append(f"讀不到狀態：{error}")
    if data:
        free = shutil.disk_usage(data).free / 1e9
        if free < min_free_gb:
            problems.append(f"磁碟只剩 {free:.1f} GB")
    if backups and stale(backups, max_backup_hours, now):
        problems.append(f"超過 {max_backup_hours} 小時沒有新的狀態備份")
    return problems


def stale(backups, max_hours, now):
    """資料夾裡最新的 `mokura-server backup` 產物是否太舊（或根本沒有）"""
    try:
        newest = max(
            (e.stat().st_mtime for e in os.scandir(backups) if e.name.endswith(".mokura")),
            default=0,
        )
    except OSError:
        newest = 0
    return now - newest > max_hours * 3600


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--data")
    parser.add_argument("--backups")
    parser.add_argument("--min-free-gb", type=float, default=2.0)
    parser.add_argument("--max-backup-hours", type=int, default=36)
    args = parser.parse_args()
    url = os.environ.get("MOKURA_URL", "http://127.0.0.1:8787").rstrip("/")
    problems = check(
        url,
        os.environ.get("MOKURA_TOKEN", ""),
        args.data,
        args.backups,
        args.min_free_gb,
        args.max_backup_hours,
    )
    for problem in problems:
        print(problem)
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
