//! The PengVIn side of the platform interface. Shared modules (src/) call `crate::platform::*`; the Windows build
//! has the same functions in windows/src/platform.rs.


/// This thread has a game thread block (Win32 TEB / `GS:` base set), so game code may run on it.
/// Uses userspace `host.memory().win32_tid()` when available (zero kernel `arch_prctl` syscall) and caches both
/// `true` and `false` per thread.
pub(crate) fn on_game_thread() -> bool {
    thread_local! {
        static CACHED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    }
    CACHED.with(|c| {
        match c.get() {
            1 => return true,
            2 => return false,
            _ => {}
        }
        let is_game = if let Some(h) = crate::host() {
            h.memory().win32_tid() != 0
        } else {
            const ARCH_GET_GS: libc::c_int = 0x1004;
            let mut base: u64 = 0;
            // SAFETY: reads this thread's own GS base into a local.
            unsafe { libc::syscall(libc::SYS_arch_prctl, ARCH_GET_GS, &mut base as *mut u64) == 0 && base != 0 }
        };
        c.set(if is_game { 1 } else { 2 });
        is_game
    })
}

/// Where shipped asset folders are looked for, in order: the assets folder, the data folder, the mods root, the mod
/// folder.
pub(crate) fn asset_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = crate::assets_dir() {
        roots.push(a.clone());
    }
    if let Some(d) = crate::data_dir() {
        roots.push(d.to_path_buf());
        if let Some(r) = crate::mods_root_from_data_dir(d) {
            roots.push(r.to_path_buf());
        }
    }
    if let Some(m) = crate::mod_dir() {
        roots.push(m.to_path_buf());
    }
    roots
}

fn is_game_dir(p: &std::path::Path) -> bool {
    p.join("packs.rpf").is_file() && p.join("game_scarlett_master.exe").is_file()
}

fn game_dir_from_candidate(p: &std::path::Path) -> Option<std::path::PathBuf> {
    if is_game_dir(p) {
        return Some(p.to_path_buf());
    }
    p.parent().filter(|parent| is_game_dir(parent)).map(std::path::Path::to_path_buf)
}

fn expand_tilde(raw: &str, home: Option<&std::path::Path>) -> std::path::PathBuf {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed == "~" {
        return home.map(std::path::Path::to_path_buf).unwrap_or_else(|| std::path::PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(h) = home {
            return h.join(rest);
        }
    }
    std::path::PathBuf::from(trimmed)
}

/// Parses a top-level `game = "..."` string value from PengVIn's `config.toml`.
fn parse_pengvin_config_game(text: &str, home: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut in_root = true;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_root = false;
            continue;
        }
        if !in_root {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim() == "game" {
            let v = v.trim();
            if !v.is_empty() {
                return Some(expand_tilde(v, home));
            }
        }
    }
    None
}

/// Discovers the `<game>` folder containing `packs.rpf` and `game_scarlett_master.exe`:
/// (a) `PENGVIN_GAME_DIR` (or `LARP_GAME_DIR`) env var,
/// (b) `/proc/self/fd` symlinks pointing at `packs.rpf` or `game_scarlett_master.exe`,
/// (c) `std::env::args_os()` path arguments,
/// (d) `larp_mods::pengvin::home()` (`LARP.ini` and `$XDG_CONFIG_HOME/PengVIn/config.toml` / `~/.config/PengVIn/config.toml`).
/// Cached once per process in a `OnceLock`.
pub(crate) fn game_dir() -> Option<std::path::PathBuf> {
    static CACHED: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    CACHED.get_or_init(discover_game_dir).clone()
}

