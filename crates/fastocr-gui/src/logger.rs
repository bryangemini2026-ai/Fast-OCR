//! Persistent daily-rotated file logger and panic backtrace capture for Fast-OCR GUI.
use std::{
    backtrace::Backtrace,
    fs::{self, File, OpenOptions},
    io::{BufWriter, Write},
    panic,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ROTATED_FILES_PER_DAY: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    fn tag(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Fatal => "FATAL",
        }
    }
}

struct LoggerState {
    dir: PathBuf,
    current_date: String,
    current_path: Option<PathBuf>,
    writer: Option<BufWriter<File>>,
    bytes_written: u64,
}

impl LoggerState {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            current_date: String::new(),
            current_path: None,
            writer: None,
            bytes_written: 0,
        }
    }

    fn set_dir(&mut self, dir: PathBuf) {
        if self.dir != dir {
            if let Some(writer) = self.writer.as_mut() {
                let _ = writer.flush();
            }
            self.dir = dir;
            self.current_date.clear();
            self.current_path = None;
            self.writer = None;
            self.bytes_written = 0;
        }
    }

    fn write_entry(&mut self, level: LogLevel, message: &str) {
        let (date, timestamp) = format_utc_timestamp_now();
        let pid = std::process::id();
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let clean = message.trim_end_matches(&['\r', '\n'][..]);
        let line = format!(
            "[{timestamp}] [{}] [pid:{pid}] [{thread_name}] {clean}\n",
            level.tag()
        );

        if self.ensure_writer(&date, line.len() as u64).is_err() {
            return;
        }

        if let Some(writer) = self.writer.as_mut() {
            if writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok() {
                self.bytes_written = self.bytes_written.saturating_add(line.len() as u64);
            } else {
                self.writer = None;
            }
        }
    }

    fn ensure_writer(&mut self, date: &str, incoming_bytes: u64) -> std::io::Result<()> {
        let need_rotate = self.writer.is_none()
            || self.current_date != date
            || (self.bytes_written > 0
                && self.bytes_written.saturating_add(incoming_bytes) > MAX_LOG_FILE_BYTES);

        if !need_rotate {
            return Ok(());
        }

        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.flush();
        }
        self.writer = None;

        fs::create_dir_all(&self.dir)?;
        let (path, existing_len) = select_writable_log_path(&self.dir, date, incoming_bytes);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let actual_len = file.metadata().map(|m| m.len()).unwrap_or(existing_len);

        self.current_date = date.to_owned();
        self.current_path = Some(path);
        self.bytes_written = actual_len;
        self.writer = Some(BufWriter::new(file));
        Ok(())
    }
}

static LOGGER: OnceLock<Arc<Mutex<LoggerState>>> = OnceLock::new();
static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

fn global_logger() -> &'static Arc<Mutex<LoggerState>> {
    LOGGER.get_or_init(|| {
        let dir = resolve_default_log_dir(
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .as_deref(),
            std::env::current_dir().ok().as_deref(),
        );
        Arc::new(Mutex::new(LoggerState::new(dir)))
    })
}

/// Choose the `logs` directory: portable folder next to `MetroMark-AI.exe` first, then workspace/local fallback.
pub fn resolve_default_log_dir(exe_dir: Option<&Path>, cwd: Option<&Path>) -> PathBuf {
    let mut candidates = Vec::new();
    if let Some(exe) = exe_dir
        && (exe.join("config").is_dir() || exe.join("assets").is_dir())
    {
        candidates.push(exe.join("logs"));
    }
    if let Some(cur) = cwd
        && cur.join("config").join("gauge_rules.yaml").is_file()
    {
        candidates.push(cur.join("logs"));
    }
    if let Some(exe) = exe_dir {
        let next_to_exe = exe.join("logs");
        if !candidates.contains(&next_to_exe) {
            candidates.push(next_to_exe);
        }
    }
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA")
        && !local_app.is_empty()
    {
        candidates.push(PathBuf::from(local_app).join("MetroMark-AI").join("logs"));
    }
    candidates.push(std::env::temp_dir().join("MetroMark-AI").join("logs"));

    for candidate in &candidates {
        if ensure_dir_writable(candidate) {
            return candidate.clone();
        }
    }
    candidates
        .into_iter()
        .last()
        .unwrap_or_else(|| PathBuf::from("logs"))
}

fn ensure_dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-probe-{}.tmp", std::process::id()));
    match OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn select_writable_log_path(dir: &Path, date: &str, incoming_bytes: u64) -> (PathBuf, u64) {
    let base = dir.join(format!("fastocr-{date}.log"));
    let base_len = fs::metadata(&base).map(|m| m.len()).unwrap_or(0);
    if base_len == 0 || base_len.saturating_add(incoming_bytes) <= MAX_LOG_FILE_BYTES {
        return (base, base_len);
    }

    for idx in 1..=MAX_ROTATED_FILES_PER_DAY {
        let rotated = dir.join(format!("fastocr-{date}.{idx}.log"));
        let len = fs::metadata(&rotated).map(|m| m.len()).unwrap_or(0);
        if len == 0 || len.saturating_add(incoming_bytes) <= MAX_LOG_FILE_BYTES {
            return (rotated, len);
        }
    }
    (base, base_len)
}

