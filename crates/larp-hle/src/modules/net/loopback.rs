// VODKA Continued, 2026-12-29. Shared local-only policy from Normal (ce75e9b6).
//! A console without a network cable: the title reaches loopback only.
//!
//! Every way out of Winsock and WinHTTP a title can import or look up by
//! name is vetted here; the rest of both DLLs is the host's own.
//!
//! * Connects (also by name, by list, `ConnectEx` from `WSAIoctl`) and
//!   datagram sends to anything but 127.0.0.0/8 and ::1 fail with
//!   `WSAENETUNREACH`.
//! * Forward lookups other than `localhost` and IP literals fail with
//!   `WSAHOST_NOT_FOUND`; reverse lookups of other addresses come back
//!   numeric, or fail if a name is required, as with no network.
//! * `WinHttpConnect` to a host that is not loopback fails with
//!   `ERROR_WINHTTP_CANNOT_CONNECT`, so no request (or WebSocket) handle can
//!   exist for one. Proxies are off and proxy auto-detection (WPAD, PAC
//!   downloads) fails with `ERROR_WINHTTP_AUTODETECTION_FAILED`.
//! * A bind to all interfaces is narrowed to loopback, so nothing on the
//!   network can connect in.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::{CStr, c_char, c_void};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::SetLastError;

// Both runtimes resolve these specific exports in System32. Some older
// systems lack newer calls. Fail locally instead of unwinding across FFI.
macro_rules! host {
    ($dll:literal, $name:literal: $ty:ty, $missing:expr) => {{
        static ADDRESS: OnceLock<Option<usize>> = OnceLock::new();
        let Some(address) = *ADDRESS.get_or_init(|| super::function($dll, $name)) else {
            // SAFETY: only this thread's error code.
            unsafe { SetLastError(windows_sys::Win32::Foundation::ERROR_PROC_NOT_FOUND) };
            return $missing;
        };
        // SAFETY: each call site supplies the signature of the named system export.
        unsafe { std::mem::transmute::<usize, $ty>(address) }
    }};
}

const SOCKET_ERROR: i32 = -1;
const INVALID_SOCKET: Socket = !0;
const WSAEINVAL: i32 = 10022;
const WSAEADDRNOTAVAIL: i32 = 10049;
const WSAENETUNREACH: i32 = 10051;
const WSASERVICE_NOT_FOUND: i32 = 10108;
const WSAHOST_NOT_FOUND: i32 = 11001;
const ERROR_WINHTTP_CANNOT_CONNECT: u32 = 12029;
const ERROR_WINHTTP_AUTODETECTION_FAILED: u32 = 12180;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;
const NI_NUMERICHOST: i32 = 0x02;
const NI_NAMEREQD: i32 = 0x04;
const SIO_GET_EXTENSION_FUNCTION_POINTER: u32 = 0xC800_0006;
const SIO_GET_MULTIPLE_EXTENSION_FUNCTION_POINTER: u32 = 0xC800_0024;
const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
const WINHTTP_OPTION_PROXY: u32 = 38;
const WINHTTP_OPTION_PROXY_RESULT_ENTRY: u32 = 39;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_RESOLUTION_HOSTNAME: u32 = 165;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid(u32, u16, u16, [u8; 8]);

const WSAID_CONNECTEX: Guid = Guid(
    0x25a2_07b9,
    0xddf3,
    0x4660,
    [0x8e, 0xe9, 0x76, 0xe5, 0x8c, 0x74, 0x06, 0x3e],
);
const WSAID_WSASENDMSG: Guid = Guid(
    0xa441_e712,
    0x754f,
    0x43ca,
    [0x84, 0xa7, 0x0d, 0xee, 0x44, 0xcf, 0x60, 0x6d],
);

type Socket = usize;
type Handle = *mut c_void;

/// One notice per operation. Keep endpoint names and addresses out of logs.
fn once(what: &'static str) {
    static SEEN: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&what) {
        seen.push(what);
        drop(seen);
        tracing::debug!("network: {what}");
    }
}

fn wsa_error(code: i32) {
    host!("ws2_32.dll", "WSASetLastError": extern "system" fn(i32), ())(code);
}