fn discover_game_dir() -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};

    // (a) Explicit environment variables.
    for var in ["PENGVIN_GAME_DIR", "LARP_GAME_DIR"] {
        if let Some(val) = std::env::var_os(var) {
            let p = PathBuf::from(val);
            if let Some(dir) = game_dir_from_candidate(&p) {
                return Some(dir);
            }
        }
    }

    // (b) Open file descriptors in `/proc/self/fd` pointing to `packs.rpf` or `game_scarlett_master.exe`.
    if let Ok(rd) = std::fs::read_dir("/proc/self/fd") {
        for ent in rd.flatten() {
            let Ok(target) = std::fs::read_link(ent.path()) else { continue };
            let matches_game_file = target.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.eq_ignore_ascii_case("packs.rpf") || n.eq_ignore_ascii_case("game_scarlett_master.exe")
            });
            if matches_game_file {
                if let Some(dir) = target.parent().filter(|p| is_game_dir(p)) {
                    return Some(dir.to_path_buf());
                }
            }
        }
    }

    // (c) Command-line path arguments (plain paths or `--flag=<path>`).
    let cwd = std::env::current_dir().unwrap_or_default();
    for arg in std::env::args_os().skip(1) {
        let p = PathBuf::from(&arg);
        let full = if p.is_absolute() { p } else { cwd.join(&p) };
        if let Some(dir) = game_dir_from_candidate(&full) {
            return Some(dir);
        }
        if let Some(s) = arg.to_str() {
            if let Some((_, rhs)) = s.split_once('=') {
                if !rhs.is_empty() {
                    let q = Path::new(rhs);
                    let full = if q.is_absolute() { q.to_path_buf() } else { cwd.join(q) };
                    if let Some(dir) = game_dir_from_candidate(&full) {
                        return Some(dir);
                    }
                }
            }
        }
    }

    // (d) `larp_mods::pengvin::home()`: PengVIn `config.toml` and LARP's `LARP.ini`.
    #[cfg(target_os = "linux")]
    let home = larp_mods::pengvin::home();
    #[cfg(not(target_os = "linux"))]
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute());

    #[cfg(target_os = "linux")]
    if let Some(root) = crate::data_dir().and_then(crate::mods_root_from_data_dir) {
        let (ini, _) = larp_mods::pengvin::read(&root.join(larp_mods::pengvin::SETTINGS), home.as_deref());
        if let Some(g) = ini.game.as_deref().and_then(game_dir_from_candidate) {
            return Some(g);
        }
    }

    let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    if let Some(cfg_dir) = xdg_cfg {
        if let Ok(text) = std::fs::read_to_string(cfg_dir.join("PengVIn").join("config.toml")) {
            if let Some(g) = parse_pengvin_config_game(&text, home.as_deref()).as_deref().and_then(game_dir_from_candidate) {
                return Some(g);
            }
        }
    }

    None
}


/// The title's texture override (PengVIn ABI v1.1 `host.gpu_ext().tex_*`): fur-mask zone colours and eye colours drawn
/// into the textures.
pub(crate) mod tex {
    fn gpu<T>(f: impl FnOnce(pengvin_mod::gpu::GpuExt) -> T) -> Option<T> {
        crate::host().map(|h| f(h.gpu_ext()))
    }
    pub(crate) fn enabled() -> bool {
        gpu(|g| g.tex_enabled()).unwrap_or(false)
    }
    /// The texture override draws the leads' eye colours itself (PengVIn does; Windows leaves them to `iris`).
    pub(crate) fn draws_eyes() -> bool {
        enabled()
    }
    /// Script-thread tick of the texture backend: PengVIn's runs on its own thread.
    pub(crate) fn tick() {}
    pub(crate) fn on_save_load() {}
    pub(crate) fn set_enabled(on: bool) {
        gpu(|g| g.tex_set_enabled(on));
    }
    /// `scope`: 0 = Lead, 1 = Global.
    pub(crate) fn set_eye_scope(scope: u8) {
        gpu(|g| g.tex_set_eye_scope(scope));
    }
    /// `lead`: 0 = Lucia, 1 = Jason.
    pub(crate) fn set_eye_colour(lead: u8, rgb: Option<[u8; 3]>) -> bool {
        gpu(|g| g.tex_set_eye_colour(lead, rgb)).unwrap_or(false)
    }
    pub(crate) fn set_player_eye(rgb: Option<[u8; 3]>) -> bool {
        gpu(|g| g.tex_set_player_eye(rgb)).unwrap_or(false)
    }
    /// The title's private eye texture, for the eye element of an added item (0: none known).
    pub(crate) fn private_eye_texture() -> u64 {
        gpu(|g| g.tex_private_eye_texture()).unwrap_or(0)
    }
    /// No shipped PengVIn draws Nose Tip or Inner Ears into a texture mask: those two are neither offered nor sent.
    pub(crate) fn draws_nose_ears() -> bool {
        false
    }
    pub(crate) fn set_mask_colours_styled(name_hash: u64, zones: [Option<[u8; 3]>; crate::mask_texture::ZONES], eye: Option<[u8; 3]>, style: u8) -> bool {
        crate::host().is_some_and(|h| crate::pengvin_mask::set_mask(h, name_hash, &zones, eye, style))
    }
    /// An add-on's BC7 texture patch for the texture named `name_hash`, drawn between `v_min` and `v_max`.
    pub(crate) fn register_custom_bc7(name_hash: u64, v_min: f32, v_max: f32, patch: crate::addon_host::Bc7PatchFn, user_data: usize) {
        // the same C signature on both sides of the add-on ABI
        let cb: pengvin_mod::gpu::CustomBc7PatchFn = unsafe { std::mem::transmute(patch) };
        gpu(|g| unsafe { g.tex_register_custom_bc7(name_hash, v_min, v_max, cb, user_data) });
    }
    /// Redraws an add-on's patched texture.
    pub(crate) fn bump_custom_bc7(name_hash: u64) -> bool {
        gpu(|g| g.tex_bump_custom_bc7(name_hash)).unwrap_or(false)
    }

}

