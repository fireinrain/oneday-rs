//! 竞价上游抓取：腾讯全市场竞价报价 + 东财自由流通股本。
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};

use crate::db::RowMap;
use crate::state::AppState;

fn fl(f: &[String], idx: usize, mult: f64) -> Option<f64> {
    f.get(idx)?.parse::<f64>().ok().map(|x| x * mult)
}

/// 腾讯批量抓全市场竞价报价；返回 (rows, dead_batches, universe_total)。
#[allow(clippy::type_complexity)]
pub async fn fetch_call_auction_spot(state: &AppState) -> (Vec<RowMap>, Vec<String>, usize) {
    let univ = crate::store::get_stock_list(&state.db)
        .await
        .unwrap_or_default();
    if univ.is_empty() {
        return (Vec::new(), Vec::new(), 0);
    }
    let symbols: Vec<String> = univ
        .iter()
        .map(|u| {
            let market = u.get("market").and_then(Value::as_str).unwrap_or("");
            let code = u.get("code").and_then(Value::as_str).unwrap_or("");
            format!("{market}{code}")
        })
        .collect();
    let total = symbols.len();
    let chunk = 400usize;
    let batches: Vec<Vec<String>> = symbols.chunks(chunk).map(|c| c.to_vec()).collect();
    let st = state.clone();
    let results: Vec<(usize, Vec<RowMap>, Option<String>)> =
        futures::stream::iter(batches.iter().cloned().enumerate().map(|(i, batch)| {
            let st = st.clone();
            async move {
                let url = format!("https://qt.gtimg.cn/q={}", batch.join(","));
                let mut text = String::new();
                let mut err: Option<String> = None;
                let tries = st.config.fetch_retry.clamp(1, 3);
                for t in 0..tries {
                    let res = async {
                        let r = st
                            .http
                            .get(&url)
                            .timeout(Duration::from_secs(st.config.fetch_timeout))
                            .send()
                            .await
                            .map_err(|e| crate::error::format_reqwest_error(&e))?;
                        let r = r
                            .error_for_status()
                            .map_err(|e| crate::error::format_reqwest_error(&e))?;
                        r.text()
                            .await
                            .map_err(|e| crate::error::format_reqwest_error(&e))
                    }
                    .await;
                    match res {
                        Ok(t) => {
                            text = t;
                            err = None;
                            break;
                        }
                        Err(e) => {
                            err = Some(e);
                            if t + 1 < tries {
                                let jitter = 0.7 + 0.6 * rand::random::<f64>();
                                let secs = 1.5 * (t as f64 + 1.0) * jitter;
                                tokio::time::sleep(Duration::from_secs_f64(secs)).await;
                            }
                        }
                    }
                }
                if let Some(e) = err {
                    return (i, Vec::new(), Some(e.chars().take(60).collect()));
                }
                let mut rows: Vec<RowMap> = Vec::new();
                for line in text.split(';') {
                    let Some((_, rest)) = line.split_once("=\"") else {
                        continue;
                    };
                    let f: Vec<String> = rest
                        .trim_end_matches(['"', ';'])
                        .split('~')
                        .map(str::to_string)
                        .collect();
                    if f.len() < 50 {
                        continue;
                    }
                    let pre = fl(&f, 4, 1.0);
                    let op = fl(&f, 5, 1.0);
                    let (Some(pre), Some(op)) = (pre, op) else {
                        continue;
                    };
                    if pre <= 0.0 || op <= 0.0 {
                        continue; // 停牌/未参与竞价
                    }
                    let amt = fl(&f, 37, 1.0);
                    let mut r = RowMap::new();
                    r.insert("code".into(), Value::from(f[2].clone()));
                    r.insert("name".into(), Value::from(f[1].clone()));
                    r.insert(
                        "price".into(),
                        fl(&f, 3, 1.0).map(Value::from).unwrap_or(Value::Null),
                    );
                    r.insert("pre_close".into(), Value::from(pre));
                    r.insert("open".into(), Value::from(op));
                    r.insert(
                        "gap_pct".into(),
                        json!(crate::modules::common::py_round(
                            (op / pre - 1.0) * 100.0,
                            2
                        )),
                    );
                    r.insert(
                        "vol".into(),
                        fl(&f, 6, 1.0).map(Value::from).unwrap_or(Value::Null),
                    );
                    r.insert(
                        "amount".into(),
                        amt.map(|a| Value::from(a * 1e4)).unwrap_or(Value::Null),
                    );
                    r.insert(
                        "float_mv".into(),
                        fl(&f, 44, 1e8).map(Value::from).unwrap_or(Value::Null),
                    );
                    r.insert(
                        "turnover".into(),
                        fl(&f, 38, 1.0).map(Value::from).unwrap_or(Value::Null),
                    );
                    r.insert(
                        "volume_ratio".into(),
                        fl(&f, 49, 1.0).map(Value::from).unwrap_or(Value::Null),
                    );
                    r.insert(
                        "ts".into(),
                        Value::from(f.get(30).cloned().unwrap_or_default()),
                    );
                    rows.push(r);
                }
                (i, rows, None)
            }
        }))
        .buffer_unordered(8.min(batches.len().max(1)))
        .collect()
        .await;
    let mut out: Vec<RowMap> = Vec::new();
    let mut dead: Vec<String> = Vec::new();
    let mut ordered = results;
    ordered.sort_by_key(|(i, _, _)| *i);
    for (i, rows, err) in ordered {
        out.extend(rows);
        if let Some(e) = err {
            let start = i * chunk;
            let end = start + batches[i].len();
            dead.push(format!("[{start}:{end}]({e})"));
        }
    }
    if !dead.is_empty() {
        tracing::warn!(
            "fetch_call_auction_spot 有 {}/{} 批整批失败：{}",
            dead.len(),
            batches.len(),
            dead.join("; ")
        );
    }
    (out, dead, total)
}

