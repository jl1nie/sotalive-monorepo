"""① 山頂ごとのゾーン(MyACT と同じ)と、ゾーン × 市区町村 × 公園の画素の数。

    uv run python -m jaffpota.summit_zones --parks out/v24/jaffpota-annotated-v24-full.json --munitable munitable.csv \\
        --n03 N03-20250101.shp --db sotaapp2.db --out zones_all2

山頂の一覧は、sotaapp2 の DB の写し(`sota_references`、日本の山頂で位置があるもの)から読む。
出力(--out):
  zones.geojson     山頂ごとのゾーンの形(1 m 簡略化)と最高点など
  summit_pota.csv   山頂 × POTA × 市区町村(N03)ごとのゾーンの画素数
  summit_muni.csv   山頂 × 市区町村(N03)ごとのゾーンの画素数(city_j の確認用)
  summary.json      件数
ゾーンの標高は地理院のタイル(DEM5A・DEM10B。dem_zone.py)。タイルは --dem-cache に置き、2 回目からは取りに行かない。
"""
import argparse
import collections
import csv
import json
import os
import re
import sqlite3
import sys
import time

import numpy as np
import shapely
from shapely.geometry import box, mapping

from . import dem_zone
from . import generate as G
from .summit_geo import Geo

CITY = re.compile(r"([^<>]+?)<(JC[CG]#[0-9A-Z]+)>")
DEFAULT_CACHE = "~/.cache/jaffpota/dem"
POTA_HEADER = ["summit", "pota", "park", "muni_code", "muni", "muni_key", "in_city_j", "pixels", "zone_pixels", "summit_in_park"]
MUNI_HEADER = ["summit", "muni_code", "muni", "muni_key", "in_city_j", "pixels"]


def load_summits(db_path):
    """(code, city_j, lat, lon, alt) のリスト。日本の山頂で位置があるものだけ。コードの順"""
    con = sqlite3.connect(db_path)
    try:
        rows = con.execute("select summit_code, city_j, latitude, longitude, alt_m from sota_references "
                           "where summit_code like 'JA%/%' order by summit_code").fetchall()
    finally:
        con.close()
    return [(c, cj or "", la, lo, alt) for c, cj, la, lo, alt in rows if la and lo]


class Ctx:
    """図形の索引(公園・市区町村)。Geo から 1 回だけ作る"""

    def __init__(self, geo):
        self.geo = geo
        self.pcodes = sorted(geo.parks)
        self.parks = [geo.parks[c] for c in self.pcodes]
        for g in self.parks:
            shapely.prepare(g)
        self.ptree = shapely.STRtree(self.parks)
        self.ptree_m = shapely.STRtree([G.valid(geo.P.metric(g)) for g in self.parks])
        self.munis = [geo.munis[c] for c in geo.mcodes]
        for g in self.munis:
            shapely.prepare(g)
        self.mtree = shapely.STRtree(self.munis)


def select_targets(geo, rows, near_m, ctx=None):
    """公園から near_m 以内の山頂だけ。near_m が 0 以下なら全山頂"""
    if near_m <= 0:
        return list(rows)
    ctx = ctx or Ctx(geo)
    out = []
    for r in rows:
        ptm = geo.P.metric(shapely.Point(float(r[3]), float(r[2])))
        if len(ctx.ptree_m.query(ptm.buffer(near_m), predicate="intersects")):
            out.append(r)
    return out


def zone_summit(ctx, dem, code, city, lat, lon):
    """(feature, muni_rows, pota_rows, status)。status は ok / no_dem / empty_zone"""
    geo = ctx.geo
    z = dem_zone.zone(dem, lat, lon)
    if z is None:
        return {"type": "Feature", "geometry": None, "properties": {"summit": code, "status": "no_dem"}}, [], [], "no_dem"
    lons, lats = dem_zone.centers(z)
    pt_parks = [ctx.pcodes[k] for k in ctx.ptree.query(shapely.Point(lon, lat), predicate="intersects")]
    if len(lons) == 0:
        return ({"type": "Feature", "geometry": None,
                 "properties": {"summit": code, "status": "empty_zone", "peak_alt": z["peak"], "summit_in_parks": pt_parks}},
                [], [], "empty_zone")
    bb = box(lons.min(), lats.min(), lons.max(), lats.max())
    mcode = np.full(len(lons), -1)
    for k in ctx.mtree.query(bb, predicate="intersects"):
        mcode[shapely.contains_xy(ctx.munis[k], lons, lats)] = geo.mcodes[k]
    listed = {}
    for _, key in CITY.findall(city):
        for c in geo.key2muni.get(key, ()):
            listed[c] = key
    muni_rows, pota_rows = [], []
    for c, cnt in sorted(collections.Counter(int(c) for c in mcode).items()):
        muni_rows.append([code, c if c >= 0 else "", geo.mname.get(c, "(海など)"),
                          listed.get(c) or geo.muni2key.get(c, ""), int(c in listed), cnt])
    for k in ctx.ptree.query(bb, predicate="intersects"):
        inp = shapely.contains_xy(ctx.parks[k], lons, lats)
        if not inp.any():
            continue
        pc = ctx.pcodes[k]
        for c, cnt in sorted(collections.Counter(int(c) for c in mcode[inp]).items()):
            pota_rows.append([code, pc, geo.pname[pc], c if c >= 0 else "", geo.mname.get(c, "(海など)"),
                              listed.get(c) or geo.muni2key.get(c, ""), int(c in listed), cnt, len(lons),
                              int(pc in pt_parks)])
    poly = G.valid(geo.P.lonlat(geo.P.metric(dem_zone.polygon(z)).simplify(1.0, preserve_topology=True)))
    feat = {"type": "Feature", "geometry": mapping(poly) if poly is not None else None,
            "properties": {"summit": code, "status": "ok", "peak_alt": round(z["peak"], 1),
                           "peak_lon": round(z["peak_lonlat"][0], 6), "peak_lat": round(z["peak_lonlat"][1], 6),
                           "pixels": int(len(lons)), "tiles": z["tiles"], "limit": z["limit"],
                           "summit_in_parks": pt_parks}}
    return feat, muni_rows, pota_rows, "ok"


