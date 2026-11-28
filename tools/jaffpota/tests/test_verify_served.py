"""verify_served と sotaapp のクライアント。"""
import json
import os
import tempfile
import unittest
from unittest import mock

from jaffpota import verify_served as vs
from jaffpota.sotaapp import ApiError, Client, quote_code


class TestClient(unittest.TestCase):
    def test_get_calls_the_public_api_without_authorization(self):
        calls = []

        def srv(method, url, headers, body):
            calls.append((method, url, headers))
            return 200, {}, b'{"ok": true}'

        self.assertEqual(Client("https://x", request=srv).get("/sota/summits/" + quote_code("JA/AA-001") + "/pota"), {"ok": True})
        self.assertEqual(calls[0][1], "https://x/api/v2/sota/summits/JA%2FAA-001/pota")
        self.assertNotIn("Authorization", calls[0][2])

    def test_http_error_raises(self):
        with self.assertRaises(ApiError):
            Client("https://x", request=lambda *a: (404, {}, b"{}")).get("/x")

    def test_user_agent_is_not_the_default_one(self):
        # 既定の Python-urllib は Cloudflare に 403 で拒まれる
        from jaffpota import sotaapp
        self.assertNotIn("Python-urllib", sotaapp.USER_AGENT)


def fc(*features):
    return {"type": "FeatureCollection", "summit": "S", "features": list(features)}


def f(kind, geom="g", **props):
    return {"type": "Feature", "properties": {"kind": kind, **props}, "geometry": geom}


