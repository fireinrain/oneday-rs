//! 每日报告：优先读取本地 `stock-report/`，本地不存在时回落到 GitHub API。
//!
//! 目录约定：`YYYY/MM/DD/<标题>_<策略>_<日期>_<时分>.md`，路径里的年月日即复盘日期。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::{self, DbVal};
use crate::error::{AppError, AppResult};
use crate::extract::ApiQuery;
use crate::response::success;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/reports/days", get(report_days))
        .route("/api/reports/days/{date}", get(report_day))
        .route("/api/reports/content", get(report_content))
        .route("/api/reports/search", get(report_search))
}

const GITHUB_CACHE_TTL: Duration = Duration::from_secs(300);
const REPORT_DEADLINE_HM: u32 = 1530;
const MISSING_LOOKBACK: usize = 7;
const WEEKDAY_CN: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];

const KINDS: [(&str, &str, &str, i64); 3] = [
    ("stock-skill", "涨停情绪", "stock-skill", 10),
    ("stock-closing-5pct-analysis", "5% 强标", "closing-5pct", 20),
    ("long-kong-long", "龙头战法", "long-kong-long", 30),
];
const OTHER: (&str, &str, i64) = ("other", "其他复盘", 90);

const TITLE_RULES: [(&str, &str); 5] = [
    ("5pct", "closing-5pct"),
    ("5%", "closing-5pct"),
    ("龙头", "long-kong-long"),
    ("涨停", "stock-skill"),
    ("尾盘", "stock-skill"),
];

#[derive(Debug, Clone)]
struct ReportRow {
    name: String,
    date: String,
    title: String,
    kind: String,
    kind_label: String,
    order: i64,
    generated_at: String,
    size: u64,
    mtime: String,
    path: Option<PathBuf>,
    path_github: Option<String>,
}

impl ReportRow {
    fn public(&self) -> Value {
        json!({
            "name": self.name,
            "date": self.date,
            "title": self.title,
            "kind": self.kind,
            "kind_label": self.kind_label,
            "order": self.order,
            "generated_at": self.generated_at,
            "size": self.size,
            "mtime": self.mtime,
        })
    }
}

fn kind_order(kind: &str) -> i64 {
    KINDS
        .iter()
        .find(|(_, _, k, _)| *k == kind)
        .map(|(_, _, _, o)| *o)
        .unwrap_or(OTHER.2)
}

fn classify(name: &str) -> (String, String) {
    for (token, _, key, _) in KINDS {
        if name.contains(token) {
            let label = KINDS
                .iter()
                .find(|(_, _, k, _)| *k == key)
                .map(|(_, l, _, _)| *l)
                .unwrap_or("");
            return (key.to_string(), label.to_string());
        }
    }
    for (needle, key) in TITLE_RULES {
        if name.contains(needle) {
            let label = KINDS
                .iter()
                .find(|(_, _, k, _)| *k == key)
                .map(|(_, l, _, _)| *l)
                .unwrap_or("");
            return (key.to_string(), label.to_string());
        }
    }
    (OTHER.0.to_string(), OTHER.1.to_string())
}

fn date_regex_find(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let mut i = 0;
    while i + 10 <= b.len() {
        let ok = b[i..i + 4].iter().all(u8::is_ascii_digit)
            && b[i + 4] == b'-'
            && b[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && b[i + 7] == b'-'
            && b[i + 8..i + 10].iter().all(u8::is_ascii_digit);
        if ok {
            return Some(name[i..i + 10].to_string());
        }
        i += 1;
    }
    None
}

fn date_of(rel: &Path, name: &str) -> Option<String> {
    let parts: Vec<&str> = rel.iter().filter_map(|p| p.to_str()).collect();
    if parts.len() >= 4
        && parts[..3]
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_digit()))
        && parts[2].len() == 2
    {
        return Some(format!("{}-{}-{}", parts[0], parts[1], parts[2]));
    }
    date_regex_find(name)
}

