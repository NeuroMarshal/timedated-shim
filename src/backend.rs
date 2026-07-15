use std::{
    env, fmt, fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
    str::FromStr,
};

const NTP_CANDIDATES: &[&str] = &["chrony", "chronyd", "ntpd", "openntpd", "ntp-client"];

#[derive(Debug)]
pub struct BackendError(String);

impl BackendError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for BackendError {}

impl From<std::io::Error> for BackendError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitSystem {
    Dinit,
    OpenRc,
    Runit,
    S6,
}

impl fmt::Display for InitSystem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Dinit => "dinit",
            Self::OpenRc => "openrc",
            Self::Runit => "runit",
            Self::S6 => "s6",
        })
    }
}

impl FromStr for InitSystem {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "dinit" => Ok(Self::Dinit),
            "openrc" => Ok(Self::OpenRc),
            "runit" => Ok(Self::Runit),
            "s6" | "s6-rc" => Ok(Self::S6),
            _ => Err(format!("unsupported init system: {value}")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NtpController {
    init: InitSystem,
    service: String,
    root: PathBuf,
}

impl NtpController {
    pub fn detect(
        requested_init: Option<InitSystem>,
        requested_service: Option<&str>,
    ) -> Result<Option<Self>, BackendError> {
        Self::detect_at(Path::new("/"), requested_init, requested_service)
    }

    fn detect_at(
        root: &Path,
        requested_init: Option<InitSystem>,
        requested_service: Option<&str>,
    ) -> Result<Option<Self>, BackendError> {
        if let Some(service) = requested_service
            && !valid_service_name(service)
        {
            return Err(BackendError::new(format!(
                "invalid service name: {service}"
            )));
        }

        let init = match requested_init.or_else(|| detect_init(root)) {
            Some(init) => init,
            None => return Ok(None),
        };

        let service = if let Some(service) = requested_service {
            if !service_exists(root, init, service) {
                return Err(BackendError::new(format!(
                    "{init} service '{service}' does not exist"
                )));
            }
            service.to_string()
        } else {
            let mut existing: Vec<&str> = NTP_CANDIDATES
                .iter()
                .copied()
                .filter(|name| service_exists(root, init, name))
                .collect();
            existing.sort_by_key(|name| !enabled_on_disk(root, init, name));
            match existing.first() {
                Some(service) => (*service).to_string(),
                None => return Ok(None),
            }
        };

        Ok(Some(Self {
            init,
            service,
            root: root.to_path_buf(),
        }))
    }

    pub fn init(&self) -> InitSystem {
        self.init
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn is_enabled(&self) -> Result<bool, BackendError> {
        match self.init {
            InitSystem::Dinit | InitSystem::OpenRc | InitSystem::Runit => {
                Ok(enabled_on_disk(&self.root, self.init, &self.service))
            }
            InitSystem::S6 => {
                let output = run("s6", &["--color=no", "set", "status", &self.service])?;
                if !output.status.success() {
                    return Err(command_error("s6 set status", &output));
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                Ok(stdout.lines().any(|line| {
                    line.trim() == format!("{}/active", self.service)
                        || line.trim() == format!("{}/always", self.service)
                }))
            }
        }
    }

    pub fn is_active(&self) -> Result<bool, BackendError> {
        match self.init {
            InitSystem::Dinit => dinit_is_started(&self.service),
            InitSystem::OpenRc => status_success("rc-service", &[&self.service, "status"]),
            InitSystem::Runit => {
                let output = run("sv", &["status", &self.service])?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                Ok(output.status.success() && stdout.trim_start().starts_with("run:"))
            }
            InitSystem::S6 => {
                let output = run("s6", &["--color=no", "live", "status", &self.service])?;
                if !output.status.success() {
                    return Err(command_error("s6 live status", &output));
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                Ok(stdout
                    .lines()
                    .any(|line| line.trim() == format!("{}/up", self.service)))
            }
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), BackendError> {
        match self.init {
            InitSystem::Dinit => self.set_dinit(enabled),
            InitSystem::OpenRc => self.set_openrc(enabled),
            InitSystem::Runit => self.set_runit(enabled),
            InitSystem::S6 => self.set_s6(enabled),
        }
    }

    fn set_dinit(&self, enabled: bool) -> Result<(), BackendError> {
        let is_enabled = self.is_enabled()?;
        let is_active = self.is_active()?;
        match (enabled, is_enabled, is_active) {
            (true, false, _) => {
                run_checked("dinitctl", &["--system", "enable", self.service.as_str()])
            }
            (true, true, false) => {
                run_checked("dinitctl", &["--system", "start", self.service.as_str()])
            }
            (false, true, _) => {
                run_checked("dinitctl", &["--system", "disable", self.service.as_str()])?;
                if self.is_active()? {
                    run_checked("dinitctl", &["--system", "stop", self.service.as_str()])?;
                }
                Ok(())
            }
            (false, false, true) => {
                run_checked("dinitctl", &["--system", "stop", self.service.as_str()])
            }
            _ => Ok(()),
        }
    }

    fn set_openrc(&self, enabled: bool) -> Result<(), BackendError> {
        if enabled {
            if !self.is_enabled()? {
                run_checked("rc-update", &["add", &self.service, "default"])?;
            }
            if !self.is_active()? {
                run_checked("rc-service", &[&self.service, "start"])?;
            }
        } else {
            if self.is_active()? {
                run_checked("rc-service", &[&self.service, "stop"])?;
            }
            if self.is_enabled()? {
                run_checked("rc-update", &["del", &self.service, "default"])?;
            }
        }
        Ok(())
    }

    fn set_runit(&self, enabled: bool) -> Result<(), BackendError> {
        let source = self.root.join("etc/runit/sv").join(&self.service);
        let active = self.root.join("run/runit/service").join(&self.service);
        let down = source.join("down");

        if active.symlink_metadata().is_ok() {
            validate_runit_link(&active, &source)?;
        }

        if enabled {
            if down.exists() {
                fs::remove_file(&down)?;
            }
            if active.symlink_metadata().is_err() {
                symlink(&source, &active)?;
            }
            run_checked("sv", &["up", &self.service])?;
        } else {
            if active.exists() {
                run_checked("sv", &["down", &self.service])?;
            }
            if active.symlink_metadata().is_ok() {
                fs::remove_file(active)?;
            }
        }
        Ok(())
    }

    fn set_s6(&self, enabled: bool) -> Result<(), BackendError> {
        if self.is_enabled()? == enabled {
            let active = self.is_active()?;
            if enabled && !active {
                return run_checked("s6", &["live", "start", "-t", "30000", &self.service]);
            }
            if !enabled && active {
                return run_checked("s6", &["live", "stop", "-t", "30000", &self.service]);
            }
            return Ok(());
        }

        let prescription = if enabled { "enable" } else { "disable" };
        run_checked("s6", &["set", prescription, &self.service])?;
        run_checked("s6", &["set", "commit"])?;

        if !enabled && self.is_active()? {
            run_checked("s6", &["live", "stop", "-t", "30000", &self.service])?;
        }

        run_checked("s6", &["live", "install", "-b"])?;

        if enabled && !self.is_active()? {
            run_checked("s6", &["live", "start", "-t", "30000", &self.service])?;
        }
        Ok(())
    }
}

fn detect_init(root: &Path) -> Option<InitSystem> {
    let pid1 = fs::read_to_string(root.join("proc/1/comm"))
        .unwrap_or_default()
        .to_ascii_lowercase();

    if pid1.contains("dinit") || root.join("run/dinitctl").exists() {
        Some(InitSystem::Dinit)
    } else if pid1.contains("openrc") || root.join("run/openrc").exists() {
        Some(InitSystem::OpenRc)
    } else if pid1.contains("runit") || root.join("run/runit/service").exists() {
        Some(InitSystem::Runit)
    } else if pid1.contains("s6-svscan")
        || (root.join("run/service").exists() && root.join("etc/s6").exists())
    {
        Some(InitSystem::S6)
    } else {
        None
    }
}

fn service_exists(root: &Path, init: InitSystem, service: &str) -> bool {
    let path = match init {
        InitSystem::Dinit => root.join("etc/dinit.d").join(service),
        InitSystem::OpenRc => root.join("etc/init.d").join(service),
        InitSystem::Runit => root.join("etc/runit/sv").join(service),
        InitSystem::S6 => root.join("etc/s6/sv").join(format!("{service}-srv")),
    };
    path.exists()
}

fn enabled_on_disk(root: &Path, init: InitSystem, service: &str) -> bool {
    match init {
        InitSystem::Dinit => root.join("etc/dinit.d/boot.d").join(service).exists(),
        InitSystem::OpenRc => fs::read_dir(root.join("etc/runlevels"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.path().join(service).exists()),
        InitSystem::Runit => {
            root.join("run/runit/service").join(service).exists()
                && !root
                    .join("etc/runit/sv")
                    .join(service)
                    .join("down")
                    .exists()
        }
        InitSystem::S6 => false,
    }
}

fn valid_service_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.@-".contains(&byte))
}

fn validate_runit_link(link: &Path, source: &Path) -> Result<(), BackendError> {
    if !link.symlink_metadata()?.file_type().is_symlink() {
        return Err(BackendError::new(format!(
            "refusing to replace non-symlink {}",
            link.display()
        )));
    }
    let target = fs::read_link(link)?;
    let target = if target.is_absolute() {
        target
    } else {
        link.parent().unwrap_or(Path::new("/")).join(target)
    };
    if target.canonicalize()? != source.canonicalize()? {
        return Err(BackendError::new(format!(
            "refusing to replace {}: it points to another service",
            link.display()
        )));
    }
    Ok(())
}

fn run(program: &str, args: &[&str]) -> Result<Output, BackendError> {
    let executable = find_executable(program)
        .ok_or_else(|| BackendError::new(format!("required command not found: {program}")))?;
    Command::new(executable)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(Into::into)
}

fn status_success(program: &str, args: &[&str]) -> Result<bool, BackendError> {
    Ok(run(program, args)?.status.success())
}

fn dinit_is_started(service: &str) -> Result<bool, BackendError> {
    let output = run("dinitctl", &["--system", "is-started", service])?;
    if output.status.success() {
        return Ok(true);
    }
    if !output.stderr.is_empty() {
        return Err(command_error("dinitctl is-started", &output));
    }
    Ok(false)
}

fn run_checked(program: &str, args: &[&str]) -> Result<(), BackendError> {
    let output = run(program, args)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_error(program, &output))
    }
}

fn command_error(program: &str, output: &Output) -> BackendError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    BackendError::new(format!(
        "{program} failed with {}: {}",
        output.status,
        if message.is_empty() {
            "no error message"
        } else {
            message
        }
    ))
}

fn find_executable(program: &str) -> Option<PathBuf> {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .map(|path| path.join(program))
        .find(|path| path.is_file())
        .or_else(|| {
            ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
                .iter()
                .map(|directory| Path::new(directory).join(program))
                .find(|path| path.is_file())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture() -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("timedated-shim-test-{suffix}"));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn rejects_unsafe_service_names() {
        assert!(valid_service_name("chrony"));
        assert!(valid_service_name("ntpd-client@wan"));
        assert!(!valid_service_name("../chrony"));
        assert!(!valid_service_name("chrony;reboot"));
    }

    #[test]
    fn detects_enabled_dinit_service_first() {
        let root = fixture();
        fs::create_dir_all(root.join("run")).unwrap();
        fs::create_dir_all(root.join("etc/dinit.d/boot.d")).unwrap();
        fs::write(root.join("run/dinitctl"), "").unwrap();
        fs::write(root.join("etc/dinit.d/chrony"), "").unwrap();
        fs::write(root.join("etc/dinit.d/ntpd"), "").unwrap();
        fs::write(root.join("etc/dinit.d/boot.d/ntpd"), "").unwrap();

        let controller = NtpController::detect_at(&root, None, None)
            .unwrap()
            .unwrap();
        assert_eq!(controller.init(), InitSystem::Dinit);
        assert_eq!(controller.service(), "ntpd");

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn detects_artix_service_names() {
        let cases = [
            (InitSystem::Dinit, "etc/dinit.d/chrony", "chrony"),
            (InitSystem::OpenRc, "etc/init.d/chrony", "chrony"),
            (InitSystem::Runit, "etc/runit/sv/openntpd", "openntpd"),
            (InitSystem::S6, "etc/s6/sv/chronyd-srv", "chronyd"),
        ];

        for (init, path, expected) in cases {
            let root = fixture();
            fs::create_dir_all(root.join(path)).unwrap();
            let controller = NtpController::detect_at(&root, Some(init), None)
                .unwrap()
                .unwrap();
            assert_eq!(controller.service(), expected);
            fs::remove_dir_all(root).unwrap();
        }
    }
}
