//! FLE出力フォーマッタ
//!
//! SOTA CSV, POTA ADIF, HAMLOG CSV, ZLOG形式への変換

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use std::io::Write;

use chrono::{Datelike, NaiveDate, Timelike};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::types::{FleCompileResult, FleQsoRecord};
use crate::ham::{
    band_to_freq, band_to_hamlog_freq, get_ref, is_mhz, mode_to_adif_mode, mode_to_sota_mode,
};

/// 出力ファイルマップ
pub type OutputFiles = HashMap<String, Vec<u8>>;

/// 出力の設定(画面の設定から渡す)
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputOptions {
    pub hamlog: HamlogColumns,
    /// HAMLOG の CSV の日付・時刻を書く時間帯。ログの `timezone` によらない
    pub hamlog_zone: HamlogZone,
    /// zip に入れる FLE ログの名前(画面の「FLEログを保存」と同じ名前。書き出した時刻は端末の時計なので、画面が決める)。
    /// なければ `fle-<最初の QSO の日付@運用場所>.txt`
    pub log_name: Option<String>,
    /// 公園(POTA)の ADIF の書き方
    pub pota_format: PotaFormat,
}

/// 公園(POTA)の ADIF の書き方
///
/// pota.app は 2026-11-12 から、ADIF の `MY_POTA_REF`・`POTA_REF`(公園のコンマ区切りの並び。ADIF 3.1.4)を読む。
/// 複数の公園を1ファイルで上げたときの扱いは公式の説明がまだないので、従来の書き方を既定に残す。
/// 値は `combined` / `per_park`(LogConverter の `POTAFormat` と同じ)。未知の値は `per_park`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PotaFormat {
    /// 新形式: 自局の公園の組み合わせ(1回の運用)ごとに1ファイル。1交信1記録で、自局の公園を `MY_POTA_REF`、
    /// 相手の公園を `POTA_REF` にコンマ区切りで並べる
    Combined,
    /// 従来: 自局の公園ごとに別ファイル(`MY_SIG_INFO`)。相手の公園が複数なら、公園ごとの別の記録(`SIG_INFO`)
    #[default]
    #[serde(other)]
    PerPark,
}

/// HAMLOG の時刻の時間帯(HAMLOG の記号は `J` と `U` だけ)。既定は JST
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HamlogZone {
    /// JST で、時刻に `J`(日付も JST)
    #[default]
    Jst,
    /// UTC で、時刻に `U`
    Utc,
}

/// HAMLOG の QTH・Rmks1・Rmks2 の欄に書く内容。差し込める値は次のとおりで、ほかの文字はそのまま書く。
///
/// - `{myref}`: 自局のリファレンス(SOTA・WWFF・POTA)
/// - `{hisref}`: 相手局のリファレンス(カンマ区切り)
/// - `{memo}`: そのQSOの時点で有効なメモ(最後の `#` の行)
/// - `{rmks}`: QSO の行の備考(`{…}`。リファレンスを除いたもの)
/// - `{qslmsg}`: QSL メッセージ
/// - `{rig}`: `Rig=…`(`rig` がなければ空)
///
/// 差し込んだあと、続いた空白は1つにし、前後の空白は取る。既定は、旧 HamLogConv と同じ出力
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HamlogColumns {
    pub qth: String,
    pub rmks1: String,
    pub rmks2: String,
}

impl Default for HamlogColumns {
    fn default() -> Self {
        Self {
            qth: "{rmks} {hisref}".to_string(),
            rmks1: "{myref}".to_string(),
            rmks2: "%{qslmsg}%{rig}".to_string(),
        }
    }
}

