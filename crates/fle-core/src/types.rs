//! FLEパーサー共通型定義

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};

/// モードテーブル: モード名 -> RST種別
pub static MODE_TABLE: Lazy<HashMap<&'static str, RstType>> = Lazy::new(|| {
    let mut m = HashMap::new();
    m.insert("cw", RstType::Rst);
    m.insert("ssb", RstType::Rs);
    m.insert("fm", RstType::Rs);
    m.insert("am", RstType::Rs);
    m.insert("rtty", RstType::Rst);
    m.insert("rty", RstType::Rst);
    m.insert("psk", RstType::Rst);
    m.insert("psk31", RstType::Rst);
    m.insert("jt9", RstType::Snr);
    m.insert("jt65", RstType::Snr);
    m.insert("ft8", RstType::Snr);
    m.insert("ft4", RstType::Snr);
    m.insert("js8", RstType::Snr);
    m.insert("dv", RstType::Rs);
    m.insert("fusion", RstType::Rs);
    m.insert("dstar", RstType::Rs);
    m.insert("d-star", RstType::Rs);
    m.insert("dmr", RstType::Rs);
    m.insert("c4fm", RstType::Rs);
    m.insert("freedv", RstType::Rs);
    m.insert("m17", RstType::Rs);
    m
});

/// RST種別
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RstType {
    /// RST (CW, RTTY等): 3桁
    Rst,
    /// RS (SSB, FM等): 2桁
    Rs,
    /// S/N比 (FT8等): +/-値
    Snr,
}

/// FLEコンパイル環境
#[derive(Debug, Clone)]
pub struct FleEnvironment {
    // グローバル設定
    pub mycall: String,
    pub operator: String,
    pub qslmsg: String,
    pub qslmsg2: String,
    /// いま有効なメモ(最後の `#` の行の本文)。HAMLOG の Rmks などに使える
    pub memo: String,
    pub mywwff: String,
    pub mysota: String,
    pub mypota: Vec<String>,
    /// 自局のグリッドロケータ(例: PM95uq)。指定がなければ空
    pub mygrid: String,
    pub nickname: String,
    /// HAMLOG の `Rig=` の右辺(`rig` 指令)。指定がなければ空
    pub rig: String,
    pub timezone: Option<i32>,

    // 基準日付
    pub year: u16,
    pub month: u8,
    pub day: u8,
    /// `date` が指定されたか(されていなければ、上の基準日付は仮の値)
    pub date_set: bool,
    /// いまの日付(`date` / `day`)のあとに、時刻を書いたか
    pub time_set: bool,

    // 現在のQSO状態
    pub current: CurrentQsoState,

    // エラーログ
    pub errors: Vec<FleError>,

    // コンテスト設定
    pub contest_num: Option<u32>,
    pub contest_lit: Option<String>,
}

/// 現在のQSO状態
#[derive(Debug, Clone, Default)]
pub struct CurrentQsoState {
    // 日時
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,

    // バンド/周波数/モード
    pub band: String,
    pub freq: String,
    pub mode: String,

    // 相手局情報
    pub call: String,
    pub his_wwff: String,
    pub his_sota: String,
    pub his_pota: Vec<String>,
    /// 相手局のグリッドロケータ(QSOの行に書いたもの)
    pub his_grid: String,

    // RST
    pub rst_sent: RstValue,
    pub rst_rcvd: RstValue,

    // コンテスト
    pub his_num: String,
    pub my_num: String,

    // コメント
    pub qso_msg: String,
    pub qso_rmks: String,
    pub qsl_msg: String,
}

/// RST値
#[derive(Debug, Clone)]
pub enum RstValue {
    /// RST形式 (R, S, T)
    Rst { r: u8, s: u8, t: u8 },
    /// RS形式 (R, S)
    Rs { r: u8, s: u8 },
    /// S/N比
    Snr(String),
}

impl fmt::Display for RstValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RstValue::Rst { r, s, t } => write!(f, "{}{}{}", r, s, t),
            RstValue::Rs { r, s } => write!(f, "{}{}", r, s),
            RstValue::Snr(v) => write!(f, "{}", v),
        }
    }
}

impl Default for RstValue {
    fn default() -> Self {
        RstValue::Rst { r: 5, s: 9, t: 9 }
    }
}

impl RstValue {
    /// デフォルトのRS値
    pub fn default_rs() -> Self {
        RstValue::Rs { r: 5, s: 9 }
    }

    /// デフォルトのSNR値
    pub fn default_snr() -> Self {
        RstValue::Snr("-10".to_string())
    }

    /// 数値からRSTをパース
    ///
    /// 省略形は、モードのレポートの形(`kind`)に合わせて補う。
    /// - RST のモード(CW 等): 1桁 `7` → `579`、2桁 `44` → `449`(CW に2桁のレポートはない)
    /// - RS のモード(SSB 等): 1桁 `7` → `57`、2桁はそのまま
    /// - 3桁は、どのモードでもそのまま
    pub fn parse_rst(value: u32, digits: usize, kind: RstType) -> Self {
        let rst = kind != RstType::Rs;
        match digits {
            1 if rst => RstValue::Rst {
                r: 5,
                s: (value % 10) as u8,
                t: 9,
            },
            1 => RstValue::Rs {
                r: 5,
                s: (value % 10) as u8,
            },
            2 if rst => RstValue::Rst {
                r: ((value / 10) % 10) as u8,
                s: (value % 10) as u8,
                t: 9,
            },
            2 => RstValue::Rs {
                r: ((value / 10) % 10) as u8,
                s: (value % 10) as u8,
            },
            3 => RstValue::Rst {
                r: ((value / 100) % 10) as u8,
                s: ((value / 10) % 10) as u8,
                t: (value % 10) as u8,
            },
            _ => RstValue::default(),
        }
    }
}

