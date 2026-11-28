"""summit_zones(①): 山頂ごとのゾーンと、ゾーン × 市区町村 × 公園の画素の数。合成の図形とタイルで確かめる。"""
import csv
import json
import os
import sqlite3
import tempfile
import unittest

import numpy as np
import shapely
from shapely.geometry import box

from jaffpota import dem_zone as dz
from jaffpota import summit_zones as sz
from jaffpota.summit_geo import Geo
from tests.test_dem_zone import FakeDem, at, PX, PY, TX, TY

LAT, LON = at(PX, PY)
BOUNDARY = float(dz.pxl_to_lonlat(PX + 3, PY)[0])  # 画素 PX+2 と PX+3 の間
LINE = 6  # ゾーンは、山頂の行の横 6 画素(PX..PX+5)


def line_dem():
    def fn(x, y):
        a = np.zeros((256, 256))
        if (x, y) == (TX, TY):
            a[100, 100:106] = 999.0
            a[100, 100] = 1000.0
        return a
    return FakeDem(fn)


def geo(parks=None, munis=None):
    big = box(LON - 0.1, LAT - 0.1, LON + 0.1, LAT + 0.1)
    parks = {"JP-1": big} if parks is None else parks
    munis = {1: box(LON - 0.1, LAT - 0.1, BOUNDARY, LAT + 0.1), 2: box(BOUNDARY, LAT - 0.1, LON + 0.1, LAT + 0.1)} if munis is None else munis
    return Geo(parks, munis, {"JCC#1": {1}, "JCC#2": {2}}, {}, pname={"JP-1": "公園1"},
               muni2key={1: "JCC#1", 2: "JCC#2"}, mname={1: "A県A市", 2: "A県B市"})


class TestSummitList(unittest.TestCase):
    def test_reads_summits_with_a_position_from_the_db(self):
        with tempfile.TemporaryDirectory() as d:
            con = sqlite3.connect(os.path.join(d, "s.db"))
            con.execute("create table sota_references (summit_code, city_j, latitude, longitude, alt_m)")
            con.executemany("insert into sota_references values (?,?,?,?,?)", [
                ("JA/ZZ-002", "市<JCC#1>", 35.1, 138.1, 100),
                ("JA/ZZ-001", "", 35.0, 138.0, 50),
                ("JA/ZZ-003", "", None, None, 10),      # 位置がない: 飛ばす
                ("W7W/AA-001", "", 40.0, -110.0, 10),   # 日本ではない: 飛ばす
            ])
            con.commit()
            con.close()
            got = sz.load_summits(os.path.join(d, "s.db"))
        self.assertEqual([s[0] for s in got], ["JA/ZZ-001", "JA/ZZ-002"])  # コードの順


class TestNearSelection(unittest.TestCase):
    def targets(self, near_m, off_deg):
        g = geo(parks={"JP-1": box(LON + off_deg, LAT - 0.01, LON + off_deg + 0.01, LAT + 0.01)})
        return [t[0] for t in sz.select_targets(g, [("S", "", LAT, LON, "1")], near_m)]

    def test_park_within_near_m_only(self):
        off = 0.0055  # およそ 500 m
        self.assertEqual(self.targets(300, off), [])
        self.assertEqual(self.targets(1000, off), ["S"])
        self.assertEqual(self.targets(0, 5.0), ["S"])  # 0 は全山頂


class TestZoneRows(unittest.TestCase):
    def one(self, city="A市<JCC#1>", g=None, dem=None):
        g = g or geo()
        return sz.zone_summit(sz.Ctx(g), dem or line_dem(), "S", city, LAT, LON)

    def test_counts_pixels_by_muni_and_by_park_and_muni(self):
        feat, muni_rows, pota_rows, stat = self.one()
        self.assertEqual(stat, "ok")
        self.assertEqual(feat["properties"]["pixels"], LINE)
        self.assertEqual(feat["properties"]["summit_in_parks"], ["JP-1"])
        self.assertEqual(feat["properties"]["peak_alt"], 1000.0)
        # 市区町村ごと: [summit, muni_code, muni, muni_key, in_city_j, pixels]
        self.assertEqual(muni_rows, [["S", 1, "A県A市", "JCC#1", 1, 3], ["S", 2, "A県B市", "JCC#2", 0, 3]])
        # 公園 × 市区町村: [summit, pota, park, muni_code, muni, muni_key, in_city_j, pixels, zone_pixels, summit_in_park]
        self.assertEqual(pota_rows, [["S", "JP-1", "公園1", 1, "A県A市", "JCC#1", 1, 3, LINE, 1],
                                     ["S", "JP-1", "公園1", 2, "A県B市", "JCC#2", 0, 3, LINE, 1]])

    def test_pixels_outside_every_muni_are_counted_as_sea(self):
        g = geo(munis={1: box(LON - 0.1, LAT - 0.1, BOUNDARY, LAT + 0.1)})
        _, muni_rows, _, _ = self.one(g=g)
        # 市区町村コードの昇順(海は -1 なので先頭)。元の batch_zones.py と同じ
        self.assertEqual(muni_rows, [["S", "", "(海など)", "", 0, 3], ["S", 1, "A県A市", "JCC#1", 1, 3]])

    def test_pixels_outside_the_parks_have_no_pota_rows(self):
        g = geo(parks={"JP-1": box(LON + 1, LAT + 1, LON + 1.1, LAT + 1.1)})
        _, _, pota_rows, _ = self.one(g=g)
        self.assertEqual(pota_rows, [])

    def test_no_dem(self):
        feat, muni_rows, pota_rows, stat = self.one(dem=FakeDem(lambda x, y: None))
        self.assertEqual((stat, feat["geometry"], muni_rows, pota_rows), ("no_dem", None, [], []))
        self.assertEqual(feat["properties"], {"summit": "S", "status": "no_dem"})


class TestRun(unittest.TestCase):
    def test_writes_the_four_files(self):
        with tempfile.TemporaryDirectory() as d:
            summary = sz.run_zones(geo(), [("S", "A市<JCC#1>", LAT, LON, "1")], line_dem(), d, near_m=0)
            self.assertEqual(sorted(os.listdir(d)), ["summary.json", "summit_muni.csv", "summit_pota.csv", "zones.geojson"])
            with open(f"{d}/summit_muni.csv", encoding="utf-8", newline="") as f:
                rows = list(csv.reader(f))
            self.assertEqual(rows[0], ["summit", "muni_code", "muni", "muni_key", "in_city_j", "pixels"])
            self.assertEqual(rows[1], ["S", "1", "A県A市", "JCC#1", "1", "3"])
            with open(f"{d}/summit_pota.csv", encoding="utf-8", newline="") as f:
                self.assertEqual(next(csv.reader(f)), ["summit", "pota", "park", "muni_code", "muni", "muni_key", "in_city_j", "pixels", "zone_pixels", "summit_in_park"])
            with open(f"{d}/zones.geojson", encoding="utf-8") as f:
                z = json.load(f)
            self.assertEqual([x["properties"]["summit"] for x in z["features"]], ["S"])
            self.assertEqual(z["features"][0]["geometry"]["type"], "Polygon")
        self.assertEqual((summary["summits"], summary["targets"], summary["ok"]), (1, 1, 1))


if __name__ == "__main__":
    unittest.main()
