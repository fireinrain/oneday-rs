//! 问财业务逻辑（对齐 `app/wencai.py`）。
use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::adjust::{self, FactorSeries};
use crate::db::RowMap;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

use super::store;
use super::upstream;

pub const MAX_QUESTION_RUNES: usize = 200;
pub const MAX_FAVORITES_PER_USER: usize = 200;
pub const MAX_SUBSCRIPTIONS_PER_USER: usize = 50;
pub const MAX_SUBSCRIPTION_PICKS: i64 = 100;

#[derive(Debug, Clone)]
pub struct NormalizedQuery {
    pub question: String,
    pub query_type: String,
    pub page: i64,
    pub per_page: i64,
    pub sort_key: String,
    pub sort_order: String,
    pub refresh: bool,
}

fn clean_question(v: Option<&Value>) -> String {
    let raw = match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let replaced: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        _ => None,
    }
}

pub fn normalize_request(body: &Value) -> Result<NormalizedQuery, AppError> {
    let obj = body.as_object();
    let get = |k: &str| obj.and_then(|m| m.get(k));
    let question = clean_question(get("question"));
    if question.is_empty() {
        return Err(AppError::unprocessable(
            "请输入选股问句，例如「今日涨停，封单额大于1亿」",
        ));
    }
    if question.chars().count() > MAX_QUESTION_RUNES {
        return Err(AppError::unprocessable("问句过长，请控制在 200 字以内"));
    }
    let qt_raw = match get("query_type") {
        Some(v) if truthy(Some(v)) => match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
        _ => "stock".into(),
    };
    let mut qt = qt_raw.trim().to_lowercase();
    if qt.is_empty() {
        qt = "stock".into();
    }
    if !matches!(qt.as_str(), "stock" | "zhishu" | "fund") {
        return Err(AppError::unprocessable(
            "不支持的查询类型，仅支持 stock（A股）、zhishu（指数）、fund（基金）",
        ));
    }
    let page_v = get("page").filter(|v| truthy(Some(v)));
    let page = match page_v {
        Some(v) => py_int(v).ok_or_else(|| AppError::unprocessable("分页参数无效"))?,
        None => 1,
    }
    .max(1);
    let pp_v = get("per_page").filter(|v| truthy(Some(v)));
    let per_page = match pp_v {
        Some(v) => py_int(v).ok_or_else(|| AppError::unprocessable("分页参数无效"))?,
        None => 20,
    }
    .clamp(1, 100);
    let mut sort_key = match get("sort_key") {
        Some(v) if truthy(Some(v)) => match v {
            Value::String(s) => s.clone(),
            o => o.to_string(),
        },
        _ => String::new(),
    };
    sort_key = sort_key.trim().to_string();
    if sort_key.chars().count() > 80 {
        sort_key.clear();
    }
    let mut sort_order = String::new();
    if !sort_key.is_empty() {
        let ro_raw = match get("sort_order") {
            Some(v) if truthy(Some(v)) => match v {
                Value::String(s) => s.clone(),
                o => o.to_string(),
            },
            _ => "desc".into(),
        };
        let ro = ro_raw.trim().to_lowercase();
        sort_order = match ro.as_str() {
            "" | "desc" | "descend" | "0" | "false" => "desc".into(),
            "asc" | "ascend" | "1" | "true" => "asc".into(),
            _ => return Err(AppError::unprocessable("排序方向仅支持 asc 或 desc")),
        };
    }
    let refresh = get("refresh").map(|v| truthy(Some(v))).unwrap_or(false);
    Ok(NormalizedQuery {
        question,
        query_type: qt,
        page,
        per_page,
        sort_key,
        sort_order,
        refresh,
    })
}

pub fn question_hash(question: &str, query_type: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(question.as_bytes());
    h.update([0u8]);
    h.update(query_type.as_bytes());
    format!("{:x}", h.finalize())
}

fn cache_key(req: &NormalizedQuery) -> String {
    let q = serde_json::to_string(&req.question).unwrap_or_default();
    let qt = serde_json::to_string(&req.query_type).unwrap_or_default();
    let sk = serde_json::to_string(&req.sort_key).unwrap_or_default();
    let so = serde_json::to_string(&req.sort_order).unwrap_or_default();
    let parts = format!(
        "{{\"page\": {}, \"per_page\": {}, \"query_type\": {}, \"question\": {}, \"sort_key\": {}, \"sort_order\": {}}}",
        req.page, req.per_page, qt, q, sk, so
    );
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(parts.as_bytes()));
    format!("api:wencai/query:{}", &digest[..24])
}

fn value_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => other.to_string().trim().to_string(),
    }
}

fn plain(v: &Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    Value::Null
                } else {
                    v.clone()
                }
            } else {
                v.clone()
            }
        }
        Value::String(s) => {
            // DataFrame NaN 字符串不出现；保留
            Value::String(s.clone())
        }
        other => Value::String(other.to_string()),
    }
}

