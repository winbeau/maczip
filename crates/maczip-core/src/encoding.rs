//! 文件名编码识别：没有 UTF-8 标记的旧压缩包（多数是 Windows 中文版打的）要猜出原编码。
//!
//! 做法：先看是不是合法 UTF-8；不是就让每个候选编码把全部名字解一遍，解不通的淘汰，
//! 剩下的按「字节落在该编码常用字区的比例」打分，再加上 chardetng 的一票和调用方给的地区偏好。
use encoding_rs::Encoding;

/// 界面上可选的编码（label 同时是 encoding_rs 认识的名字）。
pub const CHOICES: &[(&str, &str)] = &[
    ("UTF-8", "UTF-8"),
    ("GB18030", "简体中文 (GB18030)"),
    ("Big5", "繁体中文 (Big5)"),
    ("Shift_JIS", "日文 (Shift JIS)"),
    ("EUC-KR", "韩文 (EUC-KR)"),
    ("windows-1252", "西欧 (Windows-1252)"),
    ("windows-1251", "西里尔 (Windows-1251)"),
    ("IBM866", "DOS 西里尔 (CP866)"),
];

fn lookup(label: &str) -> Option<&'static Encoding> {
    Encoding::for_label(label.as_bytes())
}

/// 用指定编码解码；解不出的字节换成 U+FFFD。
pub fn decode_with(label: &str, raw: &[u8]) -> String {
    match lookup(label) {
        Some(enc) => enc.decode_without_bom_handling(raw).0.into_owned(),
        None => String::from_utf8_lossy(raw).into_owned(),
    }
}

/// 把字符串编码成指定编码的字节（创建压缩包时用不到，测试用）。
pub fn encode_with(label: &str, text: &str) -> Vec<u8> {
    match lookup(label) {
        Some(enc) => enc.encode(text).0.into_owned(),
        None => text.as_bytes().to_vec(),
    }
}

