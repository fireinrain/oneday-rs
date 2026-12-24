//! 复盘日记：每日交易回顾与反思（对齐 `app/routers/diary.py`）。
pub mod store;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::response::{paginated, success};
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store as cstore;

use self::store as dstore;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/diary", post(save_diary).delete(clear_diaries))
        .route(
            "/api/diary/entry/{date}",
            get(get_diary).delete(delete_diary),
        )
        .route("/api/diary/list", get(list_diaries))
        .route("/api/diary/moods", get(moods))
        .route("/api/diary/profit-series", get(profit_series))
        .route("/api/diary/auto-fill", post(auto_fill))
        .route("/api/diary/export", get(export_diaries))
        .route("/api/diary/import", post(import_diaries))
}

const MOODS: [(&str, &str); 6] = [
    ("climax", "情绪高潮"),
    ("ebb", "退潮"),
    ("ice", "冰点"),
    ("calm", "平静"),
    ("warm", "回暖"),
    ("rally", "主升"),
];

fn mood_label(key: &str) -> Option<&'static str> {
    MOODS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn mood_key(label: &str) -> Option<&'static str> {
    MOODS.iter().find(|(_, v)| *v == label).map(|(k, _)| *k)
}

fn de_profit_pct<'de, D>(d: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Value>::deserialize(d)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::Number(n)) => Ok(n.as_f64()),
        Some(Value::String(s)) => s.parse::<f64>().map(Some).map_err(serde::de::Error::custom),
        Some(_) => Err(serde::de::Error::custom("profit_pct 需为数字")),
    }
}

#[derive(Debug, Deserialize)]
struct DiarySaveRequest {
    date: String,
    #[serde(default)]
    mood: Option<String>,
    #[serde(default)]
    rating: Option<i64>,
    #[serde(default)]
    market_note: Option<String>,
    #[serde(default)]
    trade_note: Option<String>,
    #[serde(default)]
    reflect: Option<String>,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    tags: Option<String>,
    #[serde(default, deserialize_with = "de_profit_pct")]
    profit_pct: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct DiaryAutoFillRequest {
    date: String,
}

#[derive(Debug, Deserialize)]
struct DiaryImportRequest {
    #[serde(default)]
    rows: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default)]
    mood: String,
    #[serde(default)]
    tag: String,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    page_size: i64,
}
fn one() -> i64 {
    1
}
fn twenty() -> i64 {
    20
}

#[derive(Debug, Deserialize)]
struct ExportQuery {
    #[serde(default = "json_fmt")]
    fmt: String,
}
fn json_fmt() -> String {
    "json".into()
}

async fn auto_fill_data(state: &AppState, date: &str) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("zt_count".into(), Value::Null);
    row.insert("dt_count".into(), Value::Null);
    row.insert("seal_rate".into(), Value::Null);
    row.insert("total_amount".into(), Value::Null);
    if let Ok(ov) = crate::modules::review::daily_overview(state, date).await {
        for (src, dst) in [
            ("zt_count", "zt_count"),
            ("dt_count", "dt_count"),
            ("seal_rate", "seal_rate"),
            ("amount", "total_amount"),
        ] {
            if let Some(v) = ov.get(src) {
                row.insert(dst.into(), v.clone());
            }
        }
    }
    if let Ok(amt) = cstore::get_market_amount(&state.db, date, date).await {
        if let Some(r) = amt.get(date) {
            if let Some(v) = r.get("total_amount") {
                row.insert("total_amount".into(), v.clone());
            }
        }
    }
    row
}

async fn save_diary(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<DiarySaveRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    if let Some(m) = &body.mood {
        if !m.is_empty() && mood_label(m).is_none() {
            let choices: Vec<&str> = MOODS.iter().map(|(k, _)| *k).collect();
            return Err(AppError::bad_request(format!(
                "mood 须为 {}",
                choices.join(", ")
            )));
        }
    }
    if let Some(r) = body.rating {
        if r < 1 {
            return Err(AppError::unprocessable(
                "rating: Input should be greater than or equal to 1",
            ));
        }
        if r > 5 {
            return Err(AppError::unprocessable(
                "rating: Input should be less than or equal to 5",
            ));
        }
    }
    let mut row = RowMap::new();
    row.insert("date".into(), Value::from(body.date.clone()));
    let mut put = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            row.insert(k.to_string(), v);
        }
    };
    put("mood", body.mood.map(Value::from));
    put("rating", body.rating.map(Value::from));
    put("market_note", body.market_note.map(Value::from));
    put("trade_note", body.trade_note.map(Value::from));
    put("reflect", body.reflect.map(Value::from));
    put("plan", body.plan.map(Value::from));
    put("tags", body.tags.map(Value::from));
    put("profit_pct", body.profit_pct.map(Value::from));
    for (k, v) in auto_fill_data(&state, &body.date).await {
        if !v.is_null() {
            row.insert(k, v);
        }
    }
    let rid = dstore::save_diary(&state, &row).await?;
    Ok(success(json!({"id": rid, "date": body.date})))
}

