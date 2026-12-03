# Run a command with process_vm_readv denied (EPERM), as some container
# runtimes' seccomp profiles do.
import ctypes, os, struct, sys

def insn(code, jt, jf, k):
    return struct.pack("HBBI", code, jt, jf, k)

prog = b"".join([
    insn(0x20, 0, 0, 4),            # load arch
    insn(0x15, 0, 3, 0xC000003E),   # x86_64?
    insn(0x20, 0, 0, 0),            # load nr
    insn(0x15, 0, 1, 310),          # process_vm_readv?
    insn(0x06, 0, 0, 0x00050000 | 1),  # SECCOMP_RET_ERRNO | EPERM
    insn(0x06, 0, 0, 0x7fff0000),   # SECCOMP_RET_ALLOW
])
libc = ctypes.CDLL(None, use_errno=True)
buf = ctypes.create_string_buffer(prog)

class Fprog(ctypes.Structure):
    _fields_ = [("len", ctypes.c_ushort), ("filter", ctypes.c_void_p)]

fprog = Fprog(len(prog) // 8, ctypes.addressof(buf))
PR_SET_NO_NEW_PRIVS, PR_SET_SECCOMP, SECCOMP_MODE_FILTER = 38, 22, 2
assert libc.prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
assert libc.prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, ctypes.byref(fprog)) == 0
os.execv(sys.argv[1], sys.argv[1:])