fn narrow(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| {
        // SAFETY: the title passes a NUL-terminated string.
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

fn wide(text: *const u16) -> Option<String> {
    // SAFETY: the title passes a NUL-terminated string or null.
    (!text.is_null()).then(|| unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    })
}

/// An IPv4 or IPv6 `sockaddr` of `len` bytes.
fn socket_addr(addr: *const u8, len: i32) -> Option<SocketAddr> {
    let len = usize::try_from(len).ok()?;
    if addr.is_null() || len < 4 {
        return None;
    }
    // SAFETY: the title passes `len` readable bytes.
    let b = unsafe { std::slice::from_raw_parts(addr, len) };
    let port = u16::from_be_bytes([b[2], b[3]]);
    match u16::from_le_bytes([b[0], b[1]]) {
        AF_INET if len >= 16 => Some((<[u8; 4]>::try_from(&b[4..8]).ok()?, port).into()),
        AF_INET6 if len >= 28 => Some((<[u8; 16]>::try_from(&b[8..24]).ok()?, port).into()),
        _ => None,
    }
}

/// A raw address of family `kind` (`gethostbyaddr` style).
fn raw_ip(addr: *const c_char, len: i32, kind: i32) -> Option<IpAddr> {
    let len = usize::try_from(len).ok()?;
    if addr.is_null() {
        return None;
    }
    // SAFETY: the title passes `len` readable bytes.
    let b = unsafe { std::slice::from_raw_parts(addr.cast::<u8>(), len) };
    match (u16::try_from(kind).ok()?, len) {
        (AF_INET, 4..) => Some(<[u8; 4]>::try_from(&b[..4]).ok()?.into()),
        (AF_INET6, 16..) => Some(<[u8; 16]>::try_from(&b[..16]).ok()?.into()),
        _ => None,
    }
}

fn loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// `localhost` or a loopback literal (bracketed IPv6 too).
fn loopback_name(name: &str) -> bool {
    if let Some(bare) = name.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return bare.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| loopback(ip.into()));
    }
    name.eq_ignore_ascii_case("localhost") || name.parse().is_ok_and(loopback)
}

/// True for a loopback `sockaddr`; otherwise logs the refusal and sets
/// `WSAENETUNREACH`. Other address families count as off the machine.
fn reachable(what: &'static str, addr: *const u8, len: i32) -> bool {
    match socket_addr(addr, len) {
        Some(a) if loopback(a.ip()) => true,
        _ => {
            once(what);
            wsa_error(WSAENETUNREACH);
            false
        }
    }
}

/// Connecting by name: only to loopback. A name would need a lookup
/// (`WSAHOST_NOT_FOUND`), an address a route (`WSAENETUNREACH`).
fn reachable_name(name: Option<String>) -> bool {
    match name {
        Some(name) if !loopback_name(&name) => {
            let literal = name.parse::<IpAddr>().is_ok();
            once("connect blocked");
            wsa_error(if literal {
                WSAENETUNREACH
            } else {
                WSAHOST_NOT_FOUND
            });
            false
        }
        // No name: the host rejects the call itself.
        _ => true,
    }
}

/// Names answered without asking the network: none, `localhost`, IP
/// literals (connecting to one is vetted separately).
fn resolvable(name: Option<String>) -> bool {
    match name {
        Some(name)
            if !(name.is_empty()
                || name.eq_ignore_ascii_case("localhost")
                || name.parse::<IpAddr>().is_ok()) =>
        {
            once("name lookup blocked");
            wsa_error(WSAHOST_NOT_FOUND);
            false
        }
        _ => true,
    }
}

/// Reverse lookups ask DNS unless the address is loopback.
fn reverse_resolvable(ip: Option<IpAddr>) -> bool {
    match ip {
        Some(ip) if loopback(ip) => true,
        _ => {
            once("reverse lookup blocked");
            false
        }
    }
}

/// `getnameinfo` flags that keep a host name lookup on the machine: the
/// numeric form, as without a network, or `None` if a name is required.
fn name_info_flags(sa: *const u8, len: i32, host_wanted: bool, flags: i32) -> Option<i32> {
    if !host_wanted
        || flags & NI_NUMERICHOST != 0
        || reverse_resolvable(socket_addr(sa, len).map(|a| a.ip()))
    {
        Some(flags)
    } else if flags & NI_NAMEREQD != 0 {
        wsa_error(WSAHOST_NOT_FOUND);
        None
    } else {
        Some(flags | NI_NUMERICHOST)
    }
}

// Connects.

pub extern "system" fn connect(s: Socket, name: *const u8, len: i32) -> i32 {
    if !reachable("connect blocked", name, len) {
        return SOCKET_ERROR;
    }
    host!("ws2_32.dll", "connect": extern "system" fn(Socket, *const u8, i32) -> i32, SOCKET_ERROR)(s, name, len)
}

pub extern "system" fn WSAConnect(
    s: Socket,
    name: *const u8,
    len: i32,
    caller_data: *const c_void,
    callee_data: *mut c_void,
    sqos: *const c_void,
    gqos: *const c_void,
) -> i32 {
    if !reachable("connect blocked", name, len) {
        return SOCKET_ERROR;
    }
    host!("ws2_32.dll", "WSAConnect": extern "system" fn(Socket, *const u8, i32, *const c_void, *mut c_void, *const c_void, *const c_void) -> i32, SOCKET_ERROR)(
        s,
        name,
        len,
        caller_data,
        callee_data,
        sqos,
        gqos,
    )
}

pub extern "system" fn WSAConnectByNameA(
    s: Socket,
    node: *const c_char,
    service: *const c_char,
    local_len: *mut u32,
    local: *mut c_void,
    remote_len: *mut u32,
    remote: *mut c_void,
    timeout: *const c_void,
    reserved: *mut c_void,
) -> i32 {
    if !reachable_name(narrow(node)) {
        return 0;
    }
    host!("ws2_32.dll", "WSAConnectByNameA": extern "system" fn(Socket, *const c_char, *const c_char, *mut u32, *mut c_void, *mut u32, *mut c_void, *const c_void, *mut c_void) -> i32, 0)(
        s, node, service, local_len, local, remote_len, remote, timeout, reserved,
    )
}