/// FLEエラー。メッセージ(英語)に加えて、コード・引数・位置を持つ(文面は、画面が言語設定で作る)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleError {
    /// 行番号(0始まり)
    pub line: usize,
    /// 行内の位置(UTF-16の文字位置)
    pub column: usize,
    pub message: String,
    /// 誤りの種類(`missing_operand` `invalid_operand` `missing_callsign` など)
    #[serde(default)]
    pub code: String,
    /// 文面に入れる値(指令の名前、語など)
    #[serde(default)]
    pub args: Vec<String>,
    /// 誤りの範囲(テキスト全体での、UTF-16の文字位置)
    #[serde(default)]
    pub from: usize,
    #[serde(default)]
    pub to: usize,
}

impl FleError {
    pub fn new(line: usize, column: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            column,
            message: message.into(),
            code: String::new(),
            args: Vec::new(),
            from: 0,
            to: 0,
        }
    }
}

impl Default for FleEnvironment {
    fn default() -> Self {
        Self {
            mycall: String::new(),
            operator: String::new(),
            qslmsg: String::new(),
            qslmsg2: String::new(),
            memo: String::new(),
            mywwff: String::new(),
            mysota: String::new(),
            mypota: Vec::new(),
            mygrid: String::new(),
            nickname: String::new(),
            rig: String::new(),
            timezone: None,
            year: 2000,
            month: 1,
            day: 1,
            date_set: false,
            time_set: false,
            current: CurrentQsoState::default(),
            errors: Vec::new(),
            contest_num: None,
            contest_lit: None,
        }
    }
}

impl FleEnvironment {
    /// 日時をUTCに変換
    pub fn to_utc(&self) -> NaiveDateTime {
        let naive = NaiveDate::from_ymd_opt(
            self.current.year as i32,
            self.current.month as u32,
            self.current.day as u32,
        )
        .unwrap_or_default()
        .and_hms_opt(self.current.hour as u32, self.current.min as u32, 0)
        .unwrap_or_default();

        if let Some(tz_offset) = self.timezone {
            let offset = FixedOffset::east_opt(tz_offset * 3600)
                .unwrap_or(FixedOffset::east_opt(0).unwrap());
            let local: DateTime<FixedOffset> = offset.from_local_datetime(&naive).unwrap();
            local.with_timezone(&Utc).naive_utc()
        } else {
            naive
        }
    }

    /// 現在のQSOをリセット (次のQSOの準備)
    pub fn reset_current_qso(&mut self) {
        self.current.call.clear();
        self.current.his_wwff.clear();
        self.current.his_sota.clear();
        self.current.his_pota.clear();
        self.current.his_grid.clear();
        self.current.qso_msg.clear();
        self.current.qso_rmks.clear();
        self.current.qsl_msg.clear();
        self.current.his_num.clear();
        self.current.my_num.clear();
        self.current.rst_sent = RstValue::default();
        self.current.rst_rcvd = RstValue::default();
    }

    /// エラーを追加
    pub fn add_error(&mut self, line: usize, column: usize, message: impl Into<String>) {
        self.errors.push(FleError::new(line, column, message));
    }
}

/// コンパイル済みQSOレコード
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleQsoRecord {
    /// 元のFLEテキストでの行番号(0始まり)
    pub line: usize,
    /// このQSOの時刻に使われたタイムゾーン(UTCからの時間差。指定がなければ 0)
    pub tz: i32,
    pub mycall: String,
    pub operator: String,
    /// `date` が指定されないまま作られたQSO(日付は仮の値)。出力には載せない。
    #[serde(skip)]
    pub date_unset: bool,
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,
    pub callsign: String,
    pub band: String,
    pub freq: String,
    pub mode: String,
    /// このQSOのときの `rig`(HAMLOG の `Rig=` の右辺)。指定がなければ空
    pub rig: String,
    pub rst_sent: String,
    pub rst_rcvd: String,
    pub his_num: String,
    pub my_num: String,
    pub mysota: String,
    pub hissota: String,
    pub mywwff: String,
    pub hiswwff: String,
    pub mypota: Vec<String>,
    /// 自局のグリッドロケータ(そのQSOの時点のもの)
    pub my_grid: String,
    pub hispota: Vec<String>,
    /// 相手局のグリッドロケータ(QSOの行に書いたもの)。なければ空
    pub his_grid: String,
    pub qsomsg: String,
    pub qsormks: String,
    pub qslmsg: String,
    /// そのQSOの時点で有効なメモ(最後の `#` の行の本文)。なければ空。出力(HAMLOG の欄)にだけ使う
    #[serde(skip)]
    pub memo: String,
}

/// FLEコンパイル結果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleCompileResult {
    pub status: String,
    pub log_type: String,
    pub mycall: String,
    pub operator: String,
    pub mysota: String,
    pub mywwff: String,
    pub mypota: Vec<String>,
    pub mygrid: String,
    pub qslmsg: String,
    pub records: Vec<FleQsoRecord>,
    pub errors: Vec<FleError>,
    pub has_sota: bool,
    pub has_wwff: bool,
    pub has_pota: bool,
    pub has_contest: bool,
}

impl Default for FleCompileResult {
    fn default() -> Self {
        Self {
            status: "OK".to_string(),
            log_type: "NONE".to_string(),
            mycall: String::new(),
            operator: String::new(),
            mysota: String::new(),
            mywwff: String::new(),
            mypota: Vec::new(),
            mygrid: String::new(),
            qslmsg: String::new(),
            records: Vec::new(),
            errors: Vec::new(),
            has_sota: false,
            has_wwff: false,
            has_pota: false,
            has_contest: false,
        }
    }
}
