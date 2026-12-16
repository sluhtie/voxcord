//! Safe Rust wrapper around Windows suspended-process DLL injection (`CreateProcessW` +
//! `CREATE_SUSPENDED` + `LoadLibraryW` remote thread + `ResumeThread`).
//!
//! Original `Discord.exe` on disk is never modified and no files are written into Discord's
//! installation directory.

#[cfg(windows)]
mod imp {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::Arc;

    use anyhow::{bail, Context, Result};
    use windows::core::{s, w, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
    use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use windows::Win32::System::Threading::{
        CreateProcessW, CreateRemoteThread, GetExitCodeProcess, GetExitCodeThread, ResumeThread,
        TerminateProcess, WaitForSingleObject, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
        INFINITE, LPTHREAD_START_ROUTINE, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    struct OwnedHandle(HANDLE);

    // SAFETY: Win32 process HANDLEs are valid across threads in the same process and are closed
    // exactly once when the last `Arc<OwnedHandle>` drops.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// Handle to a spawned Windows `Discord.exe` process with `voxcord_win_native.dll` loaded.
    #[derive(Clone)]
    pub struct InjectedProcess {
        pid: u32,
        handle: Arc<OwnedHandle>,
    }

    impl InjectedProcess {
        /// OS process ID of the launched `Discord.exe`.
        pub fn pid(&self) -> u32 {
            self.pid
        }

        /// Blocks until the process exits and returns its exit code.
        pub fn wait(&self) -> Result<u32> {
            unsafe {
                let res = WaitForSingleObject(self.handle.0, INFINITE);
                if res != WAIT_OBJECT_0 {
                    bail!("WaitForSingleObject on Discord.exe failed: {:?}", res);
                }
                let mut code = 0u32;
                let _ = GetExitCodeProcess(self.handle.0, &mut code);
                Ok(code)
            }
        }

        /// Requests graceful shutdown via `WM_CLOSE` (preventing Discord Phoenix's boot-state
        /// crash-fallback counter from tripping) and falls back to `TerminateProcess` after 1.5s.
        pub fn kill(&self) -> Result<()> {
            unsafe extern "system" fn close_pid_windows(
                hwnd: HWND,
                lparam: LPARAM,
            ) -> windows::core::BOOL {
                let target_pid = lparam.0 as u32;
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == target_pid {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                true.into()
            }

            unsafe {
                let _ = EnumWindows(Some(close_pid_windows), LPARAM(self.pid as isize));
                if WaitForSingleObject(self.handle.0, 1500) != WAIT_OBJECT_0 {
                    let _ = TerminateProcess(self.handle.0, 0);
                }
            }
            Ok(())
        }
    }

    /// Spawns `exe` suspended, loads `dll_path` into it via `LoadLibraryW` before `main()` runs,
    /// then resumes the main thread.
    pub fn spawn_discord_with_dll(
        exe: &Path,
        args: &[String],
        env_vars: &[(String, String)],
        dll_path: &Path,
    ) -> Result<InjectedProcess> {
        if !exe.is_file() {
            bail!("Discord executable not found: {}", exe.display());
        }
        if !dll_path.is_file() {
            bail!("Voxcord native DLL not found: {}", dll_path.display());
        }

        let canonical_dll = dll_path
            .canonicalize()
            .unwrap_or_else(|_| dll_path.to_path_buf());
        let dll_str = strip_verbatim_prefix(&canonical_dll.to_string_lossy());
        let dll_wide: Vec<u16> = dll_str.encode_utf16().chain(std::iter::once(0)).collect();

        let exe_str = strip_verbatim_prefix(&exe.to_string_lossy());
        let mut cmdline = quote_win_arg(&exe_str);
        for arg in args {
            cmdline.push(' ');
            cmdline.push_str(&quote_win_arg(arg));
        }
        let mut cmdline_wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
        let exe_wide: Vec<u16> = exe_str.encode_utf16().chain(std::iter::once(0)).collect();

        let cwd_wide: Option<Vec<u16>> = exe.parent().map(|p| {
            let s = strip_verbatim_prefix(&p.to_string_lossy());
            s.encode_utf16().chain(std::iter::once(0)).collect()
        });

        let env_block = build_unicode_env_block(env_vars);

        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();

        unsafe {
            CreateProcessW(
                PCWSTR(exe_wide.as_ptr()),
                Some(PWSTR(cmdline_wide.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                Some(env_block.as_ptr() as *const c_void),
                cwd_wide
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                &si,
                &mut pi,
            )
            .with_context(|| format!("CreateProcessW(CREATE_SUSPENDED) failed for {exe_str}"))?;

            let inject_res = inject_dll_into_suspended(pi.hProcess, &dll_wide);
            if let Err(err) = inject_res {
                let _ = TerminateProcess(pi.hProcess, 1);
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
                return Err(err);
            }

            let prev_suspend = ResumeThread(pi.hThread);
            let _ = CloseHandle(pi.hThread);
            if prev_suspend == u32::MAX {
                let _ = TerminateProcess(pi.hProcess, 1);
                let _ = CloseHandle(pi.hProcess);
                bail!("ResumeThread on Discord.exe failed");
            }

            Ok(InjectedProcess {
                pid: pi.dwProcessId,
                handle: Arc::new(OwnedHandle(pi.hProcess)),
            })
        }
    }

    unsafe fn inject_dll_into_suspended(h_process: HANDLE, dll_wide: &[u16]) -> Result<()> {
        let byte_len = std::mem::size_of_val(dll_wide);
        let remote_buf = VirtualAllocEx(
            h_process,
            None,
            byte_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_buf.is_null() {
            bail!("VirtualAllocEx in suspended Discord.exe failed");
        }

        let mut written = 0usize;
        let write_res = WriteProcessMemory(
            h_process,
            remote_buf,
            dll_wide.as_ptr() as *const c_void,
            byte_len,
            Some(&mut written),
        );
        if let Err(err) = write_res {
            let _ = VirtualFreeEx(h_process, remote_buf, 0, MEM_RELEASE);
            return Err(err).context("WriteProcessMemory for DLL path failed");
        }

        let k32 = GetModuleHandleW(w!("kernel32.dll"))
            .context("GetModuleHandleW(kernel32.dll) failed")?;
        let load_lib_raw = GetProcAddress(k32, s!("LoadLibraryW"))
            .context("GetProcAddress(LoadLibraryW) failed")?;
        let start_routine: LPTHREAD_START_ROUTINE = Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            unsafe extern "system" fn(*mut c_void) -> u32,
        >(load_lib_raw));

        let remote_thread =
            CreateRemoteThread(h_process, None, 0, start_routine, Some(remote_buf), 0, None)
                .context("CreateRemoteThread(LoadLibraryW) failed")?;

        let wait_res = WaitForSingleObject(remote_thread, 15_000);
        let mut exit_code = 0u32;
        let _ = GetExitCodeThread(remote_thread, &mut exit_code);
        let _ = CloseHandle(remote_thread);
        let _ = VirtualFreeEx(h_process, remote_buf, 0, MEM_RELEASE);

        if wait_res != WAIT_OBJECT_0 {
            bail!("LoadLibraryW remote thread timed out or failed: {wait_res:?}");
        }
        // Note: on x64, `exit_code` is the lower 32 bits of the HMODULE (0 only if LoadLibraryW
        // returned NULL or rare 4GiB-aligned base).
        if exit_code == 0 {
            eprintln!(
                "warning: LoadLibraryW remote thread returned 0; check %TEMP%\\voxcord-native.log"
            );
        }
        Ok(())
    }

    fn strip_verbatim_prefix(s: &str) -> String {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            s.to_string()
        }
    }

    fn quote_win_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
            return arg.to_string();
        }
        let mut out = String::with_capacity(arg.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..(backslashes * 2 + 1) {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push(ch);
                }
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
        out
    }

    fn build_unicode_env_block(overrides: &[(String, String)]) -> Vec<u16> {
        // Windows requires case-insensitive sorted UTF-16 environment blocks.
        let mut map: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (k, v) in std::env::vars() {
            map.insert(k.to_ascii_uppercase(), (k, v));
        }
        for (k, v) in overrides {
            map.insert(k.to_ascii_uppercase(), (k.clone(), v.clone()));
        }
        let mut block = Vec::new();
        for (_, (k, v)) in map {
            block.extend(k.encode_utf16());
            block.push(b'=' as u16);
            block.extend(v.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }
}

#[cfg(windows)]
pub use imp::{spawn_discord_with_dll, InjectedProcess};

#[cfg(not(windows))]
mod stub {
    use std::path::Path;

    use anyhow::{bail, Result};

    /// Stub handle for non-Windows builds so workspace builds & tests stay warning-free.
    #[derive(Clone)]
    pub struct InjectedProcess;

    impl InjectedProcess {
        pub fn pid(&self) -> u32 {
            0
        }

        pub fn wait(&self) -> Result<u32> {
            bail!("Windows DLL loader is only supported on Windows")
        }

        pub fn kill(&self) -> Result<()> {
            bail!("Windows DLL loader is only supported on Windows")
        }
    }

    pub fn spawn_discord_with_dll(
        _exe: &Path,
        _args: &[String],
        _env_vars: &[(String, String)],
        _dll_path: &Path,
    ) -> Result<InjectedProcess> {
        bail!("Windows DLL loader is only supported on Windows")
    }
}

#[cfg(not(windows))]
pub use stub::{spawn_discord_with_dll, InjectedProcess};
