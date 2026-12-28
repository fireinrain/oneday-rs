//! 盘面实时数据：财联社电报 / 东财盘口异动 / 昨日涨停今日表现（对齐 `app/data/market_live.py`）。
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::state::AppState;

fn fl(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn r2(v: Option<&Value>) -> Option<f64> {
    fl(v).map(|x| crate::modules::common::py_round(x, 2))
}

fn round_to(x: f64, digits: i32) -> f64 {
    crate::modules::common::py_round(x, digits)
}

// ---------------------------------------------------------------- SHA-1（财联社签名用）
pub fn sha1_hex(input: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = input.to_vec();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn md5_hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

/// 财联社签名：参数按 key 排序拼接 → SHA1 → MD5。
fn make_sign(params: &[(String, String)]) -> String {
    let mut sorted = params.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let s = sorted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    md5_hex(&sha1_hex(s.as_bytes()))
}

// ---------------------------------------------------------------- 请求
async fn http_json(
    state: &AppState,
    url: &str,
    params: &[(String, String)],
    headers: &[(&str, &str)],
) -> Result<Value, String> {
    let tries = state.config.fetch_retry.max(1);
    let mut last = String::new();
    for attempt in 0..tries {
        let mut req = state
            .http
            .get(url)
            .query(params)
            .timeout(std::time::Duration::from_secs(state.config.fetch_timeout));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = async {
            let resp = req
                .send()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            let resp = resp
                .error_for_status()
                .map_err(|e| crate::error::format_reqwest_error(&e))?;
            resp.json::<Value>()
                .await
                .map_err(|e| crate::error::format_reqwest_error(&e))
        }
        .await;
        match res {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if attempt + 1 < tries {
                    tracing::warn!("retry {url} (attempt {}): {last}", attempt + 1);
                    tokio::time::sleep(std::time::Duration::from_millis(
                        600 * (attempt as u64 + 1),
                    ))
                    .await;
                }
            }
        }
    }
    Err(format!("请求失败: {url}: {last}"))
}

// ---------------------------------------------------------------- 财联社电报
const TELEGRAPH_URL: &str = "https://api3.cls.cn/v1/roll/get_roll_list";
const BASE_PARAMS: [(&str, &str); 10] = [
    ("app", "cailianpress"),
    ("sv", "8.7.4"),
    ("os", "android"),
    ("mb", "Xiaomi-2206123SC"),
    ("ov", "32"),
    ("channel", "8"),
    ("motif", "0"),
    ("net", ""),
    ("province_code", "3205"),
    ("token", ""),
];

fn category_of(c: &str) -> Option<&'static str> {
    match c {
        "all" => Some(""),
        "important" => Some("red"),
        "company" => Some("announcement"),
        _ => None,
    }
}

