//! 问财上游客户端（对齐 pywencai 0.13.1 的取数/分页协议）。
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

#[derive(Debug)]
pub struct UpstreamError {
    pub status: u16,
    pub message: String,
}

impl UpstreamError {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

pub struct UpstreamData {
    pub total: Option<i64>,
    pub column_meta: BTreeMap<String, Value>,
    pub column_order: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
}

const ROBOT_URL: &str = "https://www.iwencai.com/unifiedwap/unified-wap/v2/result/get-robot-data";
const DATALIST_URL: &str = "https://www.iwencai.com/gateway/urp/v7/landing/getDataList";
const WARMUP_URL: &str = "https://www.iwencai.com/screener";

fn robot_url() -> String {
    env_str("WENCAI_ROBOT_URL", ROBOT_URL)
}
fn datalist_url() -> String {
    env_str("WENCAI_DATALIST_URL", DATALIST_URL)
}
fn warmup_url() -> String {
    env_str("WENCAI_WARMUP_URL", WARMUP_URL)
}
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const ADD_INFO: &str =
    r#"{"urp":{"scene":1,"company":1,"business":1},"contentType":"json","searchInfo":true}"#;
const LOG_INFO: &str = r#"{"input_type":"click"}"#;

fn env_str(k: &str, default: &str) -> String {
    std::env::var(k)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

#[derive(Clone)]
pub struct WencaiSettings {
    pub cookie: String,
    pub proxy_url: String,
    pub timeout_sec: u64,
    pub min_interval_ms: i64,
    pub max_retries: i64,
}
static SETTINGS: OnceLock<WencaiSettings> = OnceLock::new();

pub fn init_settings(s: WencaiSettings) {
    let _ = SETTINGS.set(s);
}

fn settings() -> WencaiSettings {
    SETTINGS.get().cloned().unwrap_or(WencaiSettings {
        cookie: String::new(),
        proxy_url: String::new(),
        timeout_sec: 25,
        min_interval_ms: 500,
        max_retries: 1,
    })
}

fn cfg_or_env(env_key: &str, configured: &str) -> String {
    std::env::var(env_key)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| configured.to_string())
}

fn timeout_sec() -> u64 {
    let s = settings();
    cfg_or_env("WENCAI_TIMEOUT_SEC", &s.timeout_sec.to_string())
        .parse()
        .unwrap_or(s.timeout_sec)
        .max(1)
}

fn max_retries() -> i64 {
    let s = settings();
    cfg_or_env("WENCAI_MAX_RETRIES", &s.max_retries.to_string())
        .parse::<i64>()
        .unwrap_or(s.max_retries)
        .max(0)
}

struct Throttle {
    last: Option<Instant>,
}
static THROTTLE: OnceLock<Mutex<Throttle>> = OnceLock::new();

async fn throttle() {
    let s = settings();
    let ms: i64 = cfg_or_env("WENCAI_MIN_INTERVAL_MS", &s.min_interval_ms.to_string())
        .parse()
        .unwrap_or(s.min_interval_ms)
        .max(0);
    let interval = Duration::from_millis(ms as u64);
    let wait = {
        let m = THROTTLE.get_or_init(|| Mutex::new(Throttle { last: None }));
        let g = m.lock().unwrap();
        g.last.and_then(|t| interval.checked_sub(t.elapsed()))
    };
    if let Some(w) = wait {
        tokio::time::sleep(w).await;
    }
    let m = THROTTLE.get_or_init(|| Mutex::new(Throttle { last: None }));
    m.lock().unwrap().last = Some(Instant::now());
}

struct Session {
    cookie: String,
    warmed: Instant,
    other_uid: String,
    server_time: i64,
}
static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
static PROXY_CLIENT: OnceLock<Mutex<Option<(String, reqwest::Client)>>> = OnceLock::new();

fn http_client() -> Result<reqwest::Client, String> {
    let s = settings();
    let proxy = cfg_or_env("WENCAI_PROXY_URL", &s.proxy_url);
    if proxy.is_empty() {
        return reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_sec()))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("问财查询失败，请稍后重试：{e}"));
    }
    let m = PROXY_CLIENT.get_or_init(|| Mutex::new(None));
    let mut g = m.lock().unwrap();
    if let Some((p, c)) = g.as_ref() {
        if p == &proxy {
            return Ok(c.clone());
        }
    }
    let c = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_sec()))
        .proxy(reqwest::Proxy::all(&proxy).map_err(|e| format!("代理配置无效：{e}"))?)
        .build()
        .map_err(|e| format!("问财查询失败，请稍后重试：{e}"))?;
    *g = Some((proxy, c.clone()));
    Ok(c)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