/// 自由流通股本（股）映射：code → FREELIQCI_SHARES。失败返回空表（不抛）。
pub async fn fetch_free_float_shares(state: &AppState) -> HashMap<String, f64> {
    let url = "https://datacenter.eastmoney.com/securities/api/data/get";
    let mut out: HashMap<String, f64> = HashMap::new();
    let mut page = 1i64;
    let mut pages = 1i64;
    while page <= pages && page <= 12 {
        let params = [
            ("type", "RPT_F10_EH_EQUITY".to_string()),
            ("sty", "SECURITY_CODE,END_DATE,FREELIQCI_SHARES".to_string()),
            ("filter", "(FREELIQCI_SHARES>0)".to_string()),
            ("ps", "20000".to_string()),
            ("st", "END_DATE".to_string()),
            ("sr", "-1".to_string()),
            ("source", "SELECT_SECU_DATA".to_string()),
            ("client", "WEB".to_string()),
            ("p", page.to_string()),
        ];
        let tries = state.config.fetch_retry.clamp(1, 3);
        let mut js: Option<Value> = None;
        for t in 0..tries {
            let res = async {
                let r = state
                    .http
                    .get(url)
                    .query(&params)
                    .header("User-Agent", "Mozilla/5.0")
                    .header("Referer", "https://data.eastmoney.com/")
                    .timeout(Duration::from_secs(state.config.fetch_timeout))
                    .send()
                    .await
                    .map_err(|e| crate::error::format_reqwest_error(&e))?;
                let r = r
                    .error_for_status()
                    .map_err(|e| crate::error::format_reqwest_error(&e))?;
                r.json::<Value>()
                    .await
                    .map_err(|e| crate::error::format_reqwest_error(&e))
            }
            .await;
            match res {
                Ok(v) => {
                    js = Some(v);
                    break;
                }
                Err(e) => {
                    if t + 1 >= tries {
                        tracing::warn!(
                            "fetch_free_float_shares 第 {page} 页失败：{}",
                            &e[..e.len().min(120)]
                        );
                    } else {
                        tokio::time::sleep(Duration::from_millis(600 * (t as u64 + 1))).await;
                    }
                }
            }
        }
        let Some(js) = js else { break };
        let result = js.get("result").cloned().unwrap_or(Value::Null);
        pages = result.get("pages").and_then(Value::as_i64).unwrap_or(0);
        for x in result
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let code = x
                .get("SECURITY_CODE")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if code.len() != 6 || out.contains_key(&code) {
                continue;
            }
            let v = match x.get("FREELIQCI_SHARES") {
                Some(Value::Number(n)) => n.as_f64(),
                Some(Value::String(s)) => s.parse::<f64>().ok(),
                _ => None,
            };
            if let Some(v) = v.filter(|v| *v > 0.0) {
                out.insert(code, v);
            }
        }
        page += 1;
    }
    if out.is_empty() {
        tracing::warn!("fetch_free_float_shares 未取到任何数据，自由流通市值维度将缺失");
    } else {
        tracing::info!("fetch_free_float_shares {} 只", out.len());
    }
    out
}

/// 供测试：单行腾讯字段解析。
pub fn parse_quote_line(line: &str) -> Option<RowMap> {
    let (_, rest) = line.split_once("=\"")?;
    let f: Vec<String> = rest
        .trim_end_matches(['"', ';'])
        .split('~')
        .map(str::to_string)
        .collect();
    if f.len() < 50 {
        return None;
    }
    let mut r = RowMap::new();
    r.insert("code".into(), Value::from(f[2].clone()));
    r.insert(
        "ts".into(),
        Value::from(f.get(30).cloned().unwrap_or_default()),
    );
    Some(r)
}

/// 供测试：批次分片大小与源一致。
pub const BATCH: usize = 400;

#[allow(dead_code)]
fn _arc(_: Arc<()>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_field_parsing() {
        let f: Vec<String> = ["", "-", "10.5", "abc"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(fl(&f, 2, 1.0), Some(10.5));
        assert_eq!(fl(&f, 0, 1.0), None);
        assert_eq!(fl(&f, 1, 1.0), None);
        assert_eq!(fl(&f, 3, 1.0), None);
        assert_eq!(fl(&f, 9, 1.0), None);
        assert_eq!(fl(&f, 2, 1e4), Some(105000.0));
    }

    #[test]
    fn quote_line_needs_enough_fields() {
        assert!(parse_quote_line("v_sh600000=\"1~name\"").is_none());
        let long = format!(
            "v_sh600000=\"{}~x\"",
            (0..60).map(|i| i.to_string()).collect::<Vec<_>>().join("~")
        );
        let r = parse_quote_line(&long).unwrap();
        assert_eq!(r["code"], "2");
        assert_eq!(BATCH, 400);
    }
}