pub extern "system" fn WSAConnectByNameW(
    s: Socket,
    node: *const u16,
    service: *const u16,
    local_len: *mut u32,
    local: *mut c_void,
    remote_len: *mut u32,
    remote: *mut c_void,
    timeout: *const c_void,
    reserved: *mut c_void,
) -> i32 {
    if !reachable_name(wide(node)) {
        return 0;
    }
    host!("ws2_32.dll", "WSAConnectByNameW": extern "system" fn(Socket, *const u16, *const u16, *mut u32, *mut c_void, *mut u32, *mut c_void, *const c_void, *mut c_void) -> i32, 0)(
        s, node, service, local_len, local, remote_len, remote, timeout, reserved,
    )
}

/// `SOCKET_ADDRESS`; a `SOCKET_ADDRESS_LIST` is an `i32` count, then these
/// (pointer aligned).
#[repr(C)]
struct SocketAddress {
    addr: *const u8,
    len: i32,
}

/// Every candidate must be loopback.
pub extern "system" fn WSAConnectByList(
    s: Socket,
    list: *const u8,
    local_len: *mut u32,
    local: *mut c_void,
    remote_len: *mut u32,
    remote: *mut c_void,
    timeout: *const c_void,
    reserved: *mut c_void,
) -> i32 {
    if !list.is_null() {
        // SAFETY: the title passes a `SOCKET_ADDRESS_LIST`.
        let entries = unsafe {
            let count = usize::try_from(list.cast::<i32>().read()).unwrap_or(0);
            std::slice::from_raw_parts(list.add(8).cast::<SocketAddress>(), count)
        };
        if !entries
            .iter()
            .all(|e| reachable("connect blocked", e.addr, e.len))
        {
            return 0;
        }
    }
    host!("ws2_32.dll", "WSAConnectByList": extern "system" fn(Socket, *const u8, *mut u32, *mut c_void, *mut u32, *mut c_void, *const c_void, *mut c_void) -> i32, 0)(
        s, list, local_len, local, remote_len, remote, timeout, reserved,
    )
}

pub extern "system" fn WSAJoinLeaf(
    s: Socket,
    name: *const u8,
    len: i32,
    caller_data: *const c_void,
    callee_data: *mut c_void,
    sqos: *const c_void,
    gqos: *const c_void,
    flags: u32,
) -> Socket {
    if !reachable("connect blocked", name, len) {
        return INVALID_SOCKET;
    }
    host!("ws2_32.dll", "WSAJoinLeaf": extern "system" fn(Socket, *const u8, i32, *const c_void, *mut c_void, *const c_void, *const c_void, u32) -> Socket, INVALID_SOCKET)(
        s,
        name,
        len,
        caller_data,
        callee_data,
        sqos,
        gqos,
        flags,
    )
}

/// `ConnectEx` as `WSAIoctl` hands it out: vetted, then the socket's own.
extern "system" fn connect_ex(
    s: Socket,
    name: *const u8,
    len: i32,
    send: *const c_void,
    send_len: u32,
    sent: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    if !reachable("connect blocked", name, len) {
        return 0;
    }
    let (mut real, mut size) = (0usize, 0u32);
    let ioctl = host!("ws2_32.dll", "WSAIoctl": extern "system" fn(Socket, u32, *const c_void, u32, *mut c_void, u32, *mut u32, *mut c_void, *const c_void) -> i32, 0);
    let guid = WSAID_CONNECTEX;
    let found = ioctl(
        s,
        SIO_GET_EXTENSION_FUNCTION_POINTER,
        (&raw const guid).cast(),
        16,
        (&raw mut real).cast(),
        8,
        &mut size,
        std::ptr::null_mut(),
        std::ptr::null(),
    );
    if found != 0 || real == 0 {
        return 0;
    }
    // SAFETY: the provider's `ConnectEx` for this socket.
    let real = unsafe {
        std::mem::transmute::<
            usize,
            extern "system" fn(
                Socket,
                *const u8,
                i32,
                *const c_void,
                u32,
                *mut u32,
                *mut c_void,
            ) -> i32,
        >(real)
    };
    real(s, name, len, send, send_len, sent, overlapped)
}

fn extension(guid: Guid) -> Option<usize> {
    match guid {
        WSAID_CONNECTEX => Some(connect_ex as *const () as usize),
        WSAID_WSASENDMSG => Some(WSASendMsg as *const () as usize),
        _ => None,
    }
}

