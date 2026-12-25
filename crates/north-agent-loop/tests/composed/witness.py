"""Local OpenAI chat SSE witness for composed Agent Loop tests (W01-W12)."""
import json
import sys
import time
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

log = sys.argv[1]
count = 0
retry_seen = False


def last_user_text(messages):
    for msg in reversed(messages):
        if msg.get("role") == "user":
            content = msg.get("content")
            if isinstance(content, str):
                return content
            if isinstance(content, list):
                return " ".join(p.get("text", "") for p in content if isinstance(p, dict) and p.get("type") == "text")
    return ""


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


def send_json(handler, status, payload, extra_headers=None):
    body = json.dumps(payload).encode()
    try:
        handler.send_response(status)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Content-Length", str(len(body)))
        for k, v in (extra_headers or {}).items():
            handler.send_header(k, v)
        handler.end_headers()
        handler.wfile.write(body)
    except OSError:
        return


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        try:
            self._do_post()
        except OSError:
            return

    def _do_post(self):
        global count, retry_seen
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 4_194_304:
            self.send_error(400)
            return
        request = json.loads(self.rfile.read(length))
        count += 1
        with open(log, "a", encoding="utf-8") as output:
            output.write(json.dumps(request) + "\n")
        msgs = request.get("messages", [])
        prompt = last_user_text(msgs)
        last_user_idx = max((i for i, m in enumerate(msgs) if m.get("role") == "user"), default=-1)
        has_tool_result = any(m.get("role") == "tool" for m in msgs[last_user_idx + 1:])
        workspace = Path(log).parent / "workspace"

        if workspace.is_dir() and count <= 4:
            path = str(workspace / "state.txt")
            steps = (
                ("write", dict(path=path, content="phase alpha\n")),
                ("read", dict(path=path)),
                ("edit", dict(path=path, edits=[dict(old="alpha", new="beta")])),
                ("search", dict(content="phase beta")),
            )
            name, arguments = steps[count - 1]
            delta = {"tool_calls": [{"index": 0, "id": f"call_{name}", "type": "function",
                                     "function": {"name": name, "arguments": json.dumps(arguments)}}]}
            return send_sse(self, [
                {"id": "fs", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "fs", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        if "shell-fg" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_shell_fg", "type": "function",
                                     "function": {"name": "shell", "arguments": json.dumps({"script": "echo fg-ok; echo fg-err >&2"})}}]}
            return send_sse(self, [
                {"id": "sh_fg", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "sh_fg", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        if "shell-bg-wake" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_shell_bg", "type": "function",
                                     "function": {"name": "shell", "arguments": json.dumps({"script": "sleep 0.4; echo bg-wake-ok", "detach": True})}}]}
            return send_sse(self, [
                {"id": "sh_bg", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "sh_bg", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        if "shell-long-fg" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_shell_long", "type": "function",
                                     "function": {"name": "shell", "arguments": json.dumps({"script": "sleep 30"})}}]}
            return send_sse(self, [
                {"id": "sh_long", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "sh_long", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        if "shell-pty" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_shell_pty", "type": "function",
                                     "function": {"name": "shell", "arguments": json.dumps({"script": "exec sh -i", "mode": "pty", "detach": True})}}]}
            return send_sse(self, [
                {"id": "sh_pty", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "sh_pty", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        if "w02-stream" in prompt:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for piece in ("part-1 ", "part-2 ", "w02-final"):
                chunk = {"id": "w02", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": piece}}]}
                self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())
                self.wfile.flush()
                time.sleep(0.15)
            end = {"id": "w02", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                   "usage": {"prompt_tokens": 5, "completion_tokens": 6, "total_tokens": 11}}
            self.wfile.write(("data: " + json.dumps(end) + "\n\ndata: [DONE]\n\n").encode())
            self.wfile.flush()
            return

        if "w03-slow-stream" in prompt:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            first = {"id": "w03", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": "holding"}}],
                     "usage": {"prompt_tokens": 9, "completion_tokens": 2, "total_tokens": 11}}
            try:
                self.wfile.write(("data: " + json.dumps(first) + "\n\n").encode())
                self.wfile.flush()
                for _ in range(150):
                    time.sleep(0.1)
                    self.wfile.write(b": keepalive\n\n")
                    self.wfile.flush()
            except OSError:
                return
            return

        if "w04-cancel-tool" in prompt and not has_tool_result:
            delta = {"tool_calls": [
                {"index": 0, "id": "call_w04_1", "type": "function", "function": {"name": "search", "arguments": '{"query":"slow-cancel"}'}},
                {"index": 1, "id": "call_w04_2", "type": "function", "function": {"name": "search", "arguments": '{"query":"never-run"}'}},
            ]}
            return send_sse(self, [
                {"id": "w04", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "w04", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]},
            ])

        if "w05-steer-tool" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_w05_1", "type": "function",
                                     "function": {"name": "search", "arguments": '{"query":"slow-steer"}'}}]}
            return send_sse(self, [
                {"id": "w05", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "w05", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]},
            ])

        if "w08-retry-then-ok" in prompt:
            if not retry_seen:
                retry_seen = True
                return send_json(self, 503, {"error": {"message": "overloaded", "type": "server_error"}}, {"Retry-After": "0"})
            return send_sse(self, [
                {"id": "w08", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": "recovered-after-503"}}]},
                {"id": "w08", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}},
            ])

        if "w08-quota-fail" in prompt:
            return send_json(self, 429, {"error": {"message": "quota exceeded", "type": "insufficient_quota", "code": "insufficient_quota"}})

        if "w12-burst" in prompt:
            chunks = [{"id": "w12", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": "B" * 200}}]} for _ in range(8)]
            chunks.append({"id": "w12", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})
            return send_sse(self, chunks)

        if "find needle" in prompt and not has_tool_result:
            delta = {"tool_calls": [{"index": 0, "id": "call_fixture", "type": "function",
                                     "function": {"name": "search", "arguments": '{"query":"needle"}'}}]}
            return send_sse(self, [
                {"id": "fixture", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta}]},
                {"id": "fixture", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                 "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
            ])

        send_sse(self, [
            {"id": "fixture", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {"content": f"answer-{count}"}}]},
            {"id": "fixture", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
             "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
        ])

    def log_message(self, *_):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_address[1], flush=True)
server.serve_forever()
