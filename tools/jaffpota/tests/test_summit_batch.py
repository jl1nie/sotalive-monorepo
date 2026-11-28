"""summit_batch: 設定の検査と、段の選び方。段の中身は、それぞれのテストで確かめる。"""
import json
import os
import tempfile
import unittest

from jaffpota import summit_batch as sb

CFG = {"parks": "p.json", "munitable": "m.csv", "n03": "n.shp", "db": "s.db", "city_j_fixes": "f.csv"}


class FakeRun:
    def __init__(self):
        self.called = []

    def __getattr__(self, name):
        if name in sb.STAGES:
            return lambda: self.called.append(name)
        raise AttributeError(name)


class TestConfig(unittest.TestCase):
    def write(self, d, cfg):
        p = os.path.join(d, "batch.json")
        with open(p, "w", encoding="utf-8") as f:
            json.dump(cfg, f)
        return p

    def test_valid_config_is_loaded_and_home_is_expanded(self):
        with tempfile.TemporaryDirectory() as d:
            cfg = sb.load_config(self.write(d, {**CFG, "db": "~/s.db", "saved": "~/v"}))
        self.assertEqual(cfg["db"], os.path.expanduser("~/s.db"))
        self.assertEqual(cfg["saved"], os.path.expanduser("~/v"))

    def test_unknown_key_stops(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(SystemExit) as cm:
                sb.load_config(self.write(d, {**CFG, "n03_path": "x"}))  # 打ち間違いを黙って通さない
        self.assertIn("n03_path", str(cm.exception))

    def test_missing_key_stops(self):
        with tempfile.TemporaryDirectory() as d:
            bad = {k: v for k, v in CFG.items() if k != "db"}
            with self.assertRaises(SystemExit) as cm:
                sb.load_config(self.write(d, bad))
        self.assertIn("db", str(cm.exception))


class TestStages(unittest.TestCase):
    def run_from(self, first):
        r = FakeRun()
        with tempfile.TemporaryDirectory() as d:
            ran = sb.run(CFG, d, first, log=lambda m: None, runner=r)
        self.assertEqual(ran, r.called)
        return r.called

    def test_from_selects_the_stage_and_everything_after_it(self):
        self.assertEqual(self.run_from("zones"), ["zones", "candidates", "classify", "export"])
        self.assertEqual(self.run_from("classify"), ["classify", "export"])  # ① ② は流さない(出力に触れない)
        self.assertEqual(self.run_from("export"), ["export"])

    def test_unknown_stage_stops(self):
        with self.assertRaises(SystemExit):
            sb.stages_from("map")


if __name__ == "__main__":
    unittest.main()