async fn ensure_session(client: &reqwest::Client) -> Result<(String, String, i64), String> {
    let s = settings();
    let cookie_cfg = cfg_or_env("WENCAI_COOKIE", &s.cookie);
    {
        let m = SESSION.get_or_init(|| Mutex::new(None));
        let g = m.lock().unwrap();
        if let Some(s) = g.as_ref() {
            if s.cookie == cookie_cfg && s.warmed.elapsed() < Duration::from_secs(600) {
                return Ok((s.other_uid.clone(), cookie_cfg, s.server_time));
            }
        }
    }
    let mut other_uid = String::new();
    let mut server_time = now_unix();
    if let Ok(resp) = client
        .get(warmup_url())
        .header("User-Agent", UA)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .send()
        .await
    {
        let headers = resp.headers().clone();
        if let Some(scs) = headers.get("set-cookie") {
            for v in scs.to_str().unwrap_or("").split(',') {
                if let Some(idx) = v.find("other_uid=") {
                    let rest = &v[idx + 10..];
                    let val = rest.split(';').next().unwrap_or("").trim();
                    if !val.is_empty() {
                        other_uid = val.to_string();
                    }
                }
            }
        }
        let text = resp.text().await.unwrap_or_default();
        let re_time = regex::Regex::new(r"TOKEN_SERVER_TIME\s*=\s*([\d.]+)").ok();
        if let Some(c) = re_time.and_then(|r| r.captures(&text)) {
            if let Some(m) = c.get(1) {
                if let Ok(f) = m.as_str().parse::<f64>() {
                    server_time = f as i64;
                }
            }
        }
        let re_uid = regex::Regex::new(r#"other_uid=([^;"'\s]+)"#).ok();
        if let Some(c) = re_uid.and_then(|r| r.captures(&text)) {
            if let Some(m) = c.get(1) {
                other_uid = m.as_str().to_string();
            }
        }
    }
    if other_uid.is_empty() {
        other_uid = format!("Ths_iwencai_Xuangu_{}", uuid_like());
    }
    let m = SESSION.get_or_init(|| Mutex::new(None));
    *m.lock().unwrap() = Some(Session {
        cookie: cookie_cfg.clone(),
        warmed: Instant::now(),
        other_uid: other_uid.clone(),
        server_time,
    });
    Ok((other_uid, cookie_cfg, server_time))
}

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:032x}", n)
}

fn djb_hash(s: &str) -> u32 {
    let mut h: u32 = 0;
    for ch in s.chars() {
        h = (h.wrapping_mul(31)).wrapping_add(ch as u32);
    }
    h
}

fn base64_custom(data: &[u8]) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let n = data.len();
    let mut i = 0;
    while i < n {
        let a = data[i] as u32;
        let b = if i + 1 < n { data[i + 1] as u32 } else { 0 };
        let c = if i + 2 < n { data[i + 2] as u32 } else { 0 };
        let tri = (a << 16) | (b << 8) | c;
        out.push(ALPHA[((tri >> 18) & 63) as usize] as char);
        out.push(ALPHA[((tri >> 12) & 63) as usize] as char);
        if i + 1 < n {
            out.push(ALPHA[((tri >> 6) & 63) as usize] as char);
        }
        if i + 2 < n {
            out.push(ALPHA[(tri & 63) as usize] as char);
        }
        i += 3;
    }
    out
}

/// 18 字段指纹编码（对齐 pywencai hexin.encode）。
fn encode_fields(fields: &[u32; 18]) -> String {
    let widths: [u32; 18] = [4, 4, 4, 4, 1, 1, 1, 3, 2, 2, 2, 2, 2, 2, 2, 4, 2, 1];
    let mut raw: Vec<u8> = Vec::new();
    for (v, width) in fields.iter().zip(widths.iter()) {
        let f = *v;
        for k in (0..*width).rev() {
            raw.push(((f >> (8 * k)) & 255) as u8);
        }
    }
    let mut u: u32 = 0;
    for b in &raw {
        u = (u.wrapping_shl(5).wrapping_sub(u)).wrapping_add(*b as u32);
    }
    let cs = (u & 255) as u8;
    let mut outp: Vec<u8> = vec![3, cs];
    let mut c: u32 = cs as u32;
    for b in &raw {
        outp.push((*b) ^ ((c & 255) as u8));
        c = !(131u32.wrapping_mul(c));
    }
    base64_custom(&outp)
}

