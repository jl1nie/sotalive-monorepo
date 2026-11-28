# 山頂の POTA 判定のバッチ(推定・地図・目視の移行)

sotaapp2 の管理画面(山頂ごとの POTA 判定の見直し。`../sotaapp2/docs/summit-map-admin-design.md`)に入れるデータを、手元で作る道具と手順です。
空間計算(山頂のゾーン × 市区町村 × 公園区域)は重いので、手元のバッチで行い、結果だけをサーバーに入れます。道具は `tools/jaffpota`(Python、`uv`)にあります。

## 全体像

| 段階 | 道具 | 出力 | 場所 |
|---|---|---|---|
| ① 山頂ごとのゾーンと、市区町村との交わり | `python -m jaffpota.summit_zones`(`dem_zone.py`) | `zones.geojson`・`summit_pota.csv`・`summit_muni.csv` | この repo |
| ② 候補の公園と、近さの診断 | `jaffpota/summit_candidates.py` | `candidates.json`・`triage.json` | この repo |
| ③ 組の分類(答え・理由) | `jaffpota/summit_classify.py`(heur は目視する山頂だけ。規則は `summit_pairs.py`) | `heur.json`・`data2.json` | この repo |
| ④ **推定の CSV・下地の地図・目視の答え** | `python -m jaffpota.summit_export` | `summit_pota.csv`・`summit_maps.jsonl`・`verdicts.json` | この repo |
| ⑤ sotaapp2 に入れる | 管理画面(「山頂の地図」ページ)のアップロード | — | — |
| ⑥ 目視を移す(済み。道具は消した) | — | — | — |
| ⑦ 配信が旧と同じかを確かめる | `python -m jaffpota.verify_served` | — | この repo |

①〜④ は、`python -m jaffpota.summit_batch` で順に流せます(次の「① から ④ を流す」)。元の手元のスクリプト(`~/sotaapp2-backups/sota_pota_20261024/explore/` の `batch_zones.py`・`review_data.py`・`triage.py`・`heur.py`・`review2_data.py`・`mzone.py`)は、これまでの出力の出どころとして残してあります。repo の道具は、それらと同じ出力になることを、テストで確かめてあります(下の「元のスクリプトとの同値」)。

## ① から ④ を流す

```bash
cd tools/jaffpota
uv run python -m jaffpota.summit_batch --config ~/sotaapp2-backups/batch.json --work ~/sotaapp2-backups/NAME --jobs 12
# 途中から: --from candidates|classify|export(前の段の出力は --work にあるものを使う)
```

`batch.json` は入力のパスだけです(repo に置かない。打ち間違いのキーは、黙って通さずに止まる)。

```json
{
  "parks": "out/v24/jaffpota-annotated-v24-full.json",
  "munitable": "~/sotaapp2-backups/sota_pota_20261024/jccjcg/munitable.csv",
  "n03": "~/sotaapp2-backups/n03/2025/x/N03-20250101.shp",
  "db": "~/sotaapp2-backups/sotaapp2_YYYYMMDD.db",
  "city_j_fixes": "~/sotaapp2-backups/sota_pota_20261024/city_j_fixes.csv",
  "saved": "~/sotaapp2-backups/sota_pota_20261024/db_dump/verdicts2",
  "rereview": "~/sotaapp2-backups/sota_pota_20261024/db_dump5/verdicts",
  "manual": "~/sotaapp2-backups/sota_pota_20261024/manual_fixes.csv",
  "park_version": "jaffpota-annotated-v24-full",
  "muni_version": "N03-20250101"
}
```

- 必須: `parks`・`munitable`・`n03`・`db`・`city_j_fixes`。任意: `saved`・`rereview`・`manual`(目視の正本)、`dem_cache`(既定 `~/.cache/jaffpota/dem`)、`park_version`・`muni_version`、`near_m`(① の対象。既定 0 = 全山頂)。
- **山頂の一覧は `db`(sotaapp2 の DB の写し)の `sota_references` から読みます**(日本の山頂で位置があるもの)。以前の `summits.tsv` は要りません。`db` は本番の写しにします(⑤)。
- ① は、標高を地理院のタイル(DEM5A・DEM10B)から取ります。取ったタイルは `dem_cache` に置き、2 回目からは取りに行きません。全山頂で約 9,100 枚(0.25 秒の間隔で、初回は 1 時間ほど)。確認だけなら `--only JA/ST-001 …` で山頂を絞れます(`summit_zones` の `--only`・`--limit` も同じ)。
- ③ の heur(公園の境界が市区町村境に沿う割合)は、目視する山頂だけに要るので、「heur なしで分類 → 目視する山頂だけ heur → heur ありで分類」の 2 回で流します。
- ① だけ、②③ だけ、を単独で流したいときは、それぞれ `python -m jaffpota.summit_zones`(②③ は `summit_batch --from`)。