class TestVerifyServed(unittest.TestCase):
    def test_served_rows(self):
        view = {"munis": [{"muniKey": "K1", "parks": [{"potaCode": "P1", "coverage": "all", "verified": True},
                                                      {"potaCode": "P2", "coverage": "part", "verified": False}]}]}
        self.assertEqual(vs.served_rows(view), {("K1", "P1"): ("all", True), ("K1", "P2"): ("part", False)})

    def test_compare_answers(self):
        old = {("K1", "P1"): "all", ("K1", "P2"): "part"}
        same = {("K1", "P1"): ("all", False), ("K1", "P2"): ("part", False)}
        self.assertEqual(vs.compare_answers("S", old, same), [])
        probs = vs.compare_answers("S", old, {("K1", "P1"): ("part", False), ("K9", "P9"): ("all", False)})
        self.assertEqual(len(probs), 3)  # 配信にない・旧にない・答えが違う

    def test_verified_follows_the_verdicts(self):
        served = {("K1", "P1"): ("all", True), ("K1", "P2"): ("part", False)}
        old = {k: c for k, (c, _) in served.items()}
        self.assertEqual(vs.compare_answers("S", old, served, verdict_pairs={"K1|P1"}), [])
        self.assertEqual(len(vs.compare_answers("S", old, served, verdict_pairs=set())), 1)
        self.assertEqual(len(vs.compare_answers("S", old, served, verdict_pairs={"K1|P1", "K1|P2"})), 1)

    def test_maps_ignore_judge_layers_and_pota_order(self):
        old = fc(f("zone"), f("muni", key="K1", pota=[{"code": "P1"}, {"code": "P2"}]), f("park", "pg", code="P1", key="K1"))
        new = fc(f("zone"), f("judge_park", code="P1"), f("peak"),
                 f("muni", key="K1", pota=[{"code": "P2"}, {"code": "P1"}]), f("park", "pg", code="P1", key="K1"))
        self.assertEqual(vs.compare_maps("S", old, new), [])

    def test_maps_report_differences(self):
        old = fc(f("zone", "a"), f("park", "pg", code="P1", key="K1"))
        new = fc(f("zone", "b"), f("park", "pg", code="P2", key="K1"))
        probs = vs.compare_maps("S", old, new)
        self.assertEqual(len(probs), 3)  # zone が違う、park が配信にない、park が旧にない

    def test_map_coordinates_are_compared_with_tolerance(self):
        # サーバーの JSON の読み書きで、最後の桁がわずかに変わる
        old = fc(f("zone", {"type": "Polygon", "coordinates": [[[137.65379000000001, 35.1]]]}))
        new = fc(f("zone", {"type": "Polygon", "coordinates": [[[137.65379, 35.1]]]}))
        self.assertEqual(vs.compare_maps("S", old, new), [])
        far = fc(f("zone", {"type": "Polygon", "coordinates": [[[137.65380, 35.1]]]}))
        self.assertEqual(len(vs.compare_maps("S", old, far)), 1)

    def test_map_top_level_fields_are_compared(self):
        old = {**fc(f("zone")), "bbox": [1.0, 2.0, 3.0, 4.0], "attribution": "a"}
        self.assertEqual(vs.compare_maps("S", old, {**old}), [])
        self.assertEqual(len(vs.compare_maps("S", old, {**old, "summit": "T"})), 1)
        self.assertEqual(len(vs.compare_maps("S", old, {**old, "attribution": "b"})), 1)
        self.assertEqual(len(vs.compare_maps("S", old, {**old, "bbox": [1.0, 2.0, 3.0, 4.1]})), 1)

    def test_duplicated_features_are_not_collapsed(self):
        one = fc(f("park", "pg", code="P1", key="K1"))
        two = fc(f("park", "pg", code="P1", key="K1"), f("park", "pg", code="P1", key="K1"))
        self.assertEqual(vs.compare_maps("S", two, one), ["S: park が配信にない 1 件 (例 {\"code\": \"P1\", \"key\": \"K1\", \"kind\": \"park\"})"])

    def test_muni_names_are_compared(self):
        view = {"munis": [{"muniKey": "K1", "muniName": "県A市", "parks": [{"potaCode": "P1", "coverage": "all", "verified": False}]}]}
        self.assertEqual(vs.compare_names("S", {("K1", "P1"): "県A市"}, view), [])
        self.assertEqual(len(vs.compare_names("S", {("K1", "P1"): "県B市"}, view)), 1)

    def test_network_errors_become_differences_not_crashes(self):
        class Boom:
            def get(self, path):
                raise TimeoutError("timed out")

        probs = vs.check_summit(Boom(), "S", {}, fc(f("zone")), None)
        self.assertEqual(len(probs), 2)
        self.assertIn("TimeoutError", probs[0])

    def test_sample_always_includes_the_verdict_summits(self):
        codes = {f"JA/XX-{i:03d}" for i in range(100)}
        must = {"JA/XX-007", "JA/XX-042"}
        picked = vs.select_codes(codes, must, sample=5, seed=1)
        self.assertTrue(must <= set(picked))
        self.assertEqual(len(picked), 7)
        # 種が同じなら同じ、違えば別の標本
        self.assertEqual(picked, vs.select_codes(codes, must, sample=5, seed=1))
        self.assertNotEqual(picked, vs.select_codes(codes, must, sample=5, seed=2))
        # sample がなければ全部。標本が多すぎても全部
        self.assertEqual(vs.select_codes(codes, must), sorted(codes))
        self.assertEqual(vs.select_codes(codes, must, sample=1000), sorted(codes))
        # 旧にない山頂は、目視の山頂でも入れない
        self.assertNotIn("JA/ZZ-999", vs.select_codes(codes, {"JA/ZZ-999"}, sample=3))

    def test_old_rows_and_maps_loaders(self):
        with tempfile.TemporaryDirectory() as d:
            csv_path = os.path.join(d, "a.csv")
            with open(csv_path, "w", encoding="utf-8", newline="") as fh:
                fh.write("summit_code,muni_key,muni_name,pota_code,coverage,verified\nS,K,n,P,part,1\n")
            self.assertEqual(vs.load_old_rows(csv_path), {"S": {("K", "P"): "part"}})
            import gzip
            gz = os.path.join(d, "m.jsonl.gz")
            with gzip.open(gz, "wt", encoding="utf-8") as fh:
                fh.write(json.dumps(fc(f("zone"))) + "\n\n")
            self.assertEqual(list(vs.load_old_maps(gz)), ["S"])


if __name__ == "__main__":
    unittest.main()