impl HamlogColumns {
    /// 欄の内容を差し込む
    fn expand(template: &str, record: &FleQsoRecord, his_refs: &str) -> String {
        let rig = if record.rig.is_empty() {
            String::new()
        } else {
            format!("Rig={}", record.rig)
        };
        // QSL メッセージが空なら、それを囲む `%` ごと消す(Rig だけのとき `%%Rig=…` にしない)
        let template = if record.qslmsg.is_empty() {
            template.replace("%{qslmsg}%", "")
        } else {
            template.to_string()
        };
        let text = template
            .replace("{myref}", &my_refs(record))
            .replace("{hisref}", his_refs)
            .replace("{memo}", &record.memo)
            .replace("{rmks}", &remarks_text(&record.qsormks))
            .replace("{qslmsg}", &record.qslmsg)
            .replace("{rig}", &rig);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// FLE結果を各種形式に変換してZIPを生成
pub fn generate_fle_output(
    result: &FleCompileResult,
    now: chrono::NaiveDateTime,
) -> Result<Vec<u8>, String> {
    generate_fle_output_with(result, now, &OutputOptions::default())
}

/// 設定を指定して、各種形式に変換してZIPを生成
pub fn generate_fle_output_with(
    result: &FleCompileResult,
    now: chrono::NaiveDateTime,
    options: &OutputOptions,
) -> Result<Vec<u8>, String> {
    generate(result, now, options, None)
}

/// [`generate_fle_output_with`] に、元の FLE ログ(`text`)も入れる。誤りのあるログでも、誤りの記録と一緒に入れる
/// (書き出したファイルと元のログが一緒に残り、誤りを直して書き出し直せる)
pub fn generate_fle_output_with_log(
    result: &FleCompileResult,
    now: chrono::NaiveDateTime,
    options: &OutputOptions,
    text: &str,
) -> Result<Vec<u8>, String> {
    generate(result, now, options, Some(text))
}

fn generate(
    result: &FleCompileResult,
    now: chrono::NaiveDateTime,
    options: &OutputOptions,
    log: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut files: OutputFiles = HashMap::new();
    if let Some(text) = log {
        let name = options.log_name.clone().unwrap_or_else(|| {
            format!(
                "fle-{}.txt",
                log_file_stem(result).unwrap_or_else(|| now.format("%Y%m%d").to_string())
            )
        });
        files.insert(name, text.as_bytes().to_vec());
    }

    // エラーがある場合はエラーログのみ(と、元の FLE ログ)
    if !result.errors.is_empty() {
        let error_log = format_error_log(result);
        let timestamp = now.format("%Y-%m-%d-%H-%M");
        files.insert(
            format!("fle-error-{}.txt", timestamp),
            error_log.into_bytes(),
        );
        return create_zip(&files);
    }

    if result.records.is_empty() {
        return Err("No records to output".to_string());
    }

    let first = &result.records[0];
    let date_str = date_key(first);
    let log_name = log_file_stem(result).unwrap_or_else(|| date_str.clone());

    // HAMLOG CSV
    let hamlog_data = generate_hamlog_csv(result, &options.hamlog, options.hamlog_zone);
    files.insert(format!("hamlog-{}.csv", log_name), hamlog_data);

    // SOTA CSV: UTCの日付ごと。山のあるQSOだけ
    if result.has_sota {
        for (date, records) in group_by_date(result.records.iter().filter(|r| !r.mysota.is_empty()))
        {
            let (sota_data, s2s_data) = generate_sota_csv(&records);
            files.insert(format!("sota{}.csv", date), sota_data);
            if !s2s_data.is_empty() {
                files.insert(format!("sota-s2s-{}.csv", date), s2s_data);
            }
        }
    }

    // SOTA / WWFF / POTA の ADIF: 運用場所(リファレンス)ごとに、そのQSOだけで 1 つのファイルにする。日をまたいでも分けず、
    // 名前は、その場所の最初のQSOの日付(1回の運用を1つのファイルにする。logconv・旧版の FLE と同じ)。
    // 別の山や公園のQSOは混ざらない
    // 公園の新形式(`PotaFormat::Combined`)では、公園はこのあと、自局の公園の組み合わせごとに1つのファイルにする
    let combined = options.pota_format == PotaFormat::Combined;
    for (sig, refs_of) in [
        ("WWFF", wwff_refs as fn(&FleQsoRecord) -> Vec<String>),
        ("POTA", pota_refs as fn(&FleQsoRecord) -> Vec<String>),
        ("SOTA", sota_refs as fn(&FleQsoRecord) -> Vec<String>),
    ] {
        if combined && sig == "POTA" {
            continue;
        }
        let mut placed: Vec<String> = Vec::new();
        for r in &result.records {
            for place in refs_of(r) {
                if !placed.contains(&place) {
                    placed.push(place);
                }
            }
        }
        for place in placed {
            let at_place: Vec<&FleQsoRecord> = result
                .records
                .iter()
                .filter(|r| refs_of(r).contains(&place))
                .collect();
            // SOTA の山は、ADIF の MY_SOTA_REF・SOTA_REF が持つので、MY_SIG は書かない
            let (adif_sig, adif_info) = if sig == "SOTA" {
                ("", "")
            } else {
                (sig, place.as_str())
            };
            let adif_data = generate_adif(&at_place, adif_sig, adif_info);
            let fname = format!(
                "{}@{}-{}.adi",
                at_place[0].mycall.replace('/', "-"),
                place.replace('/', "-"),
                date_key(at_place[0])
            );
            files.insert(fname, adif_data);
        }
    }

    if combined {
        for (parks, records) in group_by_parks(&result.records) {
            let fname = format!(
                "{}@{}-{}.adi",
                records[0].mycall.replace('/', "-"),
                parks.join("_").replace('/', "-"),
                date_key(records[0])
            );
            files.insert(fname, generate_combined_pota_adif(&records));
        }
    }

    // 全QSOの汎用 ADIF(場所に関係なく 1 つ。LoTW・QRZ・ほかのログソフト向け)。場所の SIG は書かない
    let all: Vec<&FleQsoRecord> = result.records.iter().collect();
    files.insert(
        format!("adif-{}.adi", log_name),
        generate_adif(&all, "", ""),
    );

    // コンテストログ (ZLOG形式)
    if result.has_contest {
        let zlog_data = generate_zlog(result);
        files.insert(format!("contest-{}.txt", date_str), zlog_data);
    }

    // SOTAもWWFFもPOTAもない場合はSOTA形式で出力
    if !result.has_sota && !result.has_wwff && !result.has_pota && !result.has_contest {
        let (sota_data, _) = generate_sota_csv(&all);
        files.insert(format!("sota{}.csv", date_str), sota_data);
    }

    create_zip(&files)
}

/// エラーログをフォーマット
fn format_error_log(result: &FleCompileResult) -> String {
    let mut log = String::from("####FLE Interpretation Error####\n");
    for err in &result.errors {
        log.push_str(&format!("Line {}: {}\n", err.line + 1, err.message));
    }
    log
}

/// SOTA CSV形式を生成
fn generate_sota_csv(records: &[&FleQsoRecord]) -> (Vec<u8>, Vec<u8>) {
    let mut output = Vec::new();
    let mut s2s_output = Vec::new();

    for record in records.iter().copied() {
        let date = format!(
            "{:02}/{:02}/{:02}",
            record.day,
            record.month,
            record.year % 100
        );
        let time = format!("{:02}:{:02}", record.hour, record.min);
        let freq = if record.freq.is_empty() {
            band_to_freq(&record.band, true)
                .unwrap_or_default()
                .to_string()
        } else {
            record.freq.clone()
        };

        let rmks = get_ref(&record.qsormks);
        let notes = format!("{}{}", rmks.loc, rmks.sat);

        // 場所の注記(`%QTH%35.6N, 139.2E%`)はカンマを含むので、引用符で囲む(列がずれないように)
        let row = format!(
            "{}\n",
            csv_row(&[
                "V2",
                &record.mycall,
                &record.mysota,
                &date,
                &time,
                &freq,
                mode_to_sota_mode(&record.mode),
                &record.callsign,
                &record.hissota,
                &notes,
            ])
        );

        output.extend(row.as_bytes());

        // S2S (Summit to Summit)
        if !record.hissota.is_empty() && !record.mysota.is_empty() {
            s2s_output.extend(row.as_bytes());
        }
    }

    (output, s2s_output)
}

/// CSV の1行。カンマ・引用符・改行を含む値だけ、引用符で囲む(`"` は `""` にする)
fn csv_row(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|f| {
            if f.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", f.replace('"', "\"\""))
            } else {
                f.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// ADIF形式を生成 (POTA/WWFF)
fn generate_adif(records: &[&FleQsoRecord], sig: &str, sig_info: &str) -> Vec<u8> {
    let mut output = adif_header();

    for record in records.iter().copied() {
        let date = format!("{:04}{:02}{:02}", record.year, record.month, record.day);
        let time = format!("{:02}{:02}", record.hour, record.min);
        let (mode, submode) = mode_to_adif_mode(&record.mode);

        // 相手局のリファレンス
        let his_refs: Vec<&str> = match sig {
            "POTA" => record.hispota.iter().map(|s| s.as_str()).collect(),
            "WWFF" => {
                if record.hiswwff.is_empty() {
                    vec![]
                } else {
                    vec![record.hiswwff.as_str()]
                }
            }
            _ => vec![],
        };

        // 各リファレンスに対してレコードを生成
        if his_refs.is_empty() {
            let params = AdifRecordParams {
                record,
                sig,
                sig_info,
                his_sig: None,
                date: &date,
                time: &time,
                mode: &mode,
                submode: &submode,
            };
            output.push_str(&generate_adif_record(&params));
        } else {
            for his_ref in his_refs {
                let params = AdifRecordParams {
                    record,
                    sig,
                    sig_info,
                    his_sig: Some(his_ref),
                    date: &date,
                    time: &time,
                    mode: &mode,
                    submode: &submode,
                };
                output.push_str(&generate_adif_record(&params));
            }
        }
    }

    output.into_bytes()
}

/// 公園のあるQSOを、自局の公園の組み合わせ(1回の運用)ごとにまとめる。組み合わせは、ログに現れた順
fn group_by_parks(records: &[FleQsoRecord]) -> Vec<(Vec<String>, Vec<&FleQsoRecord>)> {
    let mut groups: Vec<(Vec<String>, Vec<&FleQsoRecord>)> = Vec::new();
    for r in records.iter().filter(|r| !r.mypota.is_empty()) {
        match groups.iter_mut().find(|(parks, _)| *parks == r.mypota) {
            Some((_, at)) => at.push(r),
            None => groups.push((r.mypota.clone(), vec![r])),
        }
    }
    groups
}

/// 公園の新形式の ADIF: 1交信1記録。自局の公園を `MY_POTA_REF`、相手の公園を `POTA_REF` に並べる
/// (`MY_SIG`・`SIG` は書かない。`MY_SIG_INFO` は公園を1つしか持てない)
fn generate_combined_pota_adif(records: &[&FleQsoRecord]) -> Vec<u8> {
    let mut output = adif_header();
    for record in records.iter().copied() {
        let date = format!("{:04}{:02}{:02}", record.year, record.month, record.day);
        let time = format!("{:02}{:02}", record.hour, record.min);
        let (mode, submode) = mode_to_adif_mode(&record.mode);
        let params = AdifRecordParams {
            record,
            sig: "",
            sig_info: "",
            his_sig: None,
            date: &date,
            time: &time,
            mode: &mode,
            submode: &submode,
        };
        let line = generate_adif_record(&params);
        let parks = [
            adif_field("MY_POTA_REF", &record.mypota.join(",")),
            adif_field("POTA_REF", &record.hispota.join(",")),
        ]
        .into_iter()
        .filter(|f| !f.is_empty())
        .map(|f| f + " ")
        .collect::<String>();
        output.push_str(&line.replacen("<EOR>", &format!("{parks}<EOR>"), 1));
    }
    output.into_bytes()
}

/// ADIF のファイルの先頭(`<EOH>` まで)
fn adif_header() -> String {
    let mut output = String::new();
    output.push_str("ADIF Export from HAMLOG by JL1NIE\n");
    output.push_str(&adif_field("PROGRAMID", "FCTH"));
    output.push('\n');
    output.push_str(&adif_field("ADIF_VER", "3.1.4"));
    output.push_str("\n<EOH>\n");
    output
}

/// 出力の前に知らせる、ログの不足(警告)。足りなくても生成はできる。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputWarning {
    /// `missing_mycall` / `missing_place` / `unplaced_qsos` / `missing_grid`。文面は、画面が言語設定で作る
    pub code: &'static str,
    /// 入力する項目(`mycall` / `place` / `grid`)
    pub field: &'static str,
    /// 必須(これがないと、出力が不完全)か、あったほうがよい(推奨)か
    pub severity: Severity,
    /// 影響を受けるQSOの数
    pub qsos: usize,
    /// 該当するもの(`unsure_call` なら、`?` のあるコールサイン)。ほかの警告では空
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Required,
    Recommended,
}

/// ログを出力する前に、足りない情報を調べる。
///
/// - 日付(`date`): ないと、QSOの日付が 2000-01-01 になる(必須)。
/// - 自局のコールサイン(`mycall`): ないと、ADIF の `STATION_CALLSIGN` や SOTA CSV の自局が空になる(必須)。
/// - 運用場所(`mysota` / `mypota` / `mywwff`): 1つもないと、場所ごとの ADIF(SOTA / POTA / WWFF)は作られない(必須。
///   全QSOの汎用 ADIF・HAMLOG の CSV・チェイス用の SOTA の CSV は作られる)。
///   運用場所のないQSOが混ざっているときも、そのQSOは ADIF に入らない(必須)。
/// - グリッド(`mygrid`): ADIF に入るQSOに、ないと `MY_GRIDSQUARE` が出ない(推奨)。
///
/// 誤りがあるログ(誤りの記録だけを出す)や、QSOがないログは、何も返さない。
pub fn check_output(result: &FleCompileResult) -> Vec<OutputWarning> {
    if !result.errors.is_empty() || result.records.is_empty() {
        return Vec::new();
    }
    let count =
        |pred: &dyn Fn(&FleQsoRecord) -> bool| result.records.iter().filter(|r| pred(r)).count();
    let mut warnings = Vec::new();

    let no_date = count(&|r| r.date_unset);
    if no_date > 0 {
        warnings.push(OutputWarning {
            code: "missing_date",
            field: "date",
            severity: Severity::Required,
            qsos: no_date,
            items: Vec::new(),
        });
    }

    let no_mycall = count(&|r| r.mycall.is_empty());
    if no_mycall > 0 {
        warnings.push(OutputWarning {
            code: "missing_mycall",
            field: "mycall",
            severity: Severity::Required,
            qsos: no_mycall,
            items: Vec::new(),
        });
    }

    let has_place =
        |r: &FleQsoRecord| !r.mysota.is_empty() || !r.mypota.is_empty() || !r.mywwff.is_empty();
    if !result.records.iter().any(has_place) {
        warnings.push(OutputWarning {
            code: "missing_place",
            field: "place",
            severity: Severity::Required,
            qsos: result.records.len(),
            items: Vec::new(),
        });
    }

    // 運用場所のあるQSOとないQSOが混ざっていると、ないQSOは SOTA の CSV・ADIF、POTA・WWFF の ADIF に入らない
    // (`mysota` の行を最初のQSOより後ろに書いた、`-` で消したまま書き続けた、など)
    let unplaced = count(&|r| !has_place(r));
    if unplaced > 0 && unplaced < result.records.len() {
        warnings.push(OutputWarning {
            code: "unplaced_qsos",
            field: "place",
            severity: Severity::Required,
            qsos: unplaced,
            items: Vec::new(),
        });
    }

    // グリッドは、ADIF(POTA / WWFF)に入るQSOだけが対象(SOTAのCSVには、グリッドの列がない)
    let no_grid =
        count(&|r| (!r.mypota.is_empty() || !r.mywwff.is_empty()) && r.my_grid.is_empty());
    if no_grid > 0 {
        warnings.push(OutputWarning {
            code: "missing_grid",
            field: "grid",
            severity: Severity::Recommended,
            qsos: no_grid,
            items: Vec::new(),
        });
    }

    // 聞き取れなかった文字を `?` にしたコールサイン。SOTA・POTA に上げる前に直してもらう
    let unsure: Vec<&FleQsoRecord> = result
        .records
        .iter()
        .filter(|r| r.callsign.contains('?'))
        .collect();
    if !unsure.is_empty() {
        let mut items: Vec<String> = Vec::new();
        for r in &unsure {
            if !items.contains(&r.callsign) {
                items.push(r.callsign.clone());
            }
        }
        warnings.push(OutputWarning {
            code: "unsure_call",
            field: "call",
            severity: Severity::Required,
            qsos: unsure.len(),
            items,
        });
    }
    warnings
}

/// `compile` してから `check_output` する。
pub fn check_log(text: &str) -> Vec<OutputWarning> {
    check_output(&crate::compile_fle(text))
}

/// UTCの日付(`YYYYMMDD`)
/// ファイル名の本体: 最初の QSO の日付と、ログに現れた運用場所(現れた順)。`20261019@JA-ST-012-JP-1151`。
/// 運用場所がなければ日付だけ。QSO がなければ None
pub fn log_file_stem(result: &FleCompileResult) -> Option<String> {
    let first = result.records.first()?;
    let mut ref_parts: Vec<String> = Vec::new();
    for r in &result.records {
        let refs = std::iter::once(r.mysota.replace('/', "-"))
            .chain(r.mypota.iter().cloned())
            .chain(std::iter::once(r.mywwff.clone()));
        for part in refs.filter(|p| !p.is_empty()) {
            if !ref_parts.contains(&part) {
                ref_parts.push(part);
            }
        }
    }
    let date = date_key(first);
    Some(if ref_parts.is_empty() {
        date
    } else {
        format!("{}@{}", date, ref_parts.join("-"))
    })
}

fn date_key(r: &FleQsoRecord) -> String {
    format!("{:04}{:02}{:02}", r.year, r.month, r.day)
}

/// QSOを、UTCの日付ごとに(日付の昇順で)分ける
fn group_by_date<'a>(
    records: impl Iterator<Item = &'a FleQsoRecord>,
) -> Vec<(String, Vec<&'a FleQsoRecord>)> {
    let mut groups: Vec<(String, Vec<&FleQsoRecord>)> = Vec::new();
    for r in records {
        let key = date_key(r);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(r),
            None => groups.push((key, vec![r])),
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
}

fn wwff_refs(r: &FleQsoRecord) -> Vec<String> {
    if r.mywwff.is_empty() {
        Vec::new()
    } else {
        vec![r.mywwff.clone()]
    }
}

fn sota_refs(r: &FleQsoRecord) -> Vec<String> {
    if r.mysota.is_empty() {
        Vec::new()
    } else {
        vec![r.mysota.clone()]
    }
}

fn pota_refs(r: &FleQsoRecord) -> Vec<String> {
    r.mypota.clone()
}

/// 相手局のグリッド。QSOの行に書いたものがなければ、備考(`{PM85rl}`)の中のもの
fn his_grid(r: &FleQsoRecord) -> String {
    if r.his_grid.is_empty() {
        get_ref(&r.qsormks).loc_org
    } else {
        r.his_grid.clone()
    }
}

/// ADIFレコード生成パラメータ
struct AdifRecordParams<'a> {
    record: &'a FleQsoRecord,
    sig: &'a str,
    sig_info: &'a str,
    his_sig: Option<&'a str>,
    date: &'a str,
    time: &'a str,
    mode: &'a str,
    submode: &'a str,
}

/// ADIFレコードを生成
#[allow(clippy::vec_init_then_push)]
fn generate_adif_record(params: &AdifRecordParams<'_>) -> String {
    let mut fields = vec![
        adif_field("STATION_CALLSIGN", &params.record.mycall),
        adif_field("CALL", &params.record.callsign),
        adif_field("QSO_DATE", params.date),
        adif_field("TIME_ON", params.time),
        adif_band(&params.record.band),
        adif_field("MODE", params.mode),
    ];

    if !params.submode.is_empty() {
        fields.push(adif_field("SUBMODE", params.submode));
    }
    // 周波数を書いたときだけ(バンドだけなら、バンドの名前が入っている)
    if is_mhz(&params.record.freq) {
        fields.push(adif_field("FREQ", &params.record.freq));
    }
    fields.push(adif_field("RST_SENT", &params.record.rst_sent));
    fields.push(adif_field("RST_RCVD", &params.record.rst_rcvd));
    fields.push(adif_field("MY_SIG", params.sig));
    fields.push(adif_field("MY_SIG_INFO", params.sig_info));
    fields.push(adif_field("MY_GRIDSQUARE", &params.record.my_grid));
    fields.push(adif_field("GRIDSQUARE", &his_grid(params.record)));
    fields.push(adif_field("MY_SOTA_REF", &params.record.mysota));
    fields.push(adif_field("SOTA_REF", &params.record.hissota));

    if let Some(his) = params.his_sig {
        fields.push(adif_field("SIG", params.sig));
        fields.push(adif_field("SIG_INFO", his));
    }

    if !params.record.operator.is_empty() {
        fields.push(adif_field("OPERATOR", &params.record.operator));
    }

    fields.push("<EOR>\n".to_string());

    fields.join(" ")
}

/// ADIFフィールドを生成
fn adif_field(name: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("<{}:{}>{}", name, value.len(), value)
    }
}

/// ADIFバンドフィールドを生成
fn adif_band(band: &str) -> String {
    // バンドをADIF形式に変換 (40m -> 40M, 2m -> 2M)
    let band_upper = band.to_uppercase();
    format!("<BAND:{}>{}", band_upper.len(), band_upper)
}

/// HAMLOG の日付(`YY/MM/DD`)と時刻(`HH:MMU` か `HH:MMJ`)
///
/// 設定の時間帯(`zone`)で書く。ログをどの時間帯で書いたか(`timezone`)によらず、QSO の UTC の日時を変換する。
fn hamlog_date_time(record: &FleQsoRecord, zone: HamlogZone) -> (String, String) {
    let utc = NaiveDate::from_ymd_opt(record.year as i32, record.month as u32, record.day as u32)
        .and_then(|d| d.and_hms_opt(record.hour as u32, record.min as u32, 0));
    let Some(utc) = utc else {
        // 日時として読めないときは、記録の値のまま(UTC)
        return (
            format!(
                "{:02}/{:02}/{:02}",
                record.year % 100,
                record.month,
                record.day
            ),
            format!("{:02}:{:02}U", record.hour, record.min),
        );
    };
    let (at, flag) = match zone {
        HamlogZone::Jst => (utc + chrono::Duration::hours(9), 'J'),
        HamlogZone::Utc => (utc, 'U'),
    };
    (
        format!("{:02}/{:02}/{:02}", at.year() % 100, at.month(), at.day()),
        format!("{:02}:{:02}{}", at.hour(), at.minute(), flag),
    )
}

/// HAMLOG CSV形式を生成
fn generate_hamlog_csv(
    result: &FleCompileResult,
    columns: &HamlogColumns,
    zone: HamlogZone,
) -> Vec<u8> {
    let mut output = Vec::new();

    for record in &result.records {
        let (date, time) = hamlog_date_time(record, zone);
        // 周波数を書かなかった QSO(`freq` はバンドの名前 `7MHz`)は、バンドの下端の周波数。
        // HAMLOG の周波数の欄は MHz の数値
        let freq = if is_mhz(&record.freq) {
            record.freq.clone()
        } else {
            band_to_hamlog_freq(&record.band).unwrap_or_default()
        };

        // QTH/Remarks構築
        let grid = his_grid(record);
        let mut his_refs = Vec::new();
        if !record.hissota.is_empty() {
            his_refs.push(record.hissota.clone());
        }
        if !record.hiswwff.is_empty() {
            his_refs.push(record.hiswwff.clone());
        }
        for p in &record.hispota {
            his_refs.push(p.clone());
        }

        // QTH・Rmks1・Rmks2 は、設定の書式に差し込む。既定では、QTH は備考と相手のリファレンス、
        // Rmks1 は自局のリファレンス、Rmks2 は QSL メッセージ(`rig` があれば `%…%` の外側に `Rig=`。HAMLOG の書式)
        let his_refs = his_refs.join(",");
        let qth_str = HamlogColumns::expand(&columns.qth, record, &his_refs);
        let rmks1 = HamlogColumns::expand(&columns.rmks1, record, &his_refs);
        let qsl_msg = HamlogColumns::expand(&columns.rmks2, record, &his_refs);

        // CSVフィールド
        let fields: [&str; 15] = [
            &record.callsign,
            &date,
            &time,
            &record.rst_sent,
            &record.rst_rcvd,
            &freq,
            &record.mode,
            "", // Code
            &grid,
            "", // QSL
            &record.qsomsg,
            &qth_str,
            &rmks1, // Remarks1
            &qsl_msg,
            "0", // QSL
        ];

        let row = fields
            .iter()
            .map(|f: &&str| format!("\"{}\"", f.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(",");
        // HAMLOG(Windows)は、Shift_JIS(cp932)・CRLF で読む
        output.extend(to_cp932(&format!("{}\r\n", row)));
    }

    output
}

/// 自局の参照(その QSO のときの山・WWFF・公園)。HAMLOG の備考1に書く。空白で区切る
///
/// logconv は、「運用先: Remarks1で指定する」で、QSO ごとの運用先を読む(途中で運用先を変えたログも正しく分かれる)。
fn my_refs(record: &FleQsoRecord) -> String {
    std::iter::once(&record.mysota)
        .chain(std::iter::once(&record.mywwff))
        .chain(&record.mypota)
        .filter(|r| !r.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// 備考(`{…}`)のうち、参照(SOTA・POTA・WWFF・グリッドなど)でない部分。元の書き方のまま(空白で区切った語を残す)
///
/// 語の中の区切り(座標 `35.6N, 139.2E` のカンマなど)を残す。logconv は、カンマで区切った座標を場所の注記にする。
/// 参照とそれ以外が1語に混ざっていれば(`JA-0001,Tokyo`)、参照でない部分だけ(logconv が相手の参照と読まないように)。
fn remarks_text(remarks: &str) -> String {
    remarks
        .split_whitespace()
        .filter_map(|word| {
            let r = get_ref(word);
            let has_ref = !r.sota.is_empty()
                || !r.pota.is_empty()
                || !r.wwff.is_empty()
                || !r.loc_org.is_empty()
                || !r.sat_org.is_empty();
            match (r.org.is_empty(), has_ref) {
                (true, _) => None,
                (false, false) => Some(word.to_string()),
                (false, true) => Some(r.org),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Shift_JIS(cp932)にする。表せない文字(絵文字など)は、旧実装(Python の `backslashreplace`)と同じく
/// `\u2603` / `\U0001f600` の形で残す(文字化けや、黙って消えるのを避ける)
fn to_cp932(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut buf = [0u8; 4];
    for c in s.chars() {
        let (bytes, _, unmappable) = encoding_rs::SHIFT_JIS.encode(c.encode_utf8(&mut buf));
        if unmappable {
            let code = u32::from(c);
            let escaped = match code {
                0..=0xff => format!("\\x{code:02x}"),
                0x100..=0xffff => format!("\\u{code:04x}"),
                _ => format!("\\U{code:08x}"),
            };
            out.extend(escaped.bytes());
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

/// ZLOG (コンテスト)形式を生成
fn generate_zlog(result: &FleCompileResult) -> Vec<u8> {
    let mut output = Vec::new();

    // ヘッダー
    let header = "DATE\tTIME\tBAND\tMODE\tCALLSIGN\tSENTNo\tRCVNo\n";
    output.extend(header.as_bytes());

    for record in &result.records {
        let date = format!("{}-{}-{}", record.year, record.month, record.day);
        let time = format!("{:02}:{:02}", record.hour, record.min);
        let freq = record.freq.replace("MHz", "");

        let row = format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            date,
            time,
            freq,
            record.mode,
            record.callsign,
            record.rst_sent,
            record.his_num,
            record.rst_rcvd,
            record.my_num
        );
        output.extend(row.as_bytes());
    }

    output
}

/// ZIPファイルを生成
fn create_zip(files: &OutputFiles) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    {
        let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
        let options = SimpleFileOptions::default();

        for (name, content) in files {
            zip.start_file(name, options)
                .map_err(|e| format!("Failed to create file in zip: {}", e))?;
            zip.write_all(content)
                .map_err(|e| format!("Failed to write to zip: {}", e))?;
        }

        zip.finish()
            .map_err(|e| format!("Failed to finish zip: {}", e))?;
    }
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_result() -> FleCompileResult {
        FleCompileResult {
            status: "OK".to_string(),
            log_type: "SOTA".to_string(),
            mycall: "JA1ABC".to_string(),
            operator: "JA1ABC".to_string(),
            mysota: "JA/TK-001".to_string(),
            mywwff: String::new(),
            mypota: Vec::new(),
            mygrid: String::new(),
            qslmsg: "TNX QSO".to_string(),
            records: vec![FleQsoRecord {
                line: 0,
                tz: 0,
                mycall: "JA1ABC".to_string(),
                operator: "JA1ABC".to_string(),
                date_unset: false,
                year: 2024,
                month: 1,
                day: 15,
                hour: 9,
                min: 0,
                callsign: "JA1XYZ".to_string(),
                band: "40m".to_string(),
                freq: "7.025".to_string(),
                mode: "CW".to_string(),
                rig: String::new(),
                rst_sent: "599".to_string(),
                rst_rcvd: "599".to_string(),
                his_num: String::new(),
                my_num: String::new(),
                mysota: "JA/TK-001".to_string(),
                hissota: String::new(),
                mywwff: String::new(),
                hiswwff: String::new(),
                mypota: Vec::new(),
                my_grid: String::new(),
                hispota: Vec::new(),
                his_grid: String::new(),
                qsomsg: String::new(),
                qsormks: String::new(),
                qslmsg: "TNX QSO".to_string(),
                memo: String::new(),
            }],
            errors: Vec::new(),
            has_sota: true,
            has_wwff: false,
            has_pota: false,
            has_contest: false,
        }
    }

    #[test]
    fn test_generate_sota_csv() {
        let result = create_test_result();
        let records: Vec<&FleQsoRecord> = result.records.iter().collect();
        let (csv, s2s) = generate_sota_csv(&records);
        let csv_str = String::from_utf8(csv).unwrap();

        assert!(csv_str.contains("V2,JA1ABC,JA/TK-001"));
        assert!(csv_str.contains("7.025"));
        assert!(csv_str.contains("JA1XYZ"));
        assert!(s2s.is_empty());
    }

    #[test]
    fn the_location_note_in_the_sota_csv_is_quoted() {
        let files = output_of(
            "mycall JA1ABC\ndate 2026-10-18\nmysota JA/TK-001\n40m cw\n\
             0900 ja1aaa ja/kn-001 {35.6N, 139.2E}\n0910 ja1bbb",
        );
        let csv = &files["sota20261018.csv"];
        let lines: Vec<&str> = csv.lines().collect();
        // 注記はカンマを含むので引用符で囲み、どの行も10列(列がずれない)
        assert_eq!(
            lines[0],
            "V2,JA1ABC,JA/TK-001,18/10/26,09:00,7MHz,CW,JA1AAA,JA/KN-001,\"%QTH%35.6N, 139.2E% \""
        );
        assert_eq!(
            lines[1],
            "V2,JA1ABC,JA/TK-001,18/10/26,09:10,7MHz,CW,JA1BBB,,"
        );
        assert!(files["sota-s2s-20261018.csv"].starts_with(lines[0]));
    }

    #[test]
    fn csv_values_are_quoted_only_when_needed() {
        assert_eq!(csv_row(&["a", "b,c", "d\"e", ""]), "a,\"b,c\",\"d\"\"e\",");
    }

    #[test]
    fn test_generate_adif() {
        let mut result = create_test_result();
        result.mypota = vec!["JA-0001".to_string()];
        result.has_pota = true;

        let records: Vec<&FleQsoRecord> = result.records.iter().collect();
        let adif = generate_adif(&records, "POTA", "JA-0001");
        let adif_str = String::from_utf8(adif).unwrap();

        assert!(adif_str.contains("<PROGRAMID:4>FCTH"));
        assert!(adif_str.contains("<CALL:6>JA1XYZ"));
        assert!(adif_str.contains("<MY_SIG:4>POTA"));
        assert!(adif_str.contains("<MY_SIG_INFO:7>JA-0001"));
        assert!(adif_str.contains("<EOR>"));
    }

    #[test]
    fn digital_voice_is_written_with_a_submode() {
        // ADIF 3.1.3 から、方式は DIGITALVOICE の SUBMODE。SUBMODE がないと受け付けてもらえない
        for (mode, submode) in [
            ("DV", "<SUBMODE:5>DSTAR"),
            ("FUSION", "<SUBMODE:4>C4FM"),
            ("DMR", "<SUBMODE:3>DMR"),
            ("M17", "<SUBMODE:3>M17"),
        ] {
            let mut result = create_test_result();
            result.records[0].mode = mode.to_string();
            result.records[0].rst_sent = "59".to_string();
            result.records[0].rst_rcvd = "59".to_string();
            let records: Vec<&FleQsoRecord> = result.records.iter().collect();
            let adif = generate_adif(&records, "POTA", "JA-0001");
            let adif_str = String::from_utf8(adif).unwrap();
            assert!(adif_str.contains("<MODE:12>DIGITALVOICE"), "{mode}");
            assert!(adif_str.contains(submode), "{mode}: {adif_str}");
        }
    }

    #[test]
    fn test_generate_fle_output() {
        let result = create_test_result();
        let zip = generate_fle_output(&result, test_now());
        assert!(zip.is_ok());
    }

    fn test_now() -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 10, 18)
            .unwrap()
            .and_hms_opt(9, 30, 45)
            .unwrap()
    }

    #[test]
    fn the_file_stem_has_the_first_date_and_the_places() {
        let stem = |text: &str| log_file_stem(&crate::compile_fle(text));
        assert_eq!(
            stem("mycall JA1ABC\ndate 2026-10-19\nmysota ja/st-012\nmypota jp-1151\n40m cw\n0900 ja1aaa"),
            Some("20261019@JA-ST-012-JP-1151".to_string())
        );
        assert_eq!(
            stem("mycall JA1ABC\ndate 2026-10-19\n40m cw\n0900 ja1aaa"),
            Some("20261019".to_string()),
            "場所がなければ @ を付けない"
        );
        assert_eq!(stem("mycall JA1ABC\ndate 2026-10-19"), None);
    }

    #[test]
    fn test_error_log_name_uses_given_time() {
        let mut result = create_test_result();
        result
            .errors
            .push(crate::types::FleError::new(0, 0, "bad input"));
        let zip = generate_fle_output(&result, test_now()).unwrap();

        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        assert_eq!(archive.len(), 1);
        assert_eq!(
            archive.by_index(0).unwrap().name(),
            "fle-error-2026-10-18-09-30.txt"
        );
    }

    // ---- 運用場所 × UTCの日付で、出力ファイルを分ける ----

    use crate::compile_fle;
    use std::io::Read;

    fn zip_files(zip: Vec<u8>) -> std::collections::BTreeMap<String, String> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        (0..archive.len())
            .map(|i| {
                let mut f = archive.by_index(i).unwrap();
                let mut body = Vec::new();
                f.read_to_end(&mut body).unwrap();
                // HAMLOG は Shift_JIS。ほかは UTF-8
                let text = if f.name().starts_with("hamlog-") {
                    encoding_rs::SHIFT_JIS.decode(&body).0.into_owned()
                } else {
                    String::from_utf8_lossy(&body).into_owned()
                };
                (f.name().to_string(), text)
            })
            .collect()
    }

    fn output_of(fle: &str) -> std::collections::BTreeMap<String, String> {
        let result = compile_fle(fle);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        zip_files(generate_fle_output(&result, test_now()).unwrap())
    }

    fn calls_in(adif: &str) -> Vec<&str> {
        adif.split("<CALL:")
            .skip(1)
            .map(|r| {
                r.split('>')
                    .nth(1)
                    .unwrap()
                    .split(' ')
                    .next()
                    .unwrap()
                    .trim()
            })
            .collect()
    }

    const TWO_PARKS: &str = "mycall JA1ABC\ndate 2026-10-18\n40m cw\n\
mygrid PM95uq\nmypota JA-0001\n0900 ja1aaa\n0910 ja1bbb\n\
mygrid PM96aa\nmypota JA-0002\n1100 ja1ccc\n1110 ja1ddd";

    #[test]
    fn each_park_gets_only_its_own_qsos() {
        let files = output_of(TWO_PARKS);
        let a = &files["JA1ABC@JA-0001-20261018.adi"];
        let b = &files["JA1ABC@JA-0002-20261018.adi"];
        assert_eq!(calls_in(a), vec!["JA1AAA", "JA1BBB"]);
        assert_eq!(calls_in(b), vec!["JA1CCC", "JA1DDD"]);
    }

    #[test]
    fn adif_carries_the_grid_of_that_location() {
        let files = output_of(TWO_PARKS);
        assert!(files["JA1ABC@JA-0001-20261018.adi"].contains("<MY_GRIDSQUARE:6>PM95uq"));
        assert!(files["JA1ABC@JA-0002-20261018.adi"].contains("<MY_GRIDSQUARE:6>PM96aa"));
        assert!(!files["JA1ABC@JA-0001-20261018.adi"].contains("PM96aa"));
    }

    #[test]
    fn adif_carries_the_frequency_and_the_summits() {
        // 周波数を書いたときは FREQ。自局と相手の山は MY_SOTA_REF・SOTA_REF(相手のアソシエーションは省ける)
        let files = output_of(
            "mycall JA1ABC\ndate 2026-10-18\nmysota JA/NN-108\nmypota JA-0001\n7.029 cw\n0900 jm1mmm/1 449 339 nn-123\n40m\n0910 ja1bbb",
        );
        let adif = &files["JA1ABC@JA-0001-20261018.adi"];
        let records: Vec<&str> = adif.split("<EOR>").collect();
        assert!(records[0].contains("<FREQ:5>7.029"));
        assert!(records[0].contains("<MY_SOTA_REF:9>JA/NN-108"));
        assert!(records[0].contains("<SOTA_REF:9>JA/NN-123"));
        // アソシエーションを省いた山を、公園として書かない
        assert!(!records[0].contains("<SIG_INFO:6>NN-123"));
        // バンドだけのときは FREQ を書かない。相手が山でなければ SOTA_REF もない
        assert!(!records[1].contains("FREQ"));
        assert!(!records[1].contains("<SOTA_REF"));
        assert!(records[1].contains("<MY_SOTA_REF:9>JA/NN-108"));
    }

    #[test]
    fn adif_omits_the_grid_when_none_was_given() {
        let files =
            output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001\n0900 ja1aaa");
        assert!(!files["JA1ABC@JA-0001-20261018.adi"].contains("MY_GRIDSQUARE"));
    }

    #[test]
    fn a_park_activated_across_utc_midnight_stays_in_one_file() {
        // 1回の運用は、日をまたいでも1つのファイル(名前は最初のQSOの日付。logconv・旧版の FLE と同じ)
        let files = output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001\n2300 ja1aaa\nday +\n0010 ja1bbb");
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0001-20261018.adi"]),
            vec!["JA1AAA", "JA1BBB"]
        );
        assert_eq!(
            files
                .keys()
                .filter(|k| k.ends_with(".adi") && !k.starts_with("adif-"))
                .count(),
            1
        );
        // SOTA の CSV は、日ごとにアクティベーションを数えるので、UTC の日付ごとのまま
        let files = output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n2300 ja1aaa\nday +\n0010 ja1bbb");
        assert!(files.contains_key("sota20261018.csv") && files.contains_key("sota20261019.csv"));
    }

    #[test]
    fn qsos_after_leaving_a_park_are_not_in_its_file() {
        let files = output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001\n0900 ja1aaa\nmypota -\n1000 ja1bbb");
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0001-20261018.adi"]),
            vec!["JA1AAA"]
        );
        assert_eq!(
            files
                .keys()
                .filter(|k| k.ends_with(".adi") && !k.starts_with("adif-"))
                .count(),
            1
        );
    }

    #[test]
    fn two_parks_at_the_same_place_both_get_the_qsos() {
        let files = output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001 JA-0002\n0900 ja1aaa",
        );
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0001-20261018.adi"]),
            vec!["JA1AAA"]
        );
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0002-20261018.adi"]),
            vec!["JA1AAA"]
        );
    }

    #[test]
    fn wwff_is_split_by_place_too() {
        let files = output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmywwff JAFF-0001\n0900 ja1aaa\nmywwff JAFF-0002\n1000 ja1bbb");
        assert_eq!(
            calls_in(&files["JA1ABC@JAFF-0001-20261018.adi"]),
            vec!["JA1AAA"]
        );
        assert_eq!(
            calls_in(&files["JA1ABC@JAFF-0002-20261018.adi"]),
            vec!["JA1BBB"]
        );
    }

    #[test]
    fn sota_csv_has_only_qsos_made_on_a_summit_per_day() {
        let files = output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1aaa\nmysota -\n1000 ja1bbb\nmysota JA/TK-002\n1100 ja1ccc");
        let csv = &files["sota20261018.csv"];
        assert!(csv.contains("JA/TK-001") && csv.contains("JA1AAA"));
        assert!(csv.contains("JA/TK-002") && csv.contains("JA1CCC"));
        assert!(!csv.contains("JA1BBB"), "山にいないときのQSOは入らない");
    }

    #[test]
    fn the_whole_log_still_goes_into_the_hamlog_file() {
        let files = output_of(TWO_PARKS);
        let hamlog = files
            .iter()
            .find(|(k, _)| k.starts_with("hamlog-"))
            .unwrap()
            .1;
        for call in ["JA1AAA", "JA1BBB", "JA1CCC", "JA1DDD"] {
            assert!(hamlog.to_uppercase().contains(call), "{call}");
        }
        // ファイル名には、ログに現れた場所がすべて入る
        assert!(files
            .keys()
            .any(|k| k.starts_with("hamlog-20261018@JA-0001-JA-0002")));
    }

    #[test]
    fn every_log_gets_one_adif_with_all_qsos() {
        // 場所ごとの ADIF とは別に、全QSOの汎用 ADIF を 1 つ(LoTW・QRZ・ほかのログソフト向け)。名前は HAMLOG の CSV と同じ形
        let files = output_of(TWO_PARKS);
        let all = &files["adif-20261018@JA-0001-JA-0002.adi"];
        assert_eq!(calls_in(all), vec!["JA1AAA", "JA1BBB", "JA1CCC", "JA1DDD"]);
        // 場所の SIG は書かない(QSO ごとに場所が違うことがある)
        assert!(!all.contains("MY_SIG"), "{all}");
    }

    #[test]
    fn a_log_without_any_reference_still_gets_the_all_qsos_adif() {
        // 自局の山・公園がないログ(チェイスなど)でも、汎用 ADIF と、チェイス用の SOTA の CSV は作る
        let files =
            output_of("mycall JA1ABC\ndate 2026-10-18\n40m cw\n0900 ja1aaa ja/st-012\n0910 ja1bbb");
        let all = &files["adif-20261018.adi"];
        assert_eq!(calls_in(all), vec!["JA1AAA", "JA1BBB"]);
        assert!(all.contains("<SOTA_REF:9>JA/ST-012"), "{all}");
        assert!(files.contains_key("sota20261018.csv"));
        assert_eq!(files.keys().filter(|k| k.ends_with(".adi")).count(), 1);
    }

    #[test]
    fn a_sota_only_log_also_gets_an_adif_per_summit() {
        let files = output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/ST-012\n0900 ja1aaa\n0910 ja1bbb",
        );
        let adif = &files["JA1ABC@JA-ST-012-20261018.adi"];
        assert_eq!(calls_in(adif), vec!["JA1AAA", "JA1BBB"]);
        assert!(adif.contains("<MY_SOTA_REF:9>JA/ST-012"), "{adif}");
        assert!(!adif.contains("MY_SIG"), "{adif}");
        assert!(files.keys().any(|k| k.starts_with("sota")));
    }

    #[test]
    fn digit_first_callsigns_come_out_in_every_file() {
        // 自局も相手も、数字で始まる局(7K1・8J1)
        let files = output_of(
            "mycall 7K1ABC/1\ndate 2026-10-18\n40m cw\nmypota JA-0001\n0900 8j1rl\n0910 7n4xyz",
        );
        let adif = &files["7K1ABC-1@JA-0001-20261018.adi"];
        assert!(adif.contains("<STATION_CALLSIGN:8>7K1ABC/1"), "{adif}");
        assert_eq!(calls_in(adif), vec!["8J1RL", "7N4XYZ"]);
        for (name, body) in &files {
            if name.starts_with("hamlog-") {
                assert!(
                    body.to_uppercase().contains("8J1RL") && body.to_uppercase().contains("7N4XYZ"),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn the_other_stations_grid_goes_to_adif_and_the_hamlog_gl() {
        let fle = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001\n0900 ja1aaa pm85rl\n0910 ja1bbb {PM95uq}\n0920 ja1ccc";
        let files = output_of(fle);
        let adif = &files["JA1ABC@JA-0001-20261018.adi"];
        assert!(
            adif.contains("<GRIDSQUARE:6>PM85rl"),
            "QSOの行に書いたもの: {adif}"
        );
        assert!(
            adif.contains("<GRIDSQUARE:6>PM95uq"),
            "備考に書いたもの: {adif}"
        );
        assert_eq!(
            adif.matches("<GRIDSQUARE:").count(),
            2,
            "書いていないQSOには出さない"
        );
        let gl: Vec<String> = hamlog_lines(&files)
            .iter()
            .map(|l| l.split(',').nth(8).unwrap().trim_matches('"').to_string())
            .collect();
        assert_eq!(gl, vec!["PM85rl", "PM95uq", ""], "HAMLOG の9列目(GL)");
        // QSOの行に書いたグリッドは、名前(11列目)に入らない
        assert!(hamlog_lines(&files)[0].split(',').nth(10).unwrap() == "\"\"");
    }

    /// HAMLOG のファイルの、そのままのバイト列
    fn hamlog_bytes(fle: &str) -> Vec<u8> {
        let result = compile_fle(fle);
        let zip = generate_fle_output(&result, test_now()).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        let name = archive
            .file_names()
            .find(|n| n.starts_with("hamlog-"))
            .unwrap()
            .to_string();
        let mut body = Vec::new();
        archive
            .by_name(&name)
            .unwrap()
            .read_to_end(&mut body)
            .unwrap();
        body
    }

    #[test]
    fn the_hamlog_file_is_shift_jis_with_crlf() {
        let body = hamlog_bytes(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1aaa <曽田さん>{島根市}\n0910 ja1bbb",
        );
        assert!(std::str::from_utf8(&body).is_err(), "UTF-8 ではない");
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("曽田さん");
        assert!(
            body.windows(sjis.len()).any(|w| w == &sjis[..]),
            "曽田さんが Shift_JIS で入る"
        );
        let (text, _, had_errors) = encoding_rs::SHIFT_JIS.decode(&body);
        assert!(!had_errors);
        assert!(
            text.contains("\"曽田さん\"") && text.contains("島根市"),
            "{text}"
        );
        assert_eq!(text.matches("\r\n").count(), 2, "行の区切りは CRLF");
        assert!(!text.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn characters_shift_jis_lacks_are_kept_as_escapes() {
        // 旧実装(Python の backslashreplace)と同じ形
        assert_eq!(
            to_cp932("A☃😀①"),
            [&b"A\\u2603\\U0001f600"[..], &[0x87, 0x40]].concat()
        );
    }

    // ---- 出力前の警告(check_output) ----

    fn codes(fle: &str) -> Vec<(&'static str, usize)> {
        check_log(fle).iter().map(|w| (w.code, w.qsos)).collect()
    }

    const FULL: &str = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JP-0117\nmygrid PM95pp\n0900 ja1aaa\n0910 ja1bbb";

    #[test]
    fn a_complete_log_has_no_warnings() {
        assert!(check_log(FULL).is_empty());
    }

    #[test]
    fn unsure_callsigns_are_accepted_and_warned_before_output() {
        let log = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1ab?\n0910 ja1?bc\n0920 ja1ab?\n0930 ja1ccc";
        let result = crate::compile_fle(log);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.records[0].callsign, "JA1AB?");
        let w = check_output(&result);
        assert_eq!(w.len(), 1);
        assert_eq!(
            (w[0].code, w[0].field, w[0].qsos),
            ("unsure_call", "call", 3)
        );
        assert_eq!(w[0].severity, Severity::Required);
        assert_eq!(w[0].items, vec!["JA1AB?", "JA1?BC"]);
    }

    #[test]
    fn a_log_without_a_date_warns_first() {
        assert_eq!(
            codes("mycall JA1ABC\n40m cw\nmysota JA/TK-001\n0900 ja1aaa\n0910 ja1bbb"),
            vec![("missing_date", 2)]
        );
        assert!(
            codes("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1aaa")
                .is_empty()
        );
    }

    #[test]
    fn a_missing_mycall_is_required() {
        let w = check_log(
            "date 2026-10-18\n40m cw\nmypota JP-0117\nmygrid PM95pp\n0900 ja1aaa\n0910 ja1bbb",
        );
        assert_eq!(w.len(), 1);
        assert_eq!(
            (w[0].code, w[0].field, w[0].severity, w[0].qsos),
            ("missing_mycall", "mycall", Severity::Required, 2)
        );
    }

    #[test]
    fn a_log_without_any_place_warns_that_no_adif_is_made() {
        let w = check_log("mycall JA1ABC\ndate 2026-10-18\n40m cw\n0900 ja1aaa");
        assert_eq!(
            (w[0].code, w[0].field, w[0].qsos),
            ("missing_place", "place", 1)
        );
        // 運用場所は、生成の時点で要る(画面は、必須の警告で生成を止める)
        assert_eq!(w[0].severity, Severity::Required);
    }

    #[test]
    fn a_pota_log_without_a_grid_warns_about_the_grid() {
        let w = check_log("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JP-0117\n0900 ja1aaa");
        assert_eq!(
            (w[0].code, w[0].severity),
            ("missing_grid", Severity::Recommended)
        );
    }

    #[test]
    fn a_sota_only_log_does_not_need_a_grid() {
        // SOTAのCSVには、グリッドの列がない
        assert!(
            check_log("mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1aaa")
                .is_empty()
        );
    }

    #[test]
    fn only_the_qsos_that_go_into_an_adif_count_for_the_grid() {
        // 山(SOTA)で2件、公園(POTA)で1件。グリッドがないのは、公園の1件だけが対象
        let fle = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n0900 ja1aaa\n0910 ja1bbb\nmysota -\nmypota JP-0117\n1000 ja1ccc";
        assert_eq!(codes(fle), vec![("missing_grid", 1)]);
    }

    #[test]
    fn the_second_place_without_a_grid_is_counted() {
        let fle = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JP-0117\nmygrid PM95pp\n0900 ja1aaa\nmypota JP-0118\nmygrid -\n1000 ja1bbb\n1010 ja1ccc";
        assert_eq!(codes(fle), vec![("missing_grid", 2)]);
    }

    #[test]
    fn several_warnings_come_in_a_fixed_order() {
        assert_eq!(
            codes("date 2026-10-18\n40m cw\n0900 ja1aaa"),
            vec![("missing_mycall", 1), ("missing_place", 1)]
        );
        assert_eq!(
            codes("date 2026-10-18\n40m cw\nmypota JP-0117\n0900 ja1aaa"),
            vec![("missing_mycall", 1), ("missing_grid", 1)]
        );
    }

    #[test]
    fn logs_with_errors_or_without_qsos_have_no_warnings() {
        assert!(check_log("").is_empty());
        assert!(check_log("mycall JA1ABC\n").is_empty());
        assert!(check_log("mycall\n40m cw\n0900 ja1aaa").is_empty()); // 指令の誤り
    }

    #[test]
    fn serializes_with_the_code_and_camel_case_severity() {
        let json = serde_json::to_value(check_log("date 2026-10-18\n40m cw\n0900 ja1aaa")).unwrap();
        assert_eq!(json[0]["code"], "missing_mycall");
        assert_eq!(json[0]["severity"], "required");
        assert_eq!(json[0]["qsos"], 1);
    }

    // ---- rig(HAMLOG の Rig=)と $rig ----

    const RIG_LOG: &str = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n\
        qslmsg TNX QSO $rig\n0900 ja1aaa\nrig KX2/IC-705+EFHW\n0910 ja1bbb\nrig -\n0920 ja1ccc";

    fn hamlog_lines(files: &std::collections::BTreeMap<String, String>) -> Vec<String> {
        let (_, body) = files
            .iter()
            .find(|(k, _)| k.starts_with("hamlog-"))
            .unwrap();
        body.lines().map(str::to_string).collect()
    }

    #[test]
    fn the_hamlog_frequency_is_a_number_in_mhz() {
        let lines = hamlog_lines(&output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\n0900 ja1aaa\n7.025 0910 ja1bbb\n\
             3cm 0920 ja1ccc\n70cm fm 0930 ja1ddd",
        ));
        let freqs: Vec<&str> = lines.iter().map(|l| l.split(',').nth(5).unwrap()).collect();
        // バンドだけなら下端の周波数、周波数を書いたらその値(`7MHz` のようなバンドの名前は書かない)
        assert_eq!(freqs, ["\"7\"", "\"7.025\"", "\"10000\"", "\"430\""]);
    }

    /// HAMLOG の CSV の列(どの列も `"` で囲んである。引用符を外す)
    fn hamlog_column(line: &str, n: usize) -> String {
        let inner = line
            .trim_end()
            .trim_start_matches('"')
            .trim_end_matches('"');
        inner.split("\",\"").nth(n).unwrap().replace("\"\"", "\"")
    }

    #[test]
    fn the_hamlog_columns_follow_the_templates() {
        let log = "mycall JA1ABC\ndate 2026-10-18\nmysota JA/KN-006\nrig KX2\nqslmsg TNX\n# JCC 1115 伊勢原市\n40m cw\n0900 ja1aaa {hello} JA/TK-001\n# 山頂は霧\n0910 ja1bbb";
        let result = crate::compile_fle(log);
        // 既定: QTH は備考と相手の参照、Rmks1 は自局の参照、Rmks2 は QSL メッセージと Rig
        let files = zip_files(generate_fle_output(&result, test_now()).unwrap());
        let lines = hamlog_lines(&files);
        let cols = |l: &str| {
            (
                hamlog_column(l, 11),
                hamlog_column(l, 12),
                hamlog_column(l, 13),
            )
        };
        assert_eq!(
            cols(&lines[0]),
            (
                "hello JA/TK-001".into(),
                "JA/KN-006".into(),
                "%TNX%Rig=KX2".into()
            )
        );
        // メモを Rmks2 に、QSO の備考を Rmks1 に
        let options = OutputOptions {
            hamlog: HamlogColumns {
                qth: "{hisref}".into(),
                rmks1: "{rmks}".into(),
                rmks2: "{memo} {myref}".into(),
            },
            ..OutputOptions::default()
        };
        let files = zip_files(generate_fle_output_with(&result, test_now(), &options).unwrap());
        let lines = hamlog_lines(&files);
        assert_eq!(
            cols(&lines[0]),
            (
                "JA/TK-001".into(),
                "hello".into(),
                "JCC 1115 伊勢原市 JA/KN-006".into()
            )
        );
        // メモは、そのQSOの時点で最後の `#` の行
        assert_eq!(
            cols(&lines[1]),
            ("".into(), "".into(), "山頂は霧 JA/KN-006".into())
        );
    }

    #[test]
    fn the_hamlog_remarks1_has_my_references_of_each_qso() {
        let lines = hamlog_lines(&output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota ja/tk-001\nmypota ja-0001 ja-0002\n\
             mywwff jaff-0001\n0900 ja1aaa\nmypota ja-0003\nmysota -\nmywwff -\n0910 ja1bbb\nmypota -\n0920 ja1ccc",
        ));
        let rmks1: Vec<String> = lines.iter().map(|l| hamlog_column(l, 12)).collect();
        // 途中で運用先を変えたら、その QSO のときの運用先(logconv は「Remarks1で指定する」で読む)
        assert_eq!(
            rmks1,
            ["JA/TK-001 JAFF-0001 JA-0001 JA-0002", "JA-0003", ""]
        );
    }

    #[test]
    fn the_hamlog_qth_keeps_the_remarks_as_written() {
        let lines = hamlog_lines(&output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n\
             0900 ja1aaa ja/kn-001 {35.6N, 139.2E 箱根}\n0910 ja1bbb {PM85rl JA-0001,Tokyo}",
        ));
        let qth: Vec<String> = lines.iter().map(|l| hamlog_column(l, 11)).collect();
        // 座標のカンマを残す。グリッドと、ほかの語に混ざった参照は書かない(相手の参照と読まれないように)
        assert_eq!(qth, ["35.6N, 139.2E 箱根 JA/KN-001", "Tokyo"]);
    }

    #[test]
    fn rig_goes_after_the_qsl_message_in_the_hamlog_file() {
        let lines = hamlog_lines(&output_of(RIG_LOG));
        // rig の前の QSO には、Rig= も、メッセージの $rig の値もない(`$rig` は空に置き換わる)
        assert!(lines[0].ends_with(",\"%TNX QSO%\",\"0\""), "{}", lines[0]);
        // rig のある QSO: メッセージの $rig と、`%…%` の外側の Rig=
        assert!(
            lines[1].contains("\"%TNX QSO KX2/IC-705+EFHW%Rig=KX2/IC-705+EFHW\""),
            "{}",
            lines[1]
        );
        // `rig -` で解除すると、以降は、どちらもない
        assert!(!lines[2].contains("Rig="), "{}", lines[2]);
    }

    #[test]
    fn rmks2_is_empty_when_there_is_no_qsl_message_and_no_rig() {
        let record = |log: &str| {
            let r = compile_fle(log);
            assert!(r.errors.is_empty(), "{:?}", r.errors);
            r.records[0].clone()
        };
        let tpl = "%{qslmsg}%{rig}";
        let none = record("mycall JA1ABC\ndate 2026-10-18\n40m cw\n0900 ja1aaa");
        assert_eq!(HamlogColumns::expand(tpl, &none, ""), "");
        // Rig だけ: `%%` を付けない
        let rig = record("mycall JA1ABC\ndate 2026-10-18\n40m cw\nrig KX2\n0900 ja1aaa");
        assert_eq!(HamlogColumns::expand(tpl, &rig, ""), "Rig=KX2");
        // QSL メッセージがあれば、今までどおり
        let msg =
            record("mycall JA1ABC\ndate 2026-10-18\n40m cw\nqslmsg TNX\nrig KX2\n0900 ja1aaa");
        assert_eq!(HamlogColumns::expand(tpl, &msg, ""), "%TNX%Rig=KX2");
    }

    #[test]
    fn rig_is_only_in_the_hamlog_file_and_the_message() {
        let files = output_of(RIG_LOG);
        for (name, body) in &files {
            // ADIF・SOTA の CSV には、rig は出ない(HAMLOG の Rig= と、メッセージの $rig の置き換えだけ)
            if !name.starts_with("hamlog-") {
                assert!(!body.contains("KX2/IC-705+EFHW"), "{name}");
            }
        }
        // AirHam の CSV は、もう作らない
        assert!(!files.keys().any(|k| k.starts_with("airham-")));
    }

    // ---- HAMLOG の日時(設定の hamlog_zone に従う。ログの timezone によらない)----

    /// 同じ2つの交信(UTC の 2026-10-18 15:30 と 08:00)を、時間帯ごとに、その時間帯の時刻で書いたログ
    fn log_in(zone: &str) -> &'static str {
        match zone {
            // 時間帯なし(UTC)
            "utc" => "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n1530 ja1aaa\n0800 ja1bbb",
            // JST で書く。15:30 UTC は、JST では翌日 00:30。08:00 UTC は、同じ日の 17:00
            "jst" => "mycall JA1ABC\ndate 2026-10-19\ntimezone jst\n40m cw\nmysota JA/TK-001\n0030 ja1aaa\ndate 2026-10-18\n1700 ja1bbb",
            // +8 で書く: 23:30 と 16:00
            _ => "mycall JA1ABC\ndate 2026-10-18\ntimezone +8\n40m cw\nmysota JA/TK-001\n2330 ja1aaa\n1600 ja1bbb",
        }
    }

    fn output_in(fle: &str, hamlog_zone: HamlogZone) -> std::collections::BTreeMap<String, String> {
        let result = compile_fle(fle);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let options = OutputOptions {
            hamlog_zone,
            ..OutputOptions::default()
        };
        zip_files(generate_fle_output_with(&result, test_now(), &options).unwrap())
    }

    fn hamlog_times(files: &std::collections::BTreeMap<String, String>) -> Vec<(String, String)> {
        hamlog_lines(files)
            .iter()
            .map(|l| {
                let cols: Vec<&str> = l.split("\",\"").collect();
                (cols[1].to_string(), cols[2].to_string())
            })
            .collect()
    }

    /// 2つの交信の、JST の日時
    fn in_jst() -> [(String, String); 2] {
        [
            ("26/10/19".into(), "00:30J".into()),
            ("26/10/18".into(), "17:00J".into()),
        ]
    }

    /// 2つの交信の、UTC の日時
    fn in_utc() -> [(String, String); 2] {
        [
            ("26/10/18".into(), "15:30U".into()),
            ("26/10/18".into(), "08:00U".into()),
        ]
    }

    #[test]
    fn hamlog_is_jst_by_default() {
        assert_eq!(OutputOptions::default().hamlog_zone, HamlogZone::Jst);
        // 時間帯を書いていない(UTC の)ログでも、HAMLOG には JST で出る
        assert_eq!(hamlog_times(&output_of(log_in("utc"))), in_jst());
    }

    #[test]
    fn hamlog_follows_the_setting_whatever_zone_the_log_is_written_in() {
        for zone in ["utc", "jst", "+8"] {
            assert_eq!(
                hamlog_times(&output_in(log_in(zone), HamlogZone::Jst)),
                in_jst(),
                "{zone}"
            );
            assert_eq!(
                hamlog_times(&output_in(log_in(zone), HamlogZone::Utc)),
                in_utc(),
                "{zone}"
            );
        }
    }

    #[test]
    fn the_hamlog_zone_is_read_from_the_screen_settings() {
        let o: OutputOptions = serde_json::from_str(r#"{"hamlogZone":"utc"}"#).unwrap();
        assert_eq!(o.hamlog_zone, HamlogZone::Utc);
        let o: OutputOptions =
            serde_json::from_str(r#"{"hamlog":{"qth":"","rmks1":"","rmks2":""}}"#).unwrap();
        assert_eq!(o.hamlog_zone, HamlogZone::Jst);
    }

    #[test]
    fn the_other_outputs_stay_utc_whatever_the_log_zone() {
        // JST で書いても、POTA の ADIF は UTC
        let files = output_of(&log_in("jst").replace("mysota JA/TK-001", "mypota JP-0117"));
        let adif = files.iter().find(|(k, _)| k.ends_with(".adi")).unwrap().1;
        assert!(
            adif.contains("<QSO_DATE:8>20261018 <TIME_ON:4>1530"),
            "{adif}"
        );
    }

    #[test]
    fn jst_rolls_the_month_and_the_year_back_into_the_utc_values() {
        // JST 2027-01-01 01:00 = UTC 2026-12-31 16:00
        let jst =
            "mycall JA1ABC\ndate 2027-01-01\ntimezone jst\n40m cw\nmysota JA/TK-001\n0100 ja1aaa";
        assert_eq!(
            hamlog_times(&output_in(jst, HamlogZone::Jst)),
            [("27/01/01".into(), "01:00J".into())]
        );
        assert_eq!(
            hamlog_times(&output_in(jst, HamlogZone::Utc)),
            [("26/12/31".into(), "16:00U".into())]
        );
    }

    #[test]
    fn a_zone_change_in_the_middle_crossing_midnight_goes_to_every_output() {
        // UTC 10/18 23:30 のあと、JST で 08:45(= UTC 10/18 23:45。JST では 10/19)
        let files = output_of(
            "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota JA/TK-001\n2330 ja1aaa\ntimezone jst\n0845 ja1bbb",
        );
        // HAMLOG は、どちらの交信も設定の時間帯(既定は JST)
        assert_eq!(
            hamlog_times(&files),
            [
                ("26/10/19".into(), "08:30J".into()),
                ("26/10/19".into(), "08:45J".into())
            ]
        );
        let csv = files
            .iter()
            .find(|(k, _)| k.starts_with("sota") && !k.contains("s2s"))
            .unwrap()
            .1;
        let dates: Vec<&str> = csv.lines().map(|l| l.split(',').nth(3).unwrap()).collect();
        assert_eq!(dates, ["18/10/26", "18/10/26"], "{csv}");
    }

    // ---- zip に FLE ログを入れる ----

    const LOG: &str = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JP-0117\nmygrid PM95pp\n0900 ja1aaa\n0910 ja1bbb";

    #[test]
    fn the_zip_also_holds_the_fle_log_under_the_given_name() {
        let options = OutputOptions {
            log_name: Some("fle-20261018@JP-0117-1843.txt".to_string()),
            ..OutputOptions::default()
        };
        let files = zip_files(
            generate_fle_output_with_log(&crate::compile_fle(LOG), test_now(), &options, LOG)
                .unwrap(),
        );
        assert_eq!(
            files
                .get("fle-20261018@JP-0117-1843.txt")
                .map(String::as_str),
            Some(LOG)
        );
        // ほかのファイルは、今までどおり
        assert!(
            files.keys().any(|k| k.starts_with("hamlog-")),
            "{:?}",
            files.keys()
        );
    }

    #[test]
    fn without_a_name_the_fle_log_is_named_from_the_log() {
        let files = zip_files(
            generate_fle_output_with_log(
                &crate::compile_fle(LOG),
                test_now(),
                &OutputOptions::default(),
                LOG,
            )
            .unwrap(),
        );
        assert_eq!(
            files.get("fle-20261018@JP-0117.txt").map(String::as_str),
            Some(LOG)
        );
    }

    #[test]
    fn a_log_with_errors_keeps_the_fle_log_next_to_the_errors() {
        let log = "mycall JA1ABC\ndate 2026-10-18\n40m cw\n0900 ja1aaa\n9999 ja1bbb";
        let options = OutputOptions {
            log_name: Some("fle-20261018-1843.txt".to_string()),
            ..OutputOptions::default()
        };
        let files = zip_files(
            generate_fle_output_with_log(&crate::compile_fle(log), test_now(), &options, log)
                .unwrap(),
        );
        assert_eq!(files.len(), 2, "{:?}", files.keys());
        assert!(files.contains_key("fle-error-2026-10-18-09-30.txt"));
        assert_eq!(
            files.get("fle-20261018-1843.txt").map(String::as_str),
            Some(log)
        );
    }

    #[test]
    fn without_the_log_text_the_zip_is_as_before() {
        let files = zip_files(generate_fle_output(&crate::compile_fle(LOG), test_now()).unwrap());
        assert!(
            !files.keys().any(|k| k.ends_with(".txt")),
            "{:?}",
            files.keys()
        );
    }

    // ---- SOTA の ADIF が出る/出ないパターン(テスターの「ZIP に .adi がない」への検査) ----

    /// 場所ごとの ADIF の名前(全QSOの汎用 ADIF `adif-…` は除く)
    fn adi_names(fle: &str) -> Vec<String> {
        output_of(fle)
            .keys()
            .filter(|k| k.ends_with(".adi") && !k.starts_with("adif-"))
            .cloned()
            .collect()
    }

    const SOTA_HEAD: &str = "mycall JA1ABC\ndate 2026-10-18\n";

    #[test]
    fn a_sota_log_always_has_its_adi() {
        // 1つの山・小文字・S2S・日またぎ・ポータブルの自局・`?` のコール、のどれでも山ごとに 1 つ出る
        let cases: [(&str, String, &str); 7] = [
            (
                "one summit",
                format!("{SOTA_HEAD}mysota JA/ST-012\n40m cw\n0900 ja1aaa"),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
            (
                "lowercase",
                format!("{SOTA_HEAD}mysota ja/st-012\n40m cw\n0900 ja1aaa"),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
            (
                "s2s",
                format!("{SOTA_HEAD}mysota JA/ST-012\n40m cw\n0900 ja1aaa ja/tk-001"),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
            (
                "day change",
                format!("{SOTA_HEAD}mysota JA/ST-012\n40m cw\n2350 ja1aaa\nday +\n0010 ja1bbb"),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
            (
                "portable",
                "mycall JA1ABC/1\ndate 2026-10-18\nmysota JA/ST-012\n40m cw\n0900 ja1aaa"
                    .to_string(),
                "JA1ABC-1@JA-ST-012-20261018.adi",
            ),
            (
                "summit before date",
                "mycall JA1ABC\nmysota JA/ST-012\ndate 2026-10-18\n40m cw\n0900 ja1aaa".to_string(),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
            (
                "unsure call",
                format!("{SOTA_HEAD}mysota JA/ST-012\n40m cw\n0900 ja1aa?"),
                "JA1ABC@JA-ST-012-20261018.adi",
            ),
        ];
        for (name, fle, expected) in cases {
            assert_eq!(adi_names(&fle), vec![expected.to_string()], "{name}");
        }
    }

    #[test]
    fn two_summits_make_two_adi_files() {
        let fle = format!(
            "{SOTA_HEAD}mysota JA/ST-012\n40m cw\n0900 ja1aaa\nmysota JA/ST-013\n0910 ja1bbb"
        );
        let mut names = adi_names(&fle);
        names.sort();
        assert_eq!(
            names,
            vec![
                "JA1ABC@JA-ST-012-20261018.adi",
                "JA1ABC@JA-ST-013-20261018.adi"
            ]
        );
    }

    #[test]
    fn qsos_before_the_mysota_line_are_left_out_of_the_adi_and_warned() {
        let fle = format!("{SOTA_HEAD}40m cw\n0900 ja1aaa\nmysota JA/ST-012\n0910 ja1bbb");
        let files = output_of(&fle);
        assert_eq!(
            calls_in(&files["JA1ABC@JA-ST-012-20261018.adi"]),
            vec!["JA1BBB"]
        );
        let w = check_log(&fle);
        assert_eq!(
            (w[0].code, w[0].qsos, w[0].severity),
            ("unplaced_qsos", 1, Severity::Required)
        );
    }

    #[test]
    fn a_log_without_a_place_makes_no_adi_and_warns() {
        // 山を書かなかった・`mysota -` で消した、のいずれでも場所ごとの ADIF は出ない(汎用 ADIF は出る)。生成の前に必須の警告で止まる
        for fle in [
            format!("{SOTA_HEAD}40m cw\n0900 ja1aaa ja/tk-001"),
            format!("{SOTA_HEAD}mysota JA/ST-012\nmysota -\n40m cw\n0900 ja1aaa"),
        ] {
            assert!(adi_names(&fle).is_empty());
            let w = check_log(&fle);
            assert_eq!(
                (w[0].code, w[0].severity),
                ("missing_place", Severity::Required)
            );
        }
    }

    #[test]
    fn a_log_with_errors_makes_no_adi() {
        // 誤りのあるログ(バンド・モードの書き忘れなど)は、誤りの記録と元のログだけ。警告ではなく誤りとして出る
        let r = compile_fle(&format!("{SOTA_HEAD}mysota JA/ST-012\n0900 ja1aaa"));
        assert!(!r.errors.is_empty());
        let files = zip_files(generate_fle_output(&r, test_now()).unwrap());
        assert!(files
            .keys()
            .all(|k| !k.ends_with(".adi") && !k.starts_with("sota")));
    }

    fn combined_output_of(fle: &str) -> std::collections::BTreeMap<String, String> {
        let result = compile_fle(fle);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let options = OutputOptions {
            pota_format: PotaFormat::Combined,
            ..Default::default()
        };
        zip_files(generate_fle_output_with(&result, test_now(), &options).unwrap())
    }

    /// 公園の新形式: 2-fer で相手も 2-fer なら、1ファイルに1交信1記録(従来は、公園ごとの2ファイルに2記録ずつ)
    #[test]
    fn combined_format_writes_one_record_per_contact_in_one_file() {
        let fle = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmypota JA-0001 JA-0002\n\
0900 ja1aaa 59 59 JA-0101 JA-0102\n0910 ja1bbb";
        let files = combined_output_of(fle);
        let adis: Vec<&String> = files
            .keys()
            .filter(|k| k.ends_with(".adi") && !k.starts_with("adif-"))
            .collect();
        assert_eq!(adis, ["JA1ABC@JA-0001_JA-0002-20261018.adi"]);
        let adif = &files["JA1ABC@JA-0001_JA-0002-20261018.adi"];
        assert_eq!(calls_in(adif), vec!["JA1AAA", "JA1BBB"]);
        let records: Vec<&str> = adif.split("<EOR>").collect();
        assert!(records[0].contains("<MY_POTA_REF:15>JA-0001,JA-0002"));
        assert!(records[0].contains("<POTA_REF:15>JA-0101,JA-0102"));
        assert!(records[1].contains("<MY_POTA_REF:15>JA-0001,JA-0002"));
        assert!(!records[1].contains("<POTA_REF"));
        for tag in ["<MY_SIG:", "<MY_SIG_INFO:", "<SIG:", "<SIG_INFO:"] {
            assert!(!adif.contains(tag), "{tag}");
        }

        // 従来の書き方(既定)は、公園ごとのファイルで、相手の公園ごとの記録
        let per_park = output_of(fle);
        assert_eq!(
            calls_in(&per_park["JA1ABC@JA-0001-20261018.adi"]),
            vec!["JA1AAA", "JA1AAA", "JA1BBB"]
        );
        assert!(per_park.contains_key("JA1ABC@JA-0002-20261018.adi"));
    }

    /// 公園を移りながらの運用は、自局の公園の組み合わせごとに1ファイル。山と WWFF は従来どおり
    #[test]
    fn combined_format_splits_by_set_of_parks_and_keeps_summits() {
        let fle = "mycall JA1ABC\ndate 2026-10-18\n40m cw\nmysota ja/tk-001\nmypota JA-0001\n0900 ja1aaa\n\
mysota -\nmypota JA-0002 JA-0003\n1000 ja1bbb\n1010 ja1ccc";
        let files = combined_output_of(fle);
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0001-20261018.adi"]),
            vec!["JA1AAA"]
        );
        assert_eq!(
            calls_in(&files["JA1ABC@JA-0002_JA-0003-20261018.adi"]),
            vec!["JA1BBB", "JA1CCC"]
        );
        assert_eq!(
            files["JA1ABC@JA-TK-001-20261018.adi"],
            output_of(fle)["JA1ABC@JA-TK-001-20261018.adi"]
        );
    }

    /// 画面から来る値: `combined` 以外(未知の値も)は従来の書き方
    #[test]
    fn pota_format_values() {
        let parse = |v: &str| {
            serde_json::from_str::<OutputOptions>(v)
                .unwrap()
                .pota_format
        };
        assert_eq!(parse(r#"{"potaFormat":"combined"}"#), PotaFormat::Combined);
        assert_eq!(parse(r#"{"potaFormat":"per_park"}"#), PotaFormat::PerPark);
        assert_eq!(parse(r#"{"potaFormat":"other"}"#), PotaFormat::PerPark);
        assert_eq!(parse("{}"), PotaFormat::PerPark);
    }
}
