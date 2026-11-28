"""MyACT(packages/shared/common/js/actzone.js・regionfill.js・getDEM.js)と同じ方法のアクティベーションゾーン。

- 標高: getDEM と同じ。DEM5A を読み、1 m 未満の画素(と、その隣)が 1,000 未満ならそのまま使う(穴は 0 m)。
  1,000 以上なら DEM10B で埋める(DEM10B - delta。delta の計算も getDEM のとおり)。DEM5A が無ければ DEM10B。
  DEM10B が読めないタイルは MyACT では描かれないので、ゾーンにならない。
- 最高点: 山頂のタイルの中で、山頂の画素の ±3 画素(行をまたぐ折り返しも JS と同じ)のうち 0 m より高い最大の画素。
- ゾーン: (最高点 - 標高) / 25 < 1 の画素のうち、最高点の画素と 4 近傍でつながるもの。山頂のタイルから ±8 タイルまで。
タイルは、ゾーンがタイルの縁に届いたときだけ隣を読む。
"""
import io
import math
import os
import sys
import time
import urllib.error
import urllib.request

import numpy as np
import shapely
from PIL import Image
from scipy import ndimage

Z, VDIST, HDIST = 14, 25.0, 8
URLS = {"5a": "https://cyberjapandata.gsi.go.jp/xyz/dem5a_png/{z}/{x}/{y}.png",
        "10b": "https://cyberjapandata.gsi.go.jp/xyz/dem_png/{z}/{x}/{y}.png"}
LMAX = 85.05112878


def fetch_tile(kind, x, y):
    """地理院のタイルを取る。404 は b""。一時的な通信の失敗は、間隔をあけて取り直す(失敗はキャッシュしない)"""
    req = urllib.request.Request(URLS[kind].format(z=Z, x=x, y=y), headers={"User-Agent": "sotalive-azone-survey/0.1"})
    for wait in (5, 15, 45, None):
        try:
            return urllib.request.urlopen(req, timeout=30).read()
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return b""
            if wait is None:
                raise
        except (TimeoutError, OSError):
            if wait is None:
                raise
        print(f"retry {kind} {x} {y} in {wait}s", file=sys.stderr, flush=True)
        time.sleep(wait)


class Dem:
    def __init__(self, cache, interval=0.25, fetch=None):
        self.cache = cache
        self.interval = interval
        self.last = 0.0
        self.fetched = 0
        self.memo = {}
        self._fetch = fetch or fetch_tile  # (kind, x, y) → PNG のバイト列。404 は b""。テストが差し替える
        os.makedirs(cache, exist_ok=True)

    def raw(self, kind, x, y):
        """タイルの整数値(0.01 m 単位、無効値は -2**23)。404 なら None。取ったタイルは cache に置く(404 は空のファイル)。"""
        path = os.path.join(self.cache, f"{kind}_{Z}_{x}_{y}.png")
        if not os.path.exists(path):
            wait = self.interval - (time.monotonic() - self.last)
            if wait > 0:
                time.sleep(wait)
            self.last = time.monotonic()
            data = self._fetch(kind, x, y)
            self.last = time.monotonic()
            self.fetched += 1
            with open(path, "wb") as f:
                f.write(data)
        with open(path, "rb") as f:
            data = f.read()
        if not data:
            return None
        a = np.asarray(Image.open(io.BytesIO(data)).convert("RGB"), dtype=np.int64)
        v = a[:, :, 0] * 65536 + a[:, :, 1] * 256 + a[:, :, 2]
        return np.where(v < 2 ** 23, v, v - 2 ** 24).ravel()

    def tile(self, x, y):
        """getDEM の結果(m、長さ 65536)。MyACT で描かれないタイルは None。"""
        k = (x, y)
        if k not in self.memo:
            self.memo[k] = self._tile(x, y)
        return self.memo[k]

    def _tile(self, x, y):
        h5 = self.raw("5a", x, y)
        if h5 is None:
            h10 = self.raw("10b", x, y)
            return None if h10 is None else np.where(h10 == -2 ** 23, 0, h10) * 0.01
        h5 = np.where(h5 == -2 ** 23, 0, h5)
        low = h5 < 100
        prev = np.concatenate([[False], low[:-1]])
        prev_ok = np.concatenate([[False], ~low[:-1]])
        # missing: 1 m 未満の画素と、1 m 未満の画素の直後の画素
        missing = int(np.count_nonzero(low | (~low & prev)))
        dem5a = h5 * 0.01
        if missing < 1000:
            return dem5a
        h10 = self.raw("10b", x, y)
        if h10 is None:
            return None
        dem10 = np.where(h10 == -2 ** 23, 0, h10) * 0.01
        # errpxl: 1 m 未満の画素の直前の有効な画素(i-1)と、直後の有効な画素(i)。i == 0 は除く
        idx = np.arange(len(h5))
        before = idx[1:][low[1:] & prev_ok[1:]] - 1
        after = idx[1:][~low[1:] & prev[1:]]
        err = [] if not (len(before) or len(after)) else _js_order(before, after)
        pts = len(err)
        if pts:
            p = err[0]  # JS は pop で後ろから取り、sumd を上書きするので、最後に残るのは最初の要素
            delta = (dem5a[p] - dem10[p]) / pts
        else:
            delta = float("nan")
        return np.where(dem5a < 1.0, dem10 - delta, dem5a)


def _js_order(before, after):
    """errpxl を JS と同じ順(走査順)に並べる。"""
    return np.sort(np.concatenate([before, after]), kind="stable")


