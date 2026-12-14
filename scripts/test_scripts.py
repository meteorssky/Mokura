"""腳本的單元測試：python -m unittest discover -s scripts"""

import http.server
import json
import os
import tempfile
import threading
import time
import unittest

import eval_agent
import eval_search
import healthcheck


class Unavailable(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(503)
        self.end_headers()

    def log_message(self, *args):
        pass


class Scripts(unittest.TestCase):
    def test_query_file(self):
        cases = eval_search.parse("﻿# 註解\n資料\ta.md|b.md\n\n")
        self.assertEqual(cases, [("資料", ["a.md", "b.md"])])
        with self.assertRaises(SystemExit):
            eval_search.parse("沒有分隔\n")

    def test_agent_tasks_and_grading(self):
        here = os.path.dirname(__file__)
        self.assertEqual(len(eval_agent.load_tasks(os.path.join(here, "agent_tasks.sample.json"))), 3)
        with tempfile.TemporaryDirectory() as folder:
            bad = os.path.join(folder, "t.json")
            with open(bad, "w", encoding="utf-8") as file:
                json.dump([{"id": "x", "prompt": "p", "expect": {"nope": 1}}], file)
            with self.assertRaises(SystemExit):
                eval_agent.load_tasks(bad)
        grade = eval_agent.grade
        self.assertIsNone(grade({"answer_contains": ["甲"]}, "有甲", [], None))
        self.assertIsNotNone(grade({"answer_contains": ["甲"]}, "無", [], None))
        proposals = [{"path": "_agent_inbox/p.md", "proposal_for": "a.md"}]
        expect = {"proposal_for": "a.md", "proposal_contains": "新行"}
        self.assertIsNone(grade(expect, "", proposals, lambda _: "…新行…"))
        self.assertIsNotNone(grade(expect, "", proposals, lambda _: "沒有"))
        self.assertIsNotNone(grade(expect, "", [], lambda _: "新行"))

    def test_healthcheck_reports_dead_service_and_old_backup(self):
        self.assertIn("沒有回應", healthcheck.check("http://127.0.0.1:9", "t")[0])
        down = http.server.HTTPServer(("127.0.0.1", 0), Unavailable)
        thread = threading.Thread(target=down.handle_request)
        thread.start()
        problems = healthcheck.check(f"http://127.0.0.1:{down.server_port}", "t")
        thread.join()
        down.server_close()
        self.assertIn("資料庫", problems[0])
        with tempfile.TemporaryDirectory() as folder:
            now = time.time()
            self.assertTrue(healthcheck.stale(folder, 36, now))
            open(os.path.join(folder, "state-20261213.mokura"), "w").close()
            self.assertFalse(healthcheck.stale(folder, 36, now))
            self.assertTrue(healthcheck.stale(folder, 36, now + 40 * 3600))


if __name__ == "__main__":
    unittest.main()
