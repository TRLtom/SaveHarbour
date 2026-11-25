"""SaveHarbour Decky backend.

Runs unprivileged (no `root` flag), spawns the bundled static engine, and keeps a
small ring of engine events for the panel to turn into toasts.

State is module level: Decky calls these methods in more than one way depending
on version, so nothing here depends on being called on an instance.
"""

import asyncio
import json
import os
import re
import subprocess
import threading
import time
from collections import deque
from concurrent.futures import ThreadPoolExecutor

PLUGIN_DIR = os.path.dirname(os.path.abspath(__file__))
BIN = os.path.join(PLUGIN_DIR, "bin", "saveharbour")

# Events the panel should not bother the user with. `fatal` is shown through
# `status` instead, because it explains a state and not a moment.
QUIET = {"heartbeat", "ready", "games", "stopped", "fatal"}

_proc = None
_reader = None
_events = deque(maxlen=100)
_last_error = None
_fatal = None
_wanted = False  # the user asked for `watch` and has not stopped it

_watch_lock = threading.Lock()
# One at a time: engine commands take the store lock and would refuse each other.
# In a thread, because a slow scan must not hold up `status`.
_engine = ThreadPoolExecutor(max_workers=1)

_REDACT = [
    (re.compile(r"(?i)([a-z][a-z0-9+.-]*://)[^/\s@]+@"), r"\1[redacted]@"),
    (re.compile(r"(?i)\b(bearer|basic)\s+[a-z0-9+/=._~-]{8,}"), r"\1 [redacted]"),
    (
        re.compile(
            r"(?i)([a-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key"
            r"|authorization|signature|credential)[a-z0-9_-]*[\"']?\s*[:=]\s*)"
            r"(?!\[redacted)(?!(?:bearer|basic) \[redacted)(\"[^\"]*\"|'[^']*'|[^\s,;&}]+)"
        ),
        r"\1[redacted]",
    ),
    (re.compile(r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"), "[redacted]"),
]


def _redact(text):
    for pattern, to in _REDACT:
        text = pattern.sub(to, text)
    return text


class EngineError(Exception):
    def __init__(self, message, code=None, kind=None):
        super().__init__(message)
        self.code = code
        self.kind = kind


def _engine_state():
    if not os.path.isfile(BIN):
        return "missing"
    return "ok" if os.access(BIN, os.X_OK) else "not_executable"


def _run(*args, timeout=180):
    """Run the engine once and return its parsed JSON, or raise."""
    state = _engine_state()
    if state != "ok":
        raise EngineError(f"engine {state} at {BIN}", kind=f"engine_{state}")
    try:
        p = subprocess.run(
            [BIN, "--json", *args],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        raise EngineError(f"no answer within {timeout} s", kind="timeout") from None
    out = p.stdout.strip().splitlines()
    try:
        payload = json.loads(out[-1]) if out else None
    except ValueError:
        payload = None
    if p.returncode != 0:
        error = payload.get("error") if isinstance(payload, dict) else None
        error = error if isinstance(error, dict) else {}
        raise EngineError(
            error.get("message") or p.stderr.strip() or f"exit {p.returncode}",
            code=p.returncode,
            kind=error.get("kind"),
        )
    if not isinstance(payload, dict):
        raise EngineError("the engine's answer could not be read", kind="parse")
    return payload


def _failure(e):
    global _last_error
    message = _redact(str(e))
    _last_error = message
    return {
        "ok": False,
        "error": message,
        "code": getattr(e, "code", None),
        "kind": getattr(e, "kind", None),
    }


def _try(*args, **kwargs):
    # A lock held by the daemon for one snapshot is gone in a moment. A command
    # that was refused for it has not done anything.
    for wait in (0.3, 0.7, 1.5, None):
        try:
            return {"ok": True, "data": _run(*args, **kwargs)}
        except Exception as e:  # noqa: BLE001 - the panel shows the message
            if wait is None or not str(e).startswith("locked:"):
                return _failure(e)
        time.sleep(wait)


async def _call(*args):
    return await asyncio.get_running_loop().run_in_executor(_engine, lambda: _try(*args))


def _watching():
    return _proc is not None and _proc.poll() is None


def _pump(stream):
    global _fatal
    for line in stream:
        try:
            event = json.loads(line)
        except ValueError:
            continue
        # Never let an odd line end this thread: a full pipe stalls the daemon.
        if not isinstance(event, dict):
            continue
        if isinstance(event.get("message"), str):
            event["message"] = _redact(event["message"])
        if event.get("event") == "fatal":
            _fatal = event
        if event.get("event") not in QUIET:
            _events.append(event)


def _start_watch():
    global _proc, _reader, _fatal, _wanted
    with _watch_lock:
        if _watching():
            return {"ok": True, "data": {"already": True}}
        _fatal = None
        try:
            state = _engine_state()
            if state != "ok":
                raise EngineError(f"engine {state} at {BIN}", kind=f"engine_{state}")
            _proc = subprocess.Popen(
                [BIN, "--json", "watch"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                errors="replace",
                bufsize=1,
            )
        except Exception as e:  # noqa: BLE001
            return _failure(e)
        _wanted = True
        _reader = threading.Thread(target=_pump, args=(_proc.stdout,), daemon=True)
        _reader.start()
        return {"ok": True, "data": {"pid": _proc.pid}}


def _stop_watch():
    global _proc, _wanted
    with _watch_lock:
        _wanted = False
        if not _watching():
            _proc = None
            return {"ok": True, "data": {"stopped": False}}
        _proc.terminate()
        try:
            _proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            _proc.kill()
            _proc.wait()
        _proc = None
        return {"ok": True, "data": {"stopped": True}}


class Plugin:
    async def _main(self):
        global _proc, _reader, _last_error, _fatal, _wanted
        _events.clear()
        _last_error = None
        _proc = None
        _reader = None
        _fatal = None
        _wanted = False

    async def _unload(self):
        await asyncio.to_thread(_stop_watch)

    async def status(self):
        watching = _watching()
        died = None
        if _wanted and not watching and _proc is not None:
            fatal = _fatal or {}
            died = {
                "code": _proc.returncode,
                "kind": fatal.get("kind"),
                "message": fatal.get("message"),
            }
        state = _engine_state()
        return {
            "engine": state == "ok",
            "engine_state": state,
            "watching": watching,
            "watch_died": died,
            "last_error": _last_error,
        }

    async def scan(self):
        return await _call("scan")

    async def snapshots(self, game: str):
        return await _call("list", game)

    async def all_snapshots(self):
        return await _call("list")

    async def backup(self, game: str):
        return await _call("snapshot", game)

    async def restore(self, game: str, snapshot: str):
        return await _call("restore", game, snapshot)

    async def preview(self, game: str, snapshot: str):
        return await _call("restore", game, snapshot, "--dry-run")

    # The engine has sync, but no command for it yet. When it has one, `status`
    # is the JSON of its `SyncStatus` and choice is "local" or "remote".
    async def sync_status(self):
        return {"ok": True, "data": {"supported": False, "status": None}}

    async def resolve_conflict(self, game: str, choice: str):
        return _failure(EngineError("no sync command in this engine", kind="unsupported"))

    async def start_watch(self):
        return await asyncio.to_thread(_start_watch)

    async def stop_watch(self):
        return await asyncio.to_thread(_stop_watch)

    async def poll_events(self):
        out = []
        while _events:
            out.append(_events.popleft())
        return out
