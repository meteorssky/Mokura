#!/usr/bin/env python3
"""agent 可用性評測：用 `claude -p` 經 MCP 跑固定任務並自動評分。

**會使用你的 Claude 額度，並把任務與讀到的筆記內容送給模型供應商。** 請用測試筆記庫。

任務檔是 JSON：
  [{"id": "t1", "prompt": "...", "expect": {"answer_contains": ["..."],
    "proposal_contains": "...", "proposal_for": "path.md"}}]

    MOKURA_URL=http://127.0.0.1:8787 MOKURA_TOKEN=<agent write token> \
    MOKURA_OWNER_TOKEN=<唯讀使用者 token> \
      python scripts/eval_agent.py scripts/agent_tasks.sample.json --repeat 3

加 --dry-run 只檢查任務檔與設定，不呼叫模型。
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

EXPECT_KEYS = {"answer_contains", "proposal_contains", "proposal_for"}


def load_tasks(path):
    with open(path, encoding="utf-8-sig") as file:
        tasks = json.load(file)
    seen = set()
    for task in tasks:
        if not task.get("id") or not task.get("prompt") or not task.get("expect"):
            sys.exit(f"任務缺 id、prompt 或 expect：{task}")
        if task["id"] in seen:
            sys.exit(f"任務 id 重複：{task['id']}")
        seen.add(task["id"])
        unknown = set(task["expect"]) - EXPECT_KEYS
        if unknown:
            sys.exit(f"{task['id']} 有不認得的 expect：{unknown}")
    return tasks


def api(url, token, path):
    request = urllib.request.Request(f"{url}/api/v1{path}", headers={"authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def grade(expect, answer, new_proposals, read):
    for text in expect.get("answer_contains", []):
        if text not in answer:
            return f"回答缺少「{text}」"
    if "proposal_contains" in expect or "proposal_for" in expect:
        for proposal in new_proposals:
            if expect.get("proposal_for") and proposal.get("proposal_for") != expect["proposal_for"]:
                continue
            if expect.get("proposal_contains", "") in read(proposal["path"]):
                return None
        return "沒有符合的提案"
    return None


def run_claude(prompt, config, model):
    command = [
        "claude", "-p", prompt,
        "--mcp-config", config, "--strict-mcp-config",
        "--allowedTools", "mcp__mokura",
        "--output-format", "json",
    ]
    if model:
        command += ["--model", model]
    done = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", timeout=600)
    if done.returncode != 0:
        return "", {}, f"claude 失敗：{done.stderr.strip()[:200]}"
    result = json.loads(done.stdout)
    return result.get("result", ""), result.get("usage", {}), None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("tasks")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--model")
    parser.add_argument("--threshold", type=float, default=0.9)
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    tasks = load_tasks(args.tasks)
    url = os.environ.get("MOKURA_URL", "").rstrip("/")
    agent = os.environ.get("MOKURA_TOKEN", "")
    owner = os.environ.get("MOKURA_OWNER_TOKEN", "")
    if args.dry_run:
        print(f"任務 {len(tasks)} 個，每個 {args.repeat} 次，共 {len(tasks) * args.repeat} 次呼叫")
        return
    if not (url and agent and owner):
        sys.exit("請設定 MOKURA_URL、MOKURA_TOKEN、MOKURA_OWNER_TOKEN")

    # token 只寫進暫存的設定檔，結束後刪除
    config = {"mcpServers": {"mokura": {"type": "http", "url": f"{url}/mcp",
                                        "headers": {"Authorization": f"Bearer {agent}"}}}}
    handle, path = tempfile.mkstemp(suffix=".json")
    with os.fdopen(handle, "w", encoding="utf-8") as file:
        json.dump(config, file)
    passed = total = tokens = 0
    try:
        for task in tasks:
            for _ in range(args.repeat):
                before = {p["path"] for p in api(url, owner, "/proposals")["proposals"]}
                answer, usage, failure = run_claude(task["prompt"], path, args.model)
                new = [p for p in api(url, owner, "/proposals")["proposals"] if p["path"] not in before]
                read = lambda note: api(url, owner, "/notes/" + urllib.parse.quote(note))["content"]
                failure = failure or grade(task["expect"], answer, new, read)
                total += 1
                passed += failure is None
                tokens += usage.get("input_tokens", 0) + usage.get("output_tokens", 0)
                print(f"{'ok ' if failure is None else '失敗'} {task['id']} {failure or ''}")
    finally:
        os.remove(path)
    rate = passed / total
    print(f"\n成功 {passed}/{total}（{rate:.0%}），門檻 {args.threshold:.0%}；token 合計 {tokens}")
    sys.exit(0 if rate >= args.threshold else 1)


if __name__ == "__main__":
    main()
