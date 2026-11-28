"""② 候補の公園と、近さの診断。①(summit_zones)の出力から作る。

- `candidates`: 山頂ごとの候補の組(山頂 × 市区町村 × 公園)と、その画素の数。ゾーンから NEAR m 以内の公園を候補にする。
- `triage`: 候補の組ごとに「公園の中なら境界からの深さ、外なら距離」(m)。公園の境界が X m ずれたら判定が変わるかの目安。
- `heur`: 目視する山頂について、公園の境界が市区町村境に沿う割合。沿っていれば、答えを市区町村境で区切っておく(summit_pairs の snap)。

元は手元の review_data.py・triage.py・heur.py。判定表のページ用の簡易地図と要確認の印(`map`・`flags`)は、判定表が管理画面に替わったので作らない。
"""
import collections
import csv
import json
import sqlite3

import numpy as np
import shapefile
import shapely
from shapely.geometry import shape

from . import generate as G
from . import summit_zones as sz

NEAR = 300.0  # ゾーンからこの距離以内の公園を候補にする(m)


def load_zone_features(zones_dir):
    """summit_zones の zones.geojson → {山頂: feature}"""
    with open(f"{zones_dir}/zones.geojson", encoding="utf-8") as f:
        return {x["properties"]["summit"]: x for x in json.load(f)["features"]}


def load_n03_geoms(n03_path):
    """N03 の全レコードの図形(市区町村コードのないものも含む)。heur が市区町村境として使う"""
    r = shapefile.Reader(n03_path, encoding="utf-8")
    return [shape(s.__geo_interface__) for s in r.iterShapes()]


def candidates(geo, zones_dir, db_path, near_m=NEAR):
    """山頂ごとの候補。コードの順。ゾーンがない山頂と、近くに公園がない山頂は出さない"""
    P = geo.P
    pcodes = sorted(geo.parks)
    parks = [geo.parks[c] for c in pcodes]
    ptree = shapely.STRtree(parks)
    zones = load_zone_features(zones_dir)
    px = collections.defaultdict(int)
    with open(f"{zones_dir}/summit_pota.csv", encoding="utf-8") as f:
        for x in csv.DictReader(f):
            px[(x["summit"], x["pota"], x["muni_key"])] += int(x["pixels"])
    zone_munis = collections.defaultdict(dict)
    with open(f"{zones_dir}/summit_muni.csv", encoding="utf-8") as f:
        for x in csv.DictReader(f):
            if x["muni_code"]:
                zone_munis[x["summit"]][int(x["muni_code"])] = int(x["pixels"])
    con = sqlite3.connect(db_path)
    try:
        info = {c: (n or "", nj or "", cj or "", la, lo, alt) for c, n, nj, cj, la, lo, alt in con.execute(
            "select summit_code, summit_name, summit_name_j, city_j, latitude, longitude, alt_m "
            "from sota_references where summit_code like 'JA%/%'")}
    finally:
        con.close()

    out = []
    for code, f in sorted(zones.items()):
        if not f["geometry"]:
            continue
        zm = P.metric(shape(f["geometry"]))
        near = [k for k in ptree.query(P.lonlat(zm.buffer(near_m)), predicate="intersects")]
        if not near:
            continue
        name, name_j, city_j, lat, lon, alt = info.get(code, ("", "", "", None, None, None))
        # 候補の市区町村: city_j のものと、ゾーンにかかるもの
        keys = {}
        for nm, k in sz.CITY.findall(city_j):
            keys[k] = {"key": k, "name": nm, "in_city_j": True}
        for c in zone_munis[code]:
            k = geo.muni2key.get(c, f"N03#{c}")
            keys.setdefault(k, {"key": k, "name": geo.mname_short.get(c, ""), "in_city_j": False})
        cands = []
        for k in near:
            for kk in keys:
                cands.append({"pota": pcodes[k], "key": kk, "px": px.get((code, pcodes[k], kk), 0)})
        out.append({"code": code, "name": name_j or name, "alt": alt, "lat": lat, "lon": lon, "city_j": city_j,
                    "zone_px": f["properties"]["pixels"], "in_parks": f["properties"].get("summit_in_parks", []),
                    "keys": list(keys.values()),
                    "parks": [{"pota": pcodes[k], "name": geo.pname[pcodes[k]]} for k in near],
                    "cands": cands})
    return out