/// The `ConnectEx` and `WSASendMsg` pointers it hands out are ours; the
/// multi-pointer query (Registered I/O, whose `RIOSendEx` takes any
/// address) is refused as by an old system. Other controls pass through.
pub extern "system" fn WSAIoctl(
    s: Socket,
    code: u32,
    input: *const c_void,
    input_len: u32,
    output: *mut c_void,
    output_len: u32,
    returned: *mut u32,
    overlapped: *mut c_void,
    completion: *const c_void,
) -> i32 {
    // A pending request could otherwise publish an unchecked pointer after this function returns.
    if code == SIO_GET_MULTIPLE_EXTENSION_FUNCTION_POINTER
        || (code == SIO_GET_EXTENSION_FUNCTION_POINTER
            && (!overlapped.is_null() || !completion.is_null() || input.is_null() || output.is_null()
                || input_len < 16 || output_len < size_of::<usize>() as u32))
    {
        wsa_error(WSAEINVAL);
        return SOCKET_ERROR;
    }
    let replace = if code == SIO_GET_EXTENSION_FUNCTION_POINTER {
        // SAFETY: the title supplied a complete GUID. The output may reuse
        // its storage, so take the decision before Windows fills the result.
        extension(unsafe { input.cast::<Guid>().read_unaligned() })
    } else {
        None
    };
    let result = host!("ws2_32.dll", "WSAIoctl": extern "system" fn(Socket, u32, *const c_void, u32, *mut c_void, u32, *mut u32, *mut c_void, *const c_void) -> i32, SOCKET_ERROR)(
        s, code, input, input_len, output, output_len, returned, overlapped, completion,
    );
    if result == 0 && let Some(ours) = replace {
        // SAFETY: synchronous success and room for a pointer, checked above.
        unsafe { output.cast::<usize>().write_unaligned(ours) };
    }
    result
}

// Datagram sends.

/// Without an address it sends to the connected peer, which `connect` vetted;
/// so does a stream socket whatever `to` says (Winsock ignores it there).
pub extern "system" fn sendto(
    s: Socket,
    buf: *const u8,
    len: i32,
    flags: i32,
    to: *const u8,
    to_len: i32,
) -> i32 {
    if !to.is_null() && !stream(s) && !reachable("datagram blocked", to, to_len) {
        return SOCKET_ERROR;
    }
    host!("ws2_32.dll", "sendto": extern "system" fn(Socket, *const u8, i32, i32, *const u8, i32) -> i32, SOCKET_ERROR)(
        s, buf, len, flags, to, to_len,
    )
}

pub extern "system" fn WSASendTo(
    s: Socket,
    buffers: *const c_void,
    count: u32,
    sent: *mut u32,
    flags: u32,
    to: *const u8,
    to_len: i32,
    overlapped: *mut c_void,
    completion: *const c_void,
) -> i32 {
    if !to.is_null() && !stream(s) && !reachable("datagram blocked", to, to_len) {
        return SOCKET_ERROR;
    }
    host!("ws2_32.dll", "WSASendTo": extern "system" fn(Socket, *const c_void, u32, *mut u32, u32, *const u8, i32, *mut c_void, *const c_void) -> i32, SOCKET_ERROR)(
        s, buffers, count, sent, flags, to, to_len, overlapped, completion,
    )
}

/// A connection-oriented socket, whose sends go to the peer `connect` vetted.
fn stream(s: Socket) -> bool {
    const SOL_SOCKET: i32 = 0xffff;
    const SO_TYPE: i32 = 0x1008;
    const SOCK_STREAM: i32 = 1;
    let (mut kind, mut len) = (0i32, 4i32);
    let getsockopt = host!("ws2_32.dll", "getsockopt": extern "system" fn(Socket, i32, i32, *mut i32, *mut i32) -> i32, false);
    getsockopt(s, SOL_SOCKET, SO_TYPE, &mut kind, &mut len) == 0 && kind == SOCK_STREAM
}

/// The start of a `WSAMSG`: the destination.
#[repr(C)]
struct MessageName {
    name: *const u8,
    len: i32,
}

pub extern "system" fn WSASendMsg(
    s: Socket,
    message: *const c_void,
    flags: u32,
    sent: *mut u32,
    overlapped: *mut c_void,
    completion: *const c_void,
) -> i32 {
    // SAFETY: the title passes a `WSAMSG` or null.
    if let Some(m) = unsafe { message.cast::<MessageName>().as_ref() }
        && !m.name.is_null()
        && !reachable("datagram blocked", m.name, m.len)
    {
        return SOCKET_ERROR;
    }
    host!("ws2_32.dll", "WSASendMsg": extern "system" fn(Socket, *const c_void, u32, *mut u32, *mut c_void, *const c_void) -> i32, SOCKET_ERROR)(
        s, message, flags, sent, overlapped, completion,
    )
}

/// All interfaces become loopback, the only one an unplugged console has;
/// any other address is not ours (`WSAEADDRNOTAVAIL`).
// shortcut: `[::]` becomes `[::1]`, so a dual-stack listener no longer hears
// 127.0.0.1; bind both families if a title relies on that.
pub extern "system" fn bind(s: Socket, name: *const u8, len: i32) -> i32 {
    let host_bind = host!("ws2_32.dll", "bind": extern "system" fn(Socket, *const u8, i32) -> i32, SOCKET_ERROR);
    bind_local(name, len, |addr, len| host_bind(s, addr, len))
}

