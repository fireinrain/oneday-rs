//! 股票代码规范化与市场范围过滤（对齐 Python `app/data/codes.py`）。
//!
//! 系统只处理沪深 A 股 / 场内基金 / 可转债，不处理北交所（代码前缀 4/8/92 或 `.BJ`）。
//! 所有抓取、落库、接口入参、读路径统一调用这里，不再各自手写前缀判断。
use serde_json::{Map, Value};

pub const BJ_PREFIXES: [&str; 3] = ["4", "8", "92"];
/// 接口拒绝北交所股票时的统一 400 文案。
pub const BJ_REJECT: &str = "不支持北交所股票（4/8/92 开头），系统已排除北交所";

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        other => other.to_string(),
    }
}

/// 把 `920001.BJ` / `bj920001` / `SH600000` 归一成 6 位代码字符串。
pub fn normalize_code(code: &str) -> String {
    let s = code.trim();
    if s.is_empty() {
        return String::new();
    }
    let mut up = s.to_ascii_uppercase();
    for suffix in [".BJ", ".SH", ".SZ"] {
        if up.ends_with(suffix) {
            up.truncate(up.len() - suffix.len());
            break;
        }
    }
    for prefix in ["SH", "SZ", "BJ"] {
        if up.starts_with(prefix) && up.len() == 8 {
            up = up[2..].to_string();
            break;
        }
    }
    up.trim().to_string()
}

pub fn normalize_code_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        other => normalize_code(&value_to_string(other)),
    }
}

/// 是否北交所证券代码（兼容 `920001` / `920001.BJ` / `bj920001`）。
pub fn is_bj_code(code: &str) -> bool {
    let c = normalize_code(code);
    BJ_PREFIXES.iter().any(|p| c.starts_with(p))
}

/// 是否带北交所标记的 ts_code（后缀 `.BJ` 或代码前缀命中）。
pub fn is_bj_ts_code(ts_code: &str) -> bool {
    let raw = ts_code.trim().to_ascii_uppercase();
    if raw.ends_with(".BJ") {
        return true;
    }
    is_bj_code(&raw)
}

pub fn is_bj_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        other => is_bj_ts_code(&value_to_string(other)),
    }
}

/// 行是否命中任一指定代码列的北交所条件（默认 `code`）。
pub fn row_is_bj(row: &Map<String, Value>, keys: &[&str]) -> bool {
    if keys.is_empty() {
        return row.get("code").map(is_bj_value).unwrap_or(false);
    }
    keys.iter()
        .any(|k| row.get(*k).map(is_bj_value).unwrap_or(false))
}

/// 从待落库行中剔除命中北交所的行（保持原顺序）。
pub fn drop_bj_rows(rows: Vec<Map<String, Value>>, keys: &[&str]) -> Vec<Map<String, Value>> {
    rows.into_iter().filter(|r| !row_is_bj(r, keys)).collect()
}

/// 原地过滤行数组。
pub fn retain_non_bj_rows(rows: &mut Vec<Map<String, Value>>, keys: &[&str]) {
    rows.retain(|r| !row_is_bj(r, keys));
}

/// SQL 侧直接判定“非北交所代码”的条件（用于聚合/计数/分页查询，避免旧库脏行参与）。
/// `col` 为内部固定列名，不得传入用户输入。
pub fn non_bj_sql_condition(col: &str) -> String {
    let expr = format!("UPPER(TRIM(COALESCE({col}, '')))");
    format!(
        "({expr} NOT LIKE '4%' AND {expr} NOT LIKE '8%' AND {expr} NOT LIKE '92%' \
         AND {expr} NOT LIKE '%.BJ' AND {expr} NOT LIKE 'BJ%')"
    )
}

/// 过滤掉北交所代码，返回去重后的非北交所代码列表（保留原顺序）。
pub fn drop_bj_codes<I, S>(codes: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for c in codes {
        let s = c.as_ref().trim();
        if s.is_empty() || is_bj_code(s) || !seen.insert(s.to_string()) {
            continue;
        }
        out.push(s.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize_and_detect_bj() {
        assert_eq!(normalize_code("920001.BJ"), "920001");
        assert_eq!(normalize_code("bj920001"), "920001");
        assert_eq!(normalize_code("SH600000"), "600000");
        assert!(is_bj_code("430047"));
        assert!(is_bj_code("830799"));
        assert!(is_bj_code("920001.BJ"));
        assert!(is_bj_ts_code("920001.BJ"));
        assert!(!is_bj_code("600000"));
        assert!(!is_bj_code("900901"));
        assert!(!is_bj_ts_code("600000.SH"));
    }

    #[test]
    fn drop_rows_checks_all_requested_keys() {
        let rows = vec![
            Map::from_iter([("code".to_string(), json!("600000"))]),
            Map::from_iter([("code".to_string(), json!("920001"))]),
            Map::from_iter([
                ("code".to_string(), json!("113001")),
                ("stock_code".to_string(), json!("830799.BJ")),
            ]),
        ];
        let kept = drop_bj_rows(rows.clone(), &["code", "stock_code"]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].get("code").unwrap(), "600000");
        assert_eq!(drop_bj_rows(rows, &[]).len(), 2);
    }

    #[test]
    fn sql_condition_excludes_bj_forms() {
        let c = non_bj_sql_condition("code");
        assert!(c.contains("NOT LIKE '4%'"));
        assert!(c.contains("NOT LIKE '8%'"));
        assert!(c.contains("NOT LIKE '92%'"));
        assert!(c.contains("NOT LIKE '%.BJ'"));
        assert!(c.contains("NOT LIKE 'BJ%'"));
    }

    #[test]
    fn drop_codes_filters_and_dedups() {
        assert_eq!(
            drop_bj_codes(["600000", "920001", " 600000 ", "", "000001.SZ", "BJ830799"]),
            vec!["600000", "000001.SZ"]
        );
    }
}
