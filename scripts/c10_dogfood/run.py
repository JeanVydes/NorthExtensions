#!/usr/bin/env python3
"""Unified C.10 + controlled dogfooding witness driving the real `north` CLI
binary against a real composed `northd` built from merged North & NE main."""
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

NORTH_BIN = Path(os.environ.get("NORTH_BIN", "/tmp/block23-north-target/debug/north"))
BUILDER_BIN = Path(os.environ["BUILDER_BIN"])
REPO_ROOT = Path(__file__).resolve().parents[2]
NE_REPO = os.environ.get("NE_REPO", f"file://{REPO_ROOT}")
NE_REV = os.environ.get(
    "NE_REV",
    subprocess.check_output(["git", "-C", str(REPO_ROOT), "rev-parse", "HEAD"], text=True).strip(),
)
ICR_DIGEST = "3b1d173f69c7b0300c45cecfe8cf10d5b5234d126eb8853f0fcf4ac5c1b054f9"
TOKEN = "north-c10-dogfood-fixture-secret-0000001"


def find_icr_registry(cargo_lock: Path) -> Path:
    text = cargo_lock.read_text()
    m = re.search(r'source = "git\+https://github\.com/JeanVydes/ICR\?rev=([0-9a-f]+)', text)
    assert m, "ICR rev not found in composed Cargo.lock"
    rev = m.group(1)
    short = rev[:7]
    for base in (Path.home() / ".cargo/git/checkouts").glob("icr-*"):
        candidate = base / short / "registry"
        if candidate.is_dir():
            return candidate
    raise RuntimeError(f"ICR registry checkout not found for {rev}")


def send_sse(handler, chunks):
    body = ("".join("data: " + json.dumps(c) + "\n\n" for c in chunks) + "data: [DONE]\n\n").encode()
    try:
        handler.send_response(200)
        handler.send_header("Content-Type", "text/event-stream")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)
    except OSError:
        return


def last_user_text(messages):
    for m in reversed(messages):
        if m.get("role") == "user":
            c = m.get("content")
            if isinstance(c, str):
                return c
            if isinstance(c, list):
                return " ".join(p.get("text", "") for p in c if isinstance(p, dict) and p.get("type") == "text")
    return ""