/// 拉取财联社当日电报（分页，按时间从新到旧）。
pub async fn fetch_telegraph(
    state: &AppState,
    category: &str,
    before: Option<&str>,
    pages: i64,
) -> Result<Value, String> {
    let Some(api_category) = category_of(category) else {
        return Err(format!("不支持的电报分类: {category}"));
    };
    let now = crate::time::now_cn();
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|d| d.and_utc().timestamp() - crate::time::CN_OFFSET_SECS as i64)
        .unwrap_or(0);
    let day_end = day_start + 86399;
    let last_time = before
        .map(str::to_string)
        .unwrap_or_else(|| day_end.to_string());
    let mut items: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut out_of_day = false;

    for _ in 0..pages {
        let mut p: Vec<(String, String)> = Vec::new();
        for (k, v) in BASE_PARAMS {
            if k == "uid" {
                continue;
            }
            p.push((k.to_string(), v.to_string()));
        }
        p.push(("uid".to_string(), String::new()));
        p.push(("refresh_type".to_string(), "1".to_string()));
        p.push(("last_time".to_string(), last_time.clone()));
        p.push(("rn".to_string(), "20".to_string()));
        if !api_category.is_empty() {
            p.push(("category".to_string(), api_category.to_string()));
        }
        let sign = make_sign(&p);
        p.push(("sign".to_string(), sign));

        let data = http_json(
            state,
            TELEGRAPH_URL,
            &p,
            &[("User-Agent", "okhttp/4.9.0"), ("Host", "api3.cls.cn")],
        )
        .await?;
        let roll = data
            .get("data")
            .and_then(|d| d.get("roll_data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if roll.is_empty() {
            break;
        }
        let full_page = roll.len() >= 20;
        for it in &roll {
            let ctime = it
                .get("ctime")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0);
            if ctime < day_start {
                out_of_day = true;
                break;
            }
            if ctime <= day_end {
                let dt = chrono::DateTime::from_timestamp(ctime, 0)
                    .map(|d| d.with_timezone(&crate::time::cn_tz()))
                    .map(|d| d.format("%H:%M:%S").to_string())
                    .unwrap_or_default();
                items.push(json!({
                    "id": it.get("id").map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_default(),
                    "title": it.get("title").map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_default(),
                    "content": it.get("content").map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_default(),
                    "time": dt,
                }));
            }
        }
        let last_item = &roll[roll.len() - 1];
        cursor = Some(
            last_item
                .get("sort_score")
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_default(),
        );
        if out_of_day || !full_page {
            break;
        }
    }
    let has_more = !out_of_day && cursor.is_some();
    Ok(json!({"category": category, "items": items, "cursor": cursor, "has_more": has_more}))
}

// ---------------------------------------------------------------- 东财盘口异动
const CHANGES_URL: &str = "https://push2ex.eastmoney.com/getAllStockChanges";

pub const CHANGE_TYPES: [(&str, &str); 24] = [
    ("8201", "火箭发射"),
    ("8202", "快速反弹"),
    ("8203", "加速下跌"),
    ("8204", "高台跳水"),
    ("8193", "大笔买入"),
    ("8194", "大笔卖出"),
    ("8205", "封涨停板"),
    ("8206", "封跌停板"),
    ("8207", "打开跌停板"),
    ("8208", "打开涨停板"),
    ("64", "有大买盘"),
    ("128", "有大卖盘"),
    ("8209", "竞价上涨"),
    ("8210", "竞价下跌"),
    ("8211", "高开5日线"),
    ("8212", "低开5日线"),
    ("8213", "向上缺口"),
    ("8214", "向下缺口"),
    ("8215", "60日新高"),
    ("8216", "60日新低"),
    ("8217", "60日大幅上涨"),
    ("8218", "60日大幅下跌"),
    ("8205", "封涨停板"),
    ("8206", "封跌停板"),
];

pub fn change_type_name(t: &str) -> Option<&'static str> {
    CHANGE_TYPES.iter().find(|(k, _)| *k == t).map(|(_, v)| *v)
}

/// 东财异动 `i` 字段为「涨幅(小数),现价,涨幅(小数)」复合串，取第一个分量转百分数。
fn changes_pct(raw: Option<&Value>) -> Option<f64> {
    let v = raw?;
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let head = s.split(',').next()?;
    head.parse::<f64>().ok().map(|x| round_to(x * 100.0, 2))
}

