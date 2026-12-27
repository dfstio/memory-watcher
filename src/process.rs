//! Reads process information from macOS. All `unsafe` code of the program is in this file.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};
use std::io;
use std::mem::{MaybeUninit, size_of};

/// A running process, as far as every user may see it.
#[derive(Clone, Debug, Default)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    /// Short name kept by the system, at most 15 characters.
    pub comm: String,
    /// Full path of the program. Empty if the file no longer exists.
    pub path: String,
}

impl Process {
    /// File name of the program, or its short name if the path is unknown.
    pub fn name(&self) -> &str {
        match self.path.rsplit('/').next() {
            Some(name) if !name.is_empty() => name,
            _ => &self.comm,
        }
    }
}

/// Memory use of a process, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Usage {
    /// Start time in system ticks. With the process number, it identifies a process.
    pub started: u64,
    /// Memory in use now, including compressed and swapped memory.
    pub memory: u64,
    /// Highest memory use since the start.
    pub peak: u64,
}

/// All running processes by process number.
pub fn list() -> HashMap<i32, Process> {
    pids()
        .into_iter()
        .filter_map(|pid| {
            // SAFETY: this flavor fills a `proc_bsdshortinfo`.
            let info: libc::proc_bsdshortinfo =
                unsafe { pid_info(pid, libc::PROC_PIDT_SHORTBSDINFO) }?;
            let process = Process {
                pid,
                parent: i32::try_from(info.pbsi_ppid).ok()?,
                comm: text(&info.pbsi_comm),
                path: path(pid),
            };
            Some((pid, process))
        })
        .collect()
}

/// Memory use of a process. `None` if it has ended or belongs to another user.
pub fn usage(pid: i32) -> Option<Usage> {
    let mut info = MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: `info` has the size and layout that this flavor writes.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if result != 0 {
        return None;
    }
    // SAFETY: the call succeeded, and all fields are integers, for which zeroes are valid.
    let info = unsafe { info.assume_init() };
    Some(Usage {
        started: info.ri_proc_start_abstime,
        memory: info.ri_phys_footprint,
        peak: info.ri_lifetime_max_phys_footprint,
    })
}

/// Working folder of a process.
pub fn folder(pid: i32) -> Option<String> {
    // SAFETY: this flavor fills a `proc_vnodepathinfo`.
    let info: libc::proc_vnodepathinfo = unsafe { pid_info(pid, libc::PROC_PIDVNODEPATHINFO) }?;
    let folder = text(info.pvi_cdir.vip_path.as_flattened());
    (!folder.is_empty()).then_some(folder)
}

/// Kills a process, unless its number now belongs to a different one.
pub fn kill(pid: i32, started: u64) -> io::Result<()> {
    if pid <= 1 || usage(pid).is_none_or(|usage| usage.started != started) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "it has already ended",
        ));
    }
    // SAFETY: `kill` takes no pointers, and `pid` names a single process.
    match unsafe { libc::kill(pid, libc::SIGKILL) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Local date and time, such as `2030-01-31 12:00:00`.
pub fn local_time() -> String {
    let mut parts = MaybeUninit::<libc::tm>::zeroed();
    let mut buffer: [c_char; 32] = [0; 32];
    // SAFETY: all pointers are valid for these calls, and the format is a C string whose
    // result fits into the buffer.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        if libc::localtime_r(&now, parts.as_mut_ptr()).is_null() {
            return String::from("unknown time");
        }
        libc::strftime(
            buffer.as_mut_ptr(),
            buffer.len(),
            c"%Y-%m-%d %H:%M:%S".as_ptr(),
            parts.as_ptr(),
        );
    }
    text(&buffer)
}

fn pids() -> Vec<i32> {
    // SAFETY: without a buffer, the call only returns the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Room for processes that start between the two calls.
    let mut pids = vec![0_i32; usize::try_from(count).unwrap_or(0) + 256];
    let bytes = c_int::try_from(pids.len() * size_of::<i32>()).unwrap_or(c_int::MAX);
    // SAFETY: the buffer is valid for `bytes` bytes.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids.retain(|&pid| pid > 0);
    pids
}

fn path(pid: i32) -> String {
    let mut buffer: [c_char; libc::PROC_PIDPATHINFO_MAXSIZE as usize] =
        [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is valid for the given number of bytes.
    let length = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<c_void>(),
            libc::PROC_PIDPATHINFO_MAXSIZE as u32,
        )
    };
    if length > 0 {
        text(&buffer)
    } else {
        String::new()
    }
}

/// Reads one kind of information about a process.
///
/// # Safety
///
/// `T` must be the C structure that `flavor` fills, and zeroes must be a valid value of it.
unsafe fn pid_info<T>(pid: i32, flavor: c_int) -> Option<T> {
    let mut info = MaybeUninit::<T>::zeroed();
    let size = c_int::try_from(size_of::<T>()).ok()?;
    // SAFETY: `info` is valid for `size` bytes.
    let written =
        unsafe { libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast::<c_void>(), size) };
    // SAFETY: the whole structure was written, and the caller chose the matching type.
    (written == size).then(|| unsafe { info.assume_init() })
}

/// Text up to the first zero byte. Control characters are replaced, so that a name cannot
/// break up a log line.
fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c.cast_unsigned())
        .collect();
    String::from_utf8_lossy(&bytes).replace(char::is_control, "?")
}
