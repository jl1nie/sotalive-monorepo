"""summit_candidates(②)と summit_classify(③)。合成の図形で確かめる。"""
import collections
import csv
import json
import os
import sqlite3
import tempfile
import unittest

from shapely.geometry import box

from jaffpota import summit_candidates as sc
from jaffpota import summit_classify as scl
from jaffpota import summit_pairs as sp
from jaffpota import summit_zones as sz
from jaffpota.summit_geo import Geo
from tests.test_summit_zones import BOUNDARY, LAT, LON, geo as base_geo, line_dem


def geo(parks):
    g = base_geo(parks=parks)
    g.mname_short = {1: "A市", 2: "B市"}
    g.pname["JP-2"] = "公園2"
    return g


CODE = "JA/ZZ-001"
BIG = {"JP-1": box(LON - 0.1, LAT - 0.1, LON + 0.1, LAT + 0.1)}


def make_db(path, rows):
    con = sqlite3.connect(path)
    con.execute("create table sota_references (summit_code, summit_name, summit_name_j, city_j, latitude, longitude, alt_m, activation_count)")
    con.executemany("insert into sota_references values (?,?,?,?,?,?,?,?)", rows)
    con.commit()
    con.close()


class Setup(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.d = self.tmp.name

    def zones(self, g, rows, dem=None):
        """① を流して zones ディレクトリを作る"""
        sz.run_zones(g, rows, dem or line_dem(), f"{self.d}/zones", near_m=0)
        return f"{self.d}/zones"

    def db(self, rows):
        make_db(f"{self.d}/s.db", rows)
        return f"{self.d}/s.db"


class TestCandidates(Setup):
    def test_candidates_from_zones_and_the_db(self):
        g = geo(BIG)
        z = self.zones(g, [(CODE, "A市<JCC#1>", LAT, LON, 1)])
        db = self.db([(CODE, "Name", "名前", "A市<JCC#1>", LAT, LON, 1000, 5)])
        got = sc.candidates(g, z, db)
        self.assertEqual(len(got), 1)
        s = got[0]
        self.assertEqual((s["code"], s["name"], s["alt"], s["zone_px"], s["in_parks"]), (CODE, "名前", 1000, 6, ["JP-1"]))
        self.assertEqual(s["keys"], [{"key": "JCC#1", "name": "A市", "in_city_j": True},
                                     {"key": "JCC#2", "name": "B市", "in_city_j": False}])
        self.assertEqual(s["parks"], [{"pota": "JP-1", "name": "公園1"}])
        self.assertEqual(s["cands"], [{"pota": "JP-1", "key": "JCC#1", "px": 3}, {"pota": "JP-1", "key": "JCC#2", "px": 3}])

    def test_summit_without_a_park_nearby_is_dropped(self):
        g = geo({"JP-1": box(LON + 1, LAT + 1, LON + 1.1, LAT + 1.1)})
        z = self.zones(g, [(CODE, "", LAT, LON, 1)])
        self.assertEqual(sc.candidates(g, z, self.db([(CODE, "", "", "", LAT, LON, 1, 0)])), [])

    def test_summit_without_a_zone_is_dropped(self):
        import numpy as np
        from tests.test_dem_zone import FakeDem
        g = geo(BIG)
        z = self.zones(g, [(CODE, "", LAT, LON, 1)], dem=FakeDem(lambda x, y: None))
        self.assertEqual(sc.candidates(g, z, self.db([(CODE, "", "", "", LAT, LON, 1, 0)])), [])


class TestTriageAndHeur(Setup):
    def prepare(self, parks):
        g = geo(parks)
        z = self.zones(g, [(CODE, "A市<JCC#1>", LAT, LON, 1)])
        cands = sc.candidates(g, z, self.db([(CODE, "", "名前", "A市<JCC#1>", LAT, LON, 1000, 5)]))
        return g, sc.load_zone_features(z), cands

    def test_triage_depth_inside_and_distance_outside(self):
        east = box(LON + 0.0011, LAT - 0.01, LON + 0.01, LAT + 0.01)  # ゾーンの東およそ 100 m(300 m 以内の候補)
        g, zones, cands = self.prepare({**BIG, "JP-2": east})
        t = sc.triage(g, cands, zones)[CODE]
        self.assertEqual(t["JCC#1|JP-1"], {"in": True, "m": 397})  # 大きな公園の中: 探索の上限(400 m)の手前まで
        self.assertFalse(t["JCC#2|JP-2"]["in"])
        self.assertTrue(10 < t["JCC#2|JP-2"]["m"] < 120)

    def test_heur_is_the_share_of_park_edge_near_the_muni_edge(self):
        edge = {"JP-1": box(BOUNDARY, LAT - 0.1, LON + 0.1, LAT + 0.1)}  # 公園の西の縁が市区町村境と重なる
        g, zones, cands = self.prepare(edge)
        review = [{"code": CODE, "pairs": [{"pota": "JP-1"}]}]
        h = sc.heur(g, list(g.munis.values()), review, zones)[CODE]
        self.assertEqual((h["f100"], h["f150"]), (1.0, 1.0))
        self.assertLess(h["med"], 1.0)

    def test_heur_is_none_without_a_park_edge_in_the_window(self):
        g, zones, cands = self.prepare(BIG)
        review = [{"code": CODE, "pairs": [{"pota": "JP-1"}]}]
        self.assertEqual(sc.heur(g, list(g.munis.values()), review, zones), {CODE: None})


def cand_summit(code, cands, keys=("K1",)):
    return {"code": code, "name": code, "alt": 1, "lat": 0, "lon": 0, "city_j": "", "in_parks": [], "zone_px": 100,
            "keys": [{"key": k, "name": k, "in_city_j": True} for k in keys],
            "parks": [{"pota": p, "name": p} for p in sorted({c["pota"] for c in cands})], "cands": cands}


class TestClassify(unittest.TestCase):
    def setUp(self):
        self.s1 = cand_summit("S1", [{"pota": "P1", "key": "K1", "px": 60}, {"pota": "P3", "key": "K1", "px": 0}])
        self.s2 = cand_summit("S2", [{"pota": "P1", "key": "K1", "px": 100}])  # 全部入る: 目視しない
        self.keypx = {"S1": {"K1": 100}, "S2": {"K1": 100}}
        self.triage = {"S1": {"K1|P3": {"in": False, "m": 10}}}
        self.asked = []

    def heur_fn(self, review):
        self.asked.append([s["code"] for s in review])
        return {s["code"]: {"f100": 0.9} for s in review}

    def run_all(self, **kw):
        return scl.classify_all([self.s1, self.s2], self.keypx, {}, self.triage, {"S1": 3, "S2": 9}, self.heur_fn, **kw)

    def test_heur_is_computed_only_for_the_summits_to_review_and_changes_their_answers(self):
        out = {s["code"]: s for s in self.run_all()}
        self.assertEqual(self.asked, [["S1"]])  # 目視する山頂だけ
        self.assertTrue(out["S1"]["snap"])
        self.assertEqual({p["pota"]: p["default"] for p in out["S1"]["pairs"]}, {"P1": "all", "P3": "none"})
        # 1 回で、heur を渡して流したものと同じ
        direct = sp.classify_summit([{"key": "K1"}], [{"key": c["key"], "pota": c["pota"], "px": c["px"]} for c in self.s1["cands"]],
                                    {"K1": 100}, set(), self.triage["S1"], {"f100": 0.9})
        self.assertEqual(out["S1"]["pairs"], direct["pairs"])
        self.assertFalse(out["S2"]["review"])

    def test_sorted_by_activations_then_code_and_acts_are_added(self):
        out = self.run_all()
        self.assertEqual([(s["code"], s["acts"]) for s in out], [("S2", 9), ("S1", 3)])

    def test_output_keeps_what_summit_export_reads(self):
        s = self.run_all()[0]
        for k in ("code", "name", "alt", "lat", "lon", "city_j", "in_parks", "acts", "keys", "parks", "pairs",
                  "partial", "split", "snap", "reasons", "review"):
            self.assertIn(k, s)


BACKUP = os.environ.get("JAFFPOTA_SUMMIT_BACKUP")
N03 = os.environ.get("JAFFPOTA_N03")
DB = os.environ.get("JAFFPOTA_DB")
PARKS = os.environ.get("JAFFPOTA_PARKS", "out/v24/jaffpota-annotated-v24-full.json")


def read_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


@unittest.skipUnless(BACKUP and N03 and DB, "JAFFPOTA_SUMMIT_BACKUP・JAFFPOTA_N03(N03 の .shp)・JAFFPOTA_DB(sotaapp2 の DB の写し)を渡したときだけ")
class TestAgainstOriginalUpstream(unittest.TestCase):
    """①の出力(zones_all2)から、②③を流し、元の triage.json・heur.json・data2.json と同じかを確かめる"""

    @classmethod
    def setUpClass(cls):
        b = os.path.expanduser(BACKUP)
        cls.b = b
        cls.geo = Geo.load(PARKS, f"{b}/jccjcg/munitable.csv", os.path.expanduser(N03))
        cls.zdir = f"{b}/zones_all2"
        cls.zones = sc.load_zone_features(cls.zdir)
        cls.cands = sc.candidates(cls.geo, cls.zdir, os.path.expanduser(DB))
        cls.triage = sc.triage(cls.geo, cls.cands, cls.zones)
        keypx = collections.defaultdict(lambda: collections.defaultdict(int))
        with open(f"{cls.zdir}/summit_muni.csv", encoding="utf-8") as f:
            for x in csv.DictReader(f):
                keypx[x["summit"]][x["muni_key"]] += int(x["pixels"])
        wrong = collections.defaultdict(set)
        with open(f"{b}/city_j_fixes.csv", encoding="utf-8") as f:
            for x in csv.DictReader(f):
                wrong[x["summit"]].add(x["wrong"])
        con = sqlite3.connect(os.path.expanduser(DB))
        acts = dict(con.execute("select summit_code, activation_count from sota_references where summit_code like 'JA%/%'"))
        con.close()
        geoms = sc.load_n03_geoms(os.path.expanduser(N03))
        cls.heur = {}

        def heur_fn(review):
            cls.heur = sc.heur(cls.geo, geoms, review, cls.zones)
            return cls.heur

        cls.out = scl.classify_all(cls.cands, keypx, wrong, cls.triage, acts, heur_fn)

    def test_triage_equals_the_original(self):
        orig = read_json(f"{self.b}/triage.json")
        ours = {c: v for c, v in self.triage.items()}
        self.assertEqual(set(ours), set(orig))
        self.assertEqual([c for c in ours if ours[c] != orig[c]], [])

    def test_heur_equals_the_original(self):
        orig = read_json(f"{self.b}/heur.json")
        self.assertEqual(set(self.heur), set(orig))
        for c, o in orig.items():
            h = self.heur[c]
            if o is None:
                self.assertIsNone(h, c)
                continue
            # 答えを決めるのは n・f100・f150。中央値(med)は、図形の合併の順で 数 mm 揺れる
            self.assertEqual({k: h[k] for k in ("n", "f100", "f150")}, {k: o[k] for k in ("n", "f100", "f150")}, c)
            self.assertAlmostEqual(h["med"], o["med"], delta=2.0, msg=c)

    def test_classification_equals_data2(self):
        orig = {s["code"]: s for s in read_json(f"{self.b}/data2.json")["summits"]}
        ours = {s["code"]: s for s in self.out}
        self.assertEqual(set(ours), set(orig))
        # acts(アクティベーションの数)は DB の写しの日付で変わるので、比べない。並びも acts の順なので比べない
        keys = ("code", "name", "alt", "lat", "lon", "city_j", "in_parks", "keys", "parks", "pairs",
                "partial", "split", "snap", "reasons", "review")
        bad = [c for c in orig if {k: ours[c][k] for k in keys} != {k: orig[c][k] for k in keys}]
        self.assertEqual(bad, [])


if __name__ == "__main__":
    unittest.main()
