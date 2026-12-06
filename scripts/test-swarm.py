#!/usr/bin/env python3
"""Offline regression through the real swarm CLI and Unkernel SDK."""

import argparse
from collections import Counter
import http.server
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import threading
import time


ROOT = Path(__file__).resolve().parents[1]
TASK = ROOT / "evals/tasks/fix_bug"
FIXTURE = "math_util.py"
APPROACHES = ("reproducing", "data flow", "boundary inputs", "similar working")
NO_CHANGE_CASES = ("goal-recover", "goal-exhaust")
GOAL_CASES = ("goal", "goal-clean", "goal-new", "goal-repeat", *NO_CHANGE_CASES)


def goal_reply(req, counts, mode):
    version = "formats/version.txt" if mode == "goal-new" else "version.txt"
    msgs = req["messages"]
    system = next(m["content"] for m in msgs if m["role"] == "system")
    user = next(m["content"] for m in msgs if m["role"] == "user")
    if not req["stream"]:
        assert not req.get("tools"), "a planning call must not have execution tools"
        stage = system.split("[goal:", 1)[1].split("]", 1)[0]
        counts[stage] += 1
        data = json.loads(user)
        if stage == "survey":
            assert sorted(data["file_previews"]) == [FIXTURE, "version.txt"]
            assert "AssertionError" in data["baseline_failure"]
            result = {"assignments": [
                {"files": [FIXTURE], "brief": "Find the addition error."},
                {"files": ["version.txt"], "brief": "Inspect the format version."},
            ]}
        elif stage == "investigate":
            if FIXTURE in data["source"]:
                assert "return a + b + 1" in data["source"][FIXTURE]
                result = "addition-evidence: remove the extra increment"
            else:
                assert data["source"] == {"version.txt": "1\n"}
                result = "version-evidence: format revision starts at 1"
        elif stage == "implement":
            assert "addition-evidence" in str(data["findings"])
            assert "version-evidence" in str(data["findings"])
            result = {"assignments": [
                {"files": [FIXTURE], "brief": "Fix arithmetic."},
                {"files": sorted({"version.txt", version}), "brief": "Tentatively set version 3."},
            ]}
        else:
            assert stage == "repair"
            outcome = data["wave_outcomes"][-1]
            if mode in NO_CHANGE_CASES:
                assert outcome["workers_returned"] == 2
                assert outcome["checks_run"] == 0
                assert not outcome["new_rejected_candidate_available"]
                assert "AssertionError" in data["check_evidence"]["baseline_failure"]
                result = {"assignments": [
                    {"files": [FIXTURE], "brief": "Make a concrete edit and update the version."},
                    {"files": [version], "brief": "Try a complementary change."},
                ]}
                content = json.dumps(result)
                payload = {"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}
                return "application/json", json.dumps(payload).encode()
            evidence = data["check_evidence"]
            assert "expected format version 2" in evidence["acceptance_output"], evidence
            assert "+    return a + b\n" in evidence["rejected_diff"]
            assert "+3\n" in evidence["rejected_diff"]
            result = {"assignments": [
                {"files": [version], "brief": "Repair the version while retaining the arithmetic fix."},
            ]}
        content = result if isinstance(result, str) else json.dumps(result)
        payload = {"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}
        return "application/json", json.dumps(payload).encode()

    results = [m["content"] for m in msgs if m["role"] == "tool"]
    if mode in NO_CHANGE_CASES:
        repairing = "Make a concrete edit" in user or "Try a complementary change" in user
        counts["repair-worker" if repairing else "implementation-worker"] += 1
        if repairing and mode == "goal-recover" and "Make a concrete edit" in user:
            name, args = "bash", {"command": "sed -i 's/return a + b + 1/return a + b/' math_util.py && echo 2 > version.txt"}
        else:
            name, args = None, {}
    elif "Repair the version" in user:
        counts["repair-worker"] += 1
        assert "expected format version 2" in user
        # Confirm the repair guest is seeded with the rejected combined patch.
        name = "edit"
        if mode == "goal-repeat":
            if results:
                assert "expected format version 2" in results[-1]
            args = {"file_path": version, "old_string": "1\n" if results else "3\n",
                    "new_string": "2\n" if results else "1\n"}
        else:
            args = {"file_path": version, "old_string": "3\n", "new_string": "2\n"}
    else:
        counts["implementation-worker"] += 1
        if results:
            name, args = None, {}
        elif "Fix arithmetic" in user:
            assert "addition-evidence" in user
            name = "edit"
            args = {"file_path": FIXTURE, "old_string": "return a + b + 1", "new_string": "return a + b"}
        else:
            assert "Tentatively set version 3" in user and "version-evidence" in user
            if mode == "goal-new":
                name, args = "bash", {"command": "mkdir formats; echo 3 > formats/version.txt; touch formats/empty.txt guest-only"}
            else:
                name, args = "write", {"file_path": version, "content": "3\n"}
    delta = {"content": "Done."} if not name else {
        "tool_calls": [{"index": 0, "id": "goal-call", "type": "function",
                        "function": {"name": name, "arguments": json.dumps(args)}}],
    }
    payload = {"choices": [{"delta": delta, "finish_reason": "tool_calls" if name else "stop"}]}
    return "text/event-stream", ("data: " + json.dumps(payload) + "\n\ndata: [DONE]\n\n").encode()


def handler(mode, counts, busy):
    class FakeProvider(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            msgs = req["messages"]
            user = next(message["content"] for message in msgs if message["role"] == "user")
            assert self.path == "/v1/chat/completions"
            if mode.startswith("goal"):
                assert mode != "goal-clean", "baseline pass should not call the provider"
                kind, payload = goal_reply(req, counts, mode)
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return
            expected_tools = {"read", "write", "edit", "bash"}
            if mode == "web-project":
                expected_tools.update(("websearch", "webfetch"))
            assert {tool["function"]["name"] for tool in req["tools"]} == expected_tools
            idx = next(i for i, marker in enumerate(APPROACHES) if marker in user)
            if mode == "queue":
                assert "assigned hypothesis 0" in user
            counts[idx] += 1
            results = [m["content"] for m in msgs if m["role"] == "tool"]
            cap = (1536 if counts[idx] == 1 else 3072) if mode == "length" else 256
            assert req["max_tokens"] == cap, (req["max_tokens"], cap)
            clipped = mode == "length" and counts[idx] == 1
            if clipped:
                name, args = "write", {"file_path": FIXTURE, "content": "INCOMPLETE\n"}
            elif mode == "ceiling":
                clipped = True
                name, args = "edit", {"file_path": FIXTURE, "old_string": "return a + b + 1", "new_string": "return a + b"}
            elif mode == "web-project":
                if not results:
                    name, args = "webfetch", {"url": "https://example.com/"}
                else:
                    page = json.loads(results[-1])
                    assert page["id"].startswith("S-") and page["url"] == "https://example.com/"
                    name, args = "bash", {"command": "test -z \"${EXA_API_KEY+x}\" && sed -i 's/return a + b + 1/return a + b/' math_util.py"}
            elif mode == "shell":
                name, args = "bash", {"command": "sed -i 's/return a + b + 1/return a + b/' math_util.py; exit 7"}
            elif mode == "combine":
                name, args = ("edit", {"file_path": FIXTURE, "old_string": "return a + b + 1", "new_string": "return a + b"}) if idx == 0 else (
                    "write", {"file_path": "version.txt", "content": "2\n"})
            elif mode == "queue":
                name, args = "edit", {"file_path": FIXTURE, "old_string": "return a + b + 1", "new_string": "return a + b"}
            elif mode == "pool" and idx != 0:
                name = None
            elif mode == "cancel":
                name, args = "bash", {"command": "while :; do :; done"}
                busy.set()
            elif not results:
                name, args = "read", {"file_path": FIXTURE}
            elif len(results) == 1:
                assert "dirty baseline" in results[0]
                name, args = "bash", {
                    "command": (
                        "test -z \"${OPENAI_API_KEY+x}\" && "
                        "test \"$(wc -l </proc/net/route)\" -eq 1 && "
                        "test ! -e private.txt && touch guest-only && echo isolated"
                    )
                }
            elif len(results) == 2:
                assert "Exit: Some(0)" in results[1] and "isolated" in results[1]
                replacement = "return a + b" if mode in ("one", "length") or (mode == "four" and idx == 1) else "return a + b + 2"
                name, args = "edit", {"file_path": FIXTURE, "old_string": "return a + b + 1", "new_string": replacement}
            else:
                assert "coordinator" in results[2] and ("failed" in results[2] or "rejected" in results[2])
                if mode == "pool":
                    name, args = "edit", {"file_path": FIXTURE, "old_string": "return a + b + 2", "new_string": "return a + b"}
                else:
                    name = None
            delta = {"content": "Done."} if name is None else {
                "tool_calls": [{
                    "index": 0, "id": f"call-{len(results)}", "type": "function",
                    "function": {"name": name, "arguments": json.dumps(args)},
                }]
            }
            data = {"choices": [{
                "delta": delta,
                "finish_reason": "length" if clipped else "stop" if name is None else "tool_calls",
            }]}
            payload = ("data: " + json.dumps(data) + "\n\ndata: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    return FakeProvider


def run_case(args, mode):
    counts, busy = Counter(), threading.Event()
    with tempfile.TemporaryDirectory(prefix="rs-agent-swarm-test-") as folder:
        repo = Path(folder)
        original = "# dirty baseline\n" + (TASK / "fixture" / FIXTURE).read_text()
        if mode == "goal-clean":
            original = original.replace("return a + b + 1", "return a + b")
        (repo / FIXTURE).write_text(original)
        (repo / "private.txt").write_text("not selected")
        check = repo / "check.sh"
        check.write_text("set -e\ntest ! -e guest-only\n" + (TASK / "check.sh").read_text())
        version = "formats/version.txt" if mode == "goal-new" else "version.txt"
        if mode in ("combine", *GOAL_CASES):
            (repo / "version.txt").write_text("2\n" if mode == "goal-clean" else "1\n")
            with check.open("a") as f:
                f.write(f'\ntest "$(cat {version})" = 2 || {{ echo "expected format version 2" >&2; exit 1; }}\n')
                if mode == "goal-new":
                    f.write("test -f formats/empty.txt && test ! -s formats/empty.txt\n")
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler(mode, counts, busy)) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            cmd = [
                args.binary, "--root", str(repo), "--file", FIXTURE,
                "--check", str(check), "--distro", args.distro, "--python", args.python,
                "--provider", "openai", "--base-url", f"http://127.0.0.1:{server.server_port}",
                "--model", "swarm-test", "--prompt", (TASK / "prompt.txt").read_text(),
                "--output-tokens", "3072" if mode == "length" else "256",
                "--attempts", "1000" if mode == "queue" else "2" if mode in ("combine", *GOAL_CASES) else "4" if mode in ("four", "pool", "dedup") else "1",
                "--concurrency", "1" if mode == "queue" else "4",
                "--requests", {"queue":"1000","pool":"8","length":"4","shell":"1","combine":"2"}.get(mode, "16"),
                "--timeout", "120",
            ]
            env = {**os.environ, "OPENAI_API_KEY": "offline-test", "NO_PROXY": "127.0.0.1"}
            if not mode.startswith("goal"):
                briefs = repo / "briefs.txt"
                attempts = int(cmd[cmd.index("--attempts") + 1])
                briefs.write_text("".join(
                    f"{APPROACHES[i % len(APPROACHES)]} assigned hypothesis {i}\n" for i in range(attempts)))
                cmd.extend(["--briefs", str(briefs)])
            if mode in ("combine", *GOAL_CASES):
                cmd.extend(["--file", "version.txt"])
            if mode == "goal-new":
                cmd.extend(["--create-under", "formats"])
            if mode == "web-project":
                evidence = repo / "web-evidence.json"
                cmd.extend(["--web", "--evidence", str(evidence)])
                env["EXA_API_KEY"] = "unused-fixture"
            initial = sorted(f.name for f in repo.iterdir())
            start = time.monotonic()
            try:
                with subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as proc:
                    try:
                        if mode == "cancel":
                            assert busy.wait(60), "provider did not see an attempt"
                            time.sleep(0.5)
                            children = subprocess.check_output(["ps", "-Ao", "pid=,ppid="], text=True)
                            helpers = [int(pid) for pid, parent in map(str.split, children.splitlines())
                                       if int(parent) == proc.pid]
                            assert len(helpers) == 1, helpers
                            cancelled = time.monotonic()
                            proc.send_signal(signal.SIGINT)
                        stdout, stderr = proc.communicate(timeout=125)
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait()
                assert (repo / FIXTURE).read_text() == original
                expected = sorted([*initial, evidence.name]) if mode == "web-project" else initial
                assert sorted(f.name for f in repo.iterdir()) == expected
                if mode == "cancel":
                    assert proc.returncode != 0 and not stdout and "swarm cancelled" in stderr, stderr
                    assert "attempt 1: bash" in stderr, stderr
                    assert time.monotonic() - cancelled < 3
                    child = helpers[0]
                    while True:
                        try:
                            os.kill(child, 0)
                        except ProcessLookupError:
                            break
                        assert time.monotonic() - cancelled < 3, "guest helper survived cancellation"
                        time.sleep(0.02)
                elif mode == "goal-clean":
                    assert proc.returncode == 0 and not stdout and not counts, stderr
                    assert "Baseline already passes" in stderr
                elif mode == "goal-exhaust":
                    assert proc.returncode != 0 and not stdout, stderr
                    assert counts["repair"] == 2 and counts["repair-worker"] == 4, counts
                    assert stderr.count("acceptance check:") == 1 and "goal not achieved" in stderr
                elif mode == "ceiling":
                    assert proc.returncode != 0 and not stdout, stderr
                    assert counts == {0: 1} and "output truncated at the configured ceiling" in stderr
                    assert "acceptance check:" not in stderr
                elif mode in ("reject", "dedup"):
                    assert proc.returncode != 0 and not stdout
                    assert counts == ({0: 4} if mode == "reject" else {i:4 for i in range(4)}), counts
                    assert stderr.count("acceptance check:") == 1 and "no candidate passed" in stderr, stderr
                else:
                    assert proc.returncode == 0, stderr
                    if mode == "one":
                        assert counts == {0: 3}, counts
                    elif mode == "web-project":
                        assert counts == {0: 2}, counts
                        saved = json.loads(evidence.read_text())
                        assert saved["accepted"] and len(saved["sources"]) == 1, saved
                    elif mode == "pool":
                        assert counts[0] == 4 and sum(counts.values()) <= 8, counts
                        assert "Exit: Some(1)" in stderr
                    elif mode == "length":
                        assert counts == {0: 4} and "retrying truncated turn with 3072" in stderr
                    elif mode in ("queue", "shell"):
                        assert counts == {0: 1}, counts
                    elif mode == "goal-recover":
                        assert counts["repair"] == 1, counts
                        assert "round 1 incomplete (2 workers returned, 0 stopped, 0 checks" in stderr
                        assert "accepted in round 2" in stderr and "+2\n" in stdout
                    elif mode in ("goal", "goal-new", "goal-repeat"):
                        assert counts == {"survey": 1, "investigate": 2, "implement": 1,
                                          "implementation-worker": 4, "repair": 1,
                                          "repair-worker": 2 if mode == "goal-repeat" else 1}, counts
                        assert "combined attempts" in stderr and "accepted in round 2" in stderr, stderr
                        assert "+2\n" in stdout
                        if mode == "goal-repeat":
                            assert "reusing an earlier acceptance rejection" in stderr
                            assert stderr.count("acceptance check:") == 5, stderr
                        if mode == "goal-new":
                            assert "--- /dev/null\n+++ b/formats/version.txt" in stdout
                            assert "diff --git a/formats/empty.txt b/formats/empty.txt\nnew file mode 100644\n" in stdout
                            assert "guest-only" not in stdout
                        else:
                            assert "--- a/version.txt" in stdout
                        assert (repo / "version.txt").read_text() == "1\n"
                    elif mode == "combine":
                        assert counts == {0: 1, 1: 1} and "combined attempts" in stderr
                        assert "--- a/version.txt" in stdout and (repo / "version.txt").read_text() == "1\n"
                    else:
                        assert counts[1] == 3 and sum(counts.values()) <= 16, counts
                    assert "--- a/math_util.py" in stdout and "+    return a + b\n" in stdout
                    assert "+# dirty baseline" not in stdout
                    assert "ok: math_util.py" in stderr, stderr
                    if mode == "four":
                        assert "attempt 2 acceptance check" in stderr
                    subprocess.run(["git", "apply", "--check"], cwd=repo, input=stdout, text=True, check=True)
                print(f"PASS {mode} ({time.monotonic() - start:.2f}s)", flush=True)
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("distro")
    parser.add_argument("python")
    parser.add_argument("--case", action="append")
    args = parser.parse_args()
    for case in args.case or (*GOAL_CASES, "one", "four", "reject", "cancel", "pool", "length", "queue", "dedup", "ceiling", "shell", "combine"):
        run_case(args, case)