def run_zones(geo, rows, dem, out_dir, near_m=0.0, log=None):
    """rows: load_summits の形。out_dir に 4 つのファイルを書き、summary を返す"""
    os.makedirs(out_dir, exist_ok=True)
    ctx = Ctx(geo)
    targets = select_targets(geo, rows, near_m, ctx)
    if log:
        log(f"summits {len(rows)}, targets {len(targets)} (near_m {near_m:.0f}; 0 = all)")
    features, pota_rows, muni_rows = [], [], []
    stats = collections.Counter()
    for n, (code, city, lat, lon, _alt) in enumerate(targets, 1):
        feat, m, p, status = zone_summit(ctx, dem, code, city, float(lat), float(lon))
        features.append(feat)
        muni_rows += m
        pota_rows += p
        stats[status] += 1
        if status == "ok":
            stats["limit"] += int(feat["properties"]["limit"])
        if log and n % 100 == 0:
            log(f"{n}/{len(targets)} {code} tiles fetched {getattr(dem, 'fetched', 0)}")
    with open(os.path.join(out_dir, "zones.geojson"), "w", encoding="utf-8") as f:
        json.dump({"type": "FeatureCollection", "features": features}, f, ensure_ascii=False)
    for name, header, data in (("summit_pota.csv", POTA_HEADER, pota_rows), ("summit_muni.csv", MUNI_HEADER, muni_rows)):
        with open(os.path.join(out_dir, name), "w", encoding="utf-8", newline="") as f:
            w = csv.writer(f)
            w.writerow(header)
            w.writerows(data)
    summary = {"summits": len(rows), "targets": len(targets), "near_m": float(near_m),
               "tiles_fetched": getattr(dem, "fetched", 0), **stats}
    with open(os.path.join(out_dir, "summary.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=1)
    if log:
        log(f"done {summary}")
    return summary


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--parks", required=True, help="判定用の公園区域(jaffpota-annotated-vN-full.json)")
    ap.add_argument("--munitable", required=True)
    ap.add_argument("--n03", required=True, help="国土数値情報 行政区域の Shape(.shp)")
    ap.add_argument("--db", required=True, help="sotaapp2 の DB の写し(山頂の一覧)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--dem-cache", default=DEFAULT_CACHE, help=f"地理院の DEM タイルを置く(既定 {DEFAULT_CACHE})")
    ap.add_argument("--near-m", type=float, default=0.0, help="公園からこの距離(m)以内の山頂だけ。0 は全山頂(既定)")
    ap.add_argument("--only", nargs="+", metavar="CODE", help="この山頂だけ(確認用)")
    ap.add_argument("--limit", type=int, help="先頭の N 山頂だけ(確認用)")
    a = ap.parse_args(argv)

    t0 = time.monotonic()

    def log(m):
        print(f"[{time.monotonic() - t0:7.1f}s] {m}", file=sys.stderr, flush=True)

    geo = Geo.load(a.parks, a.munitable, a.n03)
    log(f"parks {len(geo.parks)}, munis {len(geo.munis)}")
    rows = load_summits(a.db)
    if a.only:
        rows = [r for r in rows if r[0] in set(a.only)]
    if a.limit:
        rows = rows[:a.limit]
    dem = dem_zone.Dem(os.path.expanduser(a.dem_cache))
    run_zones(geo, rows, dem, a.out, a.near_m, log)


if __name__ == "__main__":
    main()