fn looks_numeric(v: &Value) -> bool {
    match v {
        Value::Number(_) => true,
        Value::String(s) => {
            let s2 = s.trim().replace(',', "");
            if s2.is_empty() {
                return false;
            }
            if s2.starts_with('0') && s2.len() > 1 && s2.as_bytes()[1].is_ascii_digit() {
                return false;
            }
            s2.trim_end_matches('%')
                .parse::<f64>()
                .map(|x| x.is_finite())
                .unwrap_or(false)
        }
        _ => false,
    }
}

fn to_float(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(_) | Value::Null => None,
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => {
            let t = s.trim().replace(['%', ','], "");
            if t.is_empty() || t == "-" || t == "--" {
                return None;
            }
            t.parse::<f64>().ok().filter(|x| x.is_finite())
        }
        _ => None,
    }
}

/// wencai `_round`: half-away-from-zero（不是 Python 银行家舍入）。
pub fn wround(v: f64, places: i32) -> f64 {
    if !v.is_finite() {
        return v;
    }
    let p = 10f64.powi(places);
    if v >= 0.0 {
        (v * p + 0.5).floor() / p
    } else {
        -((-v * p + 0.5).floor()) / p
    }
}

fn build_columns(up: &upstream::UpstreamData) -> Vec<Value> {
    let numeric_types = [
        "DOUBLE", "LONG", "INT", "INTEGER", "FLOAT", "NUMBER", "DECIMAL",
    ];
    let mut cols = Vec::new();
    for key in &up.column_order {
        let raw = up.column_meta.get(key);
        let get_raw = |k: &str| {
            raw.and_then(|r| r.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let typ: String;
        let upstream_type = get_raw("type").to_uppercase();
        if numeric_types.contains(&upstream_type.as_str()) {
            typ = upstream_type;
        } else if ["STR", "STRING", "TEXT"].contains(&upstream_type.as_str()) {
            typ = "STRING".into();
        } else {
            let sample: Vec<&Value> = up
                .rows
                .iter()
                .filter_map(|r| r.get(key))
                .filter(|v| {
                    let t = value_text(Some(v));
                    !(t.is_empty() || t == "-" || t == "--")
                })
                .take(5)
                .collect();
            if !sample.is_empty() && sample.iter().all(|v| looks_numeric(v)) {
                typ = "DOUBLE".into();
            } else {
                typ = "STRING".into();
            }
        }
        let title = {
            let t = get_raw("index_name");
            if t.is_empty() {
                key.clone()
            } else {
                t
            }
        };
        let mut c = Map::new();
        c.insert("key".into(), json!(key));
        c.insert("title".into(), json!(title));
        c.insert("type".into(), json!(typ));
        let unit = get_raw("unit");
        if !unit.is_empty() {
            c.insert("unit".into(), json!(unit));
        }
        let label = get_raw("label");
        if !label.is_empty() {
            c.insert("label".into(), json!(label));
        }
        cols.push(Value::Object(c));
    }
    if cols.is_empty() {
        for key in &up.column_order {
            cols.push(json!({"key": key, "title": key, "type": "STRING"}));
        }
    }
    cols
}

fn build_rows(up: &upstream::UpstreamData, columns: &[Value]) -> Vec<Value> {
    let numeric: HashSet<String> = columns
        .iter()
        .filter_map(|c| {
            let t = c.get("type").and_then(Value::as_str).unwrap_or("");
            if [
                "DOUBLE", "LONG", "INT", "INTEGER", "FLOAT", "NUMBER", "DECIMAL",
            ]
            .contains(&t)
            {
                c.get("key").and_then(Value::as_str).map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    let mut out = Vec::new();
    for r in &up.rows {
        let mut row = Map::new();
        for key in &up.column_order {
            let Some(raw) = r.get(key) else { continue };
            let mut v = plain(raw);
            if numeric.contains(key) {
                if let Value::String(s) = &v {
                    if let Some(f) = to_float(&Value::String(s.trim_end_matches('%').to_string())) {
                        v = json!(f);
                    }
                }
            }
            row.insert(key.clone(), v);
        }
        out.push(Value::Object(row));
    }
    out
}

pub async fn query(state: &AppState, body: &Value) -> AppResult<Value> {
    let req = normalize_request(body)?;
    let key = cache_key(&req);
    if !req.refresh {
        if let Some(Value::Object(hit)) = state.cache.get_json(&key).await {
            if truthy(hit.get("question")) {
                let mut h = hit.clone();
                h.insert("cached".into(), json!(true));
                return Ok(Value::Object(h));
            }
        }
    }
    let up = match upstream::query_upstream(
        &req.question,
        &req.query_type,
        req.page,
        req.per_page,
        &req.sort_key,
        &req.sort_order,
    )
    .await
    {
        Ok(u) => u,
        Err(e) => {
            let mapped = if e.status == 502 && e.message == "问财查询失败，请稍后重试" {
                e
            } else {
                let m = upstream::map_error_text(&e.message);
                if e.message.contains("status_code=") || e.message.contains("分页接口") {
                    upstream::UpstreamError {
                        status: 422,
                        message: e.message,
                    }
                } else {
                    m
                }
            };
            return Err(AppError::Http(mapped.status, mapped.message));
        }
    };
    let columns = build_columns(&up);
    let mut rows = build_rows(&up, &columns);
    let mut row_count = up.total.filter(|t| *t > 0).unwrap_or(rows.len() as i64);
    // 硬性范围：北交所（4/8/92）结果一律剔除，总条数按本页剔除数扣减
    let kept_rows: Vec<Value> = rows
        .iter()
        .filter(|r| {
            !r.as_object()
                .map(|row| crate::codes::is_bj_code(&extract_stock_code(row)))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let dropped = rows.len() - kept_rows.len();
    if dropped > 0 {
        row_count = (row_count - dropped as i64).max(0);
        if row_count < kept_rows.len() as i64 {
            row_count = kept_rows.len() as i64;
        }
        rows = kept_rows;
    }
    let page_count = if row_count > 0 {
        (row_count + req.per_page - 1) / req.per_page
    } else {
        0
    };
    let mut out = Map::new();
    out.insert("question".into(), json!(req.question));
    out.insert("query_type".into(), json!(req.query_type));
    out.insert("columns".into(), Value::Array(columns));
    out.insert("rows".into(), Value::Array(rows));
    out.insert("row_count".into(), json!(row_count));
    out.insert("page".into(), json!(req.page));
    out.insert("per_page".into(), json!(req.per_page));
    out.insert("page_count".into(), json!(page_count));
    out.insert("pages_fetched".into(), json!(1));
    out.insert("sort_key".into(), json!(req.sort_key));
    out.insert("sort_order".into(), json!(req.sort_order));
    out.insert("cached".into(), json!(false));
    out.insert(
        "fetched_at".into(),
        json!(crate::time::now_cn()
            .format("%Y-%m-%dT%H:%M:%S+08:00")
            .to_string()),
    );
    let val = Value::Object(out);
    if let Ok(s) = serde_json::to_string(&val) {
        state.cache.set_string(&key, &s, 30).await;
    }
    Ok(val)
}

// ------------------------------------------------------------ favorites
pub async fn add_favorite(state: &AppState, user_id: i64, body: &Value) -> AppResult<Value> {
    let req = normalize_request(body)?;
    let hash = question_hash(&req.question, &req.query_type);
    if let Some(existing) = store::find_favorite(state, user_id, &hash).await? {
        return Ok(store::favorite_view(&existing));
    }
    let count = store::list_favorites(state, user_id).await?.len();
    if count >= MAX_FAVORITES_PER_USER {
        return Err(AppError::unprocessable(
            "收藏数量已达上限（200 条），请先清理部分收藏",
        ));
    }
    let note_raw = body
        .get("note")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            o => o.to_string(),
        })
        .unwrap_or_default();
    let note = note_raw.trim().to_string();
    if note.chars().count() > 100 {
        return Err(AppError::unprocessable("备注过长，请控制在 100 字以内"));
    }
    let row = store::add_favorite(
        state,
        user_id,
        &req.question,
        &req.query_type,
        &hash,
        if note.is_empty() { None } else { Some(&note) },
    )
    .await?;
    Ok(store::favorite_view(&row))
}

// ------------------------------------------------------------ subscriptions
fn clean_subscription_name(name: Option<&Value>, question: &str) -> Result<String, AppError> {
    let raw = match name {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(o) => o.to_string(),
    };
    let n = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if n.chars().count() > 60 {
        return Err(AppError::unprocessable("订阅名称过长，请控制在 60 字以内"));
    }
    if !n.is_empty() {
        return Ok(n);
    }
    let q = question.trim();
    let mut short: String = q.chars().take(22).collect();
    if q.chars().count() > 22 {
        short.push('…');
    }
    Ok(short)
}

fn normalize_sub_query(body: &Value) -> Result<NormalizedQuery, AppError> {
    let req = normalize_request(body)?;
    if req.query_type != "stock" {
        return Err(AppError::unprocessable(
            "策略订阅目前仅支持 A 股问句（股票列表 + 日线回测）",
        ));
    }
    Ok(req)
}

fn too_large_message(count: i64) -> String {
    format!("当前问句命中 {count} 只股票，超过策略订阅上限 100 只，结果集过大，不适合作为策略订阅；请收紧筛选条件后再试")
}

async fn probe_subscription(state: &AppState, req: &NormalizedQuery) -> Result<String, AppError> {
    let body = json!({"question": req.question, "query_type": req.query_type, "page": 1, "per_page": 1, "refresh": true});
    match query(state, &body).await {
        Err(e) if matches!(e.status(), 429 | 502 | 504) => Ok(format!(
            "暂时无法确认当前问句的结果数量（{}），订阅已保存；盘后运行时会再次校验，结果集超过上限将不会保存股票列表。",
            e.message()
        )),
        Err(e) => Err(e),
        Ok(res) => {
            let count = res.get("row_count").and_then(Value::as_i64).unwrap_or(0);
            if count > MAX_SUBSCRIPTION_PICKS {
                return Err(AppError::unprocessable(too_large_message(count)));
            }
            if count == 0 {
                return Ok("当前问句在最近一个交易日没有选出股票；订阅已保存，后续交易日会自动运行。".into());
            }
            Ok(String::new())
        }
    }
}

async fn owned_subscription(state: &AppState, user_id: i64, sid: i64) -> Result<RowMap, AppError> {
    if sid <= 0 {
        return Err(AppError::unprocessable("策略订阅 ID 无效"));
    }
    let Some(row) = store::get_subscription(state, sid).await? else {
        return Err(AppError::not_found("策略订阅不存在或已被删除"));
    };
    let uid = row.get("user_id").and_then(Value::as_i64).unwrap_or(-1);
    if uid != user_id {
        return Err(AppError::not_found("策略订阅不存在或已被删除"));
    }
    Ok(row)
}

pub async fn create_subscription(state: &AppState, user_id: i64, body: &Value) -> AppResult<Value> {
    let req = normalize_sub_query(body)?;
    let name = clean_subscription_name(body.get("name"), &req.question)?;
    let hash = question_hash(&req.question, &req.query_type);
    if store::find_subscription_hash(state, user_id, &hash)
        .await?
        .is_some()
    {
        return Err(AppError::conflict(
            "你已订阅过该问句，可在策略订阅列表中查看或暂停",
        ));
    }
    let count = store::list_subscriptions(state, user_id).await?.len();
    if count >= MAX_SUBSCRIPTIONS_PER_USER {
        return Err(AppError::unprocessable(
            "策略订阅数量已达上限（50 个），请先删除不用的订阅",
        ));
    }
    let warning = probe_subscription(state, &req).await?;
    let enabled = match body.get("enabled") {
        None => true,
        Some(Value::Null) => false,
        Some(v) => truthy(Some(v)),
    };
    let row = store::create_subscription(
        state,
        user_id,
        &name,
        &req.question,
        &req.query_type,
        &hash,
        enabled,
    )
    .await?;
    let mut out = Map::new();
    out.insert("item".into(), store::subscription_view(&row));
    if !warning.is_empty() {
        out.insert("warning".into(), json!(warning));
    }
    Ok(Value::Object(out))
}

pub async fn update_subscription(
    state: &AppState,
    user_id: i64,
    sid: i64,
    body: &Value,
) -> AppResult<Value> {
    let existing = owned_subscription(state, user_id, sid).await?;
    let obj = body.as_object();
    let has = |k: &str| obj.map(|m| m.contains_key(k)).unwrap_or(false);
    let mut new_q = existing
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut new_qt = existing
        .get("query_type")
        .and_then(Value::as_str)
        .unwrap_or("stock")
        .to_string();
    if has("question") || has("query_type") {
        let qv = if has("question") {
            body.get("question").cloned().unwrap_or(Value::Null)
        } else {
            json!(new_q)
        };
        let qtv = if has("query_type") {
            body.get("query_type").cloned().unwrap_or(Value::Null)
        } else {
            json!(new_qt)
        };
        let req = normalize_sub_query(&json!({"question": qv, "query_type": qtv}))?;
        new_q = req.question;
        new_qt = req.query_type;
    }
    let old_name = existing
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = if has("name") {
        clean_subscription_name(body.get("name"), &new_q)?
    } else {
        old_name.clone()
    };
    let old_enabled = existing.get("enabled").and_then(Value::as_i64).unwrap_or(0) != 0;
    let enabled = if has("enabled") {
        truthy(body.get("enabled"))
    } else {
        old_enabled
    };
    let hash = question_hash(&new_q, &new_qt);
    let changed = hash
        != existing
            .get("question_hash")
            .and_then(Value::as_str)
            .unwrap_or("");
    let mut warning = String::new();
    if changed {
        if let Some(dup) = store::find_subscription_hash(state, user_id, &hash).await? {
            if dup.get("id").and_then(Value::as_i64).unwrap_or(0) != sid {
                return Err(AppError::conflict(
                    "你已订阅过该问句，可在策略订阅列表中查看或暂停",
                ));
            }
        }
        let req = NormalizedQuery {
            question: new_q.clone(),
            query_type: new_qt.clone(),
            page: 1,
            per_page: 1,
            sort_key: String::new(),
            sort_order: String::new(),
            refresh: true,
        };
        warning = probe_subscription(state, &req).await?;
    }
    let old_q = existing
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or("");
    if name == old_name
        && new_q == old_q
        && new_qt
            == existing
                .get("query_type")
                .and_then(Value::as_str)
                .unwrap_or("stock")
        && enabled == old_enabled
    {
        let mut out = Map::new();
        out.insert("item".into(), store::subscription_view(&existing));
        if !warning.is_empty() {
            out.insert("warning".into(), json!(warning));
        }
        return Ok(Value::Object(out));
    }
    store::update_subscription(state, sid, &name, &new_q, &new_qt, &hash, enabled, changed).await?;
    let row = store::get_subscription(state, sid)
        .await?
        .unwrap_or(existing);
    let mut out = Map::new();
    out.insert("item".into(), store::subscription_view(&row));
    if !warning.is_empty() {
        out.insert("warning".into(), json!(warning));
    }
    Ok(Value::Object(out))
}

fn extract_stock_code(row: &Map<String, Value>) -> String {
    let re = regex::Regex::new(r"(?:^|[^0-9])(\d{6})(?:[^0-9]|$)").ok();
    let search = |v: Option<&Value>| -> Option<String> {
        let t = value_text(v);
        let c = re.as_ref()?.captures(&t)?;
        c.get(1).map(|m| m.as_str().to_string())
    };
    for key in ["股票代码", "代码", "code", "证券代码"] {
        if row.contains_key(key) {
            if let Some(c) = search(row.get(key)) {
                return c;
            }
        }
    }
    let mut keys: Vec<&String> = row.keys().collect();
    keys.sort();
    for k in keys {
        if k.contains("代码") {
            if let Some(c) = search(row.get(k)) {
                return c;
            }
        }
    }
    String::new()
}

fn row_string(row: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(v) = row.get(*key) {
            let t = value_text(Some(v));
            if !t.is_empty() {
                return t;
            }
        }
    }
    let mut all: Vec<&String> = row.keys().collect();
    all.sort();
    for key in keys {
        for k in &all {
            if k.starts_with(key) {
                let t = value_text(row.get(*k));
                if !t.is_empty() {
                    return t;
                }
            }
        }
    }
    String::new()
}

fn row_float(row: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(v) = row.get(*key) {
            let t = value_text(Some(v));
            if !t.is_empty() {
                if let Some(f) = to_float(v) {
                    return Some(f);
                }
            }
        }
    }
    let mut all: Vec<&String> = row.keys().collect();
    all.sort();
    for key in keys {
        for k in &all {
            if k.starts_with(key) {
                let v = row.get(*k);
                if !value_text(v).is_empty() {
                    if let Some(f) = v.and_then(to_float) {
                        return Some(f);
                    }
                }
            }
        }
    }
    None
}

fn picks_from_rows(rows: &[Value]) -> Vec<Map<String, Value>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        let Some(row) = r.as_object() else { continue };
        let code = extract_stock_code(row);
        if code.is_empty() || crate::codes::is_bj_code(&code) || !seen.insert(code.clone()) {
            continue;
        }
        let mut name = row_string(row, &["股票简称", "证券简称", "名称", "简称"]);
        if name.is_empty() {
            let mut keys: Vec<&String> = row.keys().collect();
            keys.sort();
            for k in keys {
                if k.ends_with("简称") {
                    let t = value_text(row.get(k));
                    if !t.is_empty() {
                        name = t;
                        break;
                    }
                }
            }
        }
        let mut p = Map::new();
        p.insert("code".into(), json!(code));
        p.insert("name".into(), json!(name));
        p.insert(
            "pick_price".into(),
            row_float(row, &["最新价", "收盘价"])
                .map(|v| json!(v))
                .unwrap_or(Value::Null),
        );
        p.insert(
            "change_pct".into(),
            row_float(row, &["最新涨跌幅", "涨跌幅"])
                .map(|v| json!(v))
                .unwrap_or(Value::Null),
        );
        out.push(p);
    }
    out
}

fn summarize(returns: &[f64], latest_date: &str) -> Map<String, Value> {
    let mut st = Map::new();
    st.insert("priced_count".into(), json!(returns.len()));
    if !latest_date.is_empty() {
        st.insert("latest_date".into(), json!(latest_date));
    }
    if returns.is_empty() {
        return st;
    }
    let wins = returns.iter().filter(|r| **r > 0.0).count();
    let sum: f64 = returns.iter().sum();
    let max = returns.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let min = returns.iter().cloned().fold(f64::INFINITY, f64::min);
    st.insert(
        "avg_return".into(),
        json!(wround(sum / returns.len() as f64, 4)),
    );
    st.insert(
        "win_rate".into(),
        json!(wround(wins as f64 / returns.len() as f64 * 100.0, 2)),
    );
    st.insert("best_return".into(), json!(wround(max, 4)));
    st.insert("worst_return".into(), json!(wround(min, 4)));
    st
}

fn enrich_picks(
    picks: &[RowMap],
    latest: &HashMap<String, RowMap>,
    series_map: &HashMap<String, FactorSeries>,
) -> (Vec<Value>, Map<String, Value>) {
    let mut out = Vec::new();
    let mut returns = Vec::new();
    let mut latest_date = String::new();
    for sp in picks {
        let code = sp
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut item = Map::new();
        item.insert("code".into(), json!(code));
        item.insert("name".into(), sp.get("name").cloned().unwrap_or(json!("")));
        item.insert(
            "pick_price".into(),
            sp.get("pick_price").cloned().unwrap_or(Value::Null),
        );
        item.insert(
            "change_pct".into(),
            sp.get("change_pct").cloned().unwrap_or(Value::Null),
        );
        let price = store::row_f(sp.get("pick_price"));
        let trade_date = sp.get("trade_date").and_then(Value::as_str).unwrap_or("");
        if let (Some(price), Some(k)) = (price.filter(|p| *p > 0.0), latest.get(&code)) {
            let kd = k.get("date").and_then(Value::as_str).unwrap_or("");
            if let Some(raw_lp) = store::row_f(k.get("close")) {
                if !kd.is_empty() && kd >= trade_date {
                    item.insert("latest_price".into(), json!(raw_lp));
                    item.insert("latest_date".into(), json!(kd));
                    let adj_lp = match series_map.get(&code) {
                        Some(s) if !s.is_empty() => {
                            let f_now = s.at(kd);
                            let f_pick = s.at(trade_date);
                            if f_pick != 0.0 {
                                raw_lp * (f_now / f_pick)
                            } else {
                                raw_lp
                            }
                        }
                        _ => raw_lp,
                    };
                    let ret = wround((adj_lp - price) / price * 100.0, 4);
                    item.insert("return_pct".into(), json!(ret));
                    returns.push(ret);
                    if kd > latest_date.as_str() {
                        latest_date = kd.to_string();
                    }
                }
            }
        }
        out.push(Value::Object(item));
    }
    (out, summarize(&returns, &latest_date))
}

pub async fn build_run_views(
    state: &AppState,
    runs: &[RowMap],
    picks: &[RowMap],
) -> AppResult<(Vec<Value>, HashMap<i64, Vec<Value>>, Map<String, Value>)> {
    let mut by_run: HashMap<i64, Vec<RowMap>> = HashMap::new();
    let mut codes = HashSet::new();
    for p in picks {
        let rid = p.get("run_id").and_then(Value::as_i64).unwrap_or(0);
        by_run.entry(rid).or_default().push(p.clone());
        if let Some(c) = p.get("code").and_then(Value::as_str) {
            codes.insert(c.to_string());
        }
    }
    let mut codes_v: Vec<String> = codes.into_iter().collect();
    codes_v.sort();
    let latest = store::latest_kline_many(state, &codes_v).await?;
    let series_map = crate::store::load_factor_series(&state.db, &codes_v)
        .await
        .unwrap_or_default();
    let mut views = Vec::new();
    let mut pick_views = HashMap::new();
    let mut all_returns = Vec::new();
    let mut total_picks = 0usize;
    for r in runs {
        let mut rv = store::run_view(r);
        let rid = r.get("id").and_then(Value::as_i64).unwrap_or(0);
        let empty = Vec::new();
        let (pv, st) = enrich_picks(by_run.get(&rid).unwrap_or(&empty), &latest, &series_map);
        if let Value::Object(ref mut obj) = rv {
            obj.insert("stats".into(), Value::Object(st));
        }
        for p in &pv {
            if let Some(ret) = p.get("return_pct").and_then(Value::as_f64) {
                all_returns.push(ret);
            }
        }
        total_picks += pv.len();
        pick_views.insert(rid, pv);
        views.push(rv);
    }
    let mut overall = Map::new();
    overall.insert("runs".into(), json!(runs.len()));
    overall.insert("pick_count".into(), json!(total_picks));
    overall.insert("priced_count".into(), json!(all_returns.len()));
    if !all_returns.is_empty() {
        for (k, v) in summarize(&all_returns, "") {
            overall.insert(k, v);
        }
    }
    Ok((views, pick_views, overall))
}

async fn manual_trade_date(state: &AppState) -> AppResult<String> {
    let today = store::today_text();
    let status = match store::is_trading_day(state, &today).await? {
        Some(v) => Some(v),
        None => store::latest_open_day_on_or_before(state, &today)
            .await?
            .map(|latest| latest == today),
    };
    if status == Some(false) {
        return Ok(store::latest_open_day_on_or_before(state, &today)
            .await?
            .unwrap_or(today));
    }
    Ok(today)
}

fn run_map_base(
    sub: &RowMap,
    trade_date: &str,
    attempts: i64,
    started: &str,
) -> Map<String, Value> {
    let mut run = Map::new();
    run.insert(
        "subscription_id".into(),
        json!(sub.get("id").and_then(Value::as_i64).unwrap_or(0)),
    );
    run.insert("trade_date".into(), json!(trade_date));
    run.insert(
        "question".into(),
        sub.get("question").cloned().unwrap_or(json!("")),
    );
    run.insert(
        "query_type".into(),
        sub.get("query_type").cloned().unwrap_or(json!("stock")),
    );
    run.insert("attempts".into(), json!(attempts));
    run.insert("started_at".into(), json!(started));
    run
}

async fn execute_subscription(
    state: &AppState,
    sub: &RowMap,
    trade_date: &str,
) -> AppResult<Value> {
    let sid = sub.get("id").and_then(Value::as_i64).unwrap_or(0);
    let existing = store::get_run_by_date(state, sid, trade_date).await?;
    let attempts = existing
        .as_ref()
        .map(|e| e.get("attempts").and_then(Value::as_i64).unwrap_or(0))
        .unwrap_or(0);
    let attempts = if attempts > 0 { attempts + 1 } else { 1 };
    let started = store::now_text();
    let qbody = json!({
        "question": sub.get("question").cloned().unwrap_or(json!("")),
        "query_type": sub.get("query_type").cloned().unwrap_or(json!("stock")),
        "page": 1, "per_page": 100, "refresh": true
    });
    let mut run = run_map_base(sub, trade_date, attempts, &started);
    match query(state, &qbody).await {
        Err(e) => {
            run.insert("status".into(), json!("failed"));
            run.insert("message".into(), json!(e.message()));
            run.insert("row_count".into(), json!(0));
            run.insert("picked_count".into(), json!(0));
            run.insert("finished_at".into(), json!(store::now_text()));
            let run_id = store::save_run(state, &run, &[]).await?;
            run.insert("id".into(), json!(run_id));
            Ok(store::run_view(&run))
        }
        Ok(res) => {
            let row_count = res.get("row_count").and_then(Value::as_i64).unwrap_or(0);
            let rows = res
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let (status, message, picks): (&str, Option<String>, Vec<Map<String, Value>>) =
                if row_count > MAX_SUBSCRIPTION_PICKS {
                    ("too_large", Some(too_large_message(row_count)), vec![])
                } else if row_count == 0 || rows.is_empty() {
                    ("empty", Some("当日没有符合条件的股票".into()), vec![])
                } else {
                    let picks = picks_from_rows(&rows);
                    if picks.is_empty() {
                        (
                            "empty",
                            Some("问财返回了结果，但未识别到股票代码".into()),
                            vec![],
                        )
                    } else if (picks.len() as i64) < row_count {
                        (
                            "success",
                            Some(format!(
                                "共命中 {row_count} 只，本次记录 {} 只（部分行未识别到股票代码）",
                                picks.len()
                            )),
                            picks,
                        )
                    } else {
                        ("success", None, picks)
                    }
                };
            run.insert("status".into(), json!(status));
            if let Some(m) = &message {
                run.insert("message".into(), json!(m));
            }
            run.insert("row_count".into(), json!(row_count));
            run.insert("picked_count".into(), json!(picks.len()));
            let finished = store::now_text();
            run.insert("finished_at".into(), json!(finished));
            let now = store::now_text();
            let full: Vec<Value> = picks
                .into_iter()
                .map(|mut p| {
                    p.insert("subscription_id".into(), json!(sid));
                    p.insert("trade_date".into(), json!(trade_date));
                    p.insert("created_at".into(), json!(now));
                    Value::Object(p)
                })
                .collect();
            let run_id = store::save_run(state, &run, &full).await?;
            run.insert("id".into(), json!(run_id));
            Ok(store::run_view(&run))
        }
    }
}

pub async fn run_subscription(state: &AppState, user_id: i64, sid: i64) -> AppResult<Value> {
    let sub = owned_subscription(state, user_id, sid).await?;
    let trade_date = manual_trade_date(state).await?;
    let run = execute_subscription(state, &sub, &trade_date).await?;
    Ok(json!({"run": run}))
}

pub async fn subscription_detail(state: &AppState, user_id: i64, sid: i64) -> AppResult<Value> {
    let sub = owned_subscription(state, user_id, sid).await?;
    let runs = store::list_runs(state, sid, 60).await?;
    let run_ids: Vec<i64> = runs
        .iter()
        .filter(|r| r.get("picked_count").and_then(Value::as_i64).unwrap_or(0) > 0)
        .filter_map(|r| r.get("id").and_then(Value::as_i64))
        .collect();
    let mut picks = Vec::new();
    if !run_ids.is_empty() {
        let ph = vec!["?"; run_ids.len()].join(",");
        let binds: Vec<crate::db::DbVal> =
            run_ids.iter().map(|i| crate::db::DbVal::Int(*i)).collect();
        picks = crate::db::fetch_all(
            &state.db,
            &format!(
                "SELECT * FROM wencai_subscription_pick WHERE run_id IN ({ph}) ORDER BY run_id, id"
            ),
            &binds,
        )
        .await?;
    }
    let (views, _, overall) = build_run_views(state, &runs, &picks).await?;
    Ok(
        json!({"subscription": store::subscription_view(&sub), "runs": views, "stats": Value::Object(overall)}),
    )
}

pub async fn run_detail(state: &AppState, user_id: i64, sid: i64, rid: i64) -> AppResult<Value> {
    let _ = owned_subscription(state, user_id, sid).await?;
    let Some(run) = store::get_run(state, sid, rid).await? else {
        return Err(AppError::not_found("运行记录不存在"));
    };
    let picks = store::list_picks(state, rid).await?;
    let runs = vec![run];
    let (mut views, mut pick_views, _) = build_run_views(state, &runs, &picks).await?;
    let run_view = views.pop().unwrap_or(Value::Null);
    let pv = pick_views.remove(&rid).unwrap_or_default();
    Ok(json!({"run": run_view, "picks": pv}))
}

pub async fn run_due_subscriptions(state: &AppState) {
    let today = store::today_text();
    let status = match store::is_trading_day(state, &today).await {
        Ok(Some(v)) => Some(v),
        _ => match store::latest_open_day_on_or_before(state, &today).await {
            Ok(Some(latest)) => Some(latest == today),
            _ => None,
        },
    };
    if status == Some(false) {
        return;
    }
    let subs = match store::list_enabled_subscriptions(state).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("wencai: 策略订阅循环异常：{}", e.message());
            return;
        }
    };
    let now = crate::time::now_cn();
    for sub in subs {
        let sid = sub.get("id").and_then(Value::as_i64).unwrap_or(0);
        if let Ok(Some(existing)) = store::get_run_by_date(state, sid, &today).await {
            let st = existing.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(st, "success" | "empty" | "too_large") {
                continue;
            }
            let attempts = existing
                .get("attempts")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if attempts >= 3 {
                continue;
            }
            let finished = existing
                .get("finished_at")
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Ok(prev) = chrono::NaiveDateTime::parse_from_str(finished, "%Y-%m-%d %H:%M:%S") {
                let prev_cn = prev - chrono::Duration::hours(8);
                if now.naive_utc() - prev_cn < chrono::Duration::minutes(15) {
                    continue;
                }
            }
        }
        if let Err(e) = execute_subscription(state, &sub, &today).await {
            tracing::warn!(
                "问财订阅 #{} 运行失败: {}",
                sid,
                e.message().chars().take(200).collect::<String>()
            );
        }
    }
}