fn bind_local(name: *const u8, len: i32, apply: impl FnOnce(*const u8, i32) -> i32) -> i32 {
    match socket_addr(name, len) {
        Some(a) if loopback(a.ip()) => apply(name, len),
        Some(a) if a.ip().is_unspecified() => {
            once("bind narrowed to loopback");
            // SAFETY: `socket_addr` checked `len` readable bytes.
            let mut local = unsafe { std::slice::from_raw_parts(name, len as usize) }.to_vec();
            match a {
                SocketAddr::V4(_) => local[4..8].copy_from_slice(&[127, 0, 0, 1]),
                SocketAddr::V6(_) => local[23] = 1,
            }
            apply(local.as_ptr(), len)
        }
        _ => {
            once("bind blocked");
            wsa_error(WSAEADDRNOTAVAIL);
            SOCKET_ERROR
        }
    }
}

// Forward lookups.

pub extern "system" fn getaddrinfo(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    result: *mut *mut c_void,
) -> i32 {
    if !resolvable(narrow(node)) {
        return WSAHOST_NOT_FOUND;
    }
    host!("ws2_32.dll", "getaddrinfo": extern "system" fn(*const c_char, *const c_char, *const c_void, *mut *mut c_void) -> i32, WSAHOST_NOT_FOUND)(
        node, service, hints, result,
    )
}

pub extern "system" fn GetAddrInfoW(
    node: *const u16,
    service: *const u16,
    hints: *const c_void,
    result: *mut *mut c_void,
) -> i32 {
    if !resolvable(wide(node)) {
        return WSAHOST_NOT_FOUND;
    }
    host!("ws2_32.dll", "GetAddrInfoW": extern "system" fn(*const u16, *const u16, *const c_void, *mut *mut c_void) -> i32, WSAHOST_NOT_FOUND)(
        node, service, hints, result,
    )
}

pub extern "system" fn GetAddrInfoExA(
    name: *const c_char,
    service: *const c_char,
    namespace: u32,
    provider: *const c_void,
    hints: *const c_void,
    result: *mut *mut c_void,
    timeout: *const c_void,
    overlapped: *mut c_void,
    completion: *const c_void,
    handle: *mut Handle,
) -> i32 {
    if !resolvable(narrow(name)) {
        return WSAHOST_NOT_FOUND;
    }
    host!("ws2_32.dll", "GetAddrInfoExA": extern "system" fn(*const c_char, *const c_char, u32, *const c_void, *const c_void, *mut *mut c_void, *const c_void, *mut c_void, *const c_void, *mut Handle) -> i32, WSAHOST_NOT_FOUND)(
        name, service, namespace, provider, hints, result, timeout, overlapped, completion, handle,
    )
}

pub extern "system" fn GetAddrInfoExW(
    name: *const u16,
    service: *const u16,
    namespace: u32,
    provider: *const c_void,
    hints: *const c_void,
    result: *mut *mut c_void,
    timeout: *const c_void,
    overlapped: *mut c_void,
    completion: *const c_void,
    handle: *mut Handle,
) -> i32 {
    if !resolvable(wide(name)) {
        return WSAHOST_NOT_FOUND;
    }
    host!("ws2_32.dll", "GetAddrInfoExW": extern "system" fn(*const u16, *const u16, u32, *const c_void, *const c_void, *mut *mut c_void, *const c_void, *mut c_void, *const c_void, *mut Handle) -> i32, WSAHOST_NOT_FOUND)(
        name, service, namespace, provider, hints, result, timeout, overlapped, completion, handle,
    )
}

pub extern "system" fn gethostbyname(name: *const c_char) -> *mut c_void {
    if !resolvable(narrow(name)) {
        return std::ptr::null_mut();
    }
    host!("ws2_32.dll", "gethostbyname": extern "system" fn(*const c_char) -> *mut c_void, std::ptr::null_mut())(name)
}

pub extern "system" fn WSAAsyncGetHostByName(
    window: Handle,
    message: u32,
    name: *const c_char,
    buf: *mut c_char,
    buf_len: i32,
) -> Handle {
    if !resolvable(narrow(name)) {
        return std::ptr::null_mut();
    }
    host!("ws2_32.dll", "WSAAsyncGetHostByName": extern "system" fn(Handle, u32, *const c_char, *mut c_char, i32) -> Handle, std::ptr::null_mut())(
        window, message, name, buf, buf_len,
    )
}

/// Name-space queries (DNS, also network lists and Bluetooth) are refused
/// as a console without a network answers them.
// shortcut: local name spaces are refused too; pass those through if a title
// needs one.
pub extern "system" fn WSALookupServiceBeginA(
    _restrictions: *const c_void,
    _flags: u32,
    _lookup: *mut Handle,
) -> i32 {
    once("name-space query blocked");
    wsa_error(WSASERVICE_NOT_FOUND);
    SOCKET_ERROR
}

/// See [`WSALookupServiceBeginA`].
pub extern "system" fn WSALookupServiceBeginW(
    restrictions: *const c_void,
    flags: u32,
    lookup: *mut Handle,
) -> i32 {
    WSALookupServiceBeginA(restrictions, flags, lookup)
}

// Reverse lookups.

pub extern "system" fn gethostbyaddr(addr: *const c_char, len: i32, kind: i32) -> *mut c_void {
    if !reverse_resolvable(raw_ip(addr, len, kind)) {
        wsa_error(WSAHOST_NOT_FOUND);
        return std::ptr::null_mut();
    }
    host!("ws2_32.dll", "gethostbyaddr": extern "system" fn(*const c_char, i32, i32) -> *mut c_void, std::ptr::null_mut())(
        addr, len, kind,
    )
}

