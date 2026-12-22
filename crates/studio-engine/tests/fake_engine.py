#!/usr/bin/env python3
"""Stands in for `python -m acemusic.engine`: same JSON Lines protocol, no GPU, no weights.

The caption picks the behaviour: "crash" dies mid-job, "slow" runs until cancelled, "deaf" answers
nothing any more once it has started, "mute" not even the first question about it. A file named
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


deaf = False
for line in sys.stdin:
    msg = json.loads(line)
    op, data = msg["op"], msg.get("data")
    if deaf or (op == "normalize" and data["caption"] == "mute"):
        continue
    if op == "shutdown":
        continue  # like the real one: it does not exit by itself
    result = {}
    if op == "hello":
        loading = (models / "never-ready").exists()
        result = {"info": {"readiness": "loading" if loading else "ready"}}
    elif op == "normalize":
        result = {"options": {**data, "seed": 7}}
    elif op == "retake":
        # Like the real one: the source must be complete, and the new session gets its beginning.
        source, new = out / "versions" / data["source"]["id"], out / "versions" / data["id"]
        assert (source / data["source"]["checkpoint"]).read_text() == "state"
        new.mkdir(parents=True)
        kept = int(data["seconds"] * 48000) * 8
        (new / "audio.f32").write_bytes((source / "audio.f32").read_bytes()[:kept])
        result = {"options": {**data["source"]["options"], "seed": data["seed"]}, "checkpoint": "compute-1.npz", "samples": kept // 8}
    send(request=msg["request"], result=result)
    if op == "start":
        job = data["jobs"][0]
        send(kind="started", job=job["id"], seed=job["options"]["seed"])
        send(kind="progress", job=job["id"], data={"event": "lm_progress", "stage": "music", "tokens": 5})
        if job["options"]["caption"] == "crash":
            os._exit(1)
        deaf = job["options"]["caption"] == "deaf"
        if job["options"]["caption"] not in ("slow", "deaf"):
            d = out / "versions" / job["id"]
            d.mkdir(parents=True, exist_ok=True)
            level = 0.5 if job.get("checkpoint") else 0.25
            with open(d / "audio.f32", "ab") as f:
                f.write((struct.pack("<f", level) * 2 * 4800)[f.tell():])
            (d / "compute-1.npz").write_text("state")
            send(kind="finished", job=job["id"], outcome="complete")
    elif op == "cancel":
        send(kind="finished", job=data["id"], outcome="paused")