/// The native iris patch: none on PengVIn (the texture override draws eye colours).
pub(crate) mod iris {
    /// Script-thread tick of the iris backend.
    pub(crate) fn tick() {}
    pub(crate) fn on_save_load() {}

    pub(crate) fn available() -> bool {
        false
    }
    pub(crate) fn set_want(_model: u64, _rgb: Option<[u8; 3]>, _is_preview: bool) {}
}

/// Add-ons on PengVIn register over the event bus (`addon_events`); there is nothing to discover on disk.
pub(crate) fn discover_addons(_data_dir: &std::path::Path) {}

/// A head blob's vertex words were rewritten in place (face_mesh). PengVIn's GPU reads the title's memory: nothing to
/// do. True = done (false would ask the caller to write again later).
pub(crate) fn mesh_written(_mem: usize, _len: usize) -> bool {
    true
}

/// An export of the library holding `addr` (an add-on's init function), or None when it has no such export.
pub(crate) fn sibling_symbol(addr: usize, name: &std::ffi::CStr) -> Option<usize> {
    // SAFETY: dladdr only reads the loader's tables; RTLD_NOLOAD opens nothing new and dlclose undoes its reference.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(addr as *const libc::c_void, &mut info) == 0 || info.dli_fname.is_null() {
            return None;
        }
        let h = libc::dlopen(info.dli_fname, libc::RTLD_LAZY | libc::RTLD_NOLOAD);
        if h.is_null() {
            return None;
        }
        let s = libc::dlsym(h, name.as_ptr());
        libc::dlclose(h);
        (!s.is_null()).then_some(s as usize)
    }
}

/// A log line for PengVIn's own log.
pub(crate) fn host_log(line: &str) {
    if let Some(h) = crate::host() {
        h.log(pengvin_mod::LogLevel::Info, line);
    }
}

/// Resident set size of this process in bytes (`/proc/self/statm`).
pub(crate) fn rss_bytes() -> Option<u64> {
    let pages = parse_statm_resident_pages(&std::fs::read_to_string("/proc/self/statm").ok()?)?;
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page > 0).then(|| pages * page as u64)
}

/// CPU time (user + system, all threads) this process has used, in microseconds (`/proc/self/stat`).
pub(crate) fn cpu_time_us() -> Option<u64> {
    let ticks = parse_stat_cpu_ticks(&std::fs::read_to_string("/proc/self/stat").ok()?)?;
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    (hz > 0).then(|| ticks * 1_000_000 / hz as u64)
}

/// The second field of `/proc/self/statm`: resident pages.
fn parse_statm_resident_pages(text: &str) -> Option<u64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