async fn get_diary(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(date): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    let row = dstore::get_diary(&state, &date).await?;
    Ok(success(json!({"diary": row})))
}

async fn list_diaries(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    if q.page < 1 {
        return Err(AppError::unprocessable(
            "page: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size < 1 {
        return Err(AppError::unprocessable(
            "page_size: Input should be greater than or equal to 1",
        ));
    }
    if q.page_size > 200 {
        return Err(AppError::unprocessable(
            "page_size: Input should be less than or equal to 200",
        ));
    }
    let page_size = q.page_size.clamp(1, 200);
    let total = dstore::count_diaries(&state, &q.start, &q.end, &q.mood, &q.tag).await?;
    let pages = ((total + page_size - 1) / page_size).max(1);
    let page = q.page.clamp(1, pages);
    let rows = dstore::list_diaries(
        &state,
        &q.start,
        &q.end,
        &q.mood,
        &q.tag,
        page_size,
        (page - 1) * page_size,
    )
    .await?;
    Ok(paginated(
        rows.into_iter().map(Value::Object).collect(),
        total as usize,
        page as usize,
        page_size as usize,
    ))
}

async fn delete_diary(
    State(state): State<AppState>,
    user: AuthUser,
    ApiPath(date): ApiPath<String>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    if !dstore::delete_diary(&state, &date).await? {
        return Err(AppError::not_found("日记不存在"));
    }
    Ok(success(json!({"deleted": true})))
}

async fn moods(State(_state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    let m: Map<String, Value> = MOODS
        .iter()
        .map(|(k, v)| (k.to_string(), Value::from(*v)))
        .collect();
    Ok(success(json!({"moods": m})))
}

async fn profit_series(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    let series = dstore::profit_series(&state).await?;
    Ok(success(json!({"series": series})))
}

async fn auto_fill(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<DiaryAutoFillRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    let data = auto_fill_data(&state, &body.date).await;
    let mut out = Map::new();
    out.insert("date".into(), Value::from(body.date));
    for (k, v) in data {
        out.insert(k, v);
    }
    Ok(success(Value::Object(out)))
}

fn attachment(content: String, media: &'static str, filename: &str) -> Response {
    let disp = HeaderValue::from_str(&format!("attachment; filename={filename}"))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(media)),
            (header::CONTENT_DISPOSITION, disp),
        ],
        Body::from(content),
    )
        .into_response()
}

fn amt_text(amt: f64) -> String {
    if amt >= 10000.0 {
        format!("{:.1}万亿", amt / 10000.0)
    } else {
        format!("{amt:.0}亿")
    }
}

