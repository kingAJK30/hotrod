//! Tries one connection the sandbox must block and prints "reached" or "blocked". The sandbox tests also run it
//! outside the sandbox, to prove that each attempt works there. It connects and exits; it sends nothing.

use std::io::Error;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["unix", path] => UnixStream::connect(path).map(drop),
        ["tcp", addr] => TcpStream::connect_timeout(&addr.parse::<SocketAddr>().unwrap(), Duration::from_secs(2)).map(drop),
        // A datagram pair can be pointed at another socket without the socket call.
        ["pair", path] => pair(path),
        ["uring"] => {
            let mut params = [0u8; 120];
            // SAFETY: the kernel fills in a 120-byte struct.
            check(unsafe { libc::syscall(libc::SYS_io_uring_setup, 1, params.as_mut_ptr()) })
        }
        // SAFETY: no pointers involved.
        ["userns"] => check(unsafe { libc::unshare(libc::CLONE_NEWUSER) }.into()),
        _ => panic!("usage: hotrod-test-escape unix|tcp|pair|uring|userns [target]"),
    };
    match result {
        Ok(()) => println!("reached"),
        Err(e) => println!("blocked: {e}"),
    }
}

fn check(r: i64) -> Result<(), Error> {
    if r < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

fn pair(path: &str) -> Result<(), Error> {
    let mut fds = [0; 2];
    // SAFETY: plain libc calls on local, correctly sized buffers.
    unsafe {
        check(libc::socketpair(libc::AF_UNIX, libc::SOCK_DGRAM, 0, fds.as_mut_ptr()).into())?;
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as u16;
        for (to, from) in addr.sun_path.iter_mut().zip(path.bytes()) {
            *to = from as libc::c_char;
        }
        check(libc::connect(fds[0], (&raw const addr).cast(), size_of::<libc::sockaddr_un>() as u32).into())
    }
}
