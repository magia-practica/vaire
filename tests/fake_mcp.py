#!/usr/bin/env python3
"""Minimal stdio MCP server for tests. Logs every tools/call to $VAIRE_FAKE_MCP_LOG."""
import json
import os
import sys

LOG = os.environ.get("VAIRE_FAKE_MCP_LOG")


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    if rid is None:
        continue  # notification
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": req["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "0"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": [
            {"name": n, "inputSchema": {"type": "object"}}
            for n in ("echo", "fail", "rpc_error", "trash_meeting")]}})
    elif method == "tools/call":
        p = req["params"]
        if LOG:
            with open(LOG, "a") as f:
                f.write(json.dumps({"tool": p["name"], "args": p.get("arguments")}) + "\n")
        if p["name"] == "rpc_error":
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32000, "message": "SECRET-MEETING-CONTENT"}})
        elif p["name"] == "fail":
            send({"jsonrpc": "2.0", "id": rid, "result": {
                "isError": True, "content": [{"type": "text", "text": "boom"}]}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "result": {"content": [
                {"type": "text", "text": "a"},
                {"type": "image", "data": "AA==", "mimeType": "image/png"},
                {"type": "text", "text": json.dumps(p.get("arguments"))}]}})
    else:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "no"}})
