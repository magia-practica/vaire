#!/usr/bin/env python3
"""Stdlib-only fake yogurt-mcp (stdio). Canned data shaped like the real server.
VAIRE_FAKE_YOGURT_PAGE caps the page size of list_meetings; VAIRE_FAKE_MCP_LOG logs calls."""
import json
import os
import sys
import time

LOG = os.environ.get("VAIRE_FAKE_MCP_LOG")
PAGE = int(os.environ.get("VAIRE_FAKE_YOGURT_PAGE", "100"))


def meeting(i, title, start, end, imported=False, people=None):
    # Real rows (checked 2026-12-02): finished meetings all have "recording": false (it means a
    # recording is in progress); only imported meetings carry "imported": true, and no "app".
    row = {"id": i, "title": title, "start": start, "end": end,
           "people": [a["name"] for a in (people or [])],
           "attendees": people or [], "app": None if imported else "zoom", "recording": False, "folders": []}
    if imported:
        row["imported"] = True
    return row


ME = {"name": "Rodion Raskolnikov", "email": "rodion@example.com"}
SAM = {"name": "Sam", "email": None}
SENTINEL = "SECRET-MEETING-CONTENT"
FAIL_DETAIL = os.environ.get("VAIRE_FAKE_YOGURT_FAIL_DETAIL")
MALFORMED_DETAIL = os.environ.get("VAIRE_FAKE_YOGURT_MALFORMED_DETAIL")
ERROR_TEXT = os.environ.get("VAIRE_FAKE_YOGURT_ERROR_TEXT")
BAD_LINES = os.environ.get("VAIRE_FAKE_YOGURT_BAD_LINES")
SLEEP = float(os.environ.get("VAIRE_FAKE_YOGURT_SLEEP", "0"))
NO_EVENT_KEY = os.environ.get("VAIRE_FAKE_YOGURT_NO_EVENT_KEY")
LIST = [  # newest first
    meeting("m4", "Newest", "2026-12-04T10:00:00.000Z", "2026-12-04T10:30:00.000Z", False, [ME]),
    meeting("m3", "Imported call", "2026-12-03T10:00:00.000Z", "2026-12-03T10:30:00.000Z", True, [SAM]),
    meeting("m2", "Standup", "2026-12-02T18:33:43.948Z", "2026-12-02T19:00:00.000Z", False, [ME, SAM]),
    meeting("m0", "Mine only", "2026-11-15T09:00:00.000Z", "2026-11-15T09:30:00.000Z", False, []),
    meeting("m1", "Oldest", "2026-11-01T09:00:00.000Z", None, False, []),
]
DETAIL = {
    "m0": {"myNotes": "only mine", "summary": "", "calendar_event": None},
    "m2": {"myNotes": "my private line", "summary": "Summary text",
           "calendar_event": {"title": "Team standup", "start": "2026-12-02T18:30:00.000Z",
                              "end": "2026-12-02T19:00:00.000Z", "calendar": "Work"}},
    "m3": {"myNotes": "", "summary": "Only summary", "calendar_event": None},
}
TEXT = {"m2": "[00:01] Rodion Raskolnikov: hello\n[00:05] Sam: hi there\n", "m3": "[00:00] Sam: no trailing newline"}
LINES = {
    "m2": [{"start_ms": 1000, "end_ms": 4000, "speaker": "Rodion Raskolnikov", "is_me": True, "text": "hello"},
           {"start_ms": 5000, "end_ms": 7000, "speaker": "Sam", "is_me": False, "text": "hi there"}],
    "m3": [{"start_ms": 0, "end_ms": 1000, "speaker": "Sam", "is_me": False, "text": "no trailing newline"}],
}


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def text(s):
    return {"content": [{"type": "text", "text": s}]}


def call(name, a):
    if name == "list_meetings":
        rows = [m for m in LIST if "before" not in a or m["start"] < a["before"]]
        return text(json.dumps(rows[: min(int(a.get("limit", 100)), PAGE)]))
    base = next((m for m in LIST if m["id"] == a.get("id")), None)
    if name == "get_meeting":
        if a["id"] == MALFORMED_DETAIL:
            return text("not json {")
        if a["id"] == FAIL_DETAIL:
            return {"isError": True, "content": [{"type": "text", "text": ERROR_TEXT or "detail failed"}]}
        d = {"calendar_event": None, "suggested_folder": None, "myNotes": "", "summary": ""}
        d.update(base or {})
        d.update(DETAIL.get(a["id"], {}))
        if a["id"] == NO_EVENT_KEY:
            del d["calendar_event"]
        return text(json.dumps(d))
    if name == "get_transcript":
        if SLEEP:
            time.sleep(SLEEP)
        if a.get("format") == "lines":
            if BAD_LINES:
                return text("not json {")
            return text(json.dumps(LINES.get(a["id"], [])))
        return text(TEXT.get(a["id"], ""))
    return {"isError": True, "content": [{"type": "text", "text": "unknown tool"}]}


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    if rid is None:
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": req["params"]["protocolVersion"],
            "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-yogurt", "version": "0"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": [
            {"name": n, "inputSchema": {"type": "object"}}
            for n in ("list_meetings", "get_meeting", "get_transcript")]}})
    elif method == "tools/call":
        p = req["params"]
        if LOG:
            with open(LOG, "a") as f:
                f.write(json.dumps({"tool": p["name"], "args": p.get("arguments")}) + "\n")
        send({"jsonrpc": "2.0", "id": rid, "result": call(p["name"], p.get("arguments") or {})})
    else:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "no"}})
