//! The system calls we trace, for each ABI, and the seccomp filter that
//! stops tracees for them and lets every other system call run.

/// The system calls we trace, grouped by how their arguments are laid out.
#[derive(Clone, Copy, Debug)]
pub(super) enum Sys {
    /// open(path, flags)
    Open,
    /// creat(path, mode)
    Creat,
    /// openat(dirfd, path, flags)
    Openat,
    /// openat2(dirfd, path, how)
    Openat2,
    /// stat/lstat/access/readlink(path, ...); whether it follows a final
    /// symlink.
    Read0 {
        follow: bool,
    },
    /// newfstatat/statx/faccessat/readlinkat(dirfd, path, ...), with the
    /// index of the flags argument that may hold `AT_EMPTY_PATH` and
    /// `AT_SYMLINK_NOFOLLOW`, and whether it follows a final symlink otherwise.
    ReadAt {
        flags: Option<usize>,
        follow: bool,
    },
    Execve,
    Execveat,
    Unlink,
    Unlinkat,
    /// mkdir(path, mode)
    Mkdir,
    /// mkdirat(dirfd, path, mode)
    Mkdirat,
    /// rmdir(path)
    Rmdir,
    Rename,
    /// renameat (false) or renameat2 (true, has a flags argument)
    Renameat(bool),
    Link,
    Linkat,
    Symlink,
    Symlinkat,
    /// mknod(path, mode, dev)
    Mknod,
    /// mknodat(dirfd, path, mode, dev)
    Mknodat,
    /// truncate/utime/utimes/chmod/chown/lchown(path, ...), and whether it
    /// follows a final symlink.
    Modify0 {
        follow: bool,
    },
    /// utimensat/futimesat/fchmodat/fchownat(dirfd, path, ...), with the
    /// index of the flags argument that may hold `AT_SYMLINK_NOFOLLOW`. A
    /// null or empty path means `dirfd` itself.
    ModifyAt {
        flags: Option<usize>,
    },
    /// fchmod/fchown(fd, ...). (Not ftruncate, which needs a file opened
    /// for writing, as we've seen already.)
    ModifyFd,
}

#[cfg(target_arch = "x86_64")]
pub(super) mod arch {
    use super::Sys;
    use syscall_numbers::{x32, x86, x86_64};

    /// `AUDIT_ARCH_X86_64` and `AUDIT_ARCH_I386`, as seccomp reports them.
    const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
    const AUDIT_ARCH_I386: u32 = 0x4000_0003;
    /// `__AUDIT_ARCH_64BIT`: set for 64-bit architectures.
    const AUDIT_ARCH_64BIT: u32 = 0x8000_0000;
    /// `__X32_SYSCALL_BIT`: set in the numbers of x32 system calls.
    const X32_SYSCALL_BIT: u64 = 0x4000_0000;

    /// One of the system call ABIs that processes can use.
    pub struct Abi {
        /// The `AUDIT_ARCH` value that seccomp reports for it.
        pub audit_arch: u32,
        pub syscalls: &'static [(u32, Sys)],
    }

    /// A system call number from `syscall_numbers`.
    const fn nr(n: libc::c_long) -> u32 {
        assert!(n >= 0 && n <= u32::MAX as libc::c_long);
        n as u32
    }

    const STAT: Sys = Sys::Read0 { follow: true };
    const LSTAT: Sys = Sys::Read0 { follow: false };
    const FSTATAT: Sys = Sys::ReadAt {
        flags: Some(3),
        follow: true,
    };
    const STATX: Sys = Sys::ReadAt {
        flags: Some(2),
        follow: true,
    };
    const FACCESSAT: Sys = Sys::ReadAt {
        flags: None,
        follow: true,
    };
    const FACCESSAT2: Sys = Sys::ReadAt {
        flags: Some(3),
        follow: true,
    };
    const READLINKAT: Sys = Sys::ReadAt {
        flags: None,
        follow: false,
    };
    const MODIFY: Sys = Sys::Modify0 { follow: true };
    const LMODIFY: Sys = Sys::Modify0 { follow: false };
    const MODIFYAT: Sys = Sys::ModifyAt { flags: None };
    const UTIMENSAT: Sys = Sys::ModifyAt { flags: Some(3) };
    const FCHMODAT2: Sys = Sys::ModifyAt { flags: Some(3) };
    const FCHOWNAT: Sys = Sys::ModifyAt { flags: Some(4) };

