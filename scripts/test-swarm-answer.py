#!/usr/bin/env python3
"""Exercise acceptance and repair through the normal swarm command."""

import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


GOAL = "Suggest a startup idea with a buyer and demand test."
REQUIREMENT = "Name the buyer and give a testable next step."
MISSING = "The answer has no startup idea, buyer, or test."
DELIVERABLE = "Build invoice reconciliation for shop owners. Test demand with five paid pilots."


def run_case(binary, recover):
    calls = []

    class Fixture(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = request["messages"]
            system = messages[0]["content"]
            data = json.loads(next(m["content"] for m in messages if m["role"] == "user"))
            assert data["goal"] == GOAL and data["requirements"] == [REQUIREMENT]
            if request["stream"]:
                assert not request.get("tools")
                calls.append("worker")
                answer = DELIVERABLE if recover and data["unmet"] else "Done."
                payload = ("data: " + json.dumps({"choices": [{
                    "delta": {"content": answer}, "finish_reason": "stop"
                }]}) + "\n\ndata: [DONE]\n\n").encode()
                mime = "text/event-stream"
            else:
                stage = system.split("[goal:", 1)[1].split("]", 1)[0]
                calls.append(stage)
                if stage == "answer-plan":
                    if calls.count(stage) > 1:
                        assert MISSING in data["unmet"] or "MaxTokens" in data["unmet"][0]
                    value = {"assignments": ["Provide the missing proposal"]}
                elif stage == "answer-assemble":
                    if recover and calls.count(stage) == 2:
                        value = "Truncated answer."  # Incomplete response must also cause repair.
                    else:
                        answer = DELIVERABLE if recover and calls.count(stage) == 3 else "Market overview."
                        value = answer
                else:
                    assert stage == "answer-review"
                    accepted = recover and calls.count(stage) == 2
                    if accepted:
                        assert data["candidate"]["answer"] == DELIVERABLE
                    value = {"accepted": accepted, "unmet": [] if accepted else [MISSING]}
                payload = json.dumps({"choices": [{
                    "message": {"content": value if isinstance(value, str) else json.dumps(value)},
                    "finish_reason": "length" if value == "Truncated answer." else "stop"
                }]}).encode()
                mime = "application/json"
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    with tempfile.TemporaryDirectory() as temp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Fixture
    ) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            path = Path(temp) / "evidence.json"
            command = [binary, "--provider", "openai", "--model", "fixture",
                       "--base-url", f"http://127.0.0.1:{server.server_port}",
                       "--prompt", GOAL, "--accept", REQUIREMENT, "--evidence", str(path),
                       "--attempts", "1", "--requests", "12"]
            env = {**os.environ, "OPENAI_API_KEY": "local-fixture", "NO_PROXY": "127.0.0.1"}
            result = subprocess.run(command, env=env, capture_output=True, text=True, timeout=30)
            assert path.exists(), result.stderr
            evidence = json.loads(path.read_text())
            assert evidence["accepted"] == recover and len(evidence["rounds"]) == 3, evidence
            assert len(calls) == (11 if recover else 12), calls
            if recover:
                assert result.returncode == 0 and DELIVERABLE in result.stdout, result.stderr
                assert MISSING in evidence["rounds"][0]["unmet"]
                assert "MaxTokens" in evidence["rounds"][1]["unmet"][0]
            else:
                assert result.returncode != 0 and not result.stdout, result.stderr
                assert "goal not achieved" in result.stderr and evidence["unmet"] == [MISSING]
            print("PASS:", "repair after rejected and truncated answers" if recover else "unmet goal exits nonzero with partial evidence")
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    run_case(sys.argv[1], True)
    run_case(sys.argv[1], False)
