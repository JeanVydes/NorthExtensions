"""Local OpenAI chat SSE witness capturing exact raw HTTP request bytes (H35)."""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

log = sys.argv[1]
count = 0


def send_sse(handler, chunks):
    body = ("".join("data: " + json.dumps(c) + "\n\n" for c in chunks) + "data: [DONE]\n\n").encode()
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Content-Length", str(len(body)))
    handler.end_headers()
    handler.wfile.write(body)


def is_compaction_request(msgs):
    for msg in msgs:
        if msg.get("role") in ("system", "developer"):
            content = msg.get("content", "")
            if isinstance(content, str) and "<conversation_history>" in content:
                return True
            if isinstance(content, list):
                joined = " ".join(p.get("text", "") for p in content if isinstance(p, dict))
                if "<conversation_history>" in joined:
                    return True
    return False


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        global count
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 4_194_304:
            self.send_error(400)
            return
        raw_bytes = self.rfile.read(length)
        request = json.loads(raw_bytes)
        count += 1
        # Persist the exact unmodified HTTP body bytes (hex) alongside path.
        record = {
            "path": self.path,
            "raw_body_hex": raw_bytes.hex(),
        }
        with open(log, "a", encoding="utf-8") as output:
            output.write(json.dumps(record) + "\n")
        msgs = request.get("messages", [])
        if is_compaction_request(msgs):
            return send_sse(self, [
                {"id": "cmp", "object": "chat.completion.chunk",
                 "choices": [{"index": 0, "delta": {"content": "Compact summary: preserved project context."}}]},
                {"id": "cmp", "object": "chat.completion.chunk",
                 "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 77, "completion_tokens": 13, "total_tokens": 90}},
            ])
        prompt_tokens = sum(len(str(m.get("content", ""))) for m in msgs)
        send_sse(self, [
            {"id": "turn", "object": "chat.completion.chunk",
             "choices": [{"index": 0, "delta": {"content": f"reply-{count}"}}]},
            {"id": "turn", "object": "chat.completion.chunk",
             "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
             "usage": {"prompt_tokens": max(20, prompt_tokens), "completion_tokens": 12, "total_tokens": max(32, prompt_tokens + 12)}},
        ])

    def log_message(self, *_):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_address[1], flush=True)
server.serve_forever()
