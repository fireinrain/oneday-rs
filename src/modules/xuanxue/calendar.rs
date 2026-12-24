//! 玄学日历基础常量与派生（对齐 `app/xuanxue/calendar.py` 的静态口径部分）。
//!
//! 完整的逐日要素（干支/纳音/建除/旬空/农历/节气）依赖 lunar-python 的纯 Rust 重写，
//! 见 `migration/modules/xuanxue.md`。

/// 五行相生：木→火→土→金→水→木
pub fn sheng(wx: &str) -> Option<&'static str> {
    match wx {
        "木" => Some("火"),
        "火" => Some("土"),
        "土" => Some("金"),
        "金" => Some("水"),
        "水" => Some("木"),
        _ => None,
    }
}

/// 五行相克：木→土→水→火→金→木
pub fn ke(wx: &str) -> Option<&'static str> {
    match wx {
        "木" => Some("土"),
        "土" => Some("水"),
        "水" => Some("火"),
        "火" => Some("金"),
        "金" => Some("木"),
        _ => None,
    }
}

pub const WX: [&str; 5] = ["木", "火", "土", "金", "水"];

pub fn gan_wx(gan: &str) -> Option<&'static str> {
    match gan {
        "甲" | "乙" => Some("木"),
        "丙" | "丁" => Some("火"),
        "戊" | "己" => Some("土"),
        "庚" | "辛" => Some("金"),
        "壬" | "癸" => Some("水"),
        _ => None,
    }
}

pub fn zhi_wx(zhi: &str) -> Option<&'static str> {
    match zhi {
        "子" => Some("水"),
        "丑" => Some("土"),
        "寅" | "卯" => Some("木"),
        "辰" => Some("土"),
        "巳" => Some("火"),
        "午" => Some("火"),
        "未" => Some("土"),
        "申" => Some("金"),
        "酉" => Some("金"),
        "戌" => Some("土"),
        "亥" => Some("水"),
        _ => None,
    }
}

/// 地支阴阳
pub fn zhi_yy(zhi: &str) -> Option<&'static str> {
    match zhi {
        "子" | "寅" | "辰" | "午" | "申" | "戌" => Some("阳"),
        "丑" | "卯" | "巳" | "未" | "酉" | "亥" => Some("阴"),
        _ => None,
    }
}

/// 建除十二神 → (吉凶, 仓位上限系数, 操作建议)
pub fn jianchu(shen: &str) -> Option<(&'static str, f64, &'static str)> {
    Some(match shen {
        "建" => ("吉", 0.95, "建:立也,宜新建仓"),
        "除" => ("吉", 0.90, "除:去也,宜调仓换股"),
        "满" => ("吉", 1.00, "满:盈也,宜重仓进攻"),
        "平" => ("平", 0.80, "平:平也,宜中性持盈"),
        "定" => ("吉", 0.90, "定:定也,宜守核心票"),
        "执" => ("平", 0.70, "执:执也,宜轻仓观察"),
        "破" => ("凶", 0.30, "破:破也,忌开新仓"),
        "危" => ("凶", 0.40, "危:危也,只宜减仓"),
        "成" => ("吉", 1.00, "成:成也,宜满仓主攻"),
        "收" => ("平", 0.85, "收:收也,宜获利了结"),
        "开" => ("吉", 0.95, "开:开也,宜开新仓"),
        "闭" => ("凶", 0.30, "闭:闭也,宜空仓防守"),
        _ => return None,
    })
}

/// 纳音 → 五行（与源表逐项一致，含源中的空值项 `泉水`）。
pub fn nayin_wx(nayin: &str) -> Option<&'static str> {
    Some(match nayin {
        "海中金" => "金",
        "炉中火" => "火",
        "大林木" => "木",
        "路旁土" => "土",
        "剑锋金" => "金",
        "山头火" => "火",
        "涧下水" => "水",
        "城头土" => "土",
        "白蜡金" => "金",
        "杨柳木" => "木",
        "泉水" => "",
        "井泉水" => "水",
        "长流水" => "水",
        "沙中金" => "金",
        "屋上土" => "土",
        "霹雳火" => "火",
        "山下火" => "火",
        "平地木" => "木",
        "壁上土" => "土",
        "金箔金" => "金",
        "覆灯火" => "火",
        "天河水" => "水",
        "大驿土" => "土",
        "钗钏金" => "金",
        "桑柘木" => "木",
        "大溪水" => "水",
        "沙中土" => "土",
        "天上火" => "火",
        "石榴木" => "木",
        "大海水" => "水",
        _ => return None,
    })
}

