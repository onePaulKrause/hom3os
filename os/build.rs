fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let script = std::env::var("HOM3OS_LINK").unwrap_or_else(|_| "link.ld".to_string());
    println!("cargo:rustc-link-arg=-T{dir}/{script}");
    println!("cargo:rerun-if-changed={dir}/{script}");
    println!("cargo:rerun-if-env-changed=HOM3OS_LINK");
    // CLOCK_REALTIME on a board without an RTC: seconds since 1970 at build
    // time, plus uptime (see syscall.rs). build.sh passes the time of each
    // build in HOM3OS_BUILD_STAMP; watching it makes cargo rerun this script
    // on every build, so the build date is the date of this build.
    println!("cargo:rerun-if-env-changed=HOM3OS_BUILD_STAMP");
    let epoch = std::env::var("HOM3OS_BUILD_STAMP")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(1_750_000_000)
        });
    println!("cargo:rustc-env=HOM3OS_BUILD_EPOCH={epoch}");
    // the release string uname reports: the build date, YYYY.MM.DD (UTC)
    let (y, m, d) = civil_from_days((epoch / 86_400) as i64);
    println!("cargo:rustc-env=HOM3OS_BUILD_DATE={y:04}.{m:02}.{d:02}");
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian
/// (H. Hinnant's civil_from_days).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe as i64 + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}