async fn export_diaries(
    State(state): State<AppState>,
    user: AuthUser,
    ApiQuery(q): ApiQuery<ExportQuery>,
) -> Result<Response, AppError> {
    user.require_perm("diary:write")?;
    let rows = dstore::export_all_diaries(&state).await?;
    if rows.is_empty() {
        return Err(AppError::bad_request("暂无日记可导出"));
    }
    if q.fmt == "json" {
        let text = serde_json::to_string_pretty(&Value::Array(
            rows.into_iter().map(Value::Object).collect(),
        ))
        .unwrap_or_else(|_| "[]".into());
        return Ok(attachment(text, "application/json", "diary_export.json"));
    }
    let mut lines: Vec<String> = Vec::new();
    for r in &rows {
        let d = r.get("date").and_then(Value::as_str).unwrap_or("");
        let ds = if d.len() == 8 {
            format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..8])
        } else {
            d.to_string()
        };
        let ml = r
            .get("mood")
            .and_then(Value::as_str)
            .and_then(mood_label)
            .unwrap_or("");
        let rating = r.get("rating").and_then(Value::as_i64);
        let stars = rating
            .map(|n| {
                format!(
                    "{}{}",
                    "★".repeat(n.max(0) as usize),
                    "☆".repeat((5 - n).max(0) as usize)
                )
            })
            .unwrap_or_default();
        let txt = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if q.fmt == "md" {
            lines.push(format!("## {ds}"));
            let mut meta: Vec<String> = Vec::new();
            if !ml.is_empty() {
                meta.push(format!("情绪：{ml}"));
            }
            if !stars.is_empty() {
                meta.push(format!("评级：{stars}"));
            }
            if let Some(v) = r.get("zt_count").filter(|v| !v.is_null()) {
                meta.push(format!("涨停：{v}"));
            }
            if let Some(v) = r.get("dt_count").filter(|v| !v.is_null()) {
                meta.push(format!("跌停：{v}"));
            }
            if let Some(v) = r.get("seal_rate").and_then(Value::as_f64) {
                meta.push(format!("封板率：{v:.1}%"));
            }
            if let Some(v) = r.get("total_amount").and_then(Value::as_f64) {
                meta.push(format!("成交额：{}", amt_text(v)));
            }
            if !meta.is_empty() {
                lines.push(format!("> {}", meta.join(" | ")));
            }
            for (label, key) in [
                ("市场环境", "market_note"),
                ("操作回顾", "trade_note"),
                ("心得反思", "reflect"),
                ("明日计划", "plan"),
            ] {
                let v = txt(key);
                if !v.is_empty() {
                    lines.push(format!("\n### {label}\n{v}"));
                }
            }
            let tags = txt("tags");
            if !tags.is_empty() {
                lines.push(format!("\n标签：{tags}"));
            }
            lines.push("\n---\n".to_string());
        } else {
            lines.push(format!("========== {ds} =========="));
            if !ml.is_empty() {
                lines.push(format!("情绪: {ml}"));
            }
            if !stars.is_empty() {
                lines.push(format!("评级: {stars}"));
            }
            if let Some(v) = r.get("zt_count").filter(|v| !v.is_null()) {
                lines.push(format!("涨停: {v}"));
            }
            if let Some(v) = r.get("dt_count").filter(|v| !v.is_null()) {
                lines.push(format!("跌停: {v}"));
            }
            if let Some(v) = r.get("seal_rate").and_then(Value::as_f64) {
                lines.push(format!("封板率: {v:.1}%"));
            }
            if let Some(v) = r.get("total_amount").and_then(Value::as_f64) {
                lines.push(format!("成交额: {}", amt_text(v)));
            }
            for (label, key) in [
                ("[市场环境]", "market_note"),
                ("[操作回顾]", "trade_note"),
                ("[心得反思]", "reflect"),
                ("[明日计划]", "plan"),
            ] {
                let v = txt(key);
                if !v.is_empty() {
                    lines.push(format!("\n{label}\n{v}"));
                }
            }
            let tags = txt("tags");
            if !tags.is_empty() {
                lines.push(format!("\n标签: {tags}"));
            }
            lines.push(String::new());
        }
    }
    let content = lines.join("\n");
    if q.fmt == "md" {
        Ok(attachment(content, "text/markdown", "diary_export.md"))
    } else {
        Ok(attachment(content, "text/plain", "diary_export.txt"))
    }
}

async fn import_diaries(
    State(state): State<AppState>,
    user: AuthUser,
    ApiJson(body): ApiJson<DiaryImportRequest>,
) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    if body.rows.is_empty() {
        return Err(AppError::bad_request("需要 rows 数组"));
    }
    let mut parsed: Vec<RowMap> = Vec::new();
    for r in &body.rows {
        let obj = match r.as_object() {
            Some(o) => o,
            None => continue,
        };
        let raw = obj
            .get("_raw")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let fmt = obj
            .get("_fmt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let (Some(raw), Some(fmt)) = (raw, fmt) {
            parsed.extend(parse_raw_import(raw, fmt));
        } else if obj.contains_key("date") {
            parsed.push(obj.clone());
        }
    }
    if parsed.is_empty() {
        return Err(AppError::bad_request("未找到有效日记数据"));
    }
    let n = dstore::import_diaries(&state, &parsed).await?;
    Ok(success(json!({"imported": n})))
}

async fn clear_diaries(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("diary:write")?;
    let cnt = dstore::clear_diaries(&state).await?;
    Ok(success(json!({"deleted": cnt})))
}

// ---------------------------------------------------------------- 文本导入解析
fn after_marker<'a>(body: &'a str, marker: &str) -> Option<&'a str> {
    let i = body.find(marker)? + marker.len();
    Some(&body[i..])
}

fn first_token(s: &str) -> Option<&str> {
    s.split_whitespace().next()
}

fn star_run(s: &str) -> usize {
    s.trim_start().chars().take_while(|c| *c == '★').count()
}

fn section_text(body: &str, marker: &str, end_markers: &[&str]) -> Option<String> {
    let start = after_marker(body, marker)?;
    let end = end_markers
        .iter()
        .filter_map(|m| start.find(m))
        .min()
        .unwrap_or(start.len());
    Some(start[..end].trim().to_string())
}