/// 生成 hexin-v 指纹 token（对齐 pywencai hexin.get_token）。
fn make_token(server_time: i64) -> String {
    let now_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut rnd = (now_nanos as u32) ^ ((now_nanos >> 32) as u32) ^ 0x9e37_79b9;
    rnd ^= rnd << 13;
    rnd ^= rnd >> 17;
    rnd ^= rnd << 5;
    let client_time = (now_nanos / 1_000_000_000) as u32;
    let fields: [u32; 18] = [
        rnd,
        server_time as u32,
        client_time,
        djb_hash(UA),
        1,
        10,
        5,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        3,
    ];
    encode_fields(&fields)
}

fn find_components(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Object(m) => {
            if let Some(arr) = m.get("components").and_then(Value::as_array) {
                out.extend(arr.iter().cloned());
            }
            for val in m.values() {
                find_components(val, out);
            }
        }
        Value::Array(a) => {
            for val in a {
                find_components(val, out);
            }
        }
        Value::String(s) if (s.starts_with('{') || s.starts_with('[')) && s.len() < 5_000_000 => {
            if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                find_components(&parsed, out);
            }
        }
        _ => {}
    }
}

fn walk_status(v: &Value, out: &mut Vec<(Option<i64>, Option<String>)>) {
    match v {
        Value::Object(m) => {
            if let Some(sc) = m.get("status_code") {
                let code = sc
                    .as_i64()
                    .or_else(|| sc.as_str().and_then(|x| x.parse().ok()));
                let msg = m
                    .get("status_msg")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if code.is_some() {
                    out.push((code, msg));
                }
            }
            for val in m.values() {
                walk_status(val, out);
            }
        }
        Value::Array(a) => {
            for val in a {
                walk_status(val, out);
            }
        }
        Value::String(s) if (s.starts_with('{') || s.starts_with('[')) && s.len() < 5_000_000 => {
            if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                walk_status(&parsed, out);
            }
        }
        _ => {}
    }
}

fn any_datas(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Object(m) => {
            if let Some(arr) = m.get("datas").and_then(Value::as_array) {
                return Some(arr.clone());
            }
            for val in m.values() {
                if let Some(x) = any_datas(val) {
                    return Some(x);
                }
            }
            None
        }
        Value::Array(a) => {
            for val in a {
                if let Some(x) = any_datas(val) {
                    return Some(x);
                }
            }
            None
        }
        Value::String(s) => {
            if (s.starts_with('{') || s.starts_with('[')) && s.len() < 5_000_000 {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    return any_datas(&parsed);
                }
            }
            None
        }
        _ => None,
    }
}

fn map_http(code: u16, text: &str) -> UpstreamError {
    if code == 403 || text.contains("风控") {
        return upstream_error(resp_status(403), text);
    }
    let low = text.to_lowercase();
    if low.contains("403") || low.contains("风控") || low.contains("anti") {
        return UpstreamError::new(429, "问财拒绝了本次请求（触发访问限制），请稍后重试；如已配置 WENCAI_COOKIE 请确认 Cookie 仍然有效");
    }
    UpstreamError::new(502, "问财接口暂时不可用（HTTP 403），请稍后重试")
}

fn resp_status(_c: u16) -> u16 {
    429
}

fn upstream_error(code: u16, _raw: &str) -> UpstreamError {
    let msg = if code == 403 {
        "问财拒绝了本次请求（触发访问限制），请稍后重试；如已配置 WENCAI_COOKIE 请确认 Cookie 仍然有效"
    } else {
        "问财查询失败，请稍后重试"
    };
    UpstreamError::new(429, msg)
}