    /// The table for 64-bit processes and x32 processes, which have the
    /// same system calls, by the numbers in each of `$abi`.
    macro_rules! x86_64_syscalls {
        ($($abi:ident),+) => {
            &[$(
                (nr($abi::SYS_open), Sys::Open),
                (nr($abi::SYS_creat), Sys::Creat),
                (nr($abi::SYS_openat), Sys::Openat),
                (nr($abi::SYS_openat2), Sys::Openat2),
                (nr($abi::SYS_stat), STAT),
                (nr($abi::SYS_lstat), LSTAT),
                (nr($abi::SYS_access), STAT),
                (nr($abi::SYS_readlink), LSTAT),
                (nr($abi::SYS_newfstatat), FSTATAT),
                (nr($abi::SYS_statx), STATX),
                (nr($abi::SYS_faccessat), FACCESSAT),
                (nr($abi::SYS_faccessat2), FACCESSAT2),
                (nr($abi::SYS_readlinkat), READLINKAT),
                (nr($abi::SYS_execve), Sys::Execve),
                (nr($abi::SYS_execveat), Sys::Execveat),
                (nr($abi::SYS_unlink), Sys::Unlink),
                (nr($abi::SYS_unlinkat), Sys::Unlinkat),
                (nr($abi::SYS_mkdir), Sys::Mkdir),
                (nr($abi::SYS_mkdirat), Sys::Mkdirat),
                (nr($abi::SYS_rmdir), Sys::Rmdir),
                (nr($abi::SYS_rename), Sys::Rename),
                (nr($abi::SYS_renameat), Sys::Renameat(false)),
                (nr($abi::SYS_renameat2), Sys::Renameat(true)),
                (nr($abi::SYS_link), Sys::Link),
                (nr($abi::SYS_linkat), Sys::Linkat),
                (nr($abi::SYS_symlink), Sys::Symlink),
                (nr($abi::SYS_symlinkat), Sys::Symlinkat),
                (nr($abi::SYS_mknod), Sys::Mknod),
                (nr($abi::SYS_mknodat), Sys::Mknodat),
                (nr($abi::SYS_truncate), MODIFY),
                (nr($abi::SYS_utime), MODIFY),
                (nr($abi::SYS_utimes), MODIFY),
                (nr($abi::SYS_chmod), MODIFY),
                (nr($abi::SYS_chown), MODIFY),
                (nr($abi::SYS_lchown), LMODIFY),
                (nr($abi::SYS_utimensat), UTIMENSAT),
                (nr($abi::SYS_futimesat), MODIFYAT),
                (nr($abi::SYS_fchmodat), MODIFYAT),
                (nr($abi::SYS_fchmodat2), FCHMODAT2),
                (nr($abi::SYS_fchownat), FCHOWNAT),
                (nr($abi::SYS_fchmod), Sys::ModifyFd),
                (nr($abi::SYS_fchown), Sys::ModifyFd),
            )+]
        };
    }

    /// 64-bit processes, and x32 processes (64-bit, with 32-bit pointers).
    const X86_64: &[(u32, Sys)] = x86_64_syscalls!(x86_64, x32);

    /// 32-bit processes.
    const I386: &[(u32, Sys)] = &[
        (nr(x86::SYS_open), Sys::Open),
        (nr(x86::SYS_creat), Sys::Creat),
        (nr(x86::SYS_openat), Sys::Openat),
        (nr(x86::SYS_openat2), Sys::Openat2),
        (nr(x86::SYS_oldstat), STAT),
        (nr(x86::SYS_oldlstat), LSTAT),
        (nr(x86::SYS_stat), STAT),
        (nr(x86::SYS_lstat), LSTAT),
        (nr(x86::SYS_stat64), STAT),
        (nr(x86::SYS_lstat64), LSTAT),
        (nr(x86::SYS_access), STAT),
        (nr(x86::SYS_readlink), LSTAT),
        (nr(x86::SYS_fstatat64), FSTATAT),
        (nr(x86::SYS_statx), STATX),
        (nr(x86::SYS_faccessat), FACCESSAT),
        (nr(x86::SYS_faccessat2), FACCESSAT2),
        (nr(x86::SYS_readlinkat), READLINKAT),
        (nr(x86::SYS_execve), Sys::Execve),
        (nr(x86::SYS_execveat), Sys::Execveat),
        (nr(x86::SYS_unlink), Sys::Unlink),
        (nr(x86::SYS_unlinkat), Sys::Unlinkat),
        (nr(x86::SYS_mkdir), Sys::Mkdir),
        (nr(x86::SYS_mkdirat), Sys::Mkdirat),
        (nr(x86::SYS_rmdir), Sys::Rmdir),
        (nr(x86::SYS_rename), Sys::Rename),
        (nr(x86::SYS_renameat), Sys::Renameat(false)),
        (nr(x86::SYS_renameat2), Sys::Renameat(true)),
        (nr(x86::SYS_link), Sys::Link),
        (nr(x86::SYS_linkat), Sys::Linkat),
        (nr(x86::SYS_symlink), Sys::Symlink),
        (nr(x86::SYS_symlinkat), Sys::Symlinkat),
        (nr(x86::SYS_mknod), Sys::Mknod),
        (nr(x86::SYS_mknodat), Sys::Mknodat),
        (nr(x86::SYS_truncate), MODIFY),
        (nr(x86::SYS_truncate64), MODIFY),
        (nr(x86::SYS_utime), MODIFY),
        (nr(x86::SYS_utimes), MODIFY),
        (nr(x86::SYS_chmod), MODIFY),
        (nr(x86::SYS_chown), MODIFY),
        (nr(x86::SYS_chown32), MODIFY),
        (nr(x86::SYS_lchown), LMODIFY),
        (nr(x86::SYS_lchown32), LMODIFY),
        (nr(x86::SYS_utimensat), UTIMENSAT),
        (nr(x86::SYS_utimensat_time64), UTIMENSAT),
        (nr(x86::SYS_futimesat), MODIFYAT),
        (nr(x86::SYS_fchmodat), MODIFYAT),
        (nr(x86::SYS_fchmodat2), FCHMODAT2),
        (nr(x86::SYS_fchownat), FCHOWNAT),
        (nr(x86::SYS_fchmod), Sys::ModifyFd),
        (nr(x86::SYS_fchown), Sys::ModifyFd),
        (nr(x86::SYS_fchown32), Sys::ModifyFd),
    ];