/// Initialize or redirect the global file logger directory and ensure the initial daily log file can open.
pub fn init(preferred_dir: PathBuf) -> PathBuf {
    let actual_dir = if ensure_dir_writable(&preferred_dir) {
        preferred_dir
    } else {
        resolve_default_log_dir(
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .as_deref(),
            std::env::current_dir().ok().as_deref(),
        )
    };

    if let Some(cell) = LOGGER.get() {
        if let Ok(mut guard) = cell.lock() {
            guard.set_dir(actual_dir.clone());
            let (date, _) = format_utc_timestamp_now();
            let _ = guard.ensure_writer(&date, 0);
            return guard.dir.clone();
        }
        return actual_dir;
    }

    let state = Arc::new(Mutex::new(LoggerState::new(actual_dir.clone())));
    if let Ok(mut guard) = state.lock() {
        let (date, _) = format_utc_timestamp_now();
        let _ = guard.ensure_writer(&date, 0);
    }
    let _ = LOGGER.set(state);
    active_log_dir().unwrap_or(actual_dir)
}

/// Install a process-wide panic hook that writes thread, location, message, and backtrace to the log file.
pub fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.get_or_init(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("unnamed");
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "unknown".to_owned());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".to_owned()
            };
            let bt = Backtrace::force_capture();
            log_fatal(&format!(
                "PANIC on thread '{thread_name}' at {location}: {payload}\nBacktrace:\n{bt}"
            ));
            prev(info);
        }));
    });
}

pub fn log(level: LogLevel, message: &str) {
    if let Ok(mut guard) = global_logger().lock() {
        guard.write_entry(level, message);
    }
}

pub fn log_info(message: &str) {
    log(LogLevel::Info, message);
}

pub fn log_warn(message: &str) {
    log(LogLevel::Warn, message);
}

pub fn log_error(message: &str) {
    log(LogLevel::Error, message);
}

pub fn log_fatal(message: &str) {
    log(LogLevel::Fatal, message);
}

pub fn active_log_dir() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(|cell| cell.lock().ok().map(|g| g.dir.clone()))
}

pub fn active_log_file() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(|cell| cell.lock().ok().and_then(|g| g.current_path.clone()))
}

/// Read the last `max_lines` lines from the active daily log file without allocating the whole history if empty.
pub fn read_recent_lines(max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let Some(path) = active_log_file() else {
        return Vec::new();
    };
    read_tail_lines(&path, max_lines)
}

fn read_tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() > max_lines {
        let start = lines.len() - max_lines;
        lines.drain(..start);
    }
    lines.into_iter().map(str::to_owned).collect()
}

fn format_utc_timestamp_now() -> (String, String) {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_utc_from_epoch_millis(dur.as_millis())
}

/// Convert UNIX epoch milliseconds into `(YYYY-MM-DD, YYYY-MM-DDTHH:MM:SS.mmmZ)` using Howard Hinnant's civil algorithm.
fn format_utc_from_epoch_millis(epoch_ms: u128) -> (String, String) {
    let total_secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);

    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };

    let date = format!("{year:04}-{month:02}-{day:02}");
    let stamp = format!("{date}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z");
    (date, stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "fastocr-logger-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn epoch_millis_formats_utc_date_and_timestamp() {
        let (d0, t0) = format_utc_from_epoch_millis(0);
        assert_eq!(d0, "1970-01-01");
        assert_eq!(t0, "1970-01-01T00:00:00.000Z");

        // 2026-12-18T15:04:05.789Z = 1_797_606_245_789 ms
        let (d1, t1) = format_utc_from_epoch_millis(1_797_606_245_789);
        assert_eq!(d1, "2026-12-18");
        assert_eq!(t1, "2026-12-18T15:04:05.789Z");
    }

    #[test]
    fn logger_state_creates_daily_file_and_appends_across_restarts() {
        let dir = unique_temp_dir("append");

        {
            let mut st1 = LoggerState::new(dir.clone());
            st1.write_entry(LogLevel::Info, "first run line");
        }
        {
            let mut st2 = LoggerState::new(dir.clone());
            st2.write_entry(LogLevel::Warn, "second run line");
        }

        let files: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|ent| ent.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("log"))
            .collect();
        assert_eq!(files.len(), 1);
        let content = fs::read_to_string(&files[0]).unwrap();
        assert!(content.contains("[INFO]"));
        assert!(content.contains("first run line"));
        assert!(content.contains("[WARN]"));
        assert!(content.contains("second run line"));

        let tail = read_tail_lines(&files[0], 1);
        assert_eq!(tail.len(), 1);
        assert!(tail[0].contains("second run line"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logger_state_rotates_file_above_10mib() {
        let dir = unique_temp_dir("rotate");
        let (today, _) = format_utc_timestamp_now();
        let base = dir.join(format!("fastocr-{today}.log"));
        fs::write(&base, vec![b'x'; MAX_LOG_FILE_BYTES as usize + 64]).unwrap();

        let mut st = LoggerState::new(dir.clone());
        st.write_entry(LogLevel::Error, "after overflow");
        let expected_rotated = dir.join(format!("fastocr-{today}.1.log"));
        assert!(expected_rotated.is_file());
        let text = fs::read_to_string(&expected_rotated).unwrap();
        assert!(text.contains("after overflow"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_default_log_dir_prefers_portable_or_workspace_folder() {
        let root = unique_temp_dir("resolve");
        let portable_exe_dir = root.join("portable");
        fs::create_dir_all(portable_exe_dir.join("assets")).unwrap();
        let resolved_portable = resolve_default_log_dir(Some(&portable_exe_dir), None);
        assert_eq!(resolved_portable, portable_exe_dir.join("logs"));

        let workspace_dir = root.join("repo");
        fs::create_dir_all(workspace_dir.join("config")).unwrap();
        fs::write(workspace_dir.join("config").join("gauge_rules.yaml"), b"").unwrap();
        let target_exe_dir = root.join("target-release");
        fs::create_dir_all(&target_exe_dir).unwrap();
        let resolved_workspace =
            resolve_default_log_dir(Some(&target_exe_dir), Some(&workspace_dir));
        assert_eq!(resolved_workspace, workspace_dir.join("logs"));

        let _ = fs::remove_dir_all(&root);
    }
}