type ImportFormat = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

fn parse_raw_import(text: &str, fmt: &str) -> Vec<RowMap> {
    let mut results: Vec<RowMap> = Vec::new();
    let (pattern, mood_markers, rating_marker, sections, tags_marker): ImportFormat = if fmt == "md"
    {
        (
            r"## (\d{4}-\d{2}-\d{2})",
            &["情绪：", "情绪:"],
            "评级",
            &[
                ("### 市场环境\n", "market_note"),
                ("### 操作回顾\n", "trade_note"),
                ("### 心得反思\n", "reflect"),
                ("### 明日计划\n", "plan"),
            ],
            "标签",
        )
    } else {
        (
            r"========== (\d{4}-\d{2}-\d{2}) ==========",
            &["情绪:"],
            "评级",
            &[
                ("[市场环境]\n", "market_note"),
                ("[操作回顾]\n", "trade_note"),
                ("[心得反思]\n", "reflect"),
                ("[明日计划]\n", "plan"),
            ],
            "标签",
        )
    };
    let Ok(re) = regex::Regex::new(pattern) else {
        return results;
    };
    let matches: Vec<_> = re.captures_iter(text).collect();
    for (i, m) in matches.iter().enumerate() {
        let ds = m
            .get(1)
            .map(|x| x.as_str().replace('-', ""))
            .unwrap_or_default();
        let start = m.get(0).map(|x| x.end()).unwrap_or(text.len());
        let end = matches
            .get(i + 1)
            .and_then(|n| n.get(0))
            .map(|x| x.start())
            .unwrap_or(text.len());
        let body = &text[start.min(end)..end];
        let mut row = RowMap::new();
        row.insert("date".into(), Value::from(ds));
        for marker in mood_markers {
            if let Some(token) = after_marker(body, marker).and_then(first_token) {
                if let Some(k) = mood_key(token) {
                    row.insert("mood".into(), Value::from(k));
                }
                break;
            }
        }
        for marker in [format!("{rating_marker}："), format!("{rating_marker}:")] {
            if let Some(n) = after_marker(body, &marker) {
                let stars = star_run(n);
                if stars > 0 {
                    row.insert("rating".into(), Value::from(stars));
                }
                break;
            }
        }
        for (marker, key) in sections {
            let end_markers: Vec<&str> = if fmt == "md" {
                vec!["\n###", "\n---"]
            } else {
                vec!["\n["]
            };
            if let Some(v) = section_text(body, marker, &end_markers) {
                row.insert((*key).into(), Value::from(v));
            }
        }
        for marker in [format!("{tags_marker}："), format!("{tags_marker}:")] {
            if let Some(rest) = after_marker(body, &marker) {
                let line = rest.split('\n').next().unwrap_or("").trim();
                if !line.is_empty() {
                    row.insert("tags".into(), Value::from(line));
                }
                break;
            }
        }
        results.push(row);
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_import_roundtrip() {
        let text = "## 2026-01-02\n> 情绪：情绪高潮 | 评级：★★★\n\n### 市场环境\n放量上行\n\n### 操作回顾\n低吸\n\n### 心得反思\n耐心\n\n### 明日计划\n观察\n\n标签：a,b\n\n---\n";
        let rows = parse_raw_import(text, "md");
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r["date"], "20260102");
        assert_eq!(r["mood"], "climax");
        assert_eq!(r["rating"], 3);
        assert_eq!(r["market_note"], "放量上行");
        assert_eq!(r["trade_note"], "低吸");
        assert_eq!(r["reflect"], "耐心");
        assert_eq!(r["plan"], "观察\n\n标签：a,b");
        assert_eq!(r["tags"], "a,b");
    }

    #[test]
    fn txt_import_parses_sections() {
        let text = "========== 2026-02-03 ==========\n情绪: 冰点\n评级: ★\n\n[市场环境]\n缩量\n\n[明日计划]\n空仓\n\n标签: x\n";
        let rows = parse_raw_import(text, "txt");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["mood"], "ice");
        assert_eq!(rows[0]["rating"], 1);
        assert_eq!(rows[0]["market_note"], "缩量");
        assert_eq!(rows[0]["plan"], "空仓\n\n标签: x");
        assert_eq!(rows[0]["tags"], "x");
    }

    #[test]
    fn amount_formatting() {
        assert_eq!(amt_text(1234.0), "1234亿");
        assert_eq!(amt_text(12345.0), "1.2万亿");
    }
}
