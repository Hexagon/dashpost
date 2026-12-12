//! dashpost: delad kod för dashpost-auth (inloggningen) och dashpost (versionslagret och publicerings-API:t).

pub mod core;
pub mod keys;
pub mod mcp;
pub mod oauth;
pub mod setup;
pub mod store;

/// Sekunder sedan 1970 (UTC).
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// (år, månad, dag) för ett antal dagar sedan 1970-01-01 (Howard Hinnants civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn split(t: i64) -> (i64, u32, u32, i64, i64, i64) {
    let (y, mo, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    (y, mo, d, s / 3600, s / 60 % 60, s % 60)
}

/// `ÅÅÅÅ-MM-DD` (UTC).
pub fn date(t: i64) -> String {
    let (y, mo, d, ..) = split(t);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// `ÅÅÅÅ-MM-DDTHH:MM:SSZ`.
pub fn iso(t: i64) -> String {
    let (y, mo, d, h, mi, s) = split(t);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Versions-id `ÅÅÅÅ-MM-DD-HHMMSS` (UTC).
pub fn version_id(t: i64) -> String {
    let (y, mo, d, h, mi, s) = split(t);
    format!("{y:04}-{mo:02}-{d:02}-{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::version_id(1_765_547_040), "2025-12-12-134400");
        assert_eq!(super::date(951_782_400), "2000-02-29");
    }
}

/// Inbyggda filer (se build.rs).
pub mod assets {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"));

    pub fn get(path: &str) -> Option<&'static [u8]> {
        ASSETS.iter().find(|(p, _)| *p == path).map(|(_, b)| *b)
    }
}