pub fn map_error_text(text: &str) -> UpstreamError {
    let low = text.to_lowercase();
    if text.contains("没有解析到组件") || text.contains("未解析到组件") {
        return UpstreamError::new(
            502,
            "问财没有返回可识别的结果，可能问句无法解析或接口已变化",
        );
    }
    if low.contains("403") || text.contains("风控") || low.contains("anti") {
        return UpstreamError::new(429, "问财拒绝了本次请求（触发访问限制），请稍后重试；如已配置 WENCAI_COOKIE 请确认 Cookie 仍然有效");
    }
    if low.contains("401") || text.contains("要求登录") {
        return UpstreamError::new(
            429,
            "问财要求登录或拒绝了请求，请在服务端配置有效的 WENCAI_COOKIE 后重试",
        );
    }
    if low.contains("429") {
        return UpstreamError::new(429, "问财访问过于频繁，请稍后再试");
    }
    if text.contains("status_code=")
        || text.contains("无法识别")
        || text.contains("问财接口返回错误")
    {
        let cut: String = text.chars().take(120).collect();
        return UpstreamError::new(422, format!("问财无法处理该问句：{cut}"));
    }
    if let Ok(re) = regex::Regex::new(r"HTTP\s+(\d{3})") {
        if let Some(c) = re.captures(text) {
            return UpstreamError::new(
                502,
                format!("问财接口暂时不可用（HTTP {}），请稍后重试", &c[1]),
            );
        }
    }
    UpstreamError::new(502, "问财查询失败，请稍后重试")
}

