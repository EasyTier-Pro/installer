use std::path::PathBuf;
use std::process::Stdio;

pub(crate) struct Platform {
    pub(crate) os: &'static str,
    pub(crate) arch: &'static str,
}

pub(crate) fn detect_platform() -> anyhow::Result<Platform> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    let et_os = match os {
        "linux" => "linux",
        "windows" => "windows",
        "macos" => "darwin",
        "freebsd" => "freebsd",
        _ => anyhow::bail!("不支持的操作系统: {}", os),
    };

    let et_arch = match (os, arch) {
        ("windows", "x86") => "i686",
        ("windows", "aarch64") => "arm64",
        (_, "x86_64" | "aarch64") | ("linux", "riscv64" | "loongarch64") => arch,
        ("linux", "arm") => {
            // Rust reports both arm and armv7 targets as target_arch = "arm".
            let is_armv7 = env!("INSTALLER_TARGET").starts_with("armv7-");
            match (is_armv7, cfg!(target_abi = "eabihf")) {
                (true, true) => "armv7hf",
                (true, false) => "armv7",
                (false, true) => "armhf",
                (false, false) => "arm",
            }
        }
        ("linux", "mips") if cfg!(target_endian = "little") => "mipsel",
        ("linux", "mips") => "mips",
        (_, "arm") => "arm",
        _ => anyhow::bail!("不支持的架构: {}", arch),
    };

    Ok(Platform {
        os: et_os,
        arch: et_arch,
    })
}

pub(crate) fn default_install_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        directories::ProjectDirs::from("cn", "easytier", "agent")
            .map(|d| d.data_dir().join("easytier"))
            .unwrap_or_else(|| {
                let local_app_data = std::env::var("LOCALAPPDATA")
                    .unwrap_or_else(|_| r"C:\Users\Default\AppData\Local".to_string());
                PathBuf::from(local_app_data).join("easytier")
            })
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/usr/local/easytier")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathBuf::from("/opt/easytier")
    }
}

pub(crate) fn default_cache_dir() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("cn", "easytier", "agent") {
        return dirs.cache_dir().join("downloads");
    }

    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| r"C:\Users\Default\AppData\Local".to_string());
        PathBuf::from(local_app_data)
            .join("easytier")
            .join("downloads")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/tmp/easytier/downloads")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathBuf::from("/tmp/easytier/downloads")
    }
}

