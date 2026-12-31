// VODKA Continued, 2026-12-29. Shared with the launcher for Native's saved memory limit.
/// A small bare number denotes GiB. Explicit units take precedence.
pub(crate) fn vram_mib(word: &str) -> Option<f64> {
    if matches!(word, "off" | "0" | "default" | "false" | "no") {
        return Some(0.0);
    }
    let mib = if let Some(g) = word.strip_suffix("gb").or_else(|| word.strip_suffix('g')) {
        g.trim().parse::<f64>().ok()? * 1024.0
    } else if let Some(m) = word.strip_suffix("mib").or_else(|| word.strip_suffix("mb")).or_else(|| word.strip_suffix('m')) {
        m.trim().parse().ok()?
    } else {
        let n = word.parse::<f64>().ok()?;
        if n <= 128.0 { n * 1024.0 } else { n }
    };
    (512.0..=131072.0).contains(&mib).then(|| mib.round())
}
