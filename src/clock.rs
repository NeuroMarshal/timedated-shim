use std::{
    fs::{self, File},
    io::Write,
    os::{fd::AsRawFd, unix::fs::symlink},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const ZONEINFO: &str = "/usr/share/zoneinfo";
const LOCALTIME: &str = "/etc/localtime";
const TIMEZONE_FILE: &str = "/etc/timezone";
const ADJTIME: &str = "/etc/adjtime";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
#[derive(Default)]
struct RtcTime {
    tm_sec: libc::c_int,
    tm_min: libc::c_int,
    tm_hour: libc::c_int,
    tm_mday: libc::c_int,
    tm_mon: libc::c_int,
    tm_year: libc::c_int,
    tm_wday: libc::c_int,
    tm_yday: libc::c_int,
    tm_isdst: libc::c_int,
}

pub fn time_usec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
        .min(u64::MAX as u128) as u64
}

pub fn rtc_time_usec() -> u64 {
    read_rtc_time_usec().unwrap_or(0)
}

pub fn ntp_synchronized() -> bool {
    let mut timex = unsafe { std::mem::zeroed::<libc::timex>() };
    let state = unsafe { libc::adjtimex(&mut timex) };
    state >= 0 && state != libc::TIME_ERROR
}

pub fn timezone() -> String {
    if let Ok(target) = fs::read_link(LOCALTIME) {
        let absolute = if target.is_absolute() {
            target
        } else {
            Path::new("/etc").join(target)
        };
        if let Ok(relative) = absolute.strip_prefix(ZONEINFO) {
            return relative.to_string_lossy().into_owned();
        }
        if let Ok(canonical) = absolute.canonicalize()
            && let Ok(relative) = canonical.strip_prefix(ZONEINFO)
        {
            return relative.to_string_lossy().into_owned();
        }
    }

    fs::read_to_string(TIMEZONE_FILE)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "UTC".into())
}

pub fn local_rtc() -> bool {
    fs::read_to_string(ADJTIME)
        .ok()
        .and_then(|value| value.lines().nth(2).map(str::trim).map(str::to_owned))
        .is_some_and(|value| value.eq_ignore_ascii_case("LOCAL"))
}

pub fn set_time(usec_utc: i64, relative: bool) -> Result<(), String> {
    let requested_ns = i128::from(usec_utc) * 1_000;
    let total_ns = if relative {
        let mut current = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut current) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        i128::from(current.tv_sec) * 1_000_000_000 + i128::from(current.tv_nsec) + requested_ns
    } else {
        requested_ns
    };

    if total_ns < 0 {
        return Err("attempt to set time before the Unix epoch".into());
    }

    let seconds = total_ns / 1_000_000_000;
    let nanoseconds = total_ns % 1_000_000_000;
    let seconds: libc::time_t = seconds
        .try_into()
        .map_err(|_| "requested time is out of range")?;
    let value = libc::timespec {
        tv_sec: seconds,
        tv_nsec: nanoseconds as libc::c_long,
    };

    if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &value) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }

    if let Err(error) = sync_hwclock(false, local_rtc()) {
        eprintln!("timedated-shim: system time changed, but RTC sync failed: {error}");
    }
    Ok(())
}

pub fn set_timezone(name: &str) -> Result<(), String> {
    let zone = validated_zone(name)?;

    if Path::new(TIMEZONE_FILE).exists() {
        write_atomic(Path::new(TIMEZONE_FILE), format!("{name}\n").as_bytes())?;
    }

    let temporary = temporary_path(Path::new(LOCALTIME));
    symlink(&zone, &temporary).map_err(|error| error.to_string())?;
    if let Err(error) = fs::rename(&temporary, LOCALTIME) {
        let _ = fs::remove_file(&temporary);
        return Err(error.to_string());
    }

    if local_rtc() {
        sync_hwclock(false, true)?;
    }
    Ok(())
}

