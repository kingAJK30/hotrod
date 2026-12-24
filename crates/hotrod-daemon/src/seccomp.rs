//! A system call filter for sandboxed commands.
//!
//! Mount rules alone do not stop a command from talking to a control socket such as D-Bus, because connecting to a
//! socket works even on a read-only mount. So commands cannot create Unix sockets at all.

const LD_W_ABS: u16 = 0x20;
const JEQ: u16 = 0x15;
const JGE: u16 = 0x35;
const AND: u16 = 0x54;
const RET: u16 = 0x06;

const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const ERRNO: u32 = 0x0005_0000;

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

// Offsets into struct seccomp_data (little-endian, so the low half of an argument comes first).
const NR: u32 = 0;
const ARCH_AT: u32 = 4;
const ARG0: u32 = 16;
const ARG1: u32 = 24;

struct Op(u16, u8, u8, u32);

/// The filter as the raw bytes bubblewrap expects.
pub fn filter() -> Vec<u8> {
    let deny = ERRNO | libc::EACCES as u32;
    let missing = ERRNO | libc::ENOSYS as u32;
    let mut p = vec![
        Op(LD_W_ABS, 0, 0, ARCH_AT),
        Op(JEQ, 1, 0, ARCH),
        Op(RET, 0, 0, KILL), // 32-bit calls have other numbers and would slip past
        Op(LD_W_ABS, 0, 0, NR),
        Op(JGE, 0, 1, 0x4000_0000), // the same goes for x32 calls
        Op(RET, 0, 0, KILL),
    ];
    // io_uring can open sockets without the socket call. The kernel keyring may hold secrets.
    for nr in [
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
    ] {
        p.push(Op(JEQ, 0, 1, nr as u32));
        p.push(Op(RET, 0, 0, missing));
    }
    p.extend([
        // socket: internet and netlink only.
        Op(JEQ, 0, 6, libc::SYS_socket as u32),
        Op(LD_W_ABS, 0, 0, ARG0),
        Op(JEQ, 3, 0, libc::AF_INET as u32),
        Op(JEQ, 2, 0, libc::AF_INET6 as u32),
        Op(JEQ, 1, 0, libc::AF_NETLINK as u32),
        Op(RET, 0, 0, deny),
        Op(RET, 0, 0, ALLOW),
        // socketpair: a datagram pair can be reconnected to another socket, so only the other types.
        Op(JEQ, 0, 4, libc::SYS_socketpair as u32),
        Op(LD_W_ABS, 0, 0, ARG1),
        Op(AND, 0, 0, 0xf),
        Op(JEQ, 0, 1, libc::SOCK_DGRAM as u32),
        Op(RET, 0, 0, deny),
        Op(RET, 0, 0, ALLOW),
    ]);
    let mut out = Vec::with_capacity(p.len() * 8);
    for Op(code, jump_true, jump_false, k) in p {
        out.extend(code.to_ne_bytes());
        out.extend([jump_true, jump_false]);
        out.extend(k.to_ne_bytes());
    }
    out
}