/// 五行旺相休囚死：当令 = 月支五行（月建）。返回 {五行: 状态}。
pub fn wx_state(month_ling_wx: &str) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for wx in WX {
        let st = if wx == month_ling_wx {
            "旺"
        } else if sheng(month_ling_wx) == Some(wx) {
            "相"
        } else if sheng(wx) == Some(month_ling_wx) {
            "休"
        } else if ke(wx) == Some(month_ling_wx) {
            "囚"
        } else if ke(month_ling_wx) == Some(wx) {
            "死"
        } else {
            continue;
        };
        out.push((wx, st));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheng_ke_cycles() {
        assert_eq!(sheng("木"), Some("火"));
        assert_eq!(sheng("水"), Some("木"));
        assert_eq!(ke("木"), Some("土"));
        assert_eq!(ke("金"), Some("木"));
        assert_eq!(sheng("?"), None);
    }

    #[test]
    fn gan_zhi_attributes() {
        assert_eq!(gan_wx("甲"), Some("木"));
        assert_eq!(gan_wx("癸"), Some("水"));
        assert_eq!(zhi_wx("子"), Some("水"));
        assert_eq!(zhi_wx("戌"), Some("土"));
        assert_eq!(zhi_yy("子"), Some("阳"));
        assert_eq!(zhi_yy("亥"), Some("阴"));
    }

    #[test]
    fn wx_state_full_partition() {
        let st = wx_state("金");
        assert_eq!(st.len(), 5);
        let get = |k: &str| st.iter().find(|(w, _)| *w == k).map(|(_, s)| *s).unwrap();
        assert_eq!(get("金"), "旺");
        assert_eq!(get("水"), "相");
        assert_eq!(get("土"), "休");
        assert_eq!(get("火"), "囚");
        assert_eq!(get("木"), "死");
    }

    #[test]
    fn jianchu_table() {
        assert_eq!(jianchu("满").unwrap().1, 1.0);
        assert_eq!(jianchu("闭").unwrap().0, "凶");
        assert!(jianchu("?").is_none());
    }

    #[test]
    fn nayin_lookup() {
        assert_eq!(nayin_wx("平地木"), Some("木"));
        assert_eq!(nayin_wx("壁上土"), Some("土"));
        assert_eq!(nayin_wx("泉水"), Some(""));
        assert_eq!(nayin_wx("不存在"), None);
    }
}

// ---------------------------------------------------------------- 日柱 / 旬空 / 纳音
pub const GAN: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
pub const ZHI: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];

/// 六十甲子纳音（按甲子序号，每两个甲子共用一个纳音）。
pub const NAYIN_60: [&str; 60] = [
    "海中金",
    "海中金",
    "炉中火",
    "炉中火",
    "大林木",
    "大林木",
    "路旁土",
    "路旁土",
    "剑锋金",
    "剑锋金",
    "山头火",
    "山头火",
    "涧下水",
    "涧下水",
    "城头土",
    "城头土",
    "白蜡金",
    "白蜡金",
    "杨柳木",
    "杨柳木",
    "泉中水",
    "泉中水",
    "屋上土",
    "屋上土",
    "霹雳火",
    "霹雳火",
    "松柏木",
    "松柏木",
    "长流水",
    "长流水",
    "沙中金",
    "沙中金",
    "山下火",
    "山下火",
    "平地木",
    "平地木",
    "壁上土",
    "壁上土",
    "金箔金",
    "金箔金",
    "覆灯火",
    "覆灯火",
    "天河水",
    "天河水",
    "大驿土",
    "大驿土",
    "钗钏金",
    "钗钏金",
    "桑柘木",
    "桑柘木",
    "大溪水",
    "大溪水",
    "沙中土",
    "沙中土",
    "天上火",
    "天上火",
    "石榴木",
    "石榴木",
    "大海水",
    "大海水",
];

/// 日柱六十甲子序号（0~59）。基准：2000-01-01 为戊午日（序号 54）。
pub fn jiazi_index(date: chrono::NaiveDate) -> usize {
    let base = chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or(date);
    let days = (date - base).num_days();
    (((54 + days) % 60 + 60) % 60) as usize
}

pub fn jiazi(index: usize) -> String {
    format!("{}{}", GAN[index % 10], ZHI[index % 12])
}

/// 日柱干支。
pub fn day_ganzhi(date: chrono::NaiveDate) -> String {
    jiazi(jiazi_index(date))
}

/// 日旬空（如「子丑」）：该日所在旬中未出现的两个地支。
pub fn day_xunkong(date: chrono::NaiveDate) -> String {
    let i = jiazi_index(date);
    let start_branch = (i - i % 10) % 12;
    format!(
        "{}{}",
        ZHI[(start_branch + 10) % 12],
        ZHI[(start_branch + 11) % 12]
    )
}

/// 日纳音（源库字符串）。
pub fn day_nayin(date: chrono::NaiveDate) -> &'static str {
    NAYIN_60[jiazi_index(date)]
}

#[cfg(test)]
mod pillar_tests {
    use super::*;

    fn d(y: i32, m: u32, dd: u32) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(y, m, dd).unwrap()
    }

    // oracle: lunar_python 输出（见 migration/modules/xuanxue.md）
    #[test]
    fn day_pillars_match_oracle() {
        for (date, gz, xk, ny) in [
            (d(2000, 1, 1), "戊午", "子丑", "天上火"),
            (d(2025, 1, 29), "戊戌", "辰巳", "平地木"),
            (d(2026, 9, 24), "辛丑", "辰巳", "壁上土"),
            (d(2026, 12, 24), "壬申", "戌亥", "剑锋金"),
        ] {
            assert_eq!(day_ganzhi(date), gz, "{date}");
            assert_eq!(day_xunkong(date), xk, "{date}");
            assert_eq!(day_nayin(date), ny, "{date}");
        }
    }

    #[test]
    fn jiazi_cycles() {
        assert_eq!(jiazi(0), "甲子");
        assert_eq!(jiazi(59), "癸亥");
        assert_eq!(jiazi(60), "甲子");
        assert_eq!(day_ganzhi(d(2000, 1, 1)), day_ganzhi(d(2000, 3, 1))); // 60 天后同日柱
    }

    #[test]
    fn nayin_table_matches_library() {
        assert_eq!(NAYIN_60[0], "海中金");
        assert_eq!(NAYIN_60[20], "泉中水");
        assert_eq!(NAYIN_60[40], "覆灯火");
        assert_eq!(NAYIN_60[59], "大海水");
        // 源 NAYIN_WX 表的键是「泉水」而非「泉中水」，故该日五行映射为空（与源一致）
        assert_eq!(nayin_wx(NAYIN_60[20]), None);
    }
}
