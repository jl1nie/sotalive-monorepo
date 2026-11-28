"""山頂の POTA 判定のバッチを、① から ④ まで順に流す。手順と背景は docs/summit-batch.md。

    uv run python -m jaffpota.summit_batch --config batch.json --work ~/sotaapp2-backups/NAME [--from classify] [--jobs 12]

段(--from で、そこから流す。前の段の出力は --work にあるものを使う):
  zones       ① 山頂ごとのゾーンと、画素の数          → WORK/zones/
  candidates  ② 候補の組と、境界までの距離(triage)    → WORK/candidates.json・WORK/triage.json
  classify    ③ 組の分類(heur は目視する山頂だけ)     → WORK/heur.json・WORK/data2.json
  export      ④ 推定の CSV・地図の下地・目視の答え      → WORK/out/(summit_export)

batch.json(パスだけを書く。repo には置かない。例は docs/summit-batch.md):
  必須: parks・munitable・n03・db・city_j_fixes
  任意: saved・rereview・manual(目視の正本)、dem_cache、park_version・muni_version、near_m(①。既定 0 = 全山頂)
"""
import argparse
import json
import os
import sys
import time

from . import summit_candidates as sc
from . import summit_classify as scl
from . import summit_export
from . import summit_zones as sz
from . import dem_zone
from .summit_geo import Geo

STAGES = ("zones", "candidates", "classify", "export")
REQUIRED = ("parks", "munitable", "n03", "db", "city_j_fixes")
OPTIONAL = ("saved", "rereview", "manual", "dem_cache", "park_version", "muni_version", "near_m")


def load_config(path):
    with open(path, encoding="utf-8") as f:
        cfg = json.load(f)
    unknown = sorted(set(cfg) - set(REQUIRED) - set(OPTIONAL))
    if unknown:
        raise SystemExit(f"batch.json に知らないキーがあります: {', '.join(unknown)}")
    missing = [k for k in REQUIRED if not cfg.get(k)]
    if missing:
        raise SystemExit(f"batch.json に要るキーがありません: {', '.join(missing)}")
    return {k: (os.path.expanduser(v) if isinstance(v, str) else v) for k, v in cfg.items()}


def stages_from(first):
    if first not in STAGES:
        raise SystemExit(f"--from は {', '.join(STAGES)} のどれか: {first}")
    return STAGES[STAGES.index(first):]


class Run:
    """1 回の実行。図形(Geo)は、要る段で 1 回だけ読む"""

    def __init__(self, cfg, work, jobs=1, only=None, log=print):
        self.cfg, self.work, self.jobs, self.only, self.log = cfg, work, jobs, only, log
        self._geo = None

    def path(self, *p):
        return os.path.join(self.work, *p)

    @property
    def geo(self):
        if self._geo is None:
            c = self.cfg
            self._geo = Geo.load(c["parks"], c["munitable"], c["n03"])
            self.log(f"parks {len(self._geo.parks)}, munis {len(self._geo.munis)}")
        return self._geo

    def zones(self):
        rows = sz.load_summits(self.cfg["db"])
        if self.only:
            rows = [r for r in rows if r[0] in set(self.only)]
        dem = dem_zone.Dem(os.path.expanduser(self.cfg.get("dem_cache", sz.DEFAULT_CACHE)))
        sz.run_zones(self.geo, rows, dem, self.path("zones"), float(self.cfg.get("near_m", 0.0)), self.log)

    def candidates(self):
        zdir = self.path("zones")
        cands = sc.candidates(self.geo, zdir, self.cfg["db"])
        triage = sc.triage(self.geo, cands, sc.load_zone_features(zdir))
        with open(self.path("candidates.json"), "w", encoding="utf-8") as f:
            json.dump({"summits": cands, "near_m": sc.NEAR}, f, ensure_ascii=False, separators=(",", ":"))
        with open(self.path("triage.json"), "w", encoding="utf-8") as f:
            json.dump(triage, f, ensure_ascii=False)
        self.log(f"candidates {len(cands)}")

    def classify(self):
        zdir = self.path("zones")
        with open(self.path("candidates.json"), encoding="utf-8") as f:
            cands = json.load(f)["summits"]
        with open(self.path("triage.json"), encoding="utf-8") as f:
            triage = json.load(f)
        zones = sc.load_zone_features(zdir)
        geoms = None
        heur = {}

        def heur_fn(review):
            nonlocal geoms, heur
            geoms = sc.load_n03_geoms(self.cfg["n03"])
            heur = sc.heur(self.geo, geoms, review, zones)
            return heur

        out = scl.classify_all(cands, scl.load_keypx(zdir), scl.load_wrong(self.cfg["city_j_fixes"]), triage,
                               scl.load_acts(self.cfg["db"]), heur_fn)
        with open(self.path("heur.json"), "w", encoding="utf-8") as f:
            json.dump(heur, f)
        scl.write_data(self.path("data2.json"), out)
        self.log(f"summits {len(out)} review {sum(1 for s in out if s['review'])}")

    def export(self):
        c = self.cfg
        args = ["--parks", c["parks"], "--munitable", c["munitable"], "--n03", c["n03"], "--zones", self.path("zones"),
                "--data", self.path("data2.json"), "--city-j-fixes", c["city_j_fixes"], "--db", c["db"],
                "--out", self.path("out"), "--jobs", str(self.jobs)]
        for opt, key in (("--saved", "saved"), ("--rereview", "rereview"), ("--manual", "manual"),
                         ("--park-version", "park_version"), ("--muni-version", "muni_version")):
            if c.get(key):
                args += [opt, str(c[key])]
        summit_export.main(args)


def run(cfg, work, first="zones", jobs=1, only=None, log=print, runner=None):
    """first の段から ④ まで流す。流した段の名前を返す"""
    stages = stages_from(first)
    os.makedirs(work, exist_ok=True)
    r = runner or Run(cfg, work, jobs, only, log)
    for st in stages:
        log(f"== {st}")
        getattr(r, st)()
    return list(stages)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--config", required=True, help="入力のパスの JSON(batch.json)")
    ap.add_argument("--work", required=True, help="出力のディレクトリ")
    ap.add_argument("--from", dest="first", default="zones", help=f"この段から流す({', '.join(STAGES)}。既定 zones)")
    ap.add_argument("--jobs", type=int, default=1, help="④ の地図を作るプロセスの数(0 は CPU の数)")
    ap.add_argument("--only", nargs="+", metavar="CODE", help="① をこの山頂だけにする(確認用)")
    a = ap.parse_args(argv)
    cfg = load_config(a.config)
    stages_from(a.first)
    t0 = time.monotonic()

    def log(m):
        print(f"[{time.monotonic() - t0:7.1f}s] {m}", file=sys.stderr, flush=True)

    run(cfg, os.path.expanduser(a.work), a.first, a.jobs, a.only, log)


if __name__ == "__main__":
    main()