def latlon_to_pxl(lat, lon):
    n = 2 ** (Z + 7)
    px = int(n * (lon / 180 + 1))
    py = int((n / math.pi) * (-math.atanh(math.sin(math.radians(lat))) + math.atanh(math.sin(math.radians(LMAX)))))
    return px, py


def pxl_to_lonlat(px, py):
    n = 2 ** (Z + 7)
    lon = 180 * (np.asarray(px) / n - 1)
    lat = np.degrees(np.arcsin(np.tanh(-math.pi / n * np.asarray(py) + math.atanh(math.sin(math.radians(LMAX))))))
    return lon, lat


def on_tile_edge(lat, lon):
    """MyACT の最高点の探索が行を折り返す位置(タイルの左右の端から 3 画素以内)か。"""
    px, _ = latlon_to_pxl(lat, lon)
    return px % 256 < 3 or px % 256 > 252


def zone(dem, lat, lon, myact_wrap=False):
    """戻り値: dict(peak, peak_lonlat, xs, ys(ゾーンの画素の全体座標), limit(±8 タイルに届いた), tiles) か None。

    最高点は、山頂の画素の ±3 画素で探す。MyACT(actzone.js)はタイルの中の添字で探すので、タイルの左右の端では
    隣の行の反対側の画素を読んでしまう(myact_wrap=True でその動きを再現する)。既定では隣のタイルを正しく読む。
    """
    px, py = latlon_to_pxl(lat, lon)
    tx, ty = px // 256, py // 256
    e = dem.tile(tx, ty)
    if e is None:
        return None
    lx, ly = px % 256, py % 256
    peak, cx, cy = 0.0, lx, ly
    for i in range(-3, 4):
        for j in range(-3, 4):
            if myact_wrap:
                pos = (ly + j) * 256 + lx + i
                h = e[pos] if 0 <= pos <= 65535 else None
            else:
                x, y = lx + i, ly + j
                t = dem.tile(tx + x // 256, ty + y // 256)
                h = None if t is None else t[(y % 256) * 256 + x % 256]
            if h is not None and h > peak:
                cx, cy, peak = lx + i, ly + j, float(h)
    gx, gy = tx * 256 + cx, ty * 256 + cy

    def mask(x, y):
        d = dem.tile(x, y)
        if d is None:
            return np.zeros((256, 256), dtype=bool)
        with np.errstate(invalid="ignore"):
            return ((peak - d) / VDIST < 1).reshape(256, 256)

    loaded = {(tx, ty): mask(tx, ty)}
    # 最高点が隣のタイルにあるときは、そのタイルから塗り始める
    loaded.setdefault((gx // 256, gy // 256), mask(gx // 256, gy // 256))
    while True:
        xs0 = min(k[0] for k in loaded)
        ys0 = min(k[1] for k in loaded)
        w = max(k[0] for k in loaded) - xs0 + 1
        h = max(k[1] for k in loaded) - ys0 + 1
        m = np.zeros((h * 256, w * 256), dtype=bool)
        for (x, y), a in loaded.items():
            m[(y - ys0) * 256:(y - ys0 + 1) * 256, (x - xs0) * 256:(x - xs0 + 1) * 256] = a
        sx, sy = gx - xs0 * 256, gy - ys0 * 256
        if not (0 <= sx < m.shape[1] and 0 <= sy < m.shape[0]) or not m[sy, sx]:
            return dict(peak=peak, peak_lonlat=_ll(gx, gy), xs=np.array([], int), ys=np.array([], int), limit=False, tiles=len(loaded))
        lab, _ = ndimage.label(m)
        az = lab == lab[sy, sx]
        want, limit = set(), False
        for (x, y) in loaded:
            a = az[(y - ys0) * 256:(y - ys0 + 1) * 256, (x - xs0) * 256:(x - xs0 + 1) * 256]
            for dx, dy, edge in ((1, 0, a[:, -1]), (-1, 0, a[:, 0]), (0, 1, a[-1, :]), (0, -1, a[0, :])):
                n = (x + dx, y + dy)
                if not edge.any() or n in loaded:
                    continue
                if abs(n[0] - tx) > HDIST or abs(n[1] - ty) > HDIST:
                    limit = True
                else:
                    want.add(n)
        if not want:
            ys, xs = np.nonzero(az)
            return dict(peak=peak, peak_lonlat=_ll(gx, gy), xs=xs + xs0 * 256, ys=ys + ys0 * 256, limit=limit, tiles=len(loaded))
        for n in want:
            loaded[n] = mask(*n)


def _ll(gx, gy):
    lon, lat = pxl_to_lonlat(gx + 0.5, gy + 0.5)
    return float(lon), float(lat)


def centers(z):
    """ゾーンの画素の中心(lon, lat)。"""
    return pxl_to_lonlat(z["xs"] + 0.5, z["ys"] + 0.5)


def polygon(z):
    """ゾーンを経緯度の多角形にする(行ごとの連続した画素を箱にして合併)。"""
    if len(z["xs"]) == 0:
        return shapely.Polygon()
    order = np.lexsort((z["xs"], z["ys"]))
    xs, ys = z["xs"][order], z["ys"][order]
    brk = np.nonzero((np.diff(xs) != 1) | (np.diff(ys) != 0))[0] + 1
    starts = np.concatenate([[0], brk])
    ends = np.concatenate([brk, [len(xs)]]) - 1
    x0, x1, y = xs[starts], xs[ends] + 1, ys[starts]
    lon0, lat0 = pxl_to_lonlat(x0, y)
    lon1, lat1 = pxl_to_lonlat(x1, y + 1)
    boxes = shapely.box(lon0, lat1, lon1, lat0)
    return shapely.union_all(boxes)