pub fn normalize_factor_events_compat(ev: &[(String, f64)]) -> Vec<(String, f64)> {
    FactorSeries::new(ev).events()
}

pub fn _keep_adjust() -> Option<f64> {
    adjust::round_price(Some(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_validation_and_cache_key_match_python() {
        let body = json!({"question": "  今日涨停\t封单额大于1亿  ", "query_type": "STOCK", "page": "2", "per_page": 500});
        let n = normalize_request(&body).unwrap();
        assert_eq!(n.question, "今日涨停 封单额大于1亿");
        assert_eq!(n.query_type, "stock");
        assert_eq!(n.page, 2);
        assert_eq!(n.per_page, 100);
        assert_eq!(cache_key(&n), "api:wencai/query:2c5b8660e1ace947d10771e5");
        assert_eq!(
            normalize_request(&json!({"question": ""}))
                .unwrap_err()
                .message(),
            "请输入选股问句，例如「今日涨停，封单额大于1亿」"
        );
        assert_eq!(
            normalize_request(&json!({"question": "x", "query_type": "bad"}))
                .unwrap_err()
                .message(),
            "不支持的查询类型，仅支持 stock（A股）、zhishu（指数）、fund（基金）"
        );
        assert_eq!(
            normalize_request(&json!({"question": "x", "sort_key": "a", "sort_order": "up"}))
                .unwrap_err()
                .message(),
            "排序方向仅支持 asc 或 desc"
        );
        assert!(
            normalize_request(&json!({"question": "x", "sort_key": "k".repeat(81)}))
                .unwrap()
                .sort_key
                .is_empty()
        );
    }

    #[test]
    fn wround_half_away_from_zero() {
        assert_eq!(wround(2.345, 2), 2.35);
        assert_eq!(wround(-2.345, 2), -2.35);
    }

    #[test]
    fn picks_extract_codes_and_round_stats() {
        let rows = vec![
            json!({"股票代码": "600000.SH", "股票简称": "浦发银行", "最新价": "10.5", "最新涨跌幅": "1.2%"}),
            json!({"股票代码": "600000.SH", "股票简称": "重复"}),
        ];
        let picks = picks_from_rows(&rows);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0]["code"], "600000");
        let st = summarize(&[1.0, -2.0, 0.0], "20260101");
        assert_eq!(st["win_rate"], json!(33.33));
        assert_eq!(st["latest_date"], json!("20260101"));
    }
}