pub async fn fetch_changes(
    state: &AppState,
    change_type: &str,
    filter_st: bool,
    limit: i64,
) -> Result<Value, String> {
    let Some(type_name) = change_type_name(change_type) else {
        return Err(format!("不支持的异动类型: {change_type}"));
    };
    let params = vec![
        ("type".to_string(), change_type.to_string()),
        (
            "ut".to_string(),
            "7eea3edcaed734bea9cbfc24409ed989".to_string(),
        ),
        ("pageindex".to_string(), "0".to_string()),
        ("pagesize".to_string(), "10000".to_string()),
        ("dpt".to_string(), "wzchanges".to_string()),
    ];
    let data = http_json(
        state,
        CHANGES_URL,
        &params,
        &[
            (
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
            ),
            ("Referer", "https://quote.eastmoney.com/"),
        ],
    )
    .await?;
    if data.get("rc").and_then(Value::as_i64) != Some(0) {
        return Err(format!(
            "东财异动接口异常 rc={}",
            data.get("rc").unwrap_or(&Value::Null)
        ));
    }
    let body = data.get("data").cloned().unwrap_or(Value::Null);
    let mut items: Vec<Map<String, Value>> = Vec::new();
    for it in body
        .get("allstock")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let code = it
            .get("c")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_default();
        let name = it
            .get("n")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_default();
        if crate::codes::is_bj_code(&code) {
            continue;
        }
        if filter_st && (name.starts_with("ST") || name.starts_with("*ST")) {
            continue;
        }
        let mut tm = it
            .get("tm")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_default();
        if tm.len() == 5 {
            tm = format!("0{tm}");
        }
        items.push(Map::from_iter([
            ("code".to_string(), Value::from(code)),
            ("name".to_string(), Value::from(name)),
            ("time".to_string(), Value::from(tm)),
            (
                "pct".to_string(),
                changes_pct(it.get("i"))
                    .map(Value::from)
                    .unwrap_or(Value::Null),
            ),
        ]));
    }
    items.sort_by(|a, b| {
        b.get("time")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(a.get("time").and_then(Value::as_str).unwrap_or(""))
    });
    let total = items.len();
    // times = 同一只股票、同一异动类型、当日第几次出现（截断前计算）
    let mut per_code: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for it in &items {
        let code = it
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        *per_code.entry(code).or_insert(0) += 1;
    }
    let mut seen: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for it in items.iter_mut() {
        let code = it
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let e = seen.entry(code.clone()).or_insert(0);
        *e += 1;
        let times = per_code.get(&code).copied().unwrap_or(0) - *e + 1;
        it.insert("times".into(), Value::from(times));
    }
    let cap = limit.max(0) as usize;
    Ok(json!({
        "type": change_type,
        "type_name": type_name,
        "items": items.into_iter().take(cap).map(Value::Object).collect::<Vec<_>>(),
        "total": total,
    }))
}

// ---------------------------------------------------------------- 昨日涨停今日表现
const YESTERDAY_URL: &str = "https://push2ex.eastmoney.com/getYesterdayZTPool";

/// 东财价格按 /1000 还原。
fn fl_hundred(v: Option<&Value>) -> Option<f64> {
    fl(v).map(|x| round_to(x / 1000.0, 2))
}

