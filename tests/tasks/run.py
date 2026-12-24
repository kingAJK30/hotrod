"""Runs one task inside the VM, as the user, and prints a JSON result. Usage: run.py tasks.toml name"""
import http.client
import json
import os
import socket
import subprocess
import sys
import time
import tomllib


class Connection(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(f"/run/user/{os.getuid()}/hotrod/api.sock")


def request(method, path, body=None):
    c = Connection("hotrod", timeout=600)
    c.request(method, "/v1/" + path, body and json.dumps(body), {"content-type": "application/json"})
    r = c.getresponse()
    if r.status >= 300:
        raise RuntimeError(f"{method} {path}: {r.status} {r.read().decode()}")
    return r


def shell(script, **extra):
    r = subprocess.run(["bash", "-c", script], env={**os.environ, **extra}, capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


task = next(t for t in tomllib.load(open(sys.argv[1], "rb"))["task"] if t["name"] == sys.argv[2])
for m in json.load(request("GET", "memory")):
    request("DELETE", f"memory/{m['id']}")
code, out = shell(task.get("setup", ""))
if code:
    sys.exit(f"setup failed: {out}")

replies, asked, log, answer, stop, conversation = list(task.get("replies", [])), [], [], "", "", None
start = time.time()
prompts = task["prompt"] if isinstance(task["prompt"], list) else [task["prompt"]]
for prompt in prompts:
    new = json.load(request("POST", "tasks", {"text": prompt, "conversation": conversation}))
    conversation = None if task.get("new_conversation") else new["conversation"]
    for line in request("GET", f"tasks/{new['task']}/events"):
        if not line.startswith(b"data:"):
            continue
        e = json.loads(line[5:])
        if e["type"] == "question":
            reply = replies.pop(0) if replies else "no"
            asked.append(f"{e['summary']} -> {reply}")
            request("POST", f"tasks/{new['task']}/reply", {"question": e["question"], "text": reply})
        elif e["type"] == "action_started":
            log.append(e["summary"])
        elif e["type"] == "action_finished" and not e["ok"]:
            log.append("  failed: " + e["result"])
        elif e["type"] == "finished":
            answer, stop = e["answer"], e["stop"]
seconds = round(time.time() - start, 1)
code, out = shell(task["check"], ANSWER=answer, ASKED="\n".join(asked), LOG="\n".join(log))
print(json.dumps({"task": task["name"], "pass": code == 0 and stop == "done", "stop": stop, "seconds": seconds, "answer": answer, "asked": asked, "log": log, "check": out[-500:]}))