pub extern "system" fn WSAAsyncGetHostByAddr(
    window: Handle,
    message: u32,
    addr: *const c_char,
    len: i32,
    kind: i32,
    buf: *mut c_char,
    buf_len: i32,
) -> Handle {
    if !reverse_resolvable(raw_ip(addr, len, kind)) {
        wsa_error(WSAHOST_NOT_FOUND);
        return std::ptr::null_mut();
    }
    host!("ws2_32.dll", "WSAAsyncGetHostByAddr": extern "system" fn(Handle, u32, *const c_char, i32, i32, *mut c_char, i32) -> Handle, std::ptr::null_mut())(
        window, message, addr, len, kind, buf, buf_len,
    )
}

pub extern "system" fn getnameinfo(
    sa: *const u8,
    sa_len: i32,
    host: *mut c_char,
    host_len: u32,
    serv: *mut c_char,
    serv_len: u32,
    flags: i32,
) -> i32 {
    let Some(flags) = name_info_flags(sa, sa_len, !host.is_null(), flags) else {
        return WSAHOST_NOT_FOUND;
    };
    host!("ws2_32.dll", "getnameinfo": extern "system" fn(*const u8, i32, *mut c_char, u32, *mut c_char, u32, i32) -> i32, WSAHOST_NOT_FOUND)(
        sa, sa_len, host, host_len, serv, serv_len, flags,
    )
}

pub extern "system" fn GetNameInfoW(
    sa: *const u8,
    sa_len: i32,
    host: *mut u16,
    host_len: u32,
    serv: *mut u16,
    serv_len: u32,
    flags: i32,
) -> i32 {
    let Some(flags) = name_info_flags(sa, sa_len, !host.is_null(), flags) else {
        return WSAHOST_NOT_FOUND;
    };
    host!("ws2_32.dll", "GetNameInfoW": extern "system" fn(*const u8, i32, *mut u16, u32, *mut u16, u32, i32) -> i32, WSAHOST_NOT_FOUND)(
        sa, sa_len, host, host_len, serv, serv_len, flags,
    )
}

// WinHTTP.

/// The one door to a server: requests, uploads and WebSockets all hang off
/// the handle this returns.
pub extern "system" fn WinHttpConnect(
    session: Handle,
    server: *const u16,
    port: u16,
    reserved: u32,
) -> Handle {
    if !wide(server).is_some_and(|name| loopback_name(&name)) {
        once("HTTP connection blocked");
        // SAFETY: no pointers.
        unsafe { SetLastError(ERROR_WINHTTP_CANNOT_CONNECT) };
        return std::ptr::null_mut();
    }
    host!("winhttp.dll", "WinHttpConnect": extern "system" fn(Handle, *const u16, u16, u32) -> Handle, std::ptr::null_mut())(
        session, server, port, reserved,
    )
}

/// Sessions never use a proxy: only loopback is reachable, and a proxy
/// (named, or found by auto-detection) would carry it off the machine.
pub extern "system" fn WinHttpOpen(
    agent: *const u16,
    access: u32,
    _proxy: *const u16,
    _bypass: *const u16,
    flags: u32,
) -> Handle {
    if access != WINHTTP_ACCESS_TYPE_NO_PROXY {
        once("HTTP proxy ignored");
    }
    host!("winhttp.dll", "WinHttpOpen": extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> Handle, std::ptr::null_mut())(
        agent,
        WINHTTP_ACCESS_TYPE_NO_PROXY,
        std::ptr::null(),
        std::ptr::null(),
        flags,
    )
}

/// See [`WinHttpOpen`]: a proxy set later is accepted and not used.
pub extern "system" fn WinHttpSetOption(
    handle: Handle,
    option: u32,
    buffer: *const c_void,
    len: u32,
) -> i32 {
    if matches!(option, WINHTTP_OPTION_PROXY | WINHTTP_OPTION_PROXY_RESULT_ENTRY | WINHTTP_OPTION_RESOLUTION_HOSTNAME | WINHTTP_OPTION_REDIRECT_POLICY) {
        once("HTTP route override ignored");
        return 1;
    }
    host!("winhttp.dll", "WinHttpSetOption": extern "system" fn(Handle, u32, *const c_void, u32) -> i32, 0)(
        handle, option, buffer, len,
    )
}

// A loopback server may return a redirect to a different machine. Apply
// the policy to the request itself before every send, including retries.
fn send_local(disable_redirects: impl FnOnce(u32, u32) -> i32, send: impl FnOnce() -> i32) -> i32 {
    const NEVER: u32 = 0;
    if disable_redirects(WINHTTP_OPTION_REDIRECT_POLICY, NEVER) == 0 {
        return 0;
    }
    send()
}