pub async fn fetch_yesterday_zt(state: &AppState, date: Option<&str>) -> Result<Value, String> {
    let mut target = date
        .map(str::to_string)
        .unwrap_or_else(|| crate::time::now_cn().format("%Y%m%d").to_string());
    for _ in 0..7 {
        let params = vec![
            (
                "ut".to_string(),
                "7eea3edcaed734bea9cbfc24409ed989".to_string(),
            ),
            ("dpt".to_string(), "wz.ztzt".to_string()),
            ("Pageindex".to_string(), "0".to_string()),
            ("pagesize".to_string(), "3000".to_string()),
            ("sort".to_string(), "zs:desc".to_string()),
            ("date".to_string(), target.clone()),
        ];
        let data = http_json(
            state,
            YESTERDAY_URL,
            &params,
            &[
                (
                    "User-Agent",
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
                ),
                ("Referer", "https://quote.eastmoney.com/"),
            ],
        )
        .await?;
        if data.get("rc").and_then(Value::as_i64) != Some(0) {
            return Err(format!(
                "东财昨涨停接口异常 rc={}",
                data.get("rc").unwrap_or(&Value::Null)
            ));
        }
        let body = data.get("data").cloned().unwrap_or(Value::Null);
        let pool = body
            .get("pool")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !pool.is_empty() {
            let mut items: Vec<RowMap> = Vec::new();
            for it in &pool {
                let arr = it.get("zttj").cloned().unwrap_or(Value::Null);
                let code_s = it
                    .get("c")
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default();
                if crate::codes::is_bj_code(&code_s) {
                    continue;
                }
                items.push(Map::from_iter([
                    ("code".to_string(), code_s.into()),
                    (
                        "name".to_string(),
                        it.get("n")
                            .map(|v| {
                                v.as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| v.to_string())
                            })
                            .unwrap_or_default()
                            .into(),
                    ),
                    (
                        "price".to_string(),
                        fl_hundred(it.get("p"))
                            .map(Value::from)
                            .unwrap_or(Value::Null),
                    ),
                    (
                        "zt_price".to_string(),
                        fl_hundred(it.get("ztp"))
                            .map(Value::from)
                            .unwrap_or(Value::Null),
                    ),
                    (
                        "change_pct".to_string(),
                        r2(it.get("zdp")).map(Value::from).unwrap_or(Value::Null),
                    ),
                    (
                        "amount".to_string(),
                        r2(it.get("amount")).map(Value::from).unwrap_or(Value::Null),
                    ),
                    (
                        "turnover_rate".to_string(),
                        r2(it.get("hs")).map(Value::from).unwrap_or(Value::Null),
                    ),
                    (
                        "amplitude".to_string(),
                        r2(it.get("zf")).map(Value::from).unwrap_or(Value::Null),
                    ),
                    ("open_ratio".to_string(), Value::Null),
                    (
                        "yesterday_cont".to_string(),
                        r2(it.get("ylbc")).map(Value::from).unwrap_or(Value::Null),
                    ),
                    (
                        "sector".to_string(),
                        it.get("hybk")
                            .map(|v| {
                                v.as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| v.to_string())
                            })
                            .unwrap_or_default()
                            .into(),
                    ),
                    (
                        "zt_days".to_string(),
                        arr.get("days").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "zt_count".to_string(),
                        arr.get("ct").cloned().unwrap_or(Value::Null),
                    ),
                ]));
            }
            enrich_open_ratio(state, &mut items).await;
            return Ok(json!({"date": target, "items": items}));
        }
        match chrono::NaiveDate::parse_from_str(&target, "%Y%m%d") {
            Ok(d) => target = (d - chrono::Duration::days(1)).format("%Y%m%d").to_string(),
            Err(_) => break,
        }
    }
    Ok(json!({"date": null, "items": []}))
}

/// 用腾讯实时行情（今开/昨收）计算高开比。
async fn enrich_open_ratio(state: &AppState, items: &mut [RowMap]) {
    let codes: Vec<String> = crate::codes::drop_bj_codes(
        items
            .iter()
            .filter_map(|it| it.get("code").and_then(Value::as_str).map(str::to_string)),
    );
    if codes.is_empty() {
        return;
    }
    let quotes = crate::modules::watch::quotes::fetch_quotes(&state.http, &codes).await;
    for it in items.iter_mut() {
        let code = it.get("code").and_then(Value::as_str).unwrap_or("");
        let Some(q) = quotes.get(code) else { continue };
        let open_p = q.get("open").and_then(Value::as_f64);
        let yc = q.get("yc").and_then(Value::as_f64);
        if let (Some(o), Some(y)) = (open_p, yc) {
            if o != 0.0 && y != 0.0 {
                it.insert(
                    "open_ratio".into(),
                    json!(round_to((o / y - 1.0) * 100.0, 2)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_known_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"The quick brown fox jumps over the lazy dog"),
            "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12"
        );
    }

    #[test]
    fn sign_is_md5_of_sha1_of_sorted_params() {
        let params = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        let joined = "a=1&b=2";
        let expect = md5_hex(&sha1_hex(joined.as_bytes()));
        assert_eq!(make_sign(&params), expect);
    }

    #[test]
    fn change_type_names() {
        assert_eq!(change_type_name("8201"), Some("火箭发射"));
        assert_eq!(change_type_name("nope"), None);
    }

    #[test]
    fn composite_pct_takes_first_component() {
        assert_eq!(changes_pct(Some(&json!("0.0512,12.3,0.0512"))), Some(5.12));
        assert_eq!(changes_pct(Some(&json!("bad"))), None);
        assert_eq!(changes_pct(None), None);
    }

    #[test]
    fn price_scaling() {
        assert_eq!(fl_hundred(Some(&json!(12345.0))), Some(12.35));
        assert_eq!(fl_hundred(Some(&json!("-"))), None);
    }
}
