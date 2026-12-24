"""An Ollama stand-in. "root: X" in the request makes it run X as root; anything after a tool result ends the task."""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def send(self, body):
        data = json.dumps(body).encode() + b"\n"
        self.send_response(200)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.send({"models": [{"name": "gemma4:12b"}]})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["content-length"])))
        last = request["messages"][-1]
        message = {"role": "assistant", "content": ""}
        if "format" in request:
            message["content"] = '{"verdict": "unclear"}'
        elif last["role"] == "tool":
            message["content"] = "RESULT " + last["content"]
        else:
            command = last["content"].split("root: ", 1)[1]
            message["tool_calls"] = [{"function": {"name": "run_as_root", "arguments": {"command": command, "reason": "a test"}}}]
        self.send({"message": message, "done": True})


ThreadingHTTPServer(("127.0.0.1", 11434), Handler).serve_forever()
