use regex::Regex;
use snapcue_contracts::{OcrItem, OcrResult};
pub fn filter_by_confidence(result: &OcrResult, min_conf: f32) -> OcrResult {
    OcrResult {
        items: result
            .items
            .iter()
            .filter(|i| i.confidence >= min_conf)
            .cloned()
            .collect(),
        width: result.width,
        height: result.height,
    }
}
pub fn merge_items(items: &[OcrItem], order: &[usize]) -> Option<OcrItem> {
    if order.is_empty() {
        return None;
    }
    let mut text = String::new();
    let mut conf = 0f32;
    let mut poly = Vec::new();
    for (k, idx) in order.iter().enumerate() {
        let item = items.get(*idx)?;
        if k > 0 {
            text.push(' ');
        }
        text.push_str(&item.text);
        conf += item.confidence;
        poly.extend(item.polygon.iter().cloned());
    }
    Some(OcrItem {
        text,
        confidence: conf / order.len() as f32,
        polygon: poly,
        translation: None,
    })
}
pub fn find_timestamps(texts: &[String]) -> Vec<String> {
    let re = Regex::new(r"\d:\d{2}:\d{2}[.,:]\d{1,3}").unwrap();
    let mut out = Vec::new();
    for raw in texts {
        for m in re.find_iter(raw) {
            out.push(normalize_timestamp(m.as_str()));
            if out.len() >= 2 {
                return out;
            }
        }
    }
    out
}
fn normalize_timestamp(ts: &str) -> String {
    let t = ts.replace(',', ".").replace(':', ".");
    let parts: Vec<&str> = t.split('.').collect();
    if parts.len() < 2 {
        return ts.to_string();
    }
    let cc = format!("{:0<2}", parts[parts.len() - 1]);
    let head = parts[..parts.len() - 1].join(":");
    let head = head.replace('.', ":");
    format!("{}.{}", head, &cc[..2.min(cc.len())])
}
pub fn parse_episode(title: &str, pattern: &str) -> Option<String> {
    let re = Regex::new(pattern).ok()?;
    let caps = re.captures(title)?;
    if let Some(g) = caps.get(1) {
        return Some(format!("E{}", g.as_str()));
    }
    caps.get(0).map(|g| g.as_str().to_string())
}
