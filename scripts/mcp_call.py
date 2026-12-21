#!/usr/bin/env python3
"""Call one studio MCP tool from the command line (for testing).

    python3 scripts/mcp_call.py list_models
    python3 scripts/mcp_call.py get_job '{"id":"abc"}'
"""
import json
import sys
import urllib.request

import os
URL = f"http://127.0.0.1:{os.environ.get('STUDIO_PORT', '7777')}/mcp"
HEADERS = {"content-type": "application/json", "accept": "application/json, text/event-stream"}


def post(body, session=None):
    headers = dict(HEADERS, **({"mcp-session-id": session} if session else {}))
    req = urllib.request.Request(URL, json.dumps(body).encode(), headers)
    with urllib.request.urlopen(req) as r:
        sid = r.headers.get("mcp-session-id")
        text = r.read().decode()
    msgs = [json.loads(l[6:]) for l in text.splitlines() if l.startswith("data: {")]
    if not msgs and text.strip().startswith("{"):
        msgs = [json.loads(text)]
    return sid, msgs


def main():
    tool, args = sys.argv[1], json.loads(sys.argv[2]) if len(sys.argv) > 2 else {}
    sid, _ = post({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "mcp_call", "version": "1"}}})
    post({"jsonrpc": "2.0", "method": "notifications/initialized"}, sid)
    _, msgs = post({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {"name": tool, "arguments": args}}, sid)
    for m in msgs:
        if "result" in m:
            for c in m["result"]["content"]:
                print(c.get("text"))
        else:
            print(m)


if __name__ == "__main__":
    main()
