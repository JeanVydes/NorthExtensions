#!/usr/bin/env python3
"""Opt-in real SubQ smoke. No credentials or provider payloads are printed."""
import argparse
from contextlib import ExitStack
from pathlib import Path
import json
import os
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import time


def loopback_port():
    with socket.socket() as socket_handle:
        socket_handle.bind(("127.0.0.1", 0))
        return socket_handle.getsockname()[1]


def wait_for_listener(process, port):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise SystemExit("The host exited before listening.")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.15):
                return
        except OSError:
            time.sleep(0.05)
    raise SystemExit("The host did not become ready.")


def assert_completed(lifecycle):
    if lifecycle.get("started") is not True or lifecycle.get("terminal") != "completed":
        raise SystemExit("Missing a committed start or completed execution.")
    execution = lifecycle.get("execution")
    if not isinstance(execution, str) or not execution:
        raise SystemExit("Missing execution identity.")
    return execution


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--north", required=True)
    parser.add_argument("--host", required=True)
    parser.add_argument("--read-fixture", action="store_true",
                        help="exercise SDK ReadTool on a new, synthetic one-file directory")
    args = parser.parse_args()

    key = os.environ.get("NORTH_PROVIDER_SUBQ_KEY")
    if not key or not key.isascii() or any(c.isspace() or not c.isprintable() for c in key):
        raise SystemExit("NORTH_PROVIDER_SUBQ_KEY must be supplied privately.")
    token = secrets.token_urlsafe(32)
    port = loopback_port()
    base_env = {key: os.environ[key] for key in ("HOME", "PATH", "LANG", "LC_ALL")
                if key in os.environ}
    host_env = dict(base_env, NORTH_AGENT_LISTEN=f"127.0.0.1:{port}",
                    NORTH_AGENT_BEARER=token, NORTH_PROVIDER_SUBQ_KEY=key)
    cli_env = dict(base_env, NORTH_SMOKE_BEARER=token)
    base = [args.north]
    route = ["--endpoint", f"http://127.0.0.1:{port}", "--token-env", "NORTH_SMOKE_BEARER"]

    with ExitStack() as resources:
        expected = "1219253925"
        if args.read_fixture:
            root = Path(resources.enter_context(tempfile.TemporaryDirectory()))
            expected = "NORTH-READ-" + secrets.token_hex(8)
            (root / "public-fixture.txt").write_text(expected + "\n", encoding="utf-8")
            host_env["NORTH_AGENT_READ_ROOT"] = str(root)
        # Diagnostics are not included in reusable evidence.
        diagnostic_log = resources.enter_context(tempfile.TemporaryFile())
        host = resources.enter_context(subprocess.Popen(
            [args.host], env=host_env, stdout=subprocess.DEVNULL, stderr=diagnostic_log))
        try:
            wait_for_listener(host, port)
            discovery = subprocess.run(base + ["discover"] + route, env=cli_env,
                                       capture_output=True, text=True, timeout=15, check=False)
            if discovery.returncode != 0 or "north.agent.run" not in discovery.stdout:
                raise SystemExit("The expected operation was not discovered.")
            task = {
                "task": "Use the multiply tool to multiply 12345 by 98765. "
                        "Then answer with only the exact integer from the tool, without separators."
            }
            if args.read_fixture:
                task["task"] = "Use the read tool to read public-fixture.txt. Return only the line's text."
            invocation = subprocess.run(
                base + ["invoke"] + route + ["north.agent.run", "1.0.0", json.dumps(task)],
                env=cli_env, capture_output=True, text=True, timeout=150, check=False
            )
            if invocation.returncode != 0:
                diagnostic = invocation.stderr.strip().replace(key, "[REDACTED]")
                diagnostic = diagnostic.replace(token, "[REDACTED]")
                print(diagnostic[:500], file=sys.stderr)
                diagnostic_log.seek(0)
                for line in diagnostic_log.read(8192).decode("utf-8", errors="replace").splitlines():
                    if line.startswith("north-agent-host: "):
                        print(line.replace(key, "[REDACTED]").replace(token, "[REDACTED]")[:500], file=sys.stderr)
                raise SystemExit("The single RAEP invocation did not succeed.")
            try:
                result = json.loads(invocation.stdout)
            except json.JSONDecodeError:
                raise SystemExit("The CLI did not return one typed JSON reply.") from None
            if result.get("tool_calls") != 1 or result.get("text", "").strip() != expected:
                raise SystemExit("Missing the exact result of one authorized tool call.")
            children = result.get("children", [])
            if len(children) != 2:
                raise SystemExit("Expected two observed inference executions.")
            identities = [assert_completed(result["parent"]), *(assert_completed(c) for c in children)]
            if len(set(identities)) != len(identities):
                raise SystemExit("Parent and children must have distinct identities.")
            if children[0].get("continuity_events", 0) < 1:
                raise SystemExit("The first native SDK result contained no observed continuity.")
            print(json.dumps({
                "model": "subq-savant-1.4",
                "raep_invocations": 1,
                "model_executions": len(children),
                "tool_calls": result["tool_calls"],
                "tool_profile": "read-fixture" if args.read_fixture else "calculator",
                "result": result["text"].strip(),
                "parent": result["parent"],
                "children": children,
            }, sort_keys=True))
        finally:
            host.send_signal(signal.SIGINT)
            try:
                host.wait(timeout=6)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()


if __name__ == "__main__":
    main()
