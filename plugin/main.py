"""SaveHarbour Decky backend.

Runs unprivileged (no `root` flag), spawns the bundled static engine, and keeps a
small ring of engine events for the panel to turn into toasts.

State is module level: Decky calls these methods in more than one way depending
on version, so nothing here depends on being called on an instance.
"""

import json
import os
import subprocess
import threading
from collections import deque

PLUGIN_DIR = os.path.dirname(os.path.abspath(__file__))
BIN = os.path.join(PLUGIN_DIR, "bin", "saveharbour")

# Events the panel should not bother the user with.
QUIET = {"heartbeat", "ready", "games", "stopped"}

_proc = None
_reader = None
_events = deque(maxlen=100)
_last_error = None


def _run(*args, timeout=180):
    """Run the engine once and return its parsed JSON, or raise."""
    if not os.access(BIN, os.X_OK):
        raise RuntimeError(f"engine missing at {BIN}")
    p = subprocess.run(
        [BIN, "--json", *args], capture_output=True, text=True, timeout=timeout
    )
    out = p.stdout.strip().splitlines()
    payload = json.loads(out[-1]) if out else {}
    if p.returncode != 0:
        msg = payload.get("error", {}).get("message") if isinstance(payload, dict) else None
        raise RuntimeError(msg or p.stderr.strip() or f"exit {p.returncode}")
    return payload


def _try(*args, **kwargs):
    global _last_error
    try:
        return {"ok": True, "data": _run(*args, **kwargs)}
    except Exception as e:  # noqa: BLE001 - the panel shows the message
        _last_error = str(e)
        return {"ok": False, "error": str(e)}


class Plugin:
    async def _main(self):
        global _proc, _reader, _last_error
        _events.clear()
        _last_error = None
        _proc = None
        _reader = None

    async def _unload(self):
        await self.stop_watch()

    async def status(self):
        return {
            "engine": os.path.exists(BIN),
            "watching": _proc is not None and _proc.poll() is None,
            "last_error": _last_error,
        }

    async def scan(self):
        return _try("scan")

    async def snapshots(self, game: str):
        return _try("list", game)

    async def backup(self, game: str):
        return _try("snapshot", game)

    async def restore(self, game: str, snapshot: str):
        return _try("restore", game, snapshot)

    async def preview(self, game: str, snapshot: str):
        return _try("restore", game, snapshot, "--dry-run")

    async def start_watch(self):
        global _proc, _reader, _last_error
        if _proc is not None and _proc.poll() is None:
            return {"ok": True, "data": {"already": True}}
        try:
            _proc = subprocess.Popen(
                [BIN, "--json", "watch"],
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
            )
        except Exception as e:  # noqa: BLE001
            _last_error = str(e)
            return {"ok": False, "error": str(e)}

        def pump(stream):
            for line in stream:
                try:
                    event = json.loads(line)
                except Exception:  # noqa: BLE001
                    continue
                if event.get("event") not in QUIET:
                    _events.append(event)

        _reader = threading.Thread(target=pump, args=(_proc.stdout,), daemon=True)
        _reader.start()
        return {"ok": True, "data": {"pid": _proc.pid}}

    async def stop_watch(self):
        global _proc
        if _proc is None or _proc.poll() is not None:
            _proc = None
            return {"ok": True, "data": {"stopped": False}}
        _proc.terminate()
        try:
            _proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            _proc.kill()
        _proc = None
        return {"ok": True, "data": {"stopped": True}}

    async def poll_events(self):
        out = list(_events)
        _events.clear()
        return out