fn gen_regex_last(stem: &str) -> Option<(String, String, String)> {
    // (\d{4}-\d{2}-\d{2})_(\d{2})-(\d{2})
    let b = stem.as_bytes();
    let mut out = None;
    let mut i = 0;
    while i + 16 <= b.len() {
        let date_ok = b[i..i + 4].iter().all(u8::is_ascii_digit)
            && b[i + 4] == b'-'
            && b[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && b[i + 7] == b'-'
            && b[i + 8..i + 10].iter().all(u8::is_ascii_digit)
            && b[i + 10] == b'_'
            && b[i + 11..i + 13].iter().all(u8::is_ascii_digit)
            && b[i + 13] == b'-'
            && b[i + 14..i + 16].iter().all(u8::is_ascii_digit);
        if date_ok {
            out = Some((
                stem[i..i + 10].to_string(),
                stem[i + 11..i + 13].to_string(),
                stem[i + 14..i + 16].to_string(),
            ));
            i += 16;
        } else {
            i += 1;
        }
    }
    out
}

fn ts_minute(secs: i64) -> String {
    use chrono::TimeZone;
    match crate::time::cn_tz().timestamp_opt(secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

fn generated_at(stem: &str, fallback_ts: i64) -> String {
    if let Some((d, h, m)) = gen_regex_last(stem) {
        return format!("{d} {h}:{m}");
    }
    ts_minute(fallback_ts)
}

fn stem_of(name: &str) -> &str {
    Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
}

fn walk_md(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_md(&p, out);
        } else if p.extension().map(|x| x == "md").unwrap_or(false) {
            out.push(p);
        }
    }
}

fn report_dir(state: &AppState) -> Option<PathBuf> {
    let candidates = [
        state.config.report_dir.clone(),
        state.config.base_dir.join("stock-report"),
        PathBuf::from("/app/stock-report"),
    ];
    candidates.into_iter().find(|c| c.is_dir())
}

fn scan_local(base: &Path) -> Vec<ReportRow> {
    let mut files = Vec::new();
    walk_md(base, &mut files);
    let mut rows = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if name.to_lowercase().starts_with("readme") {
            continue;
        }
        let Ok(st) = std::fs::metadata(&path) else {
            continue;
        };
        let Ok(rel) = path.strip_prefix(base) else {
            continue;
        };
        let stem = stem_of(&name).to_string();
        let Some(date) = date_of(rel, &stem) else {
            continue;
        };
        let (kind, kind_label) = classify(&name);
        let mtime_ts = st
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        rows.push(ReportRow {
            title: stem.split('_').next().unwrap_or("").to_string(),
            order: kind_order(&kind),
            generated_at: generated_at(&stem, mtime_ts),
            size: st.len(),
            mtime: crate::time::ts_to_str(mtime_ts),
            name,
            date,
            kind,
            kind_label,
            path: Some(path),
            path_github: None,
        });
    }
    rows.sort_by(|a, b| (&a.date, a.order, &a.name).cmp(&(&b.date, b.order, &b.name)));
    rows
}

type GhCache = Mutex<(Option<Vec<ReportRow>>, Option<Instant>)>;

fn gh_cache() -> &'static GhCache {
    static C: OnceLock<GhCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new((None, None)))
}