pub async fn query_upstream(
    question: &str,
    query_type: &str,
    page: i64,
    per_page: i64,
    sort_key: &str,
    sort_order: &str,
) -> Result<UpstreamData, UpstreamError> {
    throttle().await;
    let client = http_client().map_err(|e| map_error_text(&e))?;
    let (rsh, cookie, server_time) = match ensure_session(&client).await {
        Ok(x) => x,
        Err(e) => return Err(map_error_text(&e)),
    };
    let token = make_token(server_time);
    let referer = format!(
        "https://www.iwencai.com/screener/result?w={}&querytype=stock&sign={}",
        url::form_urlencoded::byte_serialize(question.as_bytes()).collect::<String>(),
        now_unix() * 1000
    );
    let full_cookie = if cookie.is_empty() {
        format!("v={token}")
    } else {
        format!("{cookie}; v={token}")
    };
    let retries = max_retries().max(0) + 1;

    let mut robot_json: Option<Value> = None;
    for _ in 0..retries {
        let form = vec![
            ("source", "Ths_iwencai_Xuangu"),
            ("version", "2.0"),
            ("query_area", ""),
            ("block_list", ""),
            ("add_info", ADD_INFO),
            ("question", question),
            ("perpage", "10"),
            ("page", "1"),
            ("secondary_intent", query_type),
            ("log_info", LOG_INFO),
            ("rsh", rsh.as_str()),
        ];
        let resp = client
            .post(robot_url())
            .header("User-Agent", UA)
            .header("Accept", "application/json, text/plain, */*")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Origin", "https://www.iwencai.com")
            .header("Referer", &referer)
            .header("hexin-v", &token)
            .header("Cookie", &full_cookie)
            .form(&form)
            .send()
            .await;
        let resp = match resp {
            Ok(r) => r,
            Err(_) => continue,
        };
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if code == 403 {
            return Err(map_http(403, &text));
        }
        if code != 200 {
            continue;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                robot_json = Some(v);
                break;
            }
            Err(_) => continue,
        }
    }
    let Some(robot) = robot_json else {
        return Err(UpstreamError::new(
            502,
            "问财查询失败，请稍后重试；如频繁失败可检查 WENCAI_COOKIE 或代理配置",
        ));
    };
    let mut statuses = Vec::new();
    walk_status(&robot, &mut statuses);
    if let Some((Some(c), msg)) = statuses.first() {
        if *c != 0 {
            return Err(map_error_text(&format!(
                "问财接口返回错误 status_code={c}: {}",
                msg.as_deref().unwrap_or("")
            )));
        }
    }
    let mut comps = Vec::new();
    find_components(&robot, &mut comps);
    let table = comps
        .iter()
        .find(|c| c.get("show_type").and_then(Value::as_str) == Some("xuangu_tableV1"))
        .or_else(|| comps.first());
    let Some(comp) = table else {
        return Err(UpstreamError::new(
            502,
            "问财没有返回可识别的结果，可能问句无法解析或接口已变化",
        ));
    };
    let extra = comp.pointer("/data/meta/extra");
    let total = extra.and_then(|e| e.get("row_count")).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    let mut column_meta = BTreeMap::new();
    let mut meta_order: Vec<String> = Vec::new();
    if let Some(cols) = comp.pointer("/data/columns").and_then(Value::as_array) {
        for c in cols {
            if let Some(k) = c
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
            {
                if !meta_order.iter().any(|x| x == k) {
                    meta_order.push(k.to_string());
                }
                column_meta.insert(k.to_string(), c.clone());
            }
        }
    }
    let condition = extra
        .and_then(|e| e.get("condition"))
        .cloned()
        .unwrap_or(Value::Null);
    let comp_id = comp.get("cid").cloned().unwrap_or(Value::Null);
    let uuid = comp.get("puuid").cloned().unwrap_or(Value::Null);
    let footer_url = comp
        .pointer("/config/other_info/footer_info/url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut params: Vec<(String, String)> = Vec::new();
    if let Some(q) = footer_url.split_once('?').map(|x| x.1) {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let dk = url::form_urlencoded::parse(k.as_bytes())
                    .map(|(a, _)| a.to_string())
                    .collect::<String>();
                let dv = url::form_urlencoded::parse(v.as_bytes())
                    .map(|(a, _)| a.to_string())
                    .collect::<String>();
                params.push((dk, dv));
            }
        }
    }

    // 分页取数
    let mut form: Vec<(String, String)> = params;
    let put = |f: &mut Vec<(String, String)>, k: &str, v: String| {
        if let Some(e) = f.iter_mut().find(|(x, _)| x == k) {
            e.1 = v;
        } else {
            f.push((k.to_string(), v));
        }
    };
    put(&mut form, "perpage", per_page.clamp(1, 100).to_string());
    put(&mut form, "page", page.max(1).to_string());
    put(&mut form, "query_type", query_type.to_string());
    put(&mut form, "source", "Ths_iwencai_Xuangu".into());
    put(&mut form, "version", "2.0".into());
    put(&mut form, "add_info", ADD_INFO.into());
    put(&mut form, "log_info", LOG_INFO.into());
    put(&mut form, "secondary_intent", query_type.to_string());
    put(&mut form, "question", question.to_string());
    put(&mut form, "rsh", rsh.clone());
    if !condition.is_null() {
        put(
            &mut form,
            "condition",
            condition
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| condition.to_string()),
        );
    }
    if let Some(s) = comp_id.as_str() {
        put(&mut form, "comp_id", s.to_string());
    }
    if let Some(s) = uuid.as_str() {
        put(&mut form, "uuid", s.to_string());
    }
    if !sort_key.is_empty() {
        put(&mut form, "urp_sort_index", sort_key.to_string());
        put(&mut form, "urp_sort_way", sort_order.to_string());
    }

    let mut data_json: Option<Value> = None;
    for _ in 0..retries {
        let resp = client
            .post(datalist_url())
            .header("User-Agent", UA)
            .header("Accept", "application/json, text/plain, */*")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Origin", "https://www.iwencai.com")
            .header("Referer", &referer)
            .header("hexin-v", &token)
            .header("Cookie", &full_cookie)
            .form(&form)
            .send()
            .await;
        let resp = match resp {
            Ok(r) => r,
            Err(_) => continue,
        };
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if code == 403 {
            return Err(map_http(403, &text));
        }
        if code != 200 {
            continue;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                let mut st = Vec::new();
                walk_status(&v, &mut st);
                if let Some((Some(c), msg)) = st.first() {
                    if *c != 0 {
                        return Err(UpstreamError::new(
                            422,
                            format!(
                                "问财无法处理该问句：分页接口返回错误 status_code={c}: {}",
                                msg.as_deref().unwrap_or("")
                            ),
                        ));
                    }
                }
                data_json = Some(v);
                break;
            }
            Err(_) => continue,
        }
    }
    let Some(dj) = data_json else {
        return Err(UpstreamError::new(
            502,
            "问财查询失败，请稍后重试；如频繁失败可检查 WENCAI_COOKIE 或代理配置",
        ));
    };
    let rows_raw = any_datas(&dj).unwrap_or_default();
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    let mut row_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for r in rows_raw {
        if let Value::Object(m) = r {
            for k in m.keys() {
                row_keys.insert(k.clone());
            }
            rows.push(m);
        }
    }
    let mut column_order: Vec<String> = meta_order
        .iter()
        .filter(|k| row_keys.contains(*k))
        .cloned()
        .collect();
    for k in row_keys {
        if !column_order.contains(&k) {
            column_order.push(k);
        }
    }
    // 本地排序
    if !sort_key.is_empty() && !column_order.is_empty() {
        let matched = if column_order.iter().any(|c| c == sort_key) {
            Some(sort_key.to_string())
        } else {
            column_order
                .iter()
                .find(|c| c.starts_with(sort_key))
                .cloned()
        };
        if let Some(col) = matched {
            let asc = !matches!(sort_order, "desc" | "descend" | "false" | "0");
            rows.sort_by(|a, b| {
                let av = a.get(&col);
                let bv = b.get(&col);
                let an = av.and_then(num_of);
                let bn = bv.and_then(num_of);
                let ord = match (an, bn) {
                    (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => text_of(av).cmp(&text_of(bv)),
                };
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
    }
    Ok(UpstreamData {
        total,
        column_meta,
        column_order,
        rows,
    })
}

fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s
            .trim()
            .trim_end_matches('%')
            .replace(',', "")
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite()),
        _ => None,
    }
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(x) => x.to_string(),
    }
}