### 元のスクリプトとの同値

次のテストは、手元のデータを渡したときだけ走ります(repo にデータを置かないため)。

```bash
B=~/sotaapp2-backups/sota_pota_20261024
JAFFPOTA_SUMMIT_BACKUP=$B JAFFPOTA_N03=/path/to/N03-20250101.shp JAFFPOTA_DB=/path/to/sotaapp2.db \
  uv run python -m unittest tests.test_summit_candidates.TestAgainstOriginalUpstream   # 約 4 分
```

①の出力(`zones_all2`)から ②③ を流し、元の `triage.json`(全山頂)・`heur.json`(`n`・`f100`・`f150` が一致。中央値は参考で、数 10 cm 揺れる)・`data2.json`(全山頂。`acts` は DB の写しの日付で変わるので除く)と同じになることを見ます。①は、無作為の 30 山頂で、`zones_all2` と同じゾーンの形・画素数・CSV の行になることを確かめました(2026-11-29)。

## 入力(repo に置かないもの)

| 入力 | 中身 |
|---|---|
| N03 の Shape | 国土数値情報「行政区域」。`N03-20250101.shp`(同名の `.dbf`・`.shx`・`.prj` が隣に要る)。旧バッチの地図と図形が完全に一致する版。https://nlftp.mlit.go.jp/ksj/gml/data/N03/N03-2025/N03-20250101_GML.zip |
| 公園区域 | `tools/jaffpota/out/v24/jaffpota-annotated-v24-full.json`(簡略化しない版) |
| `munitable.csv` | 市区町村のコードと JCC/JCG の表 |
| ①〜③ の出力 | 手元に作った出力(`zones_all2/`・`data2.json` ほか)。`summit_batch` で作り直せる |
| `city_j_fixes.csv` | city_j の誤りで除く市区町村 |
| sotaapp2 の DB の写し | 山頂の位置・名前、公園の名前 |
| 目視の正本 | 判定表の保存(`db_dump/verdicts2`)、見直しの確定(`db_dump5/verdicts`)、`manual_fixes.csv` |

N03・A10 などの再配布できないデータは、repo に置かずパスで渡します。

## ④ 書き出す

```bash
cd tools/jaffpota
B=~/sotaapp2-backups/sota_pota_20261024
uv run python -m jaffpota.summit_export \
  --parks out/v24/jaffpota-annotated-v24-full.json --munitable $B/jccjcg/munitable.csv \
  --n03 /path/to/N03-20250101.shp --zones $B/zones_all2 --data $B/data2.json \
  --city-j-fixes $B/city_j_fixes.csv --db ~/sotaapp2-backups/sotaapp2_YYYYMMDD.db(本番の写し。⑤) --out $B/sotaapp_out8 \
  --saved $B/db_dump/verdicts2 --rereview $B/db_dump5/verdicts --manual $B/manual_fixes.csv \
  --park-version jaffpota-annotated-v24-full --muni-version N03-20250101 --jobs 12
```

約 7000 山頂で、直列(`--jobs` を付けない)は約 6〜7 分、`--jobs 12` なら全体で約 90 秒です(N03 と公園区域の読み込み約 40 秒は直列のまま、地図の作成が約 6 分 → 約 40 秒)。
`--jobs N` は、地図を作るプロセスの数で、`0` は CPU の数です。山頂ごとの計算は独立で、結果は山頂の順に書くので、**出力は直列と同じ**(バイト単位で一致することを確かめてある)。読み込み済みの図形は fork で共有するので、メモリはほとんど増えない(親が約 1.4 GB)。fork が使えない環境(Windows)では、直列で動く。`--limit N` は、先頭の N 山頂ぶんだけ地図を作る確認用(CSV と `verdicts.json` は全部)。
版(`--park-version` など)を省くと、ファイル名とハッシュの先頭 8 桁になります。

### 出力

