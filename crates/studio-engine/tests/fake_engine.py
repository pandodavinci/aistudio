#!/usr/bin/env python3
"""Stands in for `python -m acemusic.engine`: same JSON Lines protocol, no GPU, no weights.

The caption picks the behaviour: "crash" dies mid-job, "slow" runs until cancelled. A file named
`never-ready` in --models makes it load forever. Each start appends its pid to <out>/pids, along
with a child that, like vLLM's, outlives its parent and ignores SIGTERM.
"""
import json
import os
import struct
import subprocess
import sys
from pathlib import Path

arg = lambda name: Path(sys.argv[sys.argv.index(name) + 1])
out, models = arg("--out"), arg("--models")
child = subprocess.Popen(["sh", "-c", "trap '' TERM; while :; do sleep 0.2; done"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
with open(out / "pids", "a") as f:
    f.write(f"{os.getpid()} {child.pid}\n")


def send(**msg):
    print(json.dumps(dict(version=1, **msg)), flush=True)


for line in sys.stdin:
    msg = json.loads(line)
    op, data = msg["op"], msg.get("data")
    if op == "shutdown":
        continue  # like the real one: it does not exit by itself
    result = {}
    if op == "hello":
        loading = (models / "never-ready").exists()
        result = {"info": {"readiness": "loading" if loading else "ready"}}
    elif op == "normalize":
        result = {"options": {**data, "seed": 7}}
    send(request=msg["request"], result=result)
    if op == "start":
        job = data["jobs"][0]
        send(kind="started", job=job["id"], seed=7)
        send(kind="progress", job=job["id"], data={"event": "lm_progress", "stage": "music", "tokens": 5})
        if job["options"]["caption"] == "crash":
            os._exit(1)
        if job["options"]["caption"] != "slow":
            d = out / "versions" / job["id"]
            d.mkdir(parents=True)
            (d / "audio.f32").write_bytes(struct.pack("<f", 0.25) * 2 * 4800)
            send(kind="finished", job=job["id"], outcome="complete")
    elif op == "cancel":
        send(kind="finished", job=data["id"], outcome="paused")