pub fn json_body<T: serde::Serialize>(v: &T) -> Value {
    json!(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexin_encode_matches_python_vector() {
        let ua_hash = djb_hash(UA);
        assert_eq!(ua_hash, 97803781);
        let fields: [u32; 18] = [
            305419896, 1700000000, 1700000001, ua_hash, 1, 10, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3,
        ];
        assert_eq!(
            encode_fields(&fields),
            "A4qYVQqT25bBb1c6tTLjmcYy23spew7VAP-CeRTDNl1oxyqB_Ate5dCP0onn"
        );
    }
    #[tokio::test]
    async fn upstream_query_with_offline_fixture() {
        use axum::{routing::get, routing::post, Json, Router};
        let comp = json!({
            "show_type": "xuangu_tableV1",
            "cid": "comp-1",
            "puuid": "uuid-1",
            "data": {
                "meta": {"extra": {"row_count": 1, "condition": "cond-1"}},
                "columns": [
                    {"key": "股票代码", "index_name": "股票代码", "type": "STR"},
                    {"key": "最新价", "index_name": "最新价", "type": "DOUBLE", "unit": "元"}
                ]
            },
            "config": {"other_info": {"footer_info": {"url": "http://iwencai.local/page?foo=1&bar=2"}}}
        });
        let content = json!({"components": [comp]}).to_string();
        let robot_body = json!({
            "status_code": 0,
            "data": {"answer": [{"txt": [{"content": content}]}]}
        });
        let datalist_body = json!({
            "status_code": 0,
            "data": {"answer": {"components": [{"data": {"datas": [
                {"股票代码": "600000", "股票简称": "浦发银行", "最新价": "10.50"}
            ]}}]}}
        });
        let app = Router::new()
            .route(
                "/screener",
                get(|| async {
                    (
                        [("set-cookie", "other_uid=offline_uid; Path=/")],
                        "TOKEN_SERVER_TIME=1700000000;",
                    )
                }),
            )
            .route(
                "/robot",
                post(move || {
                    let b = robot_body.clone();
                    async move { Json(b) }
                }),
            )
            .route(
                "/datalist",
                post(move || {
                    let b = datalist_body.clone();
                    async move { Json(b) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        std::env::set_var("WENCAI_WARMUP_URL", format!("{base}/screener"));
        std::env::set_var("WENCAI_ROBOT_URL", format!("{base}/robot"));
        std::env::set_var("WENCAI_DATALIST_URL", format!("{base}/datalist"));
        std::env::set_var("WENCAI_MIN_INTERVAL_MS", "0");
        std::env::remove_var("WENCAI_PROXY_URL");
        std::env::remove_var("WENCAI_COOKIE");
        let up = query_upstream("今日涨停", "stock", 1, 20, "", "")
            .await
            .unwrap();
        assert_eq!(up.total, Some(1));
        assert_eq!(
            up.column_order,
            vec![
                "股票代码".to_string(),
                "最新价".to_string(),
                "股票简称".to_string()
            ]
        );
        assert_eq!(up.rows.len(), 1);
        assert_eq!(
            up.rows[0].get("股票简称").and_then(Value::as_str),
            Some("浦发银行")
        );
        server.abort();
    }
}