pub extern "system" fn WinHttpSendRequest(
    request: Handle,
    headers: *const u16,
    header_len: u32,
    body: *mut c_void,
    body_len: u32,
    total: u32,
    context: usize,
) -> i32 {
    let set = host!("winhttp.dll", "WinHttpSetOption": extern "system" fn(Handle, u32, *const c_void, u32) -> i32, 0);
    let send = host!("winhttp.dll", "WinHttpSendRequest": extern "system" fn(Handle, *const u16, u32, *mut c_void, u32, u32, usize) -> i32, 0);
    send_local(
        |option, value| set(request, option, (&raw const value).cast(), size_of_val(&value) as u32),
        || send(request, headers, header_len, body, body_len, total, context),
    )
}

/// Proxy auto-detection asks the network (DHCP, DNS, a PAC download).
fn no_auto_proxy() -> u32 {
    once("HTTP proxy auto-detection blocked");
    ERROR_WINHTTP_AUTODETECTION_FAILED
}

pub extern "system" fn WinHttpDetectAutoProxyConfigUrl(_flags: u32, _url: *mut *mut u16) -> i32 {
    // SAFETY: no pointers.
    unsafe { SetLastError(no_auto_proxy()) };
    0
}

pub extern "system" fn WinHttpGetProxyForUrl(
    _session: Handle,
    _url: *const u16,
    _options: *const c_void,
    _info: *mut c_void,
) -> i32 {
    // SAFETY: no pointers.
    unsafe { SetLastError(no_auto_proxy()) };
    0
}

pub extern "system" fn WinHttpGetProxyForUrlEx(
    _resolver: Handle,
    _url: *const u16,
    _options: *const c_void,
    _context: usize,
) -> u32 {
    no_auto_proxy()
}

pub extern "system" fn WinHttpGetProxyForUrlEx2(
    _resolver: Handle,
    _url: *const u16,
    _options: *const c_void,
    _selection_len: u32,
    _selection: *const u8,
    _context: usize,
) -> u32 {
    no_auto_proxy()
}

pub extern "system" fn WinHttpGetProxySettingsEx(
    _resolver: Handle,
    _kind: i32,
    _params: *const c_void,
    _context: usize,
) -> u32 {
    no_auto_proxy()
}

