//! Reading a stopped tracee: its system call, ptrace event messages, and
//! its memory.

use super::fail;
use crate::event::Labels;
use std::fs;
use std::io;
use std::os::unix::fs::FileExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

/// What `PTRACE_GET_SYSCALL_INFO` (Linux 5.3+) says about a stopped tracee.
pub(super) enum SyscallInfo {
    /// Stopped by our seccomp filter, before the system call runs.
    Seccomp {
        arch: u32,
        nr: u64,
        args: [u64; 6],
    },
    /// Stopped after the system call returned.
    Exit {
        rval: i64,
        is_error: bool,
    },
    Other,
}

pub(super) fn syscall_info(pid: libc::pid_t) -> Option<SyscallInfo> {
    // SAFETY: ptrace_syscall_info is plain data, valid when zeroed.
    let mut info: libc::ptrace_syscall_info = unsafe { std::mem::zeroed() };
    let n = unsafe {
        libc::ptrace(
            libc::PTRACE_GET_SYSCALL_INFO,
            pid,
            size_of::<libc::ptrace_syscall_info>() as *mut libc::c_void,
            (&raw mut info).cast::<libc::c_void>(),
        )
    };
    if n <= 0 {
        // ESRCH means the tracee was killed; anything else means the kernel
        // doesn't support this (before Linux 5.3).
        let err = io::Error::last_os_error();
        if n < 0 && err.raw_os_error() != Some(libc::ESRCH) {
            fail(format!(
                "ptrace(PTRACE_GET_SYSCALL_INFO) failed ({err}); troublemaker needs Linux 5.3 or later"
            ));
        }
        return None;
    }
    // SAFETY: `op` says which union member the kernel filled in.
    Some(unsafe {
        match info.op {
            libc::PTRACE_SYSCALL_INFO_SECCOMP => SyscallInfo::Seccomp {
                arch: info.arch,
                nr: info.u.seccomp.nr,
                args: info.u.seccomp.args,
            },
            libc::PTRACE_SYSCALL_INFO_EXIT => SyscallInfo::Exit {
                rval: info.u.exit.sval,
                is_error: info.u.exit.is_error != 0,
            },
            _ => SyscallInfo::Other,
        }
    })
}

pub(super) fn event_msg(pid: libc::pid_t) -> Option<libc::c_ulong> {
    let mut msg: libc::c_ulong = 0;
    let r = unsafe {
        libc::ptrace(
            libc::PTRACE_GETEVENTMSG,
            pid,
            ptr::null_mut::<libc::c_void>(),
            (&raw mut msg).cast::<libc::c_void>(),
        )
    };
    (r != -1).then_some(msg)
}

/// Read a NUL-terminated string of at most `PATH_MAX` bytes from the
/// tracee's memory.
pub(super) fn read_cstr(pid: libc::pid_t, addr: u64) -> Option<Vec<u8>> {
    read_cstr_max(pid, addr, libc::PATH_MAX as usize)
}

/// Read a NUL-terminated string of at most `max` bytes from the tracee's
/// memory.
pub(super) fn read_cstr_max(pid: libc::pid_t, addr: u64, max: usize) -> Option<Vec<u8>> {
    if addr == 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut offset = addr;
    let mut buf = [0u8; 4096];
    while out.len() <= max {
        // Most strings are short paths; read more at a time for long ones.
        // Don't read across a page boundary: the next page may be unmapped.
        let chunk = if out.is_empty() { 256 } else { buf.len() };
        let len = chunk.min(4096 - (offset % 4096) as usize);
        let n = read_memory(pid, offset, &mut buf[..len])?;
        if n == 0 {
            return None;
        }
        if let Some(end) = buf[..n].iter().position(|&b| b == 0) {
            out.extend_from_slice(&buf[..end]);
            return Some(out);
        }
        out.extend_from_slice(&buf[..n]);
        offset += n as u64;
    }
    None
}

pub(super) fn read_u64(pid: libc::pid_t, addr: u64) -> Option<u64> {
    let mut buf = [0u8; 8];
    (read_memory(pid, addr, &mut buf)? == 8).then(|| u64::from_ne_bytes(buf))
}

/// Set when `process_vm_readv` isn't allowed (some container runtimes'
/// seccomp profiles deny it), to read /proc/PID/mem instead.
static NO_VM_READV: AtomicBool = AtomicBool::new(false);

/// Read a tracee's memory. None if the address isn't readable, which a
/// tracee's bad argument can cause; if we can't read memory at all, the
/// trace fails.
pub(super) fn read_memory(pid: libc::pid_t, addr: u64, buf: &mut [u8]) -> Option<usize> {
    if !NO_VM_READV.load(Ordering::Relaxed) {
        let local = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        let remote = libc::iovec {
            iov_base: addr as *mut libc::c_void,
            iov_len: buf.len(),
        };
        let n =
            unsafe { libc::process_vm_readv(pid, &raw const local, 1, &raw const remote, 1, 0) };
        if n >= 0 {
            return Some(n as usize);
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::EPERM | libc::ENOSYS) => NO_VM_READV.store(true, Ordering::Relaxed),
            _ => return None,
        }
    }
    match fs::File::open(format!("/proc/{pid}/mem")) {
        Ok(mem) => mem.read_at(buf, addr).ok(),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            fail(format!("can't read the memory of traced processes: {err}"));
            None
        }
        Err(_) => None,
    }
}

/// The `TROUBLEMAKER_*` variables in a tracee's environment array.
pub(super) fn read_labels(pid: libc::pid_t, envp: u64, pointer_size: usize) -> Labels {
    let mut labels = Labels::new();
    for i in 0..100_000 {
        let mut buf = [0u8; 8];
        let at = envp + (i * pointer_size) as u64;
        if envp == 0 || read_memory(pid, at, &mut buf[..pointer_size]) != Some(pointer_size) {
            break;
        }
        let entry = u64::from_le_bytes(buf);
        if entry == 0 {
            break;
        }
        if let Some(var) = read_cstr(pid, entry)
            && var.starts_with(b"TROUBLEMAKER_")
            && let Some(eq) = var.iter().position(|&b| b == b'=')
        {
            labels.insert(
                String::from_utf8_lossy(&var[..eq]).into_owned(),
                String::from_utf8_lossy(&var[eq + 1..]).into_owned(),
            );
        }
    }
    labels
}