    /// The size of a pointer for a system call from this ABI: 8 for a
    /// 64-bit architecture, except for x32 system calls.
    pub fn pointer_size(audit_arch: u32, nr: u64) -> usize {
        if audit_arch & AUDIT_ARCH_64BIT != 0 && nr & X32_SYSCALL_BIT == 0 {
            8
        } else {
            4
        }
    }

    pub const ABIS: &[Abi] = &[
        Abi {
            audit_arch: AUDIT_ARCH_X86_64,
            syscalls: X86_64,
        },
        Abi {
            audit_arch: AUDIT_ARCH_I386,
            syscalls: I386,
        },
    ];

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Each number appears once in its ABI's table.
        #[test]
        fn distinct_numbers() {
            for abi in ABIS {
                let mut numbers: Vec<u32> = abi.syscalls.iter().map(|&(nr, _)| nr).collect();
                numbers.sort_unstable();
                let len = numbers.len();
                numbers.dedup();
                assert_eq!(numbers.len(), len, "{:#x}", abi.audit_arch);
            }
        }

        /// x32 numbers are the native ones with the x32 bit, except for
        /// execve and execveat, which take x32's pointers.
        #[test]
        fn x32_numbers() {
            assert_eq!(
                x32::SYS_open,
                x86_64::SYS_open | X32_SYSCALL_BIT as libc::c_long
            );
            assert_eq!(x32::SYS_execve, 520 | X32_SYSCALL_BIT as libc::c_long);
            assert_eq!(pointer_size(AUDIT_ARCH_X86_64, nr(x32::SYS_open).into()), 4);
            assert_eq!(
                pointer_size(AUDIT_ARCH_X86_64, nr(x86_64::SYS_open).into()),
                8
            );
            assert_eq!(pointer_size(AUDIT_ARCH_I386, nr(x86::SYS_open).into()), 4);
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
compile_error!("troublemaker currently supports only x86_64 Linux");

pub(super) fn lookup(audit_arch: u32, nr: u64) -> Option<Sys> {
    let abi = arch::ABIS.iter().find(|abi| abi.audit_arch == audit_arch)?;
    let nr = u32::try_from(nr).ok()?;
    abi.syscalls
        .iter()
        .find(|&&(n, _)| n == nr)
        .map(|&(_, sys)| sys)
}

/// A seccomp program that returns `SECCOMP_RET_TRACE` for the traced system
/// calls of each ABI and `SECCOMP_RET_ALLOW` for everything else.
pub(super) fn build_filter() -> Vec<libc::sock_filter> {
    const LD_W_ABS: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JEQ_K: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const RET_K: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
    const NR_OFFSET: u32 = 0;
    const ARCH_OFFSET: u32 = 4;
    let stmt = |code, k| libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    };
    // Jumps forward to a target filled in below if equal, else go on.
    let jump_if = |k| libc::sock_filter {
        code: JEQ_K,
        jt: 0,
        jf: 0,
        k,
    };

    let mut prog = vec![stmt(LD_W_ABS, ARCH_OFFSET)];
    let mut to_abi = Vec::new();
    for abi in arch::ABIS {
        to_abi.push(prog.len());
        prog.push(jump_if(abi.audit_arch));
    }
    prog.push(stmt(RET_K, libc::SECCOMP_RET_ALLOW));
    let mut abi_starts = Vec::new();
    let mut to_trace = Vec::new();
    for abi in arch::ABIS {
        abi_starts.push(prog.len());
        prog.push(stmt(LD_W_ABS, NR_OFFSET));
        for &(nr, _) in abi.syscalls {
            to_trace.push(prog.len());
            prog.push(jump_if(nr));
        }
        prog.push(stmt(RET_K, libc::SECCOMP_RET_ALLOW));
    }
    let trace = prog.len();
    prog.push(stmt(RET_K, libc::SECCOMP_RET_TRACE));

    let offset = |from: usize, to: usize| u8::try_from(to - from - 1).expect("filter too long");
    for (&at, &start) in to_abi.iter().zip(&abi_starts) {
        prog[at].jt = offset(at, start);
    }
    for &at in &to_trace {
        prog[at].jt = offset(at, trace);
    }
    prog
}
