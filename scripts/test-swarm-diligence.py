#!/usr/bin/env python3
"""CLI fixtures for a killed favorite, targeted reassignment and forged proof.

Use --public for the positive disconfirmation case, which fetches example.com.
No model or search credentials are needed.
"""
import argparse
from collections import Counter
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading


def run(binary, public):
    events = Counter()
    gap = "Verify whether documentation teams already have a free example domain."

    class Fixture(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            msgs = req["messages"]
            data = json.loads(next(m["content"] for m in msgs if m["role"] == "user"))
            if not req["stream"]:
                stage = msgs[0]["content"].split("[goal:", 1)[1].split("]")[0]
                events[stage] += 1
                if stage == "answer-plan":
                    # A generic plan classification must not bypass the original startup goal.
                    value = {"decision": "answer", "assignments": ["Find unsolved problems"]}
                elif stage == "lead-discovery":
                    assert data["maximum"] == 2
                    value = {"leads": [
                        {"thesis": "Sell placeholder URLs", "buyer": "Technical writers",
                         "falsifier": "A usable placeholder domain already exists"},
                        {"thesis": "License example domains", "buyer": "Documentation teams",
                         "falsifier": "Illustrative domains already exist"},
                    ]}
                elif stage == "lead-verdict":
                    drop = public and (data["id"] == 0 or events[stage] > 2)
                    if drop:
                        page, = data["pages"]
                        exhibit = {"source_id": page["id"], "quote": page["text"][:40]}
                    else:
                        exhibit = None if public else {"source_id": "S-invented", "quote": "Existing paid pilots"}
                    value = {
                        "id": data["id"], "status": "drop" if drop else "open" if public else "keep",
                        "reason": "The incumbent already provides an example domain." if drop else gap,
                        "alternative": "example.com", "buyer_evidence": None,
                        "alternative_evidence": exhibit, "demand_test": None,
                    }
                    if public and events[stage] == 2:
                        value = {"malformed": True}  # Must not discard the first lead's decision.
                elif stage == "opportunity-review":
                    assert public and "None supported" in data["report"].split("## Leads ruled out")[0]
                    assert "Sell placeholder URLs" in data["report"].split("## Leads ruled out")[1]
                    value = {"accepted": True, "unmet": []}
                else:
                    raise AssertionError(f"unexpected coordinator stage: {stage}")
                payload = json.dumps({"choices": [{"message": {"content": json.dumps(value)},
                                                    "finish_reason": "stop"}]}).encode()
                mime = "application/json"
            else:
                results = [m["content"] for m in msgs if m["role"] == "tool"]
                if "lead" in data and public and not results:
                    events["fetch"] += 1
                    delta = {"tool_calls": [{"index": 0, "id": "page", "type": "function",
                             "function": {"name": "webfetch", "arguments": json.dumps({"url": "https://example.com/"})}}]}
                else:
                    events["handoff"] += 1
                    delta = {"content": "This is a promising market."}
                payload = ("data: " + json.dumps({"choices": [{"delta": delta,
                    "finish_reason": "tool_calls" if "tool_calls" in delta else "stop"}]})
                    + "\n\ndata: [DONE]\n\n").encode()
                mime = "text/event-stream"
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with tempfile.TemporaryDirectory() as temp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            path = Path(temp) / "evidence.json"
            limit = 20 if public else 9
            cmd = [binary, "--model", "fixture", "--provider", "openai", "--base-url",
                   f"http://127.0.0.1:{server.server_port}", "--prompt", "Explore startup ideas in India",
                   "--web", "--evidence", str(path), "--attempts", "2", "--concurrency", "1",
                   "--requests", str(limit)]
            result = subprocess.run(cmd, capture_output=True, text=True, timeout=60,
                                    env={**os.environ, "OPENAI_API_KEY": "fixture", "EXA_API_KEY": "unused",
                                         "NO_PROXY": "127.0.0.1"})
            assert path.exists(), result.stderr
            data = json.loads(path.read_text())
            assert data["accepted"] == public
            assert limit - data["remaining_requests"] == sum(events.values()) <= limit, events
            assert data["waves"][1]["worker_lead_ids"] == [0, 1]  # Two leads, one active slot.
            if public:
                assert not result.returncode and events["opportunity-review"] == 1, result.stderr
                assert data["waves"][2]["worker_lead_ids"] == [1]
                assert [c["decision"]["status"] for c in data["leads"]] == ["drop", "drop"]
                assert len(data["sources"]) == 1 and events["fetch"] == 3
            else:
                assert result.returncode and not result.stdout and events["opportunity-review"] == 0
                assert all(c["decision"] is None and "quote" in c["gap"] for c in data["leads"])
            print("PASS:", "favorite killed; only the open lead reassigned" if public else "invented evidence cannot buy a recommendation")
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--public", action="store_true")
    args = parser.parse_args()
    run(args.binary, False)
    if args.public:
        run(args.binary, True)
