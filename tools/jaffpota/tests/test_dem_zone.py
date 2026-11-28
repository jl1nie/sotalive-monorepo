"""dem_zone: MyACT と同じゾーン。合成のタイルで確かめる(ネットには出ない)。"""
import io
import os
import tempfile
import unittest

import numpy as np
from PIL import Image

from jaffpota import dem_zone as dz


def png(h):
    """高さ(0.01 m 単位の整数、256x256)を、地理院の標高タイルの PNG にする"""
    v = np.where(h < 0, h + 2 ** 24, h)
    rgb = np.stack([v // 65536, (v // 256) % 256, v % 256], axis=-1).astype(np.uint8)
    b = io.BytesIO()
    Image.fromarray(rgb, "RGB").save(b, "PNG")
    return b.getvalue()


class FakeDem:
    """zone() が使うのは tile(x, y) だけ。fn(x, y) が 256x256 の高さ(m)か None を返す。要求されたタイルを覚える"""

    def __init__(self, fn):
        self.fn = fn
        self.asked = []

    def tile(self, x, y):
        self.asked.append((x, y))
        a = self.fn(x, y)
        return None if a is None else a.ravel()


def at(px, py):
    lon, lat = dz.pxl_to_lonlat(px + 0.5, py + 0.5)
    return float(lat), float(lon)


PX, PY = 138 * 256 + 100, 52 * 256 + 100  # タイル (138, 52) の中の (100, 100)
TX, TY = PX // 256, PY // 256


def pixels(z):
    return set(zip(z["xs"].tolist(), z["ys"].tolist()))


class TestZone(unittest.TestCase):
    def test_threshold_and_four_neighbours(self):
        def fn(x, y):
            a = np.full((256, 256), 900.0)
            a[100, 100] = 1000.0  # 最高点
            a[100, 101] = 976.0   # 24 m 下: 入る
            a[100, 102] = 974.0   # 26 m 下: 入らない(100,101 のとなりでも)
            a[101, 101] = 976.0   # 4 近傍(100,101)でつながる: 入る
            a[99, 99] = 990.0     # 斜めにしかつながらない: 入らない
            return a

        z = dz.zone(FakeDem(fn), *at(PX, PY))
        self.assertEqual(z["peak"], 1000.0)
        self.assertEqual(pixels(z), {(PX, PY), (PX + 1, PY), (PX + 1, PY + 1)})
        self.assertFalse(z["limit"])

    def test_peak_is_the_highest_within_3_pixels(self):
        def fn(x, y):
            a = np.zeros((256, 256))
            a[100, 100] = 500.0
            a[102, 103] = 520.0   # ±3 の中: これが最高点
            a[100, 104] = 900.0   # ±3 の外: 使わない
            return a

        z = dz.zone(FakeDem(fn), *at(PX, PY))
        self.assertEqual(z["peak"], 520.0)

    def test_reads_the_next_tile_only_when_the_zone_reaches_the_edge(self):
        def fn(x, y):
            a = np.zeros((256, 256))
            if (x, y) == (TX, TY):
                a[100, 250:256] = 999.0
                a[100, 250] = 1000.0
            if (x, y) == (TX + 1, TY):
                a[100, 0:5] = 999.0
            return a

        d = FakeDem(fn)
        z = dz.zone(d, *at((TX) * 256 + 250, PY))
        self.assertIn(((TX + 1) * 256 + 4, PY), pixels(z))
        self.assertNotIn(((TX + 1) * 256 + 5, PY), pixels(z))
        self.assertIn((TX + 1, TY), d.asked)
        # 縁に届かないゾーンは、隣を読まない
        d2 = FakeDem(lambda x, y: np.where(np.arange(256 * 256).reshape(256, 256) == 100 * 256 + 100, 1000.0, 0.0))
        dz.zone(d2, *at(PX, PY))
        self.assertEqual(set(d2.asked), {(TX, TY)})

    def test_limit_is_8_tiles_from_the_summit_tile(self):
        def fn(x, y):
            a = np.zeros((256, 256))
            if y == TY:
                a[100, :] = 999.0
            if x == TX:
                a[100, 100] = 1000.0
            return a

        d = FakeDem(fn)
        z = dz.zone(d, *at(PX, PY))
        self.assertTrue(z["limit"])
        xs = {x for x, y in d.asked}
        self.assertEqual((min(xs), max(xs)), (TX - 8, TX + 8))

    def test_no_tile_means_no_zone(self):
        self.assertIsNone(dz.zone(FakeDem(lambda x, y: None), *at(PX, PY)))


class TestDem(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.calls = []

    def fetch(self, tiles):
        def f(kind, x, y):
            self.calls.append((kind, x, y))
            return tiles.get(kind, b"")
        return f

    def test_cached_tiles_are_not_fetched_again(self):
        h = np.full((256, 256), 1234, dtype=np.int64)
        tiles = {"5a": png(h)}
        dz.Dem(self.tmp.name, interval=0, fetch=self.fetch(tiles)).raw("5a", 1, 2)
        dem = dz.Dem(self.tmp.name, interval=0, fetch=self.fetch({}))
        v = dem.raw("5a", 1, 2)  # 2 つ目の Dem は、ディスクのキャッシュを読む(取りに行けば空で None になる)
        self.assertEqual(self.calls, [("5a", 1, 2)])
        self.assertEqual(int(v[0]), 1234)

    def test_404_is_none_and_cached(self):
        dem = dz.Dem(self.tmp.name, interval=0, fetch=self.fetch({}))
        self.assertIsNone(dem.raw("5a", 3, 4))
        self.assertIsNone(dem.raw("5a", 3, 4))
        self.assertEqual(self.calls, [("5a", 3, 4)])
        self.assertIsNone(dem.tile(3, 4))  # 10b も無ければ、ゾーンにならない

    def test_dem5a_is_used_unless_it_has_many_holes(self):
        h = np.full((256, 256), 5000, dtype=np.int64)  # 50 m
        dem = dz.Dem(self.tmp.name, interval=0, fetch=self.fetch({"5a": png(h)}))
        t = dem.tile(1, 1)
        self.assertEqual(float(t[0]), 50.0)
        self.assertEqual([c[0] for c in self.calls], ["5a"])  # 穴が少ないので 10b は取らない

    def test_falls_back_to_dem10b_without_dem5a(self):
        h = np.full((256, 256), 7000, dtype=np.int64)
        dem = dz.Dem(self.tmp.name, interval=0, fetch=self.fetch({"10b": png(h)}))
        self.assertEqual(float(dem.tile(1, 1)[0]), 70.0)
        self.assertEqual([c[0] for c in self.calls], ["5a", "10b"])


if __name__ == "__main__":
    unittest.main()