fn gh_headers(state: &AppState) -> Vec<(String, String)> {
    let mut h = vec![
        (
            "Accept".to_string(),
            "application/vnd.github.v3+json".to_string(),
        ),
        ("User-Agent".to_string(), "fight-for-stock".to_string()),
    ];
    let token = if !state.config.github_token.is_empty() {
        state.config.github_token.clone()
    } else {
        std::env::var("GH_TOKEN").unwrap_or_default()
    };
    if !token.is_empty() {
        h.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    h
}

fn gh_repo(state: &AppState) -> String {
    std::env::var("GITHUB_REPO").unwrap_or_else(|_| state.config.github_repo.clone())
}

fn gh_branch() -> String {
    std::env::var("GITHUB_BRANCH").unwrap_or_else(|_| "master".to_string())
}

async fn fetch_github_tree(state: &AppState) -> AppResult<Vec<ReportRow>> {
    {
        let guard = gh_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(rows), Some(ts)) = (&guard.0, guard.1) {
            if ts.elapsed() < GITHUB_CACHE_TTL {
                return Ok(rows.clone());
            }
        }
    }
    let url = format!(
        "https://api.github.com/repos/{}/git/trees/{}?recursive=1",
        gh_repo(state),
        gh_branch()
    );
    let mut req = state.http.get(&url).timeout(Duration::from_secs(15));
    for (k, v) in gh_headers(state) {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream_reqwest("GitHub API 获取失败", &e))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Err(AppError::bad_gateway(
            "GitHub API 获取失败：404。若仓库为私有且未配置 token，GitHub 会返回 404 而不是 401。\
             请在服务器设置环境变量 GITHUB_TOKEN（需 repo 权限）后重启容器，或直接将 stock-report 目录放到容器内。",
        ));
    }
    if status != 200 {
        return Err(AppError::upstream(
            "GitHub API 获取失败",
            crate::error::requests_http_error(resp.status(), &url),
        ));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| AppError::upstream_reqwest("GitHub API 解析失败", &e))?;
    let now = crate::time::now_cn().timestamp();
    let mut rows = Vec::new();
    for item in v
        .get("tree")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        if item.get("type").and_then(Value::as_str) != Some("blob") {
            continue;
        }
        let path = item.get("path").and_then(Value::as_str).unwrap_or("");
        if !path.starts_with("stock-report/") {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or("");
        if name.to_lowercase().starts_with("readme") || !name.ends_with(".md") {
            continue;
        }
        let rel = Path::new(path)
            .strip_prefix("stock-report")
            .unwrap_or(Path::new(path));
        let stem = stem_of(name).to_string();
        let Some(date) = date_of(rel, &stem) else {
            continue;
        };
        let (kind, kind_label) = classify(name);
        rows.push(ReportRow {
            name: name.to_string(),
            date,
            title: stem.split('_').next().unwrap_or("").to_string(),
            order: kind_order(&kind),
            generated_at: generated_at(&stem, now),
            size: item.get("size").and_then(Value::as_u64).unwrap_or(0),
            mtime: crate::time::ts_to_str(now),
            kind,
            kind_label,
            path: None,
            path_github: Some(path.to_string()),
        });
    }
    rows.sort_by(|a, b| (&a.date, a.order, &a.name).cmp(&(&b.date, b.order, &b.name)));
    let mut guard = gh_cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = (Some(rows.clone()), Some(Instant::now()));
    Ok(rows)
}

async fn fetch_github_content(state: &AppState, path: &str) -> AppResult<String> {
    let url = format!(
        "https://api.github.com/repos/{}/contents/{}?ref={}",
        gh_repo(state),
        path,
        gh_branch()
    );
    let mut req = state.http.get(&url).timeout(Duration::from_secs(20));
    for (k, v) in gh_headers(state) {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::upstream_reqwest("GitHub 下载失败", &e))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(AppError::upstream(
            "GitHub 下载失败",
            crate::error::requests_http_error(resp.status(), &url),
        ));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|e| AppError::upstream_reqwest("GitHub 下载失败", &e))?;
    let content = v.get("content").and_then(Value::as_str).unwrap_or("");
    if v.get("encoding").and_then(Value::as_str) == Some("base64") {
        let cleaned: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(cleaned) {
            return Ok(String::from_utf8_lossy(&bytes).to_string());
        }
    }
    Ok(content.to_string())
}

async fn scan(state: &AppState) -> AppResult<(Vec<ReportRow>, &'static str)> {
    let base = report_dir(state);
    if let Some(base) = &base {
        let rows = scan_local(base);
        if !rows.is_empty() {
            return Ok((rows, "local"));
        }
        // 目录存在但一份 md 都没有：继续尝试 GitHub。
    }
    match fetch_github_tree(state).await {
        Ok(rows) => Ok((rows, "github")),
        Err(e) => {
            if base.is_some() {
                Ok((Vec::new(), "local"))
            } else {
                Err(AppError::service_unavailable(format!(
                    "本地 stock-report 目录不存在且 GitHub API 获取失败：{}",
                    e.message()
                )))
            }
        }
    }
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..].iter().all(u8::is_ascii_digit)
}