/// Names and fixed Winsock ordinals resolved locally in both runtimes.
pub(super) fn exports() -> [(&'static str, usize); 39] {
    [
        ("connect", connect as *const () as usize),
        ("WSAConnect", WSAConnect as *const () as usize),
        ("WSAConnectByNameA", WSAConnectByNameA as *const () as usize),
        ("WSAConnectByNameW", WSAConnectByNameW as *const () as usize),
        ("WSAConnectByList", WSAConnectByList as *const () as usize),
        ("WSAJoinLeaf", WSAJoinLeaf as *const () as usize),
        ("WSAIoctl", WSAIoctl as *const () as usize),
        ("sendto", sendto as *const () as usize),
        ("WSASendTo", WSASendTo as *const () as usize),
        ("WSASendMsg", WSASendMsg as *const () as usize),
        ("bind", bind as *const () as usize),
        ("getaddrinfo", getaddrinfo as *const () as usize),
        ("GetAddrInfoW", GetAddrInfoW as *const () as usize),
        ("GetAddrInfoExA", GetAddrInfoExA as *const () as usize),
        ("GetAddrInfoExW", GetAddrInfoExW as *const () as usize),
        ("gethostbyname", gethostbyname as *const () as usize),
        ("WSAAsyncGetHostByName", WSAAsyncGetHostByName as *const () as usize),
        ("WSALookupServiceBeginA", WSALookupServiceBeginA as *const () as usize),
        ("WSALookupServiceBeginW", WSALookupServiceBeginW as *const () as usize),
        ("gethostbyaddr", gethostbyaddr as *const () as usize),
        ("WSAAsyncGetHostByAddr", WSAAsyncGetHostByAddr as *const () as usize),
        ("getnameinfo", getnameinfo as *const () as usize),
        ("GetNameInfoW", GetNameInfoW as *const () as usize),
        ("WinHttpConnect", WinHttpConnect as *const () as usize),
        ("WinHttpOpen", WinHttpOpen as *const () as usize),
        ("WinHttpSendRequest", WinHttpSendRequest as *const () as usize),
        ("WinHttpSetOption", WinHttpSetOption as *const () as usize),
        ("WinHttpDetectAutoProxyConfigUrl", WinHttpDetectAutoProxyConfigUrl as *const () as usize),
        ("WinHttpGetProxyForUrl", WinHttpGetProxyForUrl as *const () as usize),
        ("WinHttpGetProxyForUrlEx", WinHttpGetProxyForUrlEx as *const () as usize),
        ("WinHttpGetProxyForUrlEx2", WinHttpGetProxyForUrlEx2 as *const () as usize),
        ("WinHttpGetProxySettingsEx", WinHttpGetProxySettingsEx as *const () as usize),
        ("#2", bind as *const () as usize),
        ("#4", connect as *const () as usize),
        ("#20", sendto as *const () as usize),
        ("#51", gethostbyaddr as *const () as usize),
        ("#52", gethostbyname as *const () as usize),
        ("#102", WSAAsyncGetHostByAddr as *const () as usize),
        ("#103", WSAAsyncGetHostByName as *const () as usize),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::GetLastError;

    #[test]
    fn only_local_names_and_literals_can_be_reached() {
        for name in ["LocalHost", "127.1.2.3", "::1", "[::1]", "::ffff:127.1.2.3", "[::ffff:127.0.0.1]"] {
            assert!(loopback_name(name), "{name}");
        }
        for name in ["", "example.invalid", "localhost.invalid", "[localhost]", "[::1", "192.0.2.1", "::ffff:192.0.2.1", "::", "0.0.0.0"] {
            assert!(!loopback_name(name), "{name}");
        }
        assert!(resolvable(None) && resolvable(Some("".into())) && resolvable(Some("localhost".into())));
        assert!(resolvable(Some("192.0.2.1".into())) && resolvable(Some("::1".into())));
        assert!(!reachable_name(Some("192.0.2.1".into())));
        // SAFETY: only this thread's last error.
        assert_eq!(unsafe { GetLastError() }, WSAENETUNREACH as u32);
        assert!(!reachable_name(Some("example.invalid".into())));
        // SAFETY: as above.
        assert_eq!(unsafe { GetLastError() }, WSAHOST_NOT_FOUND as u32);
    }

    #[test]
    fn external_names_and_addresses_stop_before_host_calls() {
        let mut out = null_mut();
        assert_eq!(getaddrinfo(c"example.invalid".as_ptr(), null(), null(), &mut out), WSAHOST_NOT_FOUND);
        assert!(out.is_null());
        let external = [2u8, 0, 0, 80, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        let addr = external.as_ptr();
        assert_eq!(connect(INVALID_SOCKET, addr, 16), SOCKET_ERROR);
        // SAFETY: only this thread's last error.
        assert_eq!(unsafe { GetLastError() }, WSAENETUNREACH as u32);
        assert_eq!(name_info_flags(addr, 16, true, 0), Some(NI_NUMERICHOST));
        assert_eq!(name_info_flags(addr, 16, true, NI_NAMEREQD), None);
        assert_eq!(name_info_flags(addr, 16, false, 0), Some(0));
        assert_eq!(bind_local(addr, 16, |_, _| panic!("non-local bind")), SOCKET_ERROR);
        // SAFETY: as above.
        assert_eq!(unsafe { GetLastError() }, WSAEADDRNOTAVAIL as u32);
        for len in [-1, 0, 3, 8, 15] {
            assert!(!reachable("invalid address", addr, len));
        }
        assert!(!reachable("null address", null(), 16));
    }

    #[test]
    fn wildcard_binds_keep_the_port_on_loopback_only() {
        for (family, len, expected) in [(AF_INET, 16, "127.0.0.1:3074"), (AF_INET6, 28, "[::1]:3074")] {
            let mut bytes = [0u8; 28];
            bytes[..2].copy_from_slice(&family.to_le_bytes());
            bytes[2..4].copy_from_slice(&3074u16.to_be_bytes());
            let result = bind_local(bytes.as_ptr(), len, |addr, len| {
                assert_eq!(socket_addr(addr, len).unwrap().to_string(), expected);
                assert!(reachable("bind", addr, len));
                7
            });
            assert_eq!(result, 7);
            assert!(bytes[4..].iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn requests_cannot_leave_loopback_through_a_proxy_or_redirect() {
        let host: Vec<_> = "example.invalid\0".encode_utf16().collect();
        assert!(WinHttpConnect(null_mut(), host.as_ptr(), 80, 0).is_null());
        // SAFETY: only this thread's last error.
        assert_eq!(unsafe { GetLastError() }, ERROR_WINHTTP_CANNOT_CONNECT);
        for option in [38, 39, 88, 165] {
            assert_eq!(WinHttpSetOption(null_mut(), option, null(), 0), 1);
        }
        assert_eq!(WinHttpGetProxyForUrlEx(null_mut(), null(), null(), 0), ERROR_WINHTTP_AUTODETECTION_FAILED);
        assert_eq!(send_local(|option, value| {
            assert_eq!((option, value), (88, 0));
            1
        }, || 5), 5);
        assert_eq!(send_local(|_, _| 0, || panic!("redirect policy refused")), 0);
    }

    #[test]
    fn extension_addresses_are_checked_before_the_result_is_written() {
        assert_eq!(extension(WSAID_CONNECTEX), Some(connect_ex as *const () as usize));
        assert_eq!(extension(WSAID_WSASENDMSG), Some(WSASendMsg as *const () as usize));
        assert_eq!(extension(Guid(0, 0, 0, [0; 8])), None);
    }

    #[test]
    fn delayed_extension_results_cannot_replace_checked_addresses() {
        for code in [SIO_GET_MULTIPLE_EXTENSION_FUNCTION_POINTER, SIO_GET_EXTENSION_FUNCTION_POINTER] {
            let mut out = 0usize;
            let guid = WSAID_CONNECTEX;
            let mut pending = 0usize;
            let result = WSAIoctl(INVALID_SOCKET, code, (&raw const guid).cast(), 16, (&raw mut out).cast(), 8,
                null_mut(), (&raw mut pending).cast(), null());
            assert_eq!((result, out), (SOCKET_ERROR, 0));
            // SAFETY: only this thread's last error.
            assert_eq!(unsafe { GetLastError() }, WSAEINVAL as u32);
        }
    }
}