- **`summit_pota.csv`**: 山頂 × 市区町村 × 公園の組と、推定の答え(`all`/`part`/`none`)。**なしの組も出す。目視の答えは混ぜない。**
  - 組の列: `pct`・`px`・`tot_px`・`dist_m`・`noise`・`shallow`・`hint`(推定と別の側の答え)・`needs_review`・`note`(補正の規則が働いた理由)
  - 山頂の列(同じ山頂の行で同じ値): `input_rev`・`latitude`・`longitude`・`park_version`・`muni_version`・`munitable_version`・`reasons`・`change_note`
  - 推定の答えは、今までのバッチが配信していた答えから目視を除いたもの。判定表に保存がある山頂はデータの答え(`data_answer`)、ない山頂は規則の答え(`default`)。
- **`summit_maps.jsonl`**: 山頂ごとの簡易地図の**下地**(1 行 1 山頂)。`muni` の `pota` は推定の `all`/`part` だけ。`park` は候補のすべての組(目視で「一部」に変わっても描けるように)。`judge_park`(候補の公園の元の区域)は見直しの画面だけが使う。サーバーが答えを差し込んで配信用を作る。
- **`verdicts.json`**: 目視の答え。山頂ごとに、組すべての答え(なしも含む)。`source` が `human`(人が決めた)か `filled`(人が見ていない組を、今まで配信していた答えで埋めた。確定の API が組すべての答えを要求するため)。
- **`summary.json`**: 件数と版。

### `input_rev`(入力の指紋)

山頂の位置(小数 5 桁)、ゾーンの形、ゾーンにかかる市区町村の区域と候補の公園の区域(地図の窓で切ったもの)、候補の組のハッシュ(`r1-` + 16 桁)。窓の外の変更では変わらない。目視は、確定したときの `input_rev` を持ち、今の推定の `input_rev` と違えば要再確認になる。

## ⑤ sotaapp2 に入れる

**管理画面**(`admin.sotalive.net`、Cloudflare Access の Google ログイン)の「山頂の地図」ページから、ファイルを渡します。API を直接呼ぶ手順(Firebase の Bearer)は、撤去したので使えません。Bearer だけの要求は 401 です。`fly ssh` で VM の中から呼んでも同じで、`ADMIN_DEV_EMAIL` はデバッグビルドでだけ効きます(本番の Docker イメージでは効きません)。

**順番は「推定の CSV を先に、地図を後に」**(逆だと、地図の下地の版が古い入力のままになり、`map_mismatch` が出る)。

| 入れるもの | 管理画面の欄 | ファイル |
|---|---|---|
| 推定 | 「SOTA × POTA」(「全件」にチェックを入れると、ファイルにない山頂の推定・meta を消す。目視・確定・履歴・地図は消さない) | `summit_pota.csv` |
| 地図 | 「Summit Maps」 | `summit_maps.jsonl.gz` |

- 地図は `.gz` で渡します(管理者のアップロードは 8 MB まで。生の jsonl は約 38 MB、gz は約 4 MB)。`gzip -k -c summit_maps.jsonl > summit_maps.jsonl.gz`。
- 画面に出る件数を、`summary.json` の `pairs`・`summits`(推定)、`maps`(地図)と照合します。
- **取り込みの前に、DB の写しを取ります**(sotaapp2 の Deploy は自動で取ります)。本番の写しは、Fly の VM で整合した写しを作って取ります(WAL の取りこぼしを避けるため、`cp` でなく `.backup`)。

  ```bash
  fly ssh console -C 'sqlite3 /data/sotaapp2.db ".backup /data/tmp_copy.db"'
  fly ssh sftp get /data/tmp_copy.db ~/sotaapp2-backups/sotaapp2_YYYYMMDD.db
  fly ssh console -C 'rm -f /data/tmp_copy.db'
  ```

  これは ④ の `--db` にも使えます。**④ の `--db` は、本番の写しにします。** 古い写しだと、山頂の位置・一覧が違い、`input_rev` が変わって、確定済みの目視が全部「要再確認」になります(2026-11-29 に、10/18 の写しで書き出して差が出た。本番の写しで書き出すと、前回の出力と、変えたところだけの差になった)。
- 出力が前回と意図どおりの差かは、前回の出力との比較で見ます。たとえば、出典の文言だけを変えたなら、`summit_pota.csv`・`verdicts.json` は前回とバイト単位で一致し、地図は `attribution` だけが違うはずです。
- 地図の `attribution` だけを変えたときは、推定は入れ直さず、地図だけを入れます。