def triage(geo, summits, zones):
    """{山頂: {"key|pota": {"in": 公園の中か, "m": 深さか距離(m)}}}"""
    P = geo.P
    out = {}
    for s in summits:
        z = P.metric(shape(zones[s["code"]]["geometry"]))
        win = z.buffer(400)
        res = {}
        for c in s["cands"]:
            k = c["key"]
            cds = {int(k[4:])} if k.startswith("N03#") else geo.key2muni.get(k, set())
            mu = [geo.munis[x] for x in cds if x in geo.munis]
            if not mu:
                continue
            reg = shapely.intersection(z, P.metric(shapely.intersection(shapely.union_all(mu), P.lonlat(win))))
            if reg.is_empty:
                continue
            pk = G.valid(P.metric(shapely.intersection(geo.parks[c["pota"]], P.lonlat(win))))
            if pk is None:
                continue
            inter = shapely.intersection(reg, pk)
            if inter.area > 0:
                # 深さ: 交わりの中で公園の境界から最も遠い点の距離(粗く 5 m 刻みで探す)
                lo, hi = 0.0, 400.0
                while hi - lo > 5:
                    mid = (lo + hi) / 2
                    if shapely.intersection(reg, pk.buffer(-mid)).area > 0:
                        lo = mid
                    else:
                        hi = mid
                res[f"{k}|{c['pota']}"] = {"in": True, "m": round(lo)}
            else:
                res[f"{k}|{c['pota']}"] = {"in": False, "m": round(reg.distance(pk))}
        out[s["code"]] = res
    return out


def heur(geo, n03_geoms, review_summits, zones):
    """目視する山頂ごとに、公園の境界が市区町村境に沿う割合。{山頂: {"n","med","f100","f150"} か None}

    review_summits: 分類したあとの山頂(`pairs` の公園の境界を見る)。n03_geoms: load_n03_geoms の結果
    """
    P = geo.P
    mtree = shapely.STRtree(n03_geoms)
    out = {}
    for s in review_summits:
        c = s["code"]
        zm = P.metric(shape(zones[c]["geometry"]))
        win = zm.buffer(150)
        winl = P.lonlat(win)
        # 窓の中の公園の境界(海岸などを除くため、公園どうし・公園の外との境だけ)
        pb = []
        for q in sorted({p["pota"] for p in s["pairs"]}):  # 順を固定する(合併の順で、距離の端数が揺れるため)
            b = shapely.intersection(P.metric(geo.parks[q].boundary), win)
            if not b.is_empty:
                pb.append(b)
        mb = [shapely.intersection(P.metric(n03_geoms[i].boundary), win.buffer(300))
              for i in mtree.query(winl.buffer(0.01), predicate="intersects")]
        mb = shapely.union_all([b for b in mb if not b.is_empty]) if mb else None
        if not pb or mb is None or mb.is_empty:
            out[c] = None
            continue
        pbu = shapely.union_all(pb)
        if pbu.geom_type != "MultiLineString":
            pts = shapely.line_interpolate_point(pbu, np.arange(0, pbu.length, 10))
        else:
            pts = np.concatenate([shapely.line_interpolate_point(ln, np.arange(0, ln.length, 10)) for ln in shapely.get_parts(pbu)])
        d = shapely.distance(pts, mb)
        out[c] = {"n": len(d), "med": float(np.median(d)), "f100": float(np.mean(d < 100)), "f150": float(np.mean(d < 150))}
    return out