async fn is_open_day(state: &AppState, d: chrono::NaiveDate) -> bool {
    use chrono::Datelike;
    let ymd = d.format("%Y%m%d").to_string();
    match store::is_trading_day(&state.db, &ymd).await {
        Ok(Some(flag)) => flag,
        _ => d.weekday().num_days_from_monday() < 5,
    }
}

/// 最近若干个「本应有复盘报告」的交易日，新 → 旧，`YYYY-MM-DD`。
async fn expected_dates(state: &AppState, lookback: usize) -> Vec<String> {
    use chrono::{Datelike, Timelike};
    let now = crate::time::now_cn();
    let today = now.format("%Y%m%d").to_string();
    let include_today = (now.hour() * 100 + now.minute()) >= REPORT_DEADLINE_HM
        && is_open_day(state, now.date_naive()).await;
    let mut raw = store::recent_trading_days(&state.db, &today, (lookback + 1) as i64)
        .await
        .unwrap_or_default();
    if raw.is_empty() {
        let mut d = now.date_naive();
        while raw.len() < lookback + 1 {
            if d.weekday().num_days_from_monday() < 5 {
                raw.push(d.format("%Y%m%d").to_string());
            }
            d -= chrono::Duration::days(1);
        }
    }
    if !include_today {
        raw.retain(|d| d.as_str() < today.as_str());
    }
    raw.into_iter()
        .take(lookback)
        .map(|d| format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]))
        .collect()
}

fn missing_day_entry(d: &str) -> Value {
    use chrono::Datelike;
    let wd = chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
        .map(|x| x.weekday().num_days_from_monday() as usize)
        .unwrap_or(0);
    json!({
        "date": d,
        "weekday": format!("周{}", WEEKDAY_CN[wd]),
        "dir": format!("stock-report/{}/{}/{}/", &d[..4], &d[5..7], &d[8..10]),
    })
}

async fn missing_days(state: &AppState, present: &HashSet<String>) -> Vec<Value> {
    let mut out = Vec::new();
    for d in expected_dates(state, MISSING_LOOKBACK).await {
        if present.contains(&d) {
            continue;
        }
        out.push(missing_day_entry(&d));
    }
    out
}

/// 指定交易日区间内应有报告的交易日（升序），`start_ymd` / `end_ymd` 为 YYYYMMDD。
async fn calendar_open_dates(state: &AppState, start_ymd: &str, end_ymd: &str) -> Vec<String> {
    use chrono::Datelike;
    let rows = db::fetch_all(
        &state.db,
        "SELECT cal_date FROM trade_calendar WHERE is_open = 1 \
         AND cal_date >= ? AND cal_date <= ? ORDER BY cal_date",
        &[DbVal::text(start_ymd), DbVal::text(end_ymd)],
    )
    .await
    .unwrap_or_default();
    let mut out: Vec<String> = rows
        .into_iter()
        .filter_map(|r| {
            let d = r.get("cal_date").and_then(Value::as_str)?;
            if d.len() == 8 {
                Some(format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]))
            } else {
                None
            }
        })
        .collect();
    if out.is_empty() {
        let parse = |x: &str| chrono::NaiveDate::parse_from_str(x, "%Y%m%d").ok();
        if let (Some(mut d), Some(end)) = (parse(start_ymd), parse(end_ymd)) {
            while d <= end {
                if d.weekday().num_days_from_monday() < 5 {
                    out.push(d.format("%Y-%m-%d").to_string());
                }
                d += chrono::Duration::days(1);
            }
        }
    }
    out
}

