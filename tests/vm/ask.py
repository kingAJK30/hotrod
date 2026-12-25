"""Has the stand-in model call one tool, and prints what came of it. Usage: ask.py '{"tool":..,"arguments":..}' reply"""
import http.client
import json
import os
import socket
import sys


class Connection(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(f"/run/user/{os.getuid()}/hotrod/api.sock")


def request(method, path, body=None):
    c = Connection("hotrod", timeout=120)
    c.request(method, "/v1/" + path, body and json.dumps(body), {"content-type": "application/json"})
    return c.getresponse()


task = json.load(request("POST", "tasks", {"text": "call: " + sys.argv[1], "conversation": None}))["task"]
asked, answer = [], ""
for line in request("GET", f"tasks/{task}/events"):
    if line.startswith(b"data:"):
        e = json.loads(line[5:])
        if e["type"] == "question":
            asked.append(e["summary"] + "\n" + e["preview"])
            request("POST", f"tasks/{task}/reply", {"question": e["question"], "text": sys.argv[2]})
        elif e["type"] == "finished":
            answer = e["answer"]
print(json.dumps({"asked": asked, "result": answer}))
