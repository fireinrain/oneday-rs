//! 玄学日历基础常量与派生（对齐 `app/xuanxue/calendar.py` 的静态口径部分）。
//!
//! 完整的逐日要素（干支/纳音/建除/旬空/农历/节气）由 `tyme4rs` 提供，见 `daily.rs` / `lunar.rs`。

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
