"""Local OpenAI chat SSE witness for the composed loop test."""
import json
import sys
from pathlib import Path
from http.server import BaseHTTPRequestHandler, HTTPServer

log = sys.argv[1]
count = 0


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        global count
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 1_048_576:
            self.send_error(400)
            return
        request = json.loads(self.rfile.read(length))
        count += 1
        with open(log, "a", encoding="utf-8") as output:
            output.write(json.dumps(request) + "\n")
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
            finish = "tool_calls"
        elif count == 1:
            delta = {"tool_calls": [{"index": 0, "id": "call_fixture", "type": "function",
                                     "function": {"name": "search", "arguments": '{"query":"needle"}'}}]}
            finish = "tool_calls"
        else:
            delta = {"content": f"answer-{count}"}
            finish = "stop"
        chunks = [
            {"id": "fixture", "object": "chat.completion.chunk",
             "choices": [{"index": 0, "delta": delta}]},
            {"id": "fixture", "object": "chat.completion.chunk",
             "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
             "usage": {"prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5}},
        ]
        body = ("".join("data: " + json.dumps(chunk) + "\n\n" for chunk in chunks)
                + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


server = HTTPServer(("127.0.0.1", 0), Handler)
print(server.server_address[1], flush=True)
server.serve_forever()
