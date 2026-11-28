"""バッチが使う図形(経緯度)と、市区町村のキーの表。公園区域・munitable・N03 を 1 回だけ読む。

①(summit_zones)・②(summit_candidates)・④(summit_export)が共通に使う。
"""
import collections
import csv
import json

import shapefile
import shapely
from shapely.geometry import shape

from . import generate as G
from . import topo


class Geo:
    """バッチが使う図形(経緯度)と、市区町村のキーの表"""

    def __init__(self, parks, munis, key2muni, mrow, pname=None, muni2key=None, mname=None, mname_short=None):
        self.P = G.Projector()
        self.pname = pname or {}  # POTA コード → 公園の名前
        self.muni2key = muni2key or {}  # 市区町村コード → JCC/JCG のキー(JCG があれば JCG、なければ JCC)
        self.mname = mname or {}  # 市区町村コード → 名前(都道府県から。ゾーンの集計用)
        self.mname_short = mname_short or {}  # 同(都道府県を除く。候補の表示用)
        self.parks = parks  # POTA コード → 公園の区域
        self.munis = munis  # 市区町村コード → 区域
        self.key2muni = key2muni  # JCC/JCG のキー → 市区町村コードの集合
        self.mrow = mrow  # 市区町村コード → munitable の行
        self.mcodes = sorted(munis)
        self.mtree = shapely.STRtree([munis[c] for c in self.mcodes])

    @classmethod
    def load(cls, parks_path, munitable_path, n03_path):
        pg = collections.defaultdict(list)
        pname = {}
        with open(parks_path, encoding="utf-8") as f:
            parks_topo = json.load(f)
        for p, g in topo.decode(parks_topo):
            v = G.valid(g)
            if v is not None:
                pg[p["POTA"]].append(v)
                pname[p["POTA"]] = p["NAME"]
        parks = {c: G.valid(shapely.union_all(v)) for c, v in pg.items()}

        key2muni = collections.defaultdict(set)
        muni2key = {}
        mrow = {}
        with open(munitable_path, encoding="utf-8") as f:
            for m in csv.DictReader(f):
                cd = int(m["muniCd"])
                mrow[cd] = m
                if m["JCCCd"]:
                    key2muni["JCC#" + m["JCCCd"]].add(cd)
                if m["WDCd"]:
                    key2muni["JCC#" + m["WDCd"]].add(cd)
                    muni2key[cd] = "JCC#" + m["WDCd"]
                elif m["JCCCd"]:
                    muni2key[cd] = "JCC#" + m["JCCCd"]
                if m["JCGCd"] and m["hamlogCd"]:
                    key2muni["JCG#" + m["JCGCd"] + m["hamlogCd"]].add(cd)
                    muni2key[cd] = "JCG#" + m["JCGCd"] + m["hamlogCd"]
        r = shapefile.Reader(n03_path, encoding="utf-8")
        mg = collections.defaultdict(list)
        mname, mname_short = {}, {}
        for rec, shp in zip(r.iterRecords(), r.iterShapes()):
            if rec["N03_007"]:
                cd = int(rec["N03_007"])
                mg[cd].append(shape(shp.__geo_interface__))
                mname[cd] = "".join(x for x in (rec["N03_001"], rec["N03_003"], rec["N03_004"], rec["N03_005"]) if x)
                mname_short[cd] = "".join(x for x in (rec["N03_003"], rec["N03_004"], rec["N03_005"]) if x) or rec["N03_001"]
        munis = {c: shapely.union_all(v) for c, v in mg.items()}
        return cls(parks, munis, key2muni, mrow, pname, muni2key, mname, mname_short)

    def key_name(self, key):
        cds = sorted(self.key2muni.get(key, ()))
        if not cds:
            return ""
        if key.startswith("JCC#") and len(cds) > 1:
            m = self.mrow[cds[0]]  # 区のない市(区ごとの行をまとめた JCC)
            return m["Pref"] + m["City"].split(" ")[0]

        # JCG は郡の中の町村なので、郡名も付ける(南都留郡富士河口湖町。交信で聞かれるのは郡)
        def one(c):
            m = self.mrow[c]
            gun = m["JCG_text"] if key.startswith("JCG#") else ""
            return m["Pref"] + gun + m["City"].replace(" ", "")

        return "・".join(one(c) for c in cds)

    def key_geom(self, key):
        cds = {int(key[4:])} if key.startswith("N03#") else self.key2muni.get(key, set())
        g = [self.munis[c] for c in cds if c in self.munis]
        return shapely.union_all(g) if g else None
