"""The plugin backend against a stand-in for the engine."""

import asyncio
import importlib.util
import os
import tempfile
import time
import unittest

MAIN = os.path.join(os.path.dirname(__file__), "..", "main.py")


class Backend(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("main", MAIN)
        self.main = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.main)
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.addCleanup(self.main._stop_watch)
        self.main.BIN = os.path.join(self.dir.name, "saveharbour")
        self.plugin = self.main.Plugin()

    def engine(self, script, mode=0o755):
        with open(self.main.BIN, "w") as f:
            f.write("#!/bin/sh\n" + script)
        os.chmod(self.main.BIN, mode)

    def call(self, name, *args):
        return asyncio.run(getattr(self.plugin, name)(*args))

    def until(self, check):
        for _ in range(100):
            if check():
                return
            time.sleep(0.05)
        self.fail("timed out")

    def test_missing_and_not_executable(self):
        self.assertEqual(self.call("status")["engine_state"], "missing")
        self.assertEqual(self.call("scan")["kind"], "engine_missing")
        self.assertEqual(self.call("start_watch")["kind"], "engine_missing")
        self.engine("", 0o644)
        self.assertFalse(self.call("status")["engine"])
        self.assertEqual(self.call("scan")["kind"], "engine_not_executable")

    def test_answers(self):
        self.engine("echo '{\"games\":[]}'")
        self.assertEqual(self.call("scan"), {"ok": True, "data": {"games": []}})
        for script in ("echo nonsense", "echo '[1]'", "true"):
            self.engine(script)
            self.assertEqual(self.call("scan")["kind"], "parse")

    def test_errors_keep_code_and_lose_secrets(self):
        self.engine("echo '{\"error\":{\"code\":10,\"message\":\"password=hunter2\"}}'; exit 10")
        r = self.call("backup", "x")
        self.assertEqual((r["code"], r["error"]), (10, "password=[redacted]"))
        self.engine("echo 'https://a:hunter2@b/' >&2; exit 2")
        self.assertNotIn("hunter2", str(self.call("scan")))
        self.assertNotIn("hunter2", str(self.call("status")))

    def test_short_lock_is_waited_out(self):
        mark = os.path.join(self.dir.name, "mark")
        self.engine(
            f"[ -e {mark} ] && {{ echo '{{}}'; exit 0; }}; : > {mark};"
            "echo '{\"error\":{\"code\":1,\"message\":\"locked: busy\"}}'; exit 1"
        )
        self.assertTrue(self.call("scan")["ok"])

    def test_status_is_not_held_up_by_a_slow_command(self):
        self.engine("sleep 1; echo '{}'")

        async def go():
            scan = asyncio.ensure_future(self.plugin.scan())
            await asyncio.sleep(0.1)
            start = time.monotonic()
            await self.plugin.status()
            took = time.monotonic() - start
            await scan
            return took

        self.assertLess(asyncio.run(go()), 0.5)

    def test_daemon_survives_odd_lines_and_reports_its_death(self):
        self.engine(
            "echo nonsense; echo 5; echo '{\"event\":\"heartbeat\"}';"
            "echo '{\"event\":\"error\",\"message\":\"token=hunter2\"}';"
            "echo '{\"event\":\"fatal\",\"kind\":\"locked\",\"message\":\"locked: x\"}'; exit 1"
        )
        self.assertTrue(self.call("start_watch")["ok"])
        self.until(lambda: (self.call("status")["watch_died"] or {}).get("kind") == "locked")
        self.assertEqual(self.call("poll_events"), [{"event": "error", "message": "token=[redacted]"}])
        self.assertEqual(self.call("poll_events"), [])

    def test_stopping_is_not_dying(self):
        self.engine("exec sleep 60")
        self.call("start_watch")
        self.assertTrue(self.call("status")["watching"])
        self.assertTrue(self.call("stop_watch")["data"]["stopped"])
        self.assertIsNone(self.call("status")["watch_died"])
        self.assertFalse(self.call("stop_watch")["data"]["stopped"])

    def test_sync_is_honest_about_not_being_there(self):
        self.assertFalse(self.call("sync_status")["data"]["supported"])
        self.assertEqual(self.call("resolve_conflict", "x", "local")["kind"], "unsupported")

    def test_unload_works_on_the_class(self):
        asyncio.run(self.main.Plugin._unload(self.main.Plugin))


if __name__ == "__main__":
    unittest.main()