/// 检测当前是否以 root / 管理员身份运行。
pub(crate) fn is_elevated() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(windows)]
    {
        // net session 只有管理员才能成功执行
        std::process::Command::new("cmd")
            .args(["/C", "net", "session"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

/// 尝试以提升后的权限重新运行交互式安装。
/// Unix 下用 sudo -E；Windows 下通过 UAC (ShellExecuteExW + runas) 自动提权。
pub(crate) fn relaunch_elevated_for_install() -> anyhow::Result<std::process::ExitStatus> {
    let args = std::env::args().skip(1).collect();
    let stdin = Stdio::inherit();
    #[cfg(target_os = "macos")]
    let stdin = {
        use std::io::IsTerminal;

        if !std::io::stdin().is_terminal()
            && std::io::stderr().is_terminal()
            && let Some(tty) = open_controlling_terminal().or_else(|| {
                // 跨用户会话可能无法打开实际设备。按 isatty 判断的 sudo 仍可使用此入口。
                std::fs::File::open("/dev/tty").ok()
            })
        {
            // sudo 可能把管道中的命令放到 PTY 的后台进程组。
            // 在 macOS 上，切回前台后首次 tcsetattr 仍会返回 EINTR。
            Stdio::from(tty)
        } else {
            stdin
        }
    };
    relaunch_elevated_with_final_args(args, false, stdin)
}

#[cfg(target_os = "macos")]
pub(crate) fn sync_install_terminal_foreground() {
    use std::os::fd::AsRawFd;

    let fd = std::io::stderr().as_raw_fd();
    let foreground = unsafe { libc::tcgetpgrp(fd) };
    if foreground > 0 && foreground != unsafe { libc::getpgrp() } {
        // sudo 可能在 PTY 的后台进程组启动命令。让 tcdrain 先触发
        // SIGTTOU，sudo 切回前台后，首次交互的 tcsetattr 就不会被打断。
        // Darwin 会向被中断的 tcdrain 返回 EINTR，无需再次排空输出。
        let _ = unsafe { libc::tcdrain(fd) };
    }
}

#[cfg(target_os = "macos")]
fn open_controlling_terminal() -> Option<std::fs::File> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};

    // sudo 的部分版本比较设备号，/dev/tty 的设备号与实际控制终端不同。
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let bytes_read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if bytes_read != size {
        return None;
    }
    let device = unsafe { info.assume_init() }.e_tdev;
    // 内核用 NODEV（-1）表示进程没有控制终端。
    if device == u32::MAX {
        return None;
    }

    let terminal = std::fs::read_dir("/dev")
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| {
            entry.metadata().is_ok_and(|meta| {
                meta.file_type().is_char_device() && meta.rdev() == u64::from(device)
            })
        })?;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY)
        .open(terminal.path())
        .ok()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn relaunch_elevated_with_replaced_args(
    args: &[&str],
) -> anyhow::Result<std::process::ExitStatus> {
    relaunch_elevated_with_final_args(
        args.iter().map(|s| s.to_string()).collect(),
        false,
        Stdio::inherit(),
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn relaunch_elevated_with_replaced_args_hidden(
    args: &[&str],
) -> anyhow::Result<std::process::ExitStatus> {
    relaunch_elevated_with_final_args(
        args.iter().map(|s| s.to_string()).collect(),
        true,
        Stdio::inherit(),
    )
}

fn relaunch_elevated_with_final_args(
    args: Vec<String>,
    hidden: bool,
    stdin: Stdio,
) -> anyhow::Result<std::process::ExitStatus> {
    #[cfg(unix)]
    {
        let _ = hidden;
        let exe = std::env::current_exe()?;

        let mut cmd = std::process::Command::new("sudo");
        cmd.arg("-E").arg(&exe).args(&args);
        cmd.stdin(stdin)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let status = cmd.status().map_err(|e| {
            anyhow::anyhow!("无法调用 sudo ({})，请手动使用 sudo 重新运行本程序", e)
        })?;

        Ok(status)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::process::ExitStatusExt;

        let _ = stdin;
        let mut args = args;
        let exe = std::env::current_exe()?;
        crate::style::debug(&format!("Windows 提权开始: exe={}", exe.display()));
        if let Ok(cwd) = std::env::current_dir() {
            crate::style::debug(&format!("Windows 提权开始: cwd={}", cwd.display()));
        }
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            crate::style::debug(&format!(
                "Windows 提权开始: LOCALAPPDATA={}",
                local_app_data
            ));
        }
        crate::style::debug(&format!(
            "Windows 提权开始: 初始参数={:?}",
            redact_sensitive_args(&args)
        ));
        let has_install_dir_arg = args.iter().any(|arg| arg == "--install-dir" || arg == "-i");
        if !has_install_dir_arg {
            let install_dir = default_install_dir();
            crate::style::debug(&format!(
                "Windows 提权开始: 自动追加 install_dir={}",
                install_dir.display()
            ));
            args.push("--install-dir".to_string());
            args.push(install_dir.to_string_lossy().to_string());
        }
        let has_debug_arg = args.iter().any(|arg| arg == "--debug");
        if crate::style::debug_enabled() && !has_debug_arg {
            crate::style::debug("Windows 提权开始: 自动追加 --debug");
            args.push("--debug".to_string());
        }
        crate::style::debug(&format!(
            "Windows 提权开始: 最终参数={:?}",
            redact_sensitive_args(&args)
        ));

        let params = format_windows_params(&args);
        crate::style::debug(&format!(
            "Windows 提权开始: 参数字符串={}",
            format_windows_params(&redact_sensitive_args(&args))
        ));

        let exe_wide: Vec<u16> = std::ffi::OsStr::new(&exe)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let param_wide: Vec<u16> = params.encode_utf16().chain(Some(0)).collect();
        let verb_wide: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
        let cwd = std::env::current_dir()?;
        let cwd_wide: Vec<u16> = cwd.as_os_str().encode_wide().chain(Some(0)).collect();

        let mut sei =
            unsafe { std::mem::zeroed::<windows_sys::Win32::UI::Shell::SHELLEXECUTEINFOW>() };
        sei.cbSize = std::mem::size_of::<windows_sys::Win32::UI::Shell::SHELLEXECUTEINFOW>() as u32;
        sei.fMask = windows_sys::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS;
        sei.hwnd = std::ptr::null_mut();
        sei.lpVerb = verb_wide.as_ptr();
        sei.lpFile = exe_wide.as_ptr();
        sei.lpParameters = if params.is_empty() {
            std::ptr::null()
        } else {
            param_wide.as_ptr()
        };
        sei.lpDirectory = cwd_wide.as_ptr();
        sei.nShow = if hidden {
            windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE
        } else {
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL
        };

        let ok = unsafe { windows_sys::Win32::UI::Shell::ShellExecuteExW(&mut sei) };
        if ok == 0 {
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            anyhow::bail!("请求管理员权限失败 (ShellExecuteExW 错误码: {})", err);
        }
        crate::style::debug("Windows 提权开始: ShellExecuteExW 调用成功，等待管理员子进程退出");

        if sei.hProcess.is_null() {
            anyhow::bail!("无法获取提升后进程的句柄");
        }

        unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(
                sei.hProcess,
                windows_sys::Win32::System::Threading::INFINITE,
            );

            let mut exit_code: u32 = 0;
            if windows_sys::Win32::System::Threading::GetExitCodeProcess(
                sei.hProcess,
                &mut exit_code,
            ) == 0
            {
                windows_sys::Win32::Foundation::CloseHandle(sei.hProcess);
                anyhow::bail!("无法获取提升后进程的退出码");
            }
            crate::style::debug(&format!(
                "Windows 提权结束: 管理员子进程退出码={}",
                exit_code
            ));

            windows_sys::Win32::Foundation::CloseHandle(sei.hProcess);

            // Windows 退出码是 u32；std::process::ExitStatus 的 from_raw 在 Windows 上接受 u32
            Ok(std::process::ExitStatus::from_raw(exit_code))
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn redact_sensitive_args(args: &[String]) -> Vec<String> {
    let mut redacted = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            redacted.push("<redacted>".to_string());
            redact_next = false;
            continue;
        }

        if arg == "--service-config-url" {
            redacted.push(arg.clone());
            redact_next = true;
        } else if arg.starts_with("--service-config-url=") {
            redacted.push("--service-config-url=<redacted>".to_string());
        } else {
            redacted.push(arg.clone());
        }
    }
    redacted
}

#[cfg_attr(not(windows), allow(dead_code))]
fn format_windows_params(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'))
    {
        return arg.to_string();
    }

    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                quoted.push(ch);
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

pub(crate) fn build_config_server_url(
    console_url: &str,
    override_base: Option<String>,
    console_config_server_url: &str,
) -> anyhow::Result<String> {
    if let Some(base) = override_base {
        return Ok(base);
    }
    let base = console_config_server_url.trim();
    if !base.is_empty() {
        return Ok(base.to_string());
    }
    let url = console_url.parse::<reqwest::Url>()?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("无法解析 Console 地址"))?;
    Ok(format!("tcp://{}:22020", host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_console_config_server_url_before_fallback() {
        let url = build_config_server_url(
            "https://api.console.easytier.net",
            None,
            "tcp://et-web.console.easytier.net:22020",
        )
        .expect("config server url");

        assert_eq!(url, "tcp://et-web.console.easytier.net:22020");
    }

    #[test]
    fn explicit_config_server_override_wins() {
        let url = build_config_server_url(
            "https://api.console.easytier.net",
            Some("tcp://custom.example:22020".to_string()),
            "tcp://et-web.console.easytier.net:22020",
        )
        .expect("config server url");

        assert_eq!(url, "tcp://custom.example:22020");
    }

    #[test]
    fn falls_back_to_console_host_when_api_has_no_config_server_url() {
        let url = build_config_server_url("https://api.console.easytier.net", None, "")
            .expect("config server url");

        assert_eq!(url, "tcp://api.console.easytier.net:22020");
    }

    #[test]
    fn redacts_service_config_url_from_debug_args() {
        let args = vec![
            "install-service".to_string(),
            "--service-config-url".to_string(),
            "tcp://console.easytier.cn:22020/bootstrap-token".to_string(),
            "--install-dir".to_string(),
            "/tmp/easytier".to_string(),
        ];

        assert_eq!(
            redact_sensitive_args(&args),
            vec![
                "install-service".to_string(),
                "--service-config-url".to_string(),
                "<redacted>".to_string(),
                "--install-dir".to_string(),
                "/tmp/easytier".to_string(),
            ]
        );
    }

    #[test]
    fn quotes_windows_args_with_embedded_quotes_and_backslashes() {
        let args = vec![
            "upgrade-service".to_string(),
            "--version".to_string(),
            r#"v2.6.4" --install-dir C:\bad"#.to_string(),
            r#"C:\Program Files\EasyTier\"#.to_string(),
        ];

        assert_eq!(
            format_windows_params(&args),
            r#"upgrade-service --version "v2.6.4\" --install-dir C:\bad" "C:\Program Files\EasyTier\\""#,
        );
    }
}