async fn report_days(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("reports:read")?;
    let (rows, source) = scan(&state).await?;
    let mut days: HashMap<String, Value> = HashMap::new();
    for r in &rows {
        let entry = days.entry(r.date.clone()).or_insert_with(|| {
            json!({
                "date": r.date,
                "year": r.date[..4].parse::<i64>().unwrap_or(0),
                "month": r.date[5..7].parse::<i64>().unwrap_or(0),
                "day": r.date[8..10].parse::<i64>().unwrap_or(0),
                "count": 0,
                "kinds": [],
            })
        });
        let c = entry.get("count").and_then(Value::as_i64).unwrap_or(0);
        entry["count"] = json!(c + 1);
        if let Some(kinds) = entry["kinds"].as_array_mut() {
            kinds.push(
                json!({"kind": r.kind, "label": r.kind_label, "name": r.name, "title": r.title}),
            );
        }
    }
    let mut items: Vec<Value> = days.into_values().collect();
    items.sort_by(|a, b| {
        b["date"]
            .as_str()
            .unwrap_or("")
            .cmp(a["date"].as_str().unwrap_or(""))
    });
    for d in items.iter_mut() {
        if let Some(kinds) = d["kinds"].as_array_mut() {
            kinds.sort_by(|a, b| {
                let ka = (
                    kind_order(a["kind"].as_str().unwrap_or("")),
                    a["name"].as_str().unwrap_or("").to_string(),
                );
                let kb = (
                    kind_order(b["kind"].as_str().unwrap_or("")),
                    b["name"].as_str().unwrap_or("").to_string(),
                );
                ka.cmp(&kb)
            });
        }
    }
    let present: HashSet<String> = items
        .iter()
        .filter_map(|d| d["date"].as_str().map(str::to_string))
        .collect();
    let mut present_kinds: HashMap<String, HashSet<String>> = HashMap::new();
    for r in &rows {
        present_kinds
            .entry(r.date.clone())
            .or_default()
            .insert(r.kind.clone());
    }
    let mut missing = missing_days(&state, &present).await;
    let mut incomplete: Vec<Value> = Vec::new();
    let mut completeness = json!({
        "start": Value::Null, "end": Value::Null,
        "expected_days": 0, "covered_days": 0,
        "missing_days": 0, "incomplete_days": 0, "complete_days": 0,
    });
    if let Some(earliest) = rows.iter().map(|r| r.date.as_str()).min() {
        if let Some(end) = expected_dates(&state, 1).await.into_iter().next() {
            let start = format!("{}-{}-01", &earliest[..4], &earliest[5..7]);
            let expected =
                calendar_open_dates(&state, &start.replace('-', ""), &end.replace('-', "")).await;
            missing = expected
                .iter()
                .rev()
                .filter(|d| !present.contains(*d))
                .map(|d| missing_day_entry(d))
                .collect();
            let mut covered = 0usize;
            let mut complete = 0usize;
            for d in expected.iter().rev() {
                if !present.contains(d) {
                    continue;
                }
                covered += 1;
                let have = present_kinds.get(d);
                let missing_kinds: Vec<Value> = KINDS
                    .iter()
                    .filter(|(_, _, kind, _)| !have.map(|s| s.contains(*kind)).unwrap_or(false))
                    .map(|(_, label, kind, _)| json!({"kind": kind, "label": label}))
                    .collect();
                if missing_kinds.is_empty() {
                    complete += 1;
                } else {
                    use chrono::Datelike;
                    let wd = chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
                        .map(|x| x.weekday().num_days_from_monday() as usize)
                        .unwrap_or(0);
                    incomplete.push(json!({
                        "date": d,
                        "weekday": format!("周{}", WEEKDAY_CN[wd]),
                        "dir": format!("stock-report/{}/{}/{}/", &d[..4], &d[5..7], &d[8..10]),
                        "missing_kinds": missing_kinds,
                    }));
                }
            }
            completeness = json!({
                "start": start,
                "end": end,
                "expected_days": expected.len(),
                "covered_days": covered,
                "missing_days": missing.len(),
                "incomplete_days": incomplete.len(),
                "complete_days": complete,
            });
        }
    }
    let latest = items
        .first()
        .and_then(|d| d["date"].as_str().map(str::to_string));
    Ok(success(json!({
        "days": items,
        "total_days": items.len(),
        "total_reports": rows.len(),
        "latest": latest,
        "source": source,
        "missing": missing,
        "incomplete": incomplete,
        "completeness": completeness,
    })))
}

