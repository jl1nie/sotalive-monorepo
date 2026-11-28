"""③ 組の分類。②(summit_candidates)の候補から、山頂ごとの組と答え(`default`)・目視する理由を決める(data2.json)。

規則は `summit_pairs.classify_summit`。ここは、並べ替え・アクティベーションの数・heur の 2 回流しだけ。

heur(公園の境界が市区町村境に沿う割合)は、目視する山頂(`reasons` が空でない)だけに要る。
`reasons`・`pairs` の組は heur に依らず、heur は `default` の補正(snap)にしか効かない。だから、

1. heur なしで分類して、目視する山頂を決め、
2. その山頂だけ heur を計算し、
3. heur ありで、もう一度分類する。
"""
import collections
import csv
import json
import sqlite3

from . import summit_pairs as sp

KEEP = ("code", "name", "alt", "lat", "lon", "city_j", "in_parks")


def _classify(summits, keypx, wrong, triage, heur, acts):
    out = []
    for s in summits:
        code = s["code"]
        cands = [{"key": c["key"], "pota": c["pota"], "px": c["px"]} for c in s["cands"]]
        r = sp.classify_summit(s["keys"], cands, keypx.get(code, {}), wrong.get(code, set()), triage.get(code, {}), heur.get(code))
        if r is None:
            continue
        out.append({**{k: s[k] for k in KEEP}, "acts": acts.get(code, 0),
                    "keys": r["keys"],
                    "parks": [p for p in s["parks"] if any(q["pota"] == p["pota"] for q in r["pairs"])],
                    "pairs": r["pairs"], "partial": r["partial"], "split": r["split"], "snap": r["snap"],
                    "reasons": r["reasons"], "review": r["review"]})
    return out


def classify_all(summits, keypx, wrong, triage, acts, heur_fn):
    """summits: candidates の結果。keypx: {山頂: {市区町村のキー: 画素数}}。wrong: {山頂: {除くキー}}。
    triage: triage の結果。acts: {山頂: アクティベーションの数}。
    heur_fn(review_summits) → heur の結果(目視する山頂だけを渡す)。
    戻り値: data2.json の `summits`(アクティベーションの多い順、同数ならコードの順)"""
    first = _classify(summits, keypx, wrong, triage, {}, acts)
    review = [s for s in first if s["review"]]
    heur = heur_fn(review) if review else {}
    out = _classify(summits, keypx, wrong, triage, heur, acts)
    out.sort(key=lambda s: (-s["acts"], s["code"]))
    return out


def load_keypx(zones_dir):
    """{山頂: {市区町村のキー: ゾーンの画素数}}(①の summit_muni.csv)"""
    keypx = collections.defaultdict(lambda: collections.defaultdict(int))
    with open(f"{zones_dir}/summit_muni.csv", encoding="utf-8") as f:
        for x in csv.DictReader(f):
            keypx[x["summit"]][x["muni_key"]] += int(x["pixels"])
    return keypx


def load_wrong(fixes_path):
    """{山頂: {city_j の誤りで除く市区町村のキー}}(city_j_fixes.csv の summit, wrong)"""
    wrong = collections.defaultdict(set)
    with open(fixes_path, encoding="utf-8") as f:
        for x in csv.DictReader(f):
            wrong[x["summit"]].add(x["wrong"])
    return wrong


def load_acts(db_path):
    """{山頂: アクティベーションの数}(sotaapp2 の DB の写し)"""
    con = sqlite3.connect(db_path)
    try:
        return dict(con.execute("select summit_code, activation_count from sota_references where summit_code like 'JA%/%'"))
    finally:
        con.close()


def write_data(path, summits):
    """data2.json(summit_export の --data)"""
    with open(path, "w", encoding="utf-8") as f:
        json.dump({"summits": summits, "full": sp.FULL, "tiny": sp.TINY, "near_m": sp.NEAR}, f, ensure_ascii=False, separators=(",", ":"))