pub fn validate_timezone(name: &str) -> Result<(), String> {
    validated_zone(name).map(|_| ())
}

fn read_rtc_time_usec() -> Result<u64, String> {
    let file = ["/dev/rtc", "/dev/rtc0"]
        .into_iter()
        .find_map(|path| File::open(path).ok())
        .ok_or("no readable RTC device")?;
    let mut rtc = RtcTime::default();

    // Linux _IOR('p', 0x09, struct rtc_time), shared by Artix architectures.
    const RTC_RD_TIME: libc::c_ulong = (2 << 30)
        | ((std::mem::size_of::<RtcTime>() as libc::c_ulong) << 16)
        | ((b'p' as libc::c_ulong) << 8)
        | 0x09;
    if unsafe { libc::ioctl(file.as_raw_fd(), RTC_RD_TIME, &mut rtc) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }

    let mut broken_down = unsafe { std::mem::zeroed::<libc::tm>() };
    broken_down.tm_sec = rtc.tm_sec;
    broken_down.tm_min = rtc.tm_min;
    broken_down.tm_hour = rtc.tm_hour;
    broken_down.tm_mday = rtc.tm_mday;
    broken_down.tm_mon = rtc.tm_mon;
    broken_down.tm_year = rtc.tm_year;
    broken_down.tm_isdst = -1;
    let seconds = if local_rtc() {
        unsafe { libc::mktime(&mut broken_down) }
    } else {
        unsafe { libc::timegm(&mut broken_down) }
    };
    if seconds < 0 {
        return Err("RTC value is out of range".into());
    }
    Ok(seconds as u64 * 1_000_000)
}

pub fn set_local_rtc(use_local: bool, fix_system: bool) -> Result<(), String> {
    let current = fs::read_to_string(ADJTIME).unwrap_or_else(|_| "0.0 0 0.0\n0\nUTC\n".to_string());
    let mut lines: Vec<String> = current.lines().map(str::to_owned).collect();
    while lines.len() < 3 {
        lines.push(String::new());
    }
    lines[2] = if use_local { "LOCAL" } else { "UTC" }.into();
    let contents = format!("{}\n", lines.join("\n"));
    write_atomic(Path::new(ADJTIME), contents.as_bytes())?;
    sync_hwclock(fix_system, use_local)
}

fn validated_zone(name: &str) -> Result<PathBuf, String> {
    let relative = Path::new(name);
    if name.is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("invalid timezone: {name}"));
    }

    let root = Path::new(ZONEINFO)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let zone = root
        .join(relative)
        .canonicalize()
        .map_err(|_| format!("unknown timezone: {name}"))?;
    if !zone.starts_with(&root) || !zone.is_file() {
        return Err(format!("invalid timezone: {name}"));
    }
    Ok(zone)
}

fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), String> {
    let temporary = temporary_path(path);
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::set_permissions(
            &temporary,
            std::os::unix::fs::PermissionsExt::from_mode(0o644),
        )?;
        fs::rename(&temporary, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|error| error.to_string())
}

fn temporary_path(path: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let filename = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(
        ".{filename}.timedated-shim.{}.{counter}",
        std::process::id()
    ))
}

fn sync_hwclock(from_rtc: bool, use_local: bool) -> Result<(), String> {
    let operation = if from_rtc { "--hctosys" } else { "--systohc" };
    let mode = if use_local { "--localtime" } else { "--utc" };
    let output = Command::new("hwclock")
        .args([operation, mode])
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("cannot run hwclock: {error}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(format!("hwclock failed: {}", message.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_real_zoneinfo_file() {
        assert!(validated_zone("UTC").is_ok());
        assert!(validated_zone("Europe/Moscow").is_ok());
    }

    #[test]
    fn rejects_zoneinfo_traversal() {
        assert!(validated_zone("../etc/passwd").is_err());
        assert!(validated_zone("/etc/passwd").is_err());
        assert!(validated_zone("").is_err());
    }
}