/// 给一批原始文件名猜编码。`prefer` 是调用方按系统语言给的偏好（如 "GB18030"），可为空。
/// 返回 (编码名, 是否靠猜)。
pub fn detect(names: &[&[u8]], prefer: &str) -> (&'static str, bool) {
    let non_ascii: Vec<&[u8]> = names.iter().copied().filter(|n| !n.is_ascii()).collect();
    if non_ascii.is_empty() {
        return ("UTF-8", false);
    }
    let all_utf8 = non_ascii.iter().all(|n| std::str::from_utf8(n).is_ok());
    if all_utf8 && non_ascii.iter().all(|n| plausible_utf8(n)) {
        return ("UTF-8", false);
    }
    let mut joined = Vec::new();
    for n in &non_ascii {
        joined.extend_from_slice(n);
        joined.push(b'\n');
    }
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    det.feed(&joined, true);
    let vote = det.guess(None, chardetng::Utf8Detection::Deny).name();

    let candidates: [(&'static str, fn(&[u8]) -> f64); 4] =
        [("GB18030", score_gbk), ("Big5", score_big5), ("Shift_JIS", score_sjis), ("EUC-KR", score_euckr)];
    let mut best: Option<(&'static str, f64)> = None;
    for (label, scorer) in candidates {
        let enc = lookup(label).unwrap();
        if non_ascii.iter().any(|n| enc.decode_without_bom_handling_and_without_replacement(n).is_none()) {
            continue;
        }
        let mut score: f64 = non_ascii.iter().map(|n| scorer(n)).sum::<f64>() / non_ascii.len() as f64;
        if vote.eq_ignore_ascii_case(label) || (label == "GB18030" && vote == "GBK") {
            score += 0.35;
        }
        if prefer.eq_ignore_ascii_case(label) {
            score += 0.25;
        }
        if best.map(|b| score > b.1).unwrap_or(true) {
            best = Some((label, score));
        }
    }
    match best {
        Some((label, score)) if score > 0.3 => (label, true),
        _ if all_utf8 => ("UTF-8", false),
        _ => {
            // 双字节编码都不像：交给 chardetng，认不出就按西欧处理
            for (label, _) in CHOICES {
                if vote.eq_ignore_ascii_case(label) && *label != "UTF-8" {
                    return (label, true);
                }
            }
            ("windows-1252", true)
        }
    }
}

/// 合法 UTF-8 不一定真是 UTF-8：GBK 的「图片」两个字恰好也是合法的 UTF-8（解出来是 ͼƬ）。
/// 判断依据：中日韩文字在 UTF-8 里是 3 字节，出现了就认；只有 2 字节字符时，
/// 要求它们属于同一种文字（拉丁字母带重音、希腊、西里尔…），混杂的就当可疑。
fn plausible_utf8(raw: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(raw) else { return false };
    let mut scripts = [false; 6];
    for c in text.chars().filter(|c| !c.is_ascii()) {
        let u = c as u32;
        if u >= 0x0800 {
            return true;
        }
        let idx = match u {
            0x00C0..=0x017F => 0,
            0x0370..=0x03FF => 1,
            0x0400..=0x052F => 2,
            0x0590..=0x05FF => 3,
            0x0600..=0x06FF => 4,
            _ => 5,
        };
        scripts[idx] = true;
    }
    !scripts[5] && scripts.iter().filter(|s| **s).count() <= 1
}

/// 数出双字节对里落在「常用区」「次常用区」「其它」的个数，换算成 0..1 的分数。
fn zone_score(raw: &[u8], classify: impl Fn(u8, u8) -> i32, is_lead: impl Fn(u8) -> bool) -> f64 {
    let (mut good, mut ok, mut bad) = (0u32, 0u32, 0u32);
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        if is_lead(b) && i + 1 < raw.len() {
            match classify(b, raw[i + 1]) {
                2 => good += 1,
                1 => ok += 1,
                _ => bad += 1,
            }
            i += 2;
        } else {
            bad += 1;
            i += 1;
        }
    }
    let total = good + ok + bad;
    if total == 0 {
        return 0.0;
    }
    (good as f64 + ok as f64 * 0.4 - bad as f64 * 0.6) / total as f64
}

/// GBK：GB2312 一级汉字区（B0–D7）最常用，二级（D8–F7）次之，符号区 A1–A9。
fn score_gbk(raw: &[u8]) -> f64 {
    zone_score(
        raw,
        |a, b| {
            if (0xB0..=0xD7).contains(&a) && (0xA1..=0xFE).contains(&b) {
                2
            } else if ((0xD8..=0xF7).contains(&a) || (0xA1..=0xA9).contains(&a)) && (0xA1..=0xFE).contains(&b) {
                1
            } else {
                0
            }
        },
        |a| (0x81..=0xFE).contains(&a),
    )
}

/// Big5：常用字 A4–C6，次常用 C9–F9，符号 A1–A3。
fn score_big5(raw: &[u8]) -> f64 {
    zone_score(
        raw,
        |a, b| {
            let trail = (0x40..=0x7E).contains(&b) || (0xA1..=0xFE).contains(&b);
            if !trail {
                0
            } else if (0xA4..=0xC6).contains(&a) {
                2
            } else if (0xC9..=0xF9).contains(&a) || (0xA1..=0xA3).contains(&a) {
                1
            } else {
                0
            }
        },
        |a| (0x81..=0xFE).contains(&a),
    )
}

/// Shift_JIS：假名（82/83）和第一水准汉字（88–9F）常用，第二水准（E0–EA）次之。
fn score_sjis(raw: &[u8]) -> f64 {
    zone_score(
        raw,
        |a, b| {
            let trail = (0x40..=0x7E).contains(&b) || (0x80..=0xFC).contains(&b);
            if !trail {
                0
            } else if a == 0x82 || a == 0x83 || (0x88..=0x9F).contains(&a) {
                2
            } else if a == 0x81 || (0xE0..=0xEA).contains(&a) {
                1
            } else {
                0
            }
        },
        |a| (0x81..=0x9F).contains(&a) || (0xE0..=0xFC).contains(&a),
    )
}

/// EUC-KR：谚文音节区 B0–C8。和 GB2312 一级区重叠，所以给它的常用区分数打折，靠 chardetng 和地区偏好来区分。
fn score_euckr(raw: &[u8]) -> f64 {
    0.8 * zone_score(
        raw,
        |a, b| {
            if (0xB0..=0xC8).contains(&a) && (0xA1..=0xFE).contains(&b) {
                2
            } else if (0xA1..=0xAC).contains(&a) && (0xA1..=0xFE).contains(&b) {
                1
            } else {
                0
            }
        },
        |a| (0xA1..=0xFE).contains(&a),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guess(label: &str, names: &[&str]) -> &'static str {
        let raws: Vec<Vec<u8>> = names.iter().map(|n| encode_with(label, n)).collect();
        let refs: Vec<&[u8]> = raws.iter().map(|r| r.as_slice()).collect();
        detect(&refs, "").0
    }

    #[test]
    fn detects_common_encodings() {
        assert_eq!(guess("UTF-8", &["资料/说明文档.txt"]), "UTF-8");
        assert_eq!(guess("GB18030", &["资料/说明文档.txt", "资料/图片.txt", "新建文件夹/报告.docx"]), "GB18030");
        assert_eq!(guess("Big5", &["資料/說明文件.txt", "圖片/新增資料夾/報告.docx"]), "Big5");
        assert_eq!(guess("Shift_JIS", &["資料/説明書.txt", "新しいフォルダー/レポート.docx"]), "Shift_JIS");
        assert_eq!(guess("GB18030", &["readme.txt"]), "UTF-8");
    }

    #[test]
    fn short_gbk_name() {
        assert_eq!(guess("GB18030", &["图片.txt"]), "GB18030");
        assert_eq!(decode_with("GB18030", &encode_with("GB18030", "图片.txt")), "图片.txt");
    }
}
