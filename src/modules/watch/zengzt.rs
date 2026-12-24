//! 曾涨停观察：基于炸板池（break_pool）的最近 15 交易日滚动观察。
use std::collections::{HashMap, HashSet};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::error::AppResult;
use crate::security::AuthUser;
use crate::state::AppState;
use crate::store;

use super::cached_ok;

const WINDOW: i64 = 15; // 观察期 = 最近 15 个交易日
const RECENT_SLOTS: usize = 8; // 0~7 单列成档，8~14 收进「更早」档
const SLOT_LABELS: [&str; 9] = [
    "今日曾涨停",
    "昨日曾涨停",
    "前天曾涨停",
    "大前天曾涨停",
    "4天前曾涨停",
    "5天前曾涨停",
    "6天前曾涨停",
    "7天前曾涨停",
    "更早(8-15日)曾涨停",
];

pub fn router() -> Router<AppState> {
    Router::new().route("/api/zengzt/pool", get(pool))
}

fn empty_payload() -> Value {
    json!({
        "items": [],
        "slots": (0..SLOT_LABELS.len()).map(|i| json!({"slot": i, "label": SLOT_LABELS[i], "count": 0})).collect::<Vec<_>>(),
        "as_of": null,
        "trading_days": [],
    })
}

async fn pool(State(state): State<AppState>, user: AuthUser) -> AppResult<Json<Value>> {
    user.require_perm("watchlist:write")?;
    cached_pool(&state).await
}

/// 构建观察池（供路由与测试复用）。
pub async fn build_pool(state: &AppState, today: &str) -> AppResult<Value> {
    let days = store::recent_trading_days(&state.db, today, WINDOW).await?;
    if days.is_empty() {
        return Ok(empty_payload());
    }
    let day_index: HashMap<&str, usize> = days
        .iter()
        .enumerate()
        .map(|(i, d)| (d.as_str(), i))
        .collect();
    let start = days.last().cloned().unwrap_or_default();
    let end = days.first().cloned().unwrap_or_default();
    let rows = store::get_pool(&state.db, "break", &start, &end).await?;

    // 同一只票多次曾涨停：保留最近一次（date 最大）的快照，次数单独累计。
    let mut latest: HashMap<String, crate::db::RowMap> = HashMap::new();
    let mut times: HashMap<String, i64> = HashMap::new();
    for r in rows {
        let code = r
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if code.is_empty() {
            continue;
        }
        *times.entry(code.clone()).or_insert(0) += 1;
        let cur_date = r.get("date").and_then(Value::as_str).unwrap_or("");
        let replace = latest
            .get(&code)
            .map(|prev| cur_date > prev.get("date").and_then(Value::as_str).unwrap_or(""))
            .unwrap_or(true);
        if replace {
            latest.insert(code, r);
        }
    }

    let mut items: Vec<Value> = Vec::new();
    for (code, r) in &latest {
        let zt_date = r.get("date").and_then(Value::as_str).unwrap_or("");
        let idx = day_index.get(zt_date).copied();
        // 日历空洞里出现的日期兜到「更早」档
        let slot = match idx {
            Some(i) if i < RECENT_SLOTS => i,
            _ => RECENT_SLOTS,
        };
        items.push(json!({
            "code": code,
            "name": r.get("name").and_then(Value::as_str).unwrap_or(""),
            "slot": slot,
            "slot_label": SLOT_LABELS[slot],
            "zt_date": zt_date,
            "days_ago": idx,
            "times": times.get(code).copied().unwrap_or(1),
            "pct": r.get("pct").cloned().unwrap_or(Value::Null),
            "price": r.get("price").cloned().unwrap_or(Value::Null),
            "limit_price": r.get("limit_price").cloned().unwrap_or(Value::Null),
            "amount": r.get("amount").cloned().unwrap_or(Value::Null),
            "turnover": r.get("turnover").cloned().unwrap_or(Value::Null),
            "first_seal": r.get("first_seal").cloned().unwrap_or(Value::Null),
            "break_count": r.get("break_count").cloned().unwrap_or(Value::Null),
            "amplitude": r.get("amplitude").cloned().unwrap_or(Value::Null),
            "industry": r.get("industry").cloned().unwrap_or(Value::Null),
        }));
    }

    // 同档内按曾涨停日期倒序，再按代码排，保证顺序稳定
    items.sort_by(|a, b| {
        let slot = |x: &Value| x["slot"].as_u64().unwrap_or(0);
        let dk = |x: &Value| {
            let d = x["zt_date"].as_str().unwrap_or("");
            if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()) {
                -d.parse::<i64>().unwrap_or(0)
            } else {
                0
            }
        };
        let code = |x: &Value| x["code"].as_str().unwrap_or("").to_string();
        (slot(a), dk(a), code(a)).cmp(&(slot(b), dk(b), code(b)))
    });

    let slots: Vec<Value> = (0..SLOT_LABELS.len())
        .map(|i| {
            json!({
                "slot": i,
                "label": SLOT_LABELS[i],
                "count": items.iter().filter(|x| x["slot"].as_u64() == Some(i as u64)).count(),
            })
        })
        .collect();

    Ok(json!({
        "items": items,
        "slots": slots,
        "as_of": end,
        "trading_days": days,
    }))
}

// 路由层按原 `@cached(ttl=300)` 缓存完整成功信封。
async fn cached_pool(state: &AppState) -> AppResult<Json<Value>> {
    cached_ok(state, "api:zengzt", "pool", json!({}), 300, || async {
        build_pool(state, &crate::time::today_ymd()).await
    })
    .await
}

/// 供外部（调度/测试）判断槽位集合是否覆盖全部标签。
pub fn slot_labels() -> HashSet<&'static str> {
    SLOT_LABELS.iter().copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_labels_unique() {
        assert_eq!(slot_labels().len(), 9);
        let _ = crate::error::AppError::not_found("x");
    }
}