## ⑥ 目視を移す(済み)

判定表の目視を、sotaapp2 に確定として移す 1 回だけの作業で、済んでいます。移行の道具(`jaffpota.migrate_verdicts`)は、Firebase のサインインで書き込んでいたので、Firebase の撤去のときに消しました(git の履歴に残っています)。目視の答えの正本は、今は sotaapp2 の DB(管理画面で見直し・確定)です。`verdicts.json` は、移行のときの記録で、今の取り込みには使いません。

## ⑦ 確かめる

移行のとき(旧バッチ → 新)の比較です。出典の文言だけを変えた取り込みの確認は、⑤ の「前回の出力との比較」と、配信の地図の標本(`/summits/{code}/map` の `attribution`)で足ります。

```bash
uv run python -m jaffpota.verify_served --old-csv $B/sotaapp_out6/summit_pota.csv \
  --old-maps $B/sotaapp_out6/summit_maps.jsonl.gz --verdicts $B/sotaapp_out7/verdicts.json --base-url "$BASE" \
  --sample 300 --workers 2     # 本番。手元のサーバーなら --sample を外して全山頂(--workers 8)
```

認証は要りません(配信の API は公開です)。

旧バッチの出力と、いま配信している答え(`/summits/{code}/pota`)・地図(`/summits/{code}/map`)を比べます。`--sample N` は、目視の山頂すべてと、残りから無作為に N 山頂です。差があれば、山頂ごとに表示して終了コード 1 で終わります。

サーバー不要の確認もあります。手元のバッチの出力が見える環境で、次を実行すると、推定と目視を合わせた答えが旧 `summit_pota.csv` と完全に一致すること(行数と、人が決めた組の `verified` を含む)と、組の分類が元の `review2_data.py` の出力と一致することを確かめます。

```bash
JAFFPOTA_SUMMIT_BACKUP=$B uv run python -m unittest tests.test_summit_pairs -v
```

### 既知の差: 人が見ていない組の `verified`

確定の API は、山頂の組すべての答えを要求します。そのため、目視の山頂のうち、人が見ていない組(`verdicts.json` の `source: filled`。3 組)も、今まで配信していた答えで埋めて確定します。サーバーは、目視の行がある組を `verified: true` として配信するので、旧(`verified=0`)と違って見えます。

- 配信の答え(all/part)は変わりません。見える差は、`JA/AC-006` の `JCC#2023|JP-0125`(all)の `verified` が 0 → 1 になる 1 組だけです(残り 2 組は none で、配信されません)。
- 手元の `served()` は、`filled` を `verified=0` と数えます。サーバーと数え方が違います。`verify_served --verdicts` は、サーバーの数え方(目視の行がある組が `verified`)で期待値を作ります。

## `input_rev` の範囲

`input_rev` は、図形と候補の組から作ります。`data2.json` の規則やしきい値(`FULL`・`NEAR` など)を変えて推定の答えだけが変わっても、図形と組が同じなら変わらず、確定は確定のままです。規則を変えたときに全山頂の見直しを求めたい場合は、`REV_PREFIX`(`jaffpota/summit_export.py`)の版を上げます(全山頂の `input_rev` が変わり、要再確認になります)。

## 規則の出どころ

- 組の分類・理由・`default`(`jaffpota/summit_pairs.py`): 元の `review2_data.py` と同じ。しきい値は `FULL=0.99`(全部)・`TINY=0.05`(なし)・`NEAR=50 m`・`SNAP=0.8`。
- 目視とみなす答え(`build_verdicts`): 判定表は、確認するとカードがせり上がり、見ていない山頂の確認ボタンを押させてしまう作りだった(2026-10-24)。そのため、**確かめたと分かっている山頂**(`CONFIRMED` の 7 山頂)と、**保存された答えが最初の答えと違う山頂**だけを目視とみなす。最初に選んでおいた答えのまま保存された山頂は、見たかどうか区別できないので、目視とみなさずデータの答えに戻す。
- 優先順位: `manual_fixes.csv` > 見直しの確定(rereview)> 判定表の保存。

## 今のところ出していないもの

- `peak`(山頂の最高点): 標高データが要る。画面は無くても描ける。
- `change_note`(前の入力との差分): 2 回目以降の取り込みで要る。