async fn report_day(
    State(state): State<AppState>,
    user: AuthUser,
    crate::extract::ApiPath(date): crate::extract::ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("reports:read")?;
    if !is_date(&date) {
        return Err(AppError::bad_request("日期格式应为 YYYY-MM-DD"));
    }
    let (rows, _) = scan(&state).await?;
    let mut rows: Vec<ReportRow> = rows.into_iter().filter(|r| r.date == date).collect();
    if rows.is_empty() {
        return Err(AppError::not_found(format!("{date} 没有报告")));
    }
    rows.sort_by(|a, b| (a.order, &a.name).cmp(&(b.order, &b.name)));
    Ok(success(json!({
        "date": date,
        "reports": rows.iter().map(ReportRow::public).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Deserialize)]
struct ContentQuery {
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<String>,
}

fn char_slice(s: &str, start: usize, end: usize) -> String {
    s.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

async fn report_content(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ContentQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("reports:read")?;
    let date = q
        .date
        .ok_or_else(|| AppError::unprocessable("date: Field required"))?;
    let name = q
        .name
        .ok_or_else(|| AppError::unprocessable("name: Field required"))?;
    if !is_date(&date) {
        return Err(AppError::bad_request("日期格式应为 YYYY-MM-DD"));
    }
    if !name.ends_with(".md")
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.contains('\0')
    {
        return Err(AppError::bad_request("非法的报告文件名"));
    }
    let base = report_dir(&state);
    let (content, kind, kind_label, mtime_ts) = if let Some(base) = base {
        let base_res = base.canonicalize().unwrap_or(base.clone());
        let path = base_res
            .join(&date[..4])
            .join(&date[5..7])
            .join(&date[8..10])
            .join(&name);
        let path_res = path.canonicalize().unwrap_or(path.clone());
        let inside = path_res
            .parent()
            .map(|p| p.starts_with(&base_res))
            .unwrap_or(false);
        if !inside || !path_res.is_file() {
            return Err(AppError::not_found("报告不存在"));
        }
        let bytes = std::fs::read(&path_res)
            .map_err(|e| AppError::internal(format!("读取报告失败：{e}")))?;
        let content = String::from_utf8_lossy(&bytes).to_string();
        let mtime_ts = std::fs::metadata(&path_res)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (kind, kind_label) = classify(&name);
        (content, kind, kind_label, mtime_ts)
    } else {
        let (rows, _) = scan(&state).await?;
        let row = rows
            .iter()
            .find(|r| r.date == date && r.name == name)
            .cloned();
        let Some(row) = row else {
            return Err(AppError::not_found("报告不存在"));
        };
        let content =
            fetch_github_content(&state, row.path_github.as_deref().unwrap_or("")).await?;
        (
            content,
            row.kind.clone(),
            row.kind_label.clone(),
            crate::time::now_cn().timestamp(),
        )
    };
    let stem = stem_of(&name);
    Ok(success(json!({
        "name": name,
        "date": date,
        "title": stem.split('_').next().unwrap_or(""),
        "kind": kind,
        "kind_label": kind_label,
        "generated_at": generated_at(stem, mtime_ts),
        "mtime": crate::time::ts_to_str(mtime_ts),
        "size": content.len(),
        "chars": content.chars().count(),
        "lines": content.matches('\n').count() + 1,
        "content": content,
    })))
}

async fn report_search(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("reports:read")?;
    let raw_q =
        q.q.ok_or_else(|| AppError::unprocessable("q: Field required"))?;
    if raw_q.is_empty() {
        return Err(AppError::unprocessable(
            "q: String should have at least 1 character",
        ));
    }
    if raw_q.chars().count() > 50 {
        return Err(AppError::unprocessable(
            "q: String should have at most 50 characters",
        ));
    }
    let limit = match q.limit.as_deref() {
        None => 30,
        Some(raw) => crate::extract::pydantic_int_range("limit", raw, 1, 100)?,
    };
    let kw = raw_q.trim().to_string();
    if kw.is_empty() {
        return Ok(success(
            json!({"q": raw_q, "items": [], "total": 0, "date_hits": {}}),
        ));
    }
    let needle = kw.to_lowercase();
    let (rows, source) = scan(&state).await?;
    let mut rows = rows;
    rows.sort_by_key(|a| (a.date.clone(), a.order));
    rows.reverse();
    let mut hits: Vec<Value> = Vec::new();
    let mut date_hits: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut total = 0usize;
    for r in &rows {
        let text = if source == "local" {
            match r.path.as_ref().and_then(|p| std::fs::read(p).ok()) {
                Some(bytes) => String::from_utf8_lossy(&bytes).to_string(),
                None => continue,
            }
        } else {
            match fetch_github_content(&state, r.path_github.as_deref().unwrap_or("")).await {
                Ok(t) => t,
                Err(_) => continue,
            }
        };
        let lower = text.to_lowercase();
        let Some(pos) = lower.find(&needle) else {
            continue;
        };
        total += 1;
        let c = date_hits.get(&r.date).and_then(Value::as_i64).unwrap_or(0);
        date_hits.insert(r.date.clone(), json!(c + 1));
        if hits.len() >= limit as usize {
            continue;
        }
        let char_pos = lower[..pos].chars().count();
        let start = char_pos.saturating_sub(40);
        let end = char_pos + kw.chars().count() + 80;
        let snippet = char_slice(&text, start, end)
            .replace('\n', " ")
            .trim()
            .to_string();
        hits.push(json!({
            "date": r.date,
            "name": r.name,
            "title": r.title,
            "kind": r.kind,
            "kind_label": r.kind_label,
            "generated_at": r.generated_at,
            "snippet": snippet,
        }));
    }
    Ok(success(
        json!({"q": kw, "items": hits, "total": total, "date_hits": date_hits}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_prefers_token_then_title() {
        assert_eq!(
            classify("x_stock-skill_2026-12-01_15-00.md").0,
            "stock-skill"
        );
        assert_eq!(classify("5pct review.md").0, "closing-5pct");
        assert_eq!(classify("龙头战法.md").0, "long-kong-long");
        assert_eq!(classify("涨停复盘.md").0, "stock-skill");
        assert_eq!(classify("随手记.md").0, "other");
    }

    #[test]
    fn date_from_path_or_name() {
        let rel = Path::new("2026/12/24/a.md");
        assert_eq!(date_of(rel, "a").as_deref(), Some("2026-12-24"));
        let rel = Path::new("misc/a.md");
        assert_eq!(
            date_of(rel, "2026-11-30_15-05 report").as_deref(),
            Some("2026-11-30")
        );
        assert_eq!(date_of(rel, "no date"), None);
    }

    #[test]
    fn generated_at_uses_last_match() {
        assert_eq!(
            generated_at("标题_2026-12-01_15-00_2026-12-02_09-30", 0),
            "2026-12-02 09:30"
        );
    }

    #[test]
    fn date_validation() {
        assert!(is_date("2026-01-02"));
        assert!(!is_date("2026-1-02"));
        assert!(!is_date("20260102"));
        assert!(!is_date("2026-01-02x"));
    }

    #[test]
    fn char_slice_is_unicode_safe() {
        let s = "中文abc";
        assert_eq!(char_slice(s, 1, 3), "文a");
        assert_eq!(char_slice(s, 0, 100), s);
    }
    #[test]
    fn missing_day_entry_formats_date_weekday_and_dir() {
        let a = missing_day_entry("2026-09-01");
        assert_eq!(a["date"], "2026-09-01");
        assert_eq!(a["weekday"], "周二");
        assert_eq!(a["dir"], "stock-report/2026/09/01/");
        let b = missing_day_entry("2026-12-30");
        assert_eq!(b["weekday"], "周三");
        assert_eq!(b["dir"], "stock-report/2026/12/30/");
    }
}
