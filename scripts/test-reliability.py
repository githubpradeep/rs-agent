"""Exercise rs-agent through its CLI and a real PTY using only a local mock.

Run: python3 scripts/test-reliability.py target/debug/rs-agent
"""

import contextlib
import errno
import fcntl
import http.server
import json
import os
import pathlib
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time


def event(delta, finish=None):
    body = {"choices": [{"delta": delta, "finish_reason": finish}]}
    return f"data: {json.dumps(body, ensure_ascii=False)}\n\n".encode()


class Provider(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = self.path.split("/")[1]
        self.server.arrived.set()
        prior_tool_result = any(m["role"] == "tool" for m in request["messages"])
        try:
            if mode == "backoff" or (mode == "recovery" and prior_tool_result):
                self.send_response(429)
                self.send_header("Retry-After", "8" if mode == "backoff" else "0.02")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if mode == "headers":
                self.server.release.wait(8)

            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Connection", "close")
            self.end_headers()

            if mode == "body":
                self.chunk(event({"content": "mock stream started"}))
                self.server.release.wait(8)
            elif mode == "tools" and not prior_tool_result:
                self.chunk(event({"tool_calls": [
                    {"index": i, "id": f"call_{i}", "type": "function",
                     "function": {"name": "ls", "arguments": '{"path":'}}
                    for i in range(2)
                ]}))
                self.chunk(event({"tool_calls": [
                    {"index": i, "function": {"arguments": f'"{name}"}}'}}
                    for i, name in enumerate(("one", "two"))
                ]}, "tool_calls"))
            elif ((mode == "write" and request["messages"][-1]["role"] == "user")
                  or (mode == "recovery" and not prior_tool_result)):
                self.chunk(event({"tool_calls": [
                    {"index": 0, "id": "write", "type": "function", "function": {
                        "name": "write", "arguments": '{"file_path":"notes","content":"agent"}'
                    }}
                ]}, "tool_calls"))
            elif mode == "patch" and request["messages"][-1]["role"] == "user":
                patch = "--- a/notes\n+++ b/notes\n@@ -1 +1 @@\n-manual\n+patched\n"
                self.chunk(event({"tool_calls": [
                    {"index": 0, "id": "patch", "type": "function", "function": {
                        "name": "apply_patch", "arguments": json.dumps({"patch": patch})
                    }}
                ]}, "tool_calls"))
            else:
                data = event({"content": "café ☕"})
                cut = data.index("é".encode()) + 1
                self.chunk(data[:cut])
                self.chunk(data[cut:])
                self.chunk(event({}, "stop"))
            self.chunk(b"data: [DONE]\n\n")
            self.wfile.write(b"0\r\n\r\n")
        except (BrokenPipeError, ConnectionResetError):
            pass

    def chunk(self, data):
        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
        self.wfile.flush()


@contextlib.contextmanager
def terminal(command, cwd, env):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 160, 0, 0))
    # Attach a controlling terminal in a fresh process, not in a preexec_fn
    # after fork, because the mock HTTP server runs in another thread.
    launcher = (
        "import fcntl, os, subprocess, sys, termios;"
        "os.setsid(); fcntl.ioctl(0, termios.TIOCSCTTY, 0);"
        "result = subprocess.run(sys.argv[1:]);"
        "print('canonical mode restored:', bool(termios.tcgetattr(0)[3] & termios.ICANON), flush=True);"
        "sys.exit(result.returncode)"
    )
    try:
        with subprocess.Popen([sys.executable, "-c", launcher, *command], cwd=cwd, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                yield Terminal(master, child)
            finally:
                if child.poll() is None:
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        child.kill()
    finally:
        os.close(master)
        os.close(slave)


class Terminal:
    def __init__(self, master, child):
        self.master, self.child = master, child

    def probe(self, payload=b"", marker=b"", timeout=3):
        output = bytearray()
        end = time.monotonic() + timeout
        while time.monotonic() < end and (payload or not marker or marker not in output):
            readable, writable, _ = select.select(
                [self.master], [self.master] if payload else [], [], 0.03
            )
            if writable:
                payload = payload[os.write(self.master, payload[:2048]):]
            if readable:
                try:
                    output.extend(os.read(self.master, 65536))
                except OSError as e:
                    if e.errno != errno.EIO:
                        raise
                    break
            if self.child.poll() is not None and not readable:
                break
        assert not payload, "terminal did not consume input"
        assert not marker or marker in output, (marker, bytes(output[:1800]), bytes(output[-400:]))
        return output

    def exit_cleanly(self):
        output = self.probe(b"\x03", b"canonical mode restored: True")
        assert b"\x1b[?1049l" in output
        assert self.child.wait(timeout=3) == 0


def main(binary):
    binary = str(pathlib.Path(binary).resolve(strict=True))
    with tempfile.TemporaryDirectory() as home, \
            http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.arrived = threading.Event()
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            root = pathlib.Path(home)
            config = root / ".rs-agent" / "config.toml"
            config.parent.mkdir()
            config.write_text('provider = "openai"\nmodel = "gpt-4o"\ntheme = "dark"\nauto_goal = false\n')
            env = {"HOME": home, "PATH": os.environ["PATH"], "NO_PROXY": "*",
                   "TERM": "xterm-256color", "RUST_LOG": "error"}

            def command(mode):
                return [binary, "--provider", "openai", "--model", "gpt-4o",
                        "--api-key", "local-test", "--base-url",
                        f"http://127.0.0.1:{server.server_port}/{mode}/v1",
                        "--no-context-files", "--timeout", "15"]

            listed = subprocess.run([binary, "--list-sessions"], cwd=root, env=env,
                                    capture_output=True, text=True, check=True, timeout=5)
            assert "No saved sessions." in listed.stdout, listed.stdout
            print("Offline session listing passed")

            for name in ("one", "two"):
                (root / name).mkdir()
            result = subprocess.run(
                [*command("tools"), "--mode", "json", "-p", "Hello"], cwd=root, env=env,
                capture_output=True, text=True, check=True, timeout=8,
            )
            events = [json.loads(line) for line in result.stdout.splitlines()]
            assert [(e["id"], e["is_error"]) for e in events if e["type"] == "tool_result"] == [
                ("call_0", False), ("call_1", False)
            ], events
            assert "".join(e["text"] for e in events if e["type"] == "text") == "café ☕", events
            print("Batched tool calls, argument fragments, and split Unicode passed")

            for mode in ("headers", "body", "backoff"):
                server.arrived.clear()
                server.release.clear()
                with terminal(command(mode), root, env) as tty:
                    tty.probe(marker=b"/help")
                    marker = {"headers": b"abort", "body": b"started",
                              "backoff": b"retry"}[mode]
                    tty.probe(b"Hello\r", marker)
                    assert server.arrived.wait(timeout=3), mode
                    start = time.monotonic()
                    tty.probe(b"\x1b", "⊘".encode(), timeout=1.5)
                    print(f"Esc during {mode}: {time.monotonic() - start:.3f}s")
                    tty.exit_cleanly()
                server.release.set()

            for length in (65_534, 65_535, 65_536):
                with terminal(command("paste"), root, env) as tty:
                    tty.probe(marker=b"/help")
                    tty.probe(b"\x1b[200~" + b"x" * length + b"\x1b[201~", b"xxxx")
                    tty.exit_cleanly()
            print("Long pastes and terminal cleanup passed")

            notes = root / "notes"
            notes.write_text("original")
            with terminal([*command("write"), "--auto-mode"], root, env) as tty:
                tty.probe(marker=b"/help")
                if b"/help" not in tty.probe(b"Hello\r", "café".encode()):
                    tty.probe(marker=b"/help")
                assert notes.read_text() == "agent"
                tty.probe(b"/revert\r", b"Reverted")
                assert notes.read_text() == "original"
                if b"/help" not in tty.probe(b"Hello\r", "café".encode()):
                    tty.probe(marker=b"/help")
                assert notes.read_text() == "agent", "second write did not run"
                notes.write_text("manual")
                tty.probe(b"/revert\r", b"overwriting")
                assert notes.read_text() == "manual"
                tty.probe(b"/new\r", b"Started")
                tty.probe(b"/revert\r", b"snapshot")
                assert notes.read_text() == "manual"
                tty.exit_cleanly()
            print("Auto-mode write, undo, conflict, and session isolation passed")
            with terminal([*command("patch"), "--auto-mode"], root, env) as tty:
                tty.probe(marker=b"/help")
                tty.probe(b"Hello\r", b"approval")
                assert notes.read_text() == "manual"
                tty.probe(b"d", "café".encode())
                assert notes.read_text() == "manual"
                tty.exit_cleanly()
            print("Auto-mode apply_patch still requires approval")
            with terminal([*command("recovery"), "--auto-mode"], root, env) as tty:
                tty.probe(marker=b"/help")
                tty.probe(b"Hello\r", "recovering…".encode())
                assert notes.read_text() == "agent"
                tty.probe(b"\x1b", "⊘".encode(), timeout=1.5)
                assert notes.read_text() == "agent"
                tty.exit_cleanly()
            print("Stream recovery preserves completed edits")
        finally:
            server.release.set()
            server.shutdown()


if __name__ == "__main__":
    main(sys.argv[1])