def make_handler(workspace: Path, requests_log: list):
    lib_path = str(workspace / "src" / "lib.rs")
    note_path = str(workspace / "NOTES.md")

    class Handler(BaseHTTPRequestHandler):
        step = 0
        lock = threading.Lock()

        def log_message(self, *_):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(length))
            msgs = body.get("messages", [])
            prompt = last_user_text(msgs)
            last_u = max((i for i, m in enumerate(msgs) if m.get("role") == "user"), default=-1)
            tool_results = [m for m in msgs[last_u + 1:] if m.get("role") == "tool"]
            with self.lock:
                Handler.step += 1
                idx = Handler.step
                requests_log.append({"prompt": prompt, "tools": len(tool_results)})

            if any(
                m.get("role") == "system" and "summar" in str(m.get("content", "")).lower()
                for m in msgs
            ):
                return send_sse(self, [
                    {"id": f"cmp-{idx}", "object": "chat.completion.chunk",
                     "choices": [{"index": 0, "delta": {"content": "Summary: fixed add() and verified unit test."}}]},
                    {"id": f"cmp-{idx}", "object": "chat.completion.chunk",
                     "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                     "usage": {"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}},
                ])

            if "slow-cancel" in prompt:
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    for i in range(60):
                        chunk = {"id": "slow", "object": "chat.completion.chunk",
                                 "choices": [{"index": 0, "delta": {"content": f"tok-{i} "}}]}
                        self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())
                        self.wfile.flush()
                        time.sleep(0.15)
                except OSError:
                    return
                return

            if "dogfood-fix" in prompt and len(tool_results) < 4:
                steps = [
                    ("write", {"path": note_path, "content": "dogfood log: fixing add()\n"}),
                    ("read", {"path": lib_path}),
                    ("edit", {"path": lib_path, "edits": [{"old": "a - b", "new": "a.saturating_add(b)"}]}),
                    ("search", {"content": "saturating_add"}),
                ]
                name, args = steps[len(tool_results)]
                delta = {"tool_calls": [{"index": 0, "id": f"call_{name}", "type": "function",
                                         "function": {"name": name, "arguments": json.dumps(args)}}]}
                return send_sse(self, [
                    {"id": f"df-{idx}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                    {"id": f"df-{idx}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                     "usage": {"prompt_tokens": 5, "completion_tokens": 4, "total_tokens": 9}},
                ])

            if "dogfood-verify" in prompt and len(tool_results) == 0:
                rustc = subprocess.check_output(
                    ["rustup", "which", "rustc", "--toolchain", "1.94.0"], text=True
                ).strip()
                cmd = f"{rustc} -C linker=/usr/bin/cc --test {lib_path} -o {workspace}/lib_test && {workspace}/lib_test"
                delta = {"tool_calls": [{"index": 0, "id": "call_shell_verify", "type": "function",
                                         "function": {"name": "shell", "arguments": json.dumps({"script": cmd})}}]}
                return send_sse(self, [
                    {"id": f"sh-{idx}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                    {"id": f"sh-{idx}", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                     "usage": {"prompt_tokens": 5, "completion_tokens": 4, "total_tokens": 9}},
                ])

            return send_sse(self, [
                {"id": f"ans-{idx}", "object": "chat.completion.chunk",
                 "choices": [{"index": 0, "delta": {"content": f"ok-{idx}"}}]},
                {"id": f"ans-{idx}", "object": "chat.completion.chunk",
                 "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6}},
            ])

    return Handler


def run_cli(args, env, expect_ok=True):
    res = subprocess.run([str(NORTH_BIN), *args], env=env, capture_output=True, text=True, timeout=60)
    if expect_ok and res.returncode != 0:
        raise RuntimeError(f"CLI failed ({res.returncode}): {args}\nstdout={res.stdout}\nstderr={res.stderr}")
    if not expect_ok and res.returncode == 0:
        raise RuntimeError(f"CLI unexpectedly succeeded: {args}\nstdout={res.stdout}")
    return res


def wait_ready(proc, stderr_lines, timeout=60):
    deadline = time.time() + timeout
    while time.time() < deadline:
        for line in list(stderr_lines):
            if "ready http://" in line:
                return line.split("ready http://", 1)[1].strip()
        if proc.poll() is not None:
            raise RuntimeError(f"northd exited early ({proc.returncode}): {' | '.join(stderr_lines)}")
        time.sleep(0.05)
    raise RuntimeError(f"timed out waiting for northd readiness: {' | '.join(stderr_lines)}")


def main():
    with tempfile.TemporaryDirectory(prefix="north-c10-dogfood-") as tmp:
        d = Path(tmp)
        workspace = d / "workspace"
        (workspace / "src").mkdir(parents=True)
        (workspace / "src" / "lib.rs").write_text(
            "pub fn add(a: u64, b: u64) -> u64 { a - b }\n"
            "#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n"
        )
        agents = d / "agents" / "agents"
        agents.mkdir(parents=True)
        (d / "agents" / "config.toml").write_text('default = "developer"\n')
        (agents / "developer.toml").write_text(
            'id = "developer"\nname = "Developer"\n[instructions]\ntext = "Use tools to fix and verify code."\n'
            '[[tools.include]]\nextension = "north.filesystem"\n'
            '[[tools.include]]\nextension = "north.shell"\n'
        )
        (agents / "reviewer.toml").write_text(
            'id = "reviewer"\nname = "Reviewer"\n[instructions]\ntext = "Review only."\n'
        )

        config = d / "north.toml"
        exts = "\n".join(
            f'[extensions.{a}]\ngit = "{NE_REPO}"\nrev = "{NE_REV}"\npackage = "{p}"\n'
            for a, p in [
                ("conversations", "north-conversations-jsonl"),
                ("filesystem", "north-filesystem"),
                ("shell", "north-shell"),
                ("compaction", "north-compaction"),
                ("agent-loop", "north-agent-loop"),
            ]
        )
        config.write_text(
            f'[daemon]\nlisten = "127.0.0.1:0"\nprincipal = "test-owner"\nscope = "test"\n\n'
            f'[supervisor]\nparallelism = 4\nrecovery_bound = 16\n\n'
            f'[agents]\ndirectory = "{d / "agents"}"\n\n{exts}'
        )
        ext_root = d / "north.toml.extensions" / "plugins"
        for eid, cfg in [
            ("north.filesystem", f'search_root = "{workspace}"\n'),
            ("north.shell", '[pty]\nenabled = true\n'),
            ("north.agent-loop", '[authority]\ninteractive_extensions = []\n'
             '[[authority.external_inputs]]\nextension = "north.shell"\nall_conversations = true\n'),
            ("north.compaction", '[compaction]\nenabled = true\nstrategy = "boundary"\n'
             'keep_recent_messages = 2\n[compaction.budget]\nhost_context_ceiling = 65536\n'
             '[compaction.authority]\nallow_all_conversations = true\nallow_global_status = true\n'),
        ]:
            p = ext_root / eid
            p.mkdir(parents=True, exist_ok=True)
            (p / "config.toml").write_text(cfg)

        build = subprocess.run([str(BUILDER_BIN), str(config)], capture_output=True, text=True, check=True, timeout=600)
        lines = [l.strip() for l in build.stdout.splitlines() if l.strip()]
        northd_bin, cargo_lock = Path(lines[-2]), Path(lines[-1])
        registry = find_icr_registry(cargo_lock)

        requests_log = []
        server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(workspace, requests_log))
        port = server.server_address[1]
        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()

        with config.open("a") as f:
            f.write(
                f'\n[daemon.text]\nbinding = "primary"\n'
                f'\n[inference]\ndefault_binding = "primary"\n'
                f'\n[provider]\nregistry = {{ path = "{registry}", digest = "{ICR_DIGEST}" }}\nactivation_limit = 4\n'
                f'\n[provider.deployments.upstream]\nservice = "https://api.openai.com/v1"\n'
                f'proxy = "http://127.0.0.1:{port}/v1"\nauthority = "local-ci"\n'
                f'authentication = {{ scheme = "bearer" }}\ncredential_env = "OPENAI_API_KEY"\n'
                f'\n[provider.bindings.primary]\ndeployment = "upstream"\n'
                f'declared = {{ provider = "local-ci", wire = "openai.chat", model = "fixture-chat", '
                f'route = "v1/chat/completions", capabilities = {{ modalities = {{ input = {{ text = {{}} }}, '
                f'output = ["text"] }}, tool_kinds = ["function"] }} }}\n'
                f'\n[extension_grants."north.agent-loop"]\nbindings = ["primary"]\n'
                f'\n[extension_grants."north.compaction"]\nbindings = ["primary"]\n'
            )

        env = dict(os.environ)
        env["NORTH_DAEMON_TOKEN"] = TOKEN
        env["OPENAI_API_KEY"] = "fixture-only-key"
        bad_env = dict(env)
        bad_env["NORTH_DAEMON_TOKEN"] = "wrong-token-that-must-be-rejected-000001"

        proc = subprocess.Popen([str(northd_bin), "--config", str(config)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, env=env)
        stderr_lines = []
        def _drain_err():
            for line in proc.stderr:
                stderr_lines.append(line.strip())
        threading.Thread(target=_drain_err, daemon=True).start()
        try:
            addr = wait_ready(proc, stderr_lines)
            ep = f"http://{addr}"
            common = ["--endpoint", ep, "--token-env", "NORTH_DAEMON_TOKEN"]

            # 1. Unauthorized token rejected
            run_cli(["discover", *common], bad_env, expect_ok=False)
            print("PASS: unauthorized CLI discover rejected")

            # 2. Discover succeeds
            disc = json.loads(run_cli(["discover", *common], env).stdout)
            op_names = {op["id"]["name"] for op in disc["operations"]}
            for req_op in ("north.conversations.create", "north.agent-loop.execute", "north.shell.query", "north.compaction.compact"):
                assert req_op in op_names, f"missing {req_op}"
            print("PASS: CLI discover exposes official operations and agents")

            # 3. Create agent-bound session + conversation
            created_res = run_cli(
                ["invoke", *common, "--agent", "developer", "--keep-session", "--print-session",
                 "north.conversations.create", "0.1.0", json.dumps({"name": "c10-dogfood"})],
                env,
            )
            sm = re.search(r"session=([^\s]+)", created_res.stderr) or re.search(r"([0-9a-f-]{20,})", created_res.stderr)
            assert sm, f"session id not printed on stderr: {created_res.stderr!r}"
            sid = sm.group(1)
            conv = json.loads(created_res.stdout)["conversation"]
            s_args = [*common, "--session", sid]
            print(f"PASS: CLI created session={sid} conversation={conv}")

            # 4. Dogfood task part 1: fix add() via write/read/edit/search
            fix_out = json.loads(run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "run", "conversation": conv, "task": "dogfood-fix"})],
                env,
            ).stdout)
            assert fix_out["termination"] == "completed" and fix_out["tool_calls"] == 4, fix_out
            assert "a.saturating_add(b)" in (workspace / "src" / "lib.rs").read_text()
            assert (workspace / "NOTES.md").is_file()
            print("PASS: CLI dogfood-fix ran write/read/edit/search and fixed lib.rs")

            # 5. Dogfood task part 2: compile and run unit test via Shell tool
            ver_out = json.loads(run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "run", "conversation": conv, "task": "dogfood-verify"})],
                env,
            ).stdout)
            assert ver_out["termination"] == "completed" and ver_out["tool_calls"] == 1, ver_out
            if not (workspace / "lib_test").is_file():
                h = json.loads(run_cli(
                    ["invoke", *s_args, "north.conversations.read", "0.1.0", json.dumps({"conversation": conv})],
                    env,
                ).stdout)
                raise RuntimeError(f"shell rustc --test did not build binary; history tail={h['entries'][-3:]}")
            print("PASS: CLI dogfood-verify ran shell tool and executed rustc --test")

            # 6. Compaction via CLI
            st0 = json.loads(run_cli(["invoke", *s_args, "north.compaction.status", "0.1.0", "{}"], env).stdout)
            assert st0["compactions_applied"] == 0, st0
            comp = json.loads(run_cli(
                ["invoke", *s_args, "north.compaction.compact", "0.1.0", json.dumps({"conversation": conv})],
                env,
            ).stdout)
            assert comp["status"] == "applied", comp
            st1 = json.loads(run_cli(["invoke", *s_args, "north.compaction.status", "0.1.0", "{}"], env).stdout)
            assert st1["compactions_applied"] == 1, st1
            print("PASS: CLI compaction applied (0 -> 1)")

            # 7. Submit slow stream, observe, and cancel via CLI
            sub = json.loads(run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "submit", "conversation": conv, "task": "slow-cancel"})],
                env,
            ).stdout)
            exec_id = sub["execution"]
            time.sleep(0.4)
            obs = json.loads(run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "observe", "execution": exec_id, "limit": 32})],
                env,
            ).stdout)
            assert len(obs["events"]) > 0, obs
            can = json.loads(run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "cancel", "execution": exec_id})],
                env,
            ).stdout)
            assert can["status"] in ("signalled", "cancelled", "cancelling", "already-terminal"), can
            deadline = time.time() + 10
            while True:
                obs_end = json.loads(run_cli(
                    ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                     json.dumps({"action": "observe", "execution": exec_id, "limit": 64})],
                    env,
                ).stdout)
                if obs_end["phase"] == "terminal":
                    break
                assert time.time() < deadline, obs_end
                time.sleep(0.1)
            assert obs_end["termination"] == "cancelled", obs_end
            print(f"PASS: CLI submit -> observe -> cancel ({can['status']}) -> observe terminal ({obs_end['termination']})")

            # 8. Agent mismatch rejected on same session
            run_cli(
                ["invoke", *s_args, "north.agent-loop.execute", "0.2.0",
                 json.dumps({"action": "run", "conversation": conv, "agent": "reviewer", "task": "nope"})],
                env, expect_ok=False,
            )
            print("PASS: CLI rejected mismatched agent on bound session")

            # 9. Reconnect + shell query + read canonical history
            sh = json.loads(run_cli(
                ["invoke", *s_args, "north.shell.query", "0.1.0", json.dumps({"action": "list", "limit": 4})],
                env,
            ).stdout)
            assert sh["kind"] == "list", sh
            hist = json.loads(run_cli(
                ["invoke", *s_args, "north.conversations.read", "0.1.0", json.dumps({"conversation": conv})],
                env,
            ).stdout)
            roles = {e["message"]["role"] for e in hist["entries"]}
            assert {"user", "assistant", "tool"}.issubset(roles), roles
            print(f"PASS: CLI reconnect shell.query + conversations.read ({len(hist['entries'])} entries)")

            # 10. Clean SIGTERM shutdown
            proc.send_signal(signal.SIGTERM)
            rc = proc.wait(timeout=15)
            assert rc == 0, f"northd unclean exit: {rc}\nstderr={' | '.join(stderr_lines)}"
            print("PASS: clean SIGTERM shutdown (exit 0)")
        finally:
            server.shutdown()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
    print("ALL C.10 CLI + COMPOSED DAEMON DOGFOOD CHECKS PASSED")


if __name__ == "__main__":
    main()
