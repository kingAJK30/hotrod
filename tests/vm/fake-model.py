"""An Ollama stand-in. "root: X" in the request makes it run X as root, and "call: {json}" makes it call a tool; anything after a tool result ends the task."""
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
        if "input" in request:
            return self.send({"embeddings": [[0.1, 0.2] * 200 for _ in request["input"]]})
        last = request["messages"][-1]
        message = {"role": "assistant", "content": ""}
        if "format" in request:
            message["content"] = '{"verdict": "unclear"}'
        elif last["role"] == "tool":
            message["content"] = "RESULT " + last["content"]
        elif "call: " in last["content"]:
            call = json.loads(last["content"].split("call: ", 1)[1])
            message["tool_calls"] = [{"function": {"name": call["tool"], "arguments": call["arguments"]}}]
        else:
            command = last["content"].split("root: ", 1)[1]
            message["tool_calls"] = [{"function": {"name": "run_as_root", "arguments": {"command": command, "reason": "a test"}}}]
        self.send({"message": message, "done": True})


ThreadingHTTPServer(("127.0.0.1", 11434), Handler).serve_forever()