/// utime + stime (clock ticks) from `/proc/self/stat`; the command name (field 2) may hold spaces and parentheses, so
/// fields are counted after the last `)`.
fn parse_stat_cpu_ticks(text: &str) -> Option<u64> {
    let rest = &text[text.rfind(')')? + 1..];
    // rest starts at field 3 (state); utime is field 14, stime field 15
    let mut f = rest.split_whitespace().skip(11);
    let utime: u64 = f.next()?.parse().ok()?;
    let stime: u64 = f.next()?.parse().ok()?;
    Some(utime + stime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statm_resident_field() {
        assert_eq!(parse_statm_resident_pages("123456 7890 321 4 0 5000 0\n"), Some(7890));
        assert_eq!(parse_statm_resident_pages("1"), None);
        assert_eq!(parse_statm_resident_pages("1 x 3"), None);
    }

    #[test]
    fn stat_cpu_ticks_with_awkward_name() {
        let line = "4242 (my (odd) name) S 1 4242 4242 0 -1 4194560 100 0 0 0 150 25 0 0 20 0 8 0 12345 1000000 500 18446744073709551615";
        assert_eq!(parse_stat_cpu_ticks(line), Some(175));
        assert_eq!(parse_stat_cpu_ticks("1 (a) S 1 2"), None);
        assert_eq!(parse_stat_cpu_ticks("garbage"), None);
    }

    #[test]
    fn live_readings_exist_on_linux() {
        assert!(rss_bytes().is_some_and(|b| b > 0));
        assert!(cpu_time_us().is_some());
    }

    #[test]
    fn parses_pengvin_config_game_path_with_tilde_and_ignores_tables() {
        let home = std::path::Path::new("/home/tester");
        let toml = "# comment\ngame = \"~/Games/Goose\" # inline\n[other]\ngame = \"/wrong\"\n";
        assert_eq!(
            parse_pengvin_config_game(toml, Some(home)),
            Some(std::path::PathBuf::from("/home/tester/Games/Goose"))
        );
        let in_table = "[section]\ngame = \"/wrong\"\n";
        assert_eq!(parse_pengvin_config_game(in_table, Some(home)), None);
    }

    #[test]
    fn game_dir_from_candidate_checks_both_sentinel_files() {
        let base = std::env::temp_dir().join(format!("vw-gdir-{}-{}", std::process::id(), crate::mem::tick_ms()));
        let _ = std::fs::create_dir_all(&base);
        assert_eq!(game_dir_from_candidate(&base), None);
        std::fs::write(base.join("packs.rpf"), b"p").unwrap();
        assert_eq!(game_dir_from_candidate(&base), None);
        std::fs::write(base.join("game_scarlett_master.exe"), b"e").unwrap();
        assert_eq!(game_dir_from_candidate(&base), Some(base.clone()));
        assert_eq!(game_dir_from_candidate(&base.join("packs.rpf")), Some(base.clone()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bounded_command_stdout_reads_truncates_and_times_out() {
        use std::time::{Duration, Instant};

        let ok = read_command_stdout_bounded(
            "sh",
            &["-c", "printf 'VW1:hello_world'"],
            CLIPBOARD_MAX_BYTES,
            Instant::now() + Duration::from_secs(1),
        );
        assert_eq!(ok.as_deref(), Some("VW1:hello_world"));

        let capped = read_command_stdout_bounded(
            "sh",
            &["-c", "head -c 40000 /dev/zero | tr '\\0' 'A'"],
            CLIPBOARD_MAX_BYTES,
            Instant::now() + Duration::from_secs(1),
        )
        .expect("large valid utf8 is truncated cleanly");
        assert_eq!(capped.len(), CLIPBOARD_MAX_BYTES);

        let started = Instant::now();
        let timed_out = read_command_stdout_bounded(
            "sh",
            &["-c", "sleep 5"],
            CLIPBOARD_MAX_BYTES,
            started + Duration::from_millis(120),
        );
        assert_eq!(timed_out, None);
        assert!(started.elapsed() < Duration::from_millis(600));

        let failed = read_command_stdout_bounded(
            "sh",
            &["-c", "exit 1"],
            CLIPBOARD_MAX_BYTES,
            Instant::now() + Duration::from_secs(1),
        );
        assert_eq!(failed, None);

        let bad_utf8 = read_command_stdout_bounded(
            "sh",
            &["-c", "printf '\\377\\376'"],
            CLIPBOARD_MAX_BYTES,
            Instant::now() + Duration::from_secs(1),
        );
        assert_eq!(bad_utf8, None);
    }
}

/// Sends a short status toast via PengVIn's ABI v1.0 host overlay (visible even when our studio UI is closed).
pub(crate) fn host_toast(msg: &str, duration_ms: u32) {
    if let Some(h) = crate::host() {
        h.toast(msg, duration_ms);
    }
}

/// Maximum UTF-8 bytes read from the system clipboard (32 KiB).
const CLIPBOARD_MAX_BYTES: usize = 32 * 1024;
/// Overall wall-clock deadline for [`get_clipboard_text`] so the game thread can never stall.
const CLIPBOARD_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);
/// Per-tool cap inside [`CLIPBOARD_READ_TIMEOUT`] so one wedged backend leaves budget for fallbacks.
const CLIPBOARD_TOOL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Reads UTF-8 text from the system clipboard (`wl-paste`, `xclip`, `xsel`).
/// Bounded to at most 32 KiB and at most 1 s total wait so it never hangs the game thread.
pub fn get_clipboard_text() -> Option<String> {
    let tools: [(&str, &[&str]); 3] = [
        ("wl-paste", &["--no-newline"]),
        ("xclip", &["-selection", "clipboard", "-o"]),
        ("xsel", &["--clipboard", "--output"]),
    ];
    let overall_deadline = std::time::Instant::now() + CLIPBOARD_READ_TIMEOUT;
    for (bin, args) in tools {
        let now = std::time::Instant::now();
        if now >= overall_deadline {
            break;
        }
        let tool_deadline = overall_deadline.min(now + CLIPBOARD_TOOL_TIMEOUT);
        if let Some(text) = read_command_stdout_bounded(bin, args, CLIPBOARD_MAX_BYTES, tool_deadline) {
            return Some(text);
        }
    }
    None
}

fn read_command_stdout_bounded(
    bin: &str,
    args: &[&str],
    max_bytes: usize,
    deadline: std::time::Instant,
) -> Option<String> {
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    let fd = stdout.as_raw_fd();
    // SAFETY: `fd` is the live pipe read end owned by `stdout`; setting `O_NONBLOCK` ensures reads never block past `deadline`.
    let nonblock_ok = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
    };
    if !nonblock_ok {
        drop(stdout);
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    let mut read_ok = false;

    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        let timeout_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: `pfd` points to a single valid `pollfd` struct for the duration of the syscall.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if rc == 0 || (pfd.revents & libc::POLLNVAL) != 0 {
            break;
        }

        let mut eof = false;
        let mut err = false;
        loop {
            let cap_left = (max_bytes + 1).saturating_sub(buf.len());
            if cap_left == 0 {
                truncated = true;
                break;
            }
            let want = chunk.len().min(cap_left);
            match stdout.read(&mut chunk[..want]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > max_bytes {
                        truncated = true;
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    err = true;
                    break;
                }
            }
        }
        if truncated || eof {
            read_ok = true;
            break;
        }
        if err {
            break;
        }
        if (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0 {
            read_ok = (pfd.revents & libc::POLLERR) == 0;
            break;
        }
    }

    drop(stdout);

    if !read_ok {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    if truncated {
        let _ = child.kill();
        let _ = child.wait();
        buf.truncate(max_bytes);
        return decode_utf8_prefix_bounded(buf);
    }

    let exit_ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) => {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                std::thread::sleep(rem.min(Duration::from_millis(10)));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };

    if !exit_ok {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn decode_utf8_prefix_bounded(mut buf: Vec<u8>) -> Option<String> {
    match String::from_utf8(buf) {
        Ok(s) => Some(s),
        Err(e) => {
            let utf8_err = e.utf8_error();
            if utf8_err.error_len().is_none() {
                let valid = utf8_err.valid_up_to();
                buf = e.into_bytes();
                buf.truncate(valid);
                String::from_utf8(buf).ok()
            } else {
                None
            }
        }
    }
}

/// Puts `text` on the system clipboard off-thread so the UI loop never blocks waiting on `wl-copy`/`xclip`/`xsel`.
pub(crate) fn set_clipboard_text(text: &str) -> bool {
    let owned = text.to_owned();
    std::thread::Builder::new()
        .name("vw-clipboard".into())
        .spawn(move || {
            use std::io::Write;
            use std::process::{Command, Stdio};
            let tools: [(&str, &[&str]); 3] = [
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ];
            for (bin, args) in tools {
                let Ok(mut child) = Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
                    continue;
                };
                let wrote = child.stdin.take().is_some_and(|mut s| s.write_all(owned.as_bytes()).is_ok());
                if wrote && wait_ok(&mut child) {
                    return;
                }
            }
        })
        .is_ok()
}

fn wait_ok(child: &mut std::process::Child) -> bool {
    for _ in 0..40 {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(25)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    false
}
