// hwcheck.rs: 부팅 후 확인 목록(체크리스트 7번)을 한 번에 검사한다. Legion 7 16IRX9, Gentoo용.
//
//   rustc --edition 2024 -O -o hwcheck hwcheck.rs
//
//   ./hwcheck        일곱 묶음을 차례로 검사한다
//   ./hwcheck 7      7번 묶음만 검사한다 (./hwcheck 1 2처럼 여러 개도 된다)
//   ./hwcheck -a     묻거나 기다리지 않고, 자동으로 알 수 있는 것만 검사한다
//
// 일반 사용자로 실행한다. 검사에 쓰는 것이 없으면 그 패키지를 emerge --ask --oneshot으로 먼저 설치한다.
// hwcheck.c와 같은 검사를 하지만, 게임패드와 게임이 아닌 것을 더 꼼꼼히 걸러낸다.

use std::env;
use std::f64::consts::PI;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, IsTerminal, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering::SeqCst};
use std::thread;
use std::time::Duration;

// 시험할 때 다른 폴더나 드라이버로 바꿀 수 있게 이름을 한곳에 둔다.
// HWCHECK_SYS=/tmp/sys rustc ...처럼 컴파일할 때 환경 변수로 바꾼다
const SYS: &str = or(option_env!("HWCHECK_SYS"), "/sys");
const PROC: &str = or(option_env!("HWCHECK_PROC"), "/proc");
const DEV: &str = or(option_env!("HWCHECK_DEV"), "/dev");
const MODS: &str = or(option_env!("HWCHECK_MODS"), "/lib/modules");
const GPU: &str = or(option_env!("HWCHECK_GPU"), "NVIDIA");

const fn or(test: Option<&'static str>, real: &'static str) -> &'static str {
    match test {
        Some(name) => name,
        None => real,
    }
}

const RATE: usize = 48000; // 소리 검사에 쓰는 초당 표본 수
const FRAME: usize = 4; // 왼쪽과 오른쪽 표본 한 쌍의 바이트 수
const GPU_WATTS: f64 = 115.0; // 이 노트북의 GPU가 제한이 풀렸을 때 쓰는 전력

/// Ctrl+C를 누르면 참
static STOP: AtomicBool = AtomicBool::new(false);

fn stopped() -> bool {
    STOP.load(SeqCst)
}

/// 출력할 곳이 사라져도 검사는 계속한다. println!은 이럴 때 panic을 낸다
macro_rules! out {
    ($($arg:tt)*) => {{
        let _ = write!(io::stdout(), $($arg)*);
    }};
}

fn flush() {
    let _ = io::stdout().flush();
}

// ---------------------------------------------------------------- 표준 라이브러리에 없는 것

/// libc 함수와 구조체. 모양과 숫자는 x86_64 리눅스의 glibc와 커널 헤더를 따른다
mod c {
    use super::*;

    pub const SIGHUP: c_int = 1;
    pub const SIGINT: c_int = 2;
    pub const SIGKILL: c_int = 9;
    pub const SIGTERM: c_int = 15;
    pub const POLLIN: i16 = 1;
    pub const POLLOUT: i16 = 4;
    pub const O_NONBLOCK: c_int = 0o4000;
    pub const EBUSY: c_int = 16;
    pub const EINPROGRESS: c_int = 115;
    pub const R_OK: c_int = 4;
    pub const X_OK: c_int = 1;
    pub const CLOCK_MONOTONIC: c_int = 1;
    pub const CLOCK_BOOTTIME: c_int = 7;
    pub const ICANON: u32 = 2;
    pub const ECHO: u32 = 8;
    pub const TCSAFLUSH: c_int = 2;
    pub const AI_ADDRCONFIG: c_int = 0x20;
    pub const SOCK_STREAM: c_int = 1;
    pub const SOCK_NONBLOCK: c_int = 0x800;
    pub const SOCK_CLOEXEC: c_int = 0x80000;
    pub const SOL_SOCKET: c_int = 1;
    pub const SO_BINDTODEVICE: c_int = 25;
    pub const RTLD_LAZY: c_int = 1;
    pub const RTLD_NOW: c_int = 2;
    pub const PROT_READ: c_int = 1;
    pub const PROT_WRITE: c_int = 2;
    pub const MAP_SHARED: c_int = 1;
    pub const MAP_ANONYMOUS: c_int = 0x20;
    pub const PR_SET_PDEATHSIG: c_int = 1;
    pub const WNOHANG: c_int = 1;

    #[repr(C)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: i16,
        pub revents: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Termios {
        pub modes: [u32; 3],
        pub lflag: u32,
        pub line: u8,
        pub cc: [u8; 32],
        pub speed: [u32; 2],
    }

    #[repr(C)]
    pub struct AddrInfo {
        pub flags: c_int,
        pub family: c_int,
        pub socktype: c_int,
        pub protocol: c_int,
        pub addrlen: u32,
        pub addr: *const c_void,
        pub canonname: *const c_char,
        pub next: *const AddrInfo,
    }

    const _: () = assert!(size_of::<Termios>() == 60);
    const _: () = assert!(size_of::<AddrInfo>() == 48);

    unsafe extern "C" {
        pub safe fn geteuid() -> u32;
        pub safe fn kill(pid: c_int, sig: c_int) -> c_int;
        pub safe fn _exit(code: c_int) -> !;
        pub fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
        pub fn fork() -> c_int;
        pub fn waitpid(pid: c_int, status: *mut c_int, flags: c_int) -> c_int;
        pub fn prctl(option: c_int, ...) -> c_int;
        pub fn clock_gettime(id: c_int, time: *mut [i64; 2]) -> c_int;
        pub fn poll(fds: *mut PollFd, count: c_ulong, ms: c_int) -> c_int;
        pub fn access(path: *const c_char, mode: c_int) -> c_int;
        pub fn tcgetattr(fd: c_int, old: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, when: c_int, new: *const Termios) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn mmap(
            at: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(at: *mut c_void, len: usize) -> c_int;
        pub fn getaddrinfo(
            host: *const c_char,
            port: *const c_char,
            hint: *const AddrInfo,
            list: *mut *const AddrInfo,
        ) -> c_int;
        pub fn freeaddrinfo(list: *const AddrInfo);
        pub fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
        pub fn setsockopt(
            fd: c_int,
            level: c_int,
            name: c_int,
            value: *const c_void,
            len: u32,
        ) -> c_int;
        pub fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
        pub fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
    }
}

fn poll(fds: &mut [c::PollFd], ms: i32) -> i32 {
    unsafe { c::poll(fds.as_mut_ptr(), fds.len() as c_ulong, ms) }
}

/// 파일 하나가 준비될 때까지 기다린다
fn ready(file: &impl AsRawFd, events: i16, ms: i32) -> bool {
    poll(&mut [poll_fd(Some(file), events)], ms) == 1
}

/// 파일이 없으면 poll이 건너뛰는 항목을 만든다
fn poll_fd(file: Option<&impl AsRawFd>, events: i16) -> c::PollFd {
    c::PollFd {
        fd: file.map_or(-1, |f| f.as_raw_fd()),
        events,
        revents: 0,
    }
}

/// thread::sleep과 달리 Ctrl+C를 누르면 바로 깨어난다
fn nap(ms: i32) {
    poll(&mut [], ms);
}

fn clock(id: c_int) -> f64 {
    let mut t = [0; 2];
    unsafe { c::clock_gettime(id, &mut t) };
    t[0] as f64 + t[1] as f64 / 1e9
}

fn now() -> f64 {
    clock(c::CLOCK_MONOTONIC)
}

fn access(path: &str, mode: c_int) -> bool {
    CString::new(path).is_ok_and(|p| unsafe { c::access(p.as_ptr(), mode) } == 0)
}

fn dlopen(name: &str, flags: c_int) -> *mut c_void {
    CString::new(name).map_or(null_mut(), |n| unsafe { c::dlopen(n.as_ptr(), flags) })
}

/// ioctl 번호와 그 번호가 받는 구조체를 묶어 둔다
struct Ioctl<T>(c_ulong, std::marker::PhantomData<T>);

impl<T> Ioctl<T> {
    const READ: c_ulong = 2;
    const WRITE: c_ulong = 1;

    const fn new(direction: c_ulong, group: u8, number: c_ulong) -> Self {
        let size = size_of::<T>() as c_ulong;
        let request = direction << 30 | size << 16 | (group as c_ulong) << 8 | number;
        Ioctl(request, std::marker::PhantomData)
    }

    fn call(&self, file: &File, arg: &mut T) -> io::Result<()> {
        match unsafe { c::ioctl(file.as_raw_fd(), self.0, arg as *mut T) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

/// mmap으로 얻은 메모리. 버리면 돌려준다
struct Map {
    at: *mut c_void,
    len: usize,
}

impl Map {
    /// 파일의 offset부터 len바이트를 읽기 전용으로 연결한다
    fn file(file: &File, len: usize, offset: i64) -> io::Result<Map> {
        Map::new(len, c::PROT_READ, c::MAP_SHARED, file.as_raw_fd(), offset)
    }

    /// fork한 뒤에도 부모와 자식이 함께 보는 메모리. 0으로 채워져 있다
    fn shared(len: usize) -> io::Result<Map> {
        let prot = c::PROT_READ | c::PROT_WRITE;
        Map::new(len, prot, c::MAP_SHARED | c::MAP_ANONYMOUS, -1, 0)
    }

    fn new(len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> io::Result<Map> {
        let at = unsafe { c::mmap(null_mut(), len, prot, flags, fd, offset) };
        if at as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Map { at, len })
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.at.cast(), self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        unsafe { c::munmap(self.at, self.len) };
    }
}

// ---------------------------------------------------------------- 도우미

/// 파일의 첫 줄을 읽는다. 읽지 못했거나 비어 있으면 None
fn rd(path: impl AsRef<Path>) -> Option<String> {
    let text = text(path)?;
    Some(text.lines().next()?.to_string())
}

fn text(path: impl AsRef<Path>) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// 숫자가 아니면 0
fn int(s: &str) -> i64 {
    s.trim().parse().unwrap_or(0)
}

fn rd_int(path: impl AsRef<Path>) -> Option<i64> {
    rd(path).map(|s| int(&s))
}

/// 경로의 마지막 이름
fn base(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// 폴더에서 이름이 prefix로 시작하는 항목을 이름 순서로 돌려준다. 폴더가 없으면 비어 있다
fn list(dir: impl AsRef<Path>, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| base(path).starts_with(prefix))
        .collect();
    found.sort();
    found
}

/// 지금 돌고 있는 프로그램들의 /proc 폴더
fn processes() -> Vec<PathBuf> {
    let mut all = list(PROC, "");
    all.retain(|path| base(path).starts_with(|c: char| c.is_ascii_digit()));
    all
}

fn have(cmd: &str) -> bool {
    let path = env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    path.split(':')
        .any(|dir| !dir.is_empty() && access(&format!("{dir}/{cmd}"), c::X_OK))
}

// ---------------------------------------------------------------- 화면과 키보드

#[derive(Clone, Copy)]
enum State {
    Pass, // 통과
    Fail, // 실패
    Skip, // 확인 못 함
}
use State::{Fail, Pass, Skip};

/// 터미널에 보내는 색. 색을 쓰지 않을 때는 모두 비어 있다
#[derive(Clone, Copy, Default)]
struct Paint {
    red: &'static str,
    green: &'static str,
    yellow: &'static str,
    cyan: &'static str,
    bold: &'static str,
    dim: &'static str,
    bar: &'static str,
    reset: &'static str,
}

const COLORS: Paint = Paint {
    red: "\x1b[31m",
    green: "\x1b[32m",
    yellow: "\x1b[33m",
    cyan: "\x1b[36m",
    bold: "\x1b[1m",
    dim: "\x1b[2m",
    bar: "\x1b[7m",
    reset: "\x1b[0m",
};

/// 한글은 화면에서 두 칸을 차지한다
fn width(s: &str) -> usize {
    s.chars().map(|c| if c >= '\u{3000}' { 2 } else { 1 }).sum()
}

fn is_enter(key: Option<u8>) -> bool {
    matches!(key, Some(b'\n' | b'\r'))
}

/// 사람에게 묻고 대답을 받는 터미널
struct Tty {
    input: File, // io::stdin()은 미리 더 읽어 두기 때문에 쓰지 않는다
    old: c::Termios,
    raw: bool,
}

impl Tty {
    fn open() -> Option<Tty> {
        let input = File::from(io::stdin().as_fd().try_clone_to_owned().ok()?);
        let mut old = c::Termios::default();
        if unsafe { c::tcgetattr(input.as_raw_fd(), &mut old) } != 0 {
            return None;
        }
        let raw = false;
        Some(Tty { input, old, raw })
    }
}

/// 프로그램의 상태. 어떻게 끝나든 터미널과 밝기를 되돌린다
struct App {
    tty: Option<Tty>, // None이면 묻지도 기다리지도 않는다
    screen: bool,     // 출력이 터미널인지
    paint: Paint,
    clear: &'static str,
    mouse_on: bool,
    dim_old: Option<(String, i64)>, // 밝기를 바꾼 장치와 원래 값
    group: usize,                   // 지금 검사하는 묶음
    count: [[u32; 3]; 8],           // 묶음별 통과, 실패, 확인 못 함
}

impl Drop for App {
    fn drop(&mut self) {
        self.mouse(false);
        self.raw(false);
        self.restore_light();
    }
}

impl App {
    fn asking(&self) -> bool {
        self.tty.is_some()
    }

    fn report(&mut self, state: State, name: &str, note: impl Display) {
        if stopped() {
            return;
        }
        let Paint { dim, reset, .. } = self.paint;
        let (mark, color, tone) = match state {
            Pass => ("✓", self.paint.green, dim),
            Fail => ("✗", self.paint.red, ""),
            Skip => ("–", self.paint.yellow, ""),
        };
        self.count[self.group][state as usize] += 1;
        let pad = 13_usize.saturating_sub(width(name));
        let clear = self.clear;
        out!(
            "{clear}  {color}{mark}{reset} {name}{:pad$}{tone}{note}{reset}\n",
            ""
        );
        flush();
    }

    /// 결과가 나오기 전까지 같은 줄에 보여 주는 안내
    fn status(&self, text: impl Display) {
        if !self.screen {
            return;
        }
        let Paint { cyan, reset, .. } = self.paint;
        let clear = self.clear;
        // 창이 좁아도 다음 줄로 넘어가지 않게 한다
        out!("\x1b[?7l{clear}  {cyan}…{reset} {text}\x1b[?7h");
        flush();
    }

    fn raw(&mut self, on: bool) {
        let Some(tty) = &mut self.tty else { return };
        if tty.raw == on {
            return;
        }
        let mut t = tty.old;
        if on {
            t.lflag &= !(c::ICANON | c::ECHO);
        }
        // 미리 눌린 키는 버린다
        unsafe { c::tcsetattr(tty.input.as_raw_fd(), c::TCSAFLUSH, &t) };
        tty.raw = on;
    }

    /// 눌린 키를 buf에 담고 그 수를 돌려준다. ms 안에 누르지 않으면 0
    fn keys(&mut self, buf: &mut [u8], ms: i32) -> usize {
        match &mut self.tty {
            Some(tty) if ready(&tty.input, c::POLLIN, ms) => tty.input.read(buf).unwrap_or(0),
            _ => 0,
        }
    }

    fn key(&mut self, ms: i32) -> Option<u8> {
        let mut key = [0];
        (self.keys(&mut key, ms) == 1).then_some(key[0])
    }

    fn ask(&mut self, question: &str, default: bool) -> bool {
        let Paint { yellow, reset, .. } = self.paint;
        let clear = self.clear;
        let hint = if default { "[Y/n]" } else { "[y/N]" };
        out!("{clear}  {yellow}?{reset} {question} {hint} ");
        flush();
        self.raw(true);
        let mut answer = default;
        let mut last = 0; // 한글 입력 상태에서 누른 y(ㅛ)와 n(ㅜ)도 받는다
        while !stopped() {
            let Some(key) = self.key(500) else { continue };
            last = (last << 8 | u32::from(key)) & 0xffffff;
            match (key, last) {
                (b'\n' | b'\r', _) => break,
                (b'y' | b'Y', _) | (_, 0xe3859b) => {
                    answer = true;
                    break;
                }
                (b'n' | b'N', _) | (_, 0xe3859c) => {
                    answer = false;
                    break;
                }
                _ => {}
            }
        }
        self.raw(false);
        out!("{clear}");
        answer && !stopped()
    }

    /// found가 무언가를 찾을 때까지 기다린다. Enter를 누르거나 시간이 지나면 그만둔다
    fn wait_for<T>(
        &mut self,
        msg: &str,
        sec: u32,
        mut found: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        let mut result = found();
        if result.is_some() || !self.asking() {
            return result;
        }
        let Paint { dim, reset, .. } = self.paint;
        self.raw(true);
        let end = now() + f64::from(sec);
        while result.is_none() && !stopped() && now() < end {
            let left = (end - now()) as i32 + 1;
            self.status(format_args!(
                "{msg}  {dim}{left}초 남음, Enter: 건너뛰기{reset}"
            ));
            if is_enter(self.key(500)) {
                break;
            }
            result = found();
        }
        self.raw(false);
        result
    }
}

// ---------------------------------------------------------------- 명령 실행

/// 명령을 실행해 종료 코드와 출력을 돌려준다. 오류 글은 버린다. ms 안에 끝나지 않으면 코드가 None
fn run(ms: u32, argv: &[&str]) -> (Option<i32>, String) {
    let end = now() + f64::from(ms) / 1000.0;
    let child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return (Some(127), String::new());
    };
    let mut out = Vec::new();
    let mut buf = [0; 4096];
    let mut late = false;
    while let Some(pipe) = &mut child.stdout {
        let left = ((end - now()) * 1000.0) as i32;
        late = stopped() || left <= 0;
        if late {
            break;
        }
        if !ready(pipe, c::POLLIN, left) {
            continue;
        }
        match pipe.read(&mut buf) {
            Ok(k) if k > 0 => out.extend_from_slice(&buf[..k]),
            _ => child.stdout = None,
        }
    }
    child.stdout = None;
    if late {
        let _ = child.kill();
    }
    let code = reap(&mut child).filter(|_| !late);
    (code, String::from_utf8_lossy(&out).into_owned())
}

/// 명령이 성공했을 때만 출력을 돌려준다
fn output(ms: u32, argv: &[&str]) -> Option<String> {
    match run(ms, argv) {
        (Some(0), out) => Some(out),
        _ => None,
    }
}

fn reap(child: &mut Child) -> Option<i32> {
    child.wait().ok()?.code()
}

/// 화면과 키보드를 그대로 넘겨주고 실행한다 (doas 비밀번호, emerge 질문)
fn run_here(program: &str, args: &[&str]) -> bool {
    flush();
    let status = Command::new(program).args(args).status();
    status.is_ok_and(|s| s.success())
}

/// argv를 root로 실행한다. doas나 sudo가 없으면 같은 일을 하는 line을 su에 넘긴다
fn as_root(argv: &[&str], line: &str) -> bool {
    if c::geteuid() == 0 {
        return run_here(argv[0], &argv[1..]);
    }
    match ["doas", "sudo"].into_iter().find(|cmd| have(cmd)) {
        Some(cmd) => run_here(cmd, argv),
        None => run_here("su", &["-c", line]),
    }
}

// ---------------------------------------------------------------- 필요한 패키지

/// 쓰는 묶음, 명령이나 라이브러리, 그것이 든 패키지
const NEED: &[(&[usize], &str, &str)] = &[
    (&[1], "bluetoothctl", "net-wireless/bluez"),
    (&[2, 4], "aplay", "media-sound/alsa-utils"),
    (&[2, 4], "arecord", "media-sound/alsa-utils"),
    (&[3, 4], "dbus-send", "sys-apps/dbus"),
    (&[3, 4], "loginctl", "sys-auth/elogind"),
    (&[4, 6, 7], "nvidia-smi", "x11-drivers/nvidia-drivers"),
    (&[5], "lsblk", "sys-apps/util-linux"),
    (&[7], "libEGL.so.1", "media-libs/libglvnd"),
];

impl App {
    /// 무엇이 깔려 있는지 짐작하지 않고, 이 프로그램이 쓰는 명령과 라이브러리를 모두 찾아본다
    fn install_missing(&self, want: &[bool; 8]) {
        let Paint {
            yellow,
            bold,
            reset,
            ..
        } = self.paint;
        let mut packages = Vec::new();
        for &(groups, name, package) in NEED {
            let found = || match name.contains(".so") {
                true => !dlopen(name, c::RTLD_LAZY).is_null(),
                false => have(name),
            };
            if !groups.iter().any(|&g| want[g]) || found() {
                continue;
            }
            out!("필요한 것이 없다: {yellow}{name}{reset} ({package})\n");
            if !packages.contains(&package) {
                packages.push(package);
            }
        }
        if packages.is_empty() {
            return;
        }
        let argv = [&["emerge", "--ask", "--oneshot"], &packages[..]].concat();
        let line = argv.join(" ");
        out!("{bold}# {line}{reset}\n");
        if !self.asking() || !have("emerge") {
            out!("설치하지 않고 넘어간다. 그것이 필요한 검사는 건너뛴다\n");
        } else if !as_root(&argv, &line) {
            out!("{yellow}설치가 끝나지 않았다.{reset} 그것이 필요한 검사는 건너뛴다\n");
        }
    }
}

// ---------------------------------------------------------------- 1. Wi-Fi, 블루투스

const HOST: &str = "www.gentoo.org";

/// 웹 서버에 실제로 접속해 본다. dev를 주면 그 장치로만 내보낸다. 안 되면 이유를 돌려준다
fn web(dev: Option<&str>) -> Result<(), String> {
    let host = CString::new(HOST).unwrap_or_default();
    let hint = c::AddrInfo {
        flags: c::AI_ADDRCONFIG,
        family: 0,
        socktype: c::SOCK_STREAM,
        protocol: 0,
        addrlen: 0,
        addr: null(),
        canonname: null(),
        next: null(),
    };
    let mut list = null();
    if unsafe { c::getaddrinfo(host.as_ptr(), c"80".as_ptr(), &hint, &mut list) } != 0 {
        return Err(format!("{HOST}의 주소를 찾지 못한다(DNS)"));
    }
    let mut ok = false;
    let mut next = list;
    while let Some(addr) = unsafe { next.as_ref() }
        && !ok
        && !stopped()
    {
        ok = answers(addr, dev).unwrap_or(false);
        next = addr.next;
    }
    unsafe { c::freeaddrinfo(list) };
    if ok {
        Ok(())
    } else {
        Err(format!("{HOST}에 접속되지 않는다"))
    }
}

/// 그 주소의 웹 서버가 HTTP로 대답하는지 본다
fn answers(addr: &c::AddrInfo, dev: Option<&str>) -> io::Result<bool> {
    let kind = c::SOCK_STREAM | c::SOCK_NONBLOCK | c::SOCK_CLOEXEC;
    let fd = unsafe { c::socket(addr.family, kind, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut server = unsafe { TcpStream::from_raw_fd(fd) };
    if let Some(dev) = dev {
        let (name, len) = (dev.as_ptr().cast(), dev.len() as u32);
        if unsafe { c::setsockopt(fd, c::SOL_SOCKET, c::SO_BINDTODEVICE, name, len) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if unsafe { c::connect(fd, addr.addr, addr.addrlen) } != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(c::EINPROGRESS) {
            return Err(e);
        }
    }
    if !ready(&server, c::POLLOUT, 4000) {
        return Ok(false);
    }
    server.write_all(format!("HEAD / HTTP/1.0\r\nHost: {HOST}\r\n\r\n").as_bytes())?;
    let mut head = [0; 5];
    Ok(ready(&server, c::POLLIN, 4000) && server.read(&mut head)? == 5 && &head == b"HTTP/")
}

/// 연결된 블루투스 장치의 이름을 모은다
fn bt_device() -> Option<String> {
    let out = output(6000, &["bluetoothctl", "devices", "Connected"])?;
    let names: Vec<&str> = out
        .lines()
        .filter(|line| line.starts_with("Device "))
        .filter_map(|line| line.get(25..)) // Device AA:BB:CC:DD:EE:FF 이름
        .filter(|name| !name.is_empty())
        .collect();
    (!names.is_empty()).then(|| names.join(", "))
}

impl App {
    fn wifi(&mut self) {
        let card = list(format!("{SYS}/bus/pci/devices"), "")
            .into_iter()
            // PCI에서 무선랜을 뜻하는 번호
            .find(|card| rd(card.join("class")).is_some_and(|class| class.starts_with("0x0280")));
        let Some(card) = card else {
            return self.report(Fail, "Wi-Fi", "카드가 보이지 않는다");
        };
        let Ok(driver) = fs::canonicalize(card.join("driver")) else {
            return self.report(Fail, "Wi-Fi", "카드는 있지만 드라이버가 붙지 않았다");
        };
        let driver = base(&driver);
        let Some(dev) = list(card.join("net"), "").first().map(|dev| base(dev)) else {
            let note = "카드는 있지만 드라이버가 장치를 만들지 못했다";
            return self.report(Fail, "Wi-Fi", note);
        };
        let state = rd(format!("{SYS}/class/net/{dev}/operstate")).unwrap_or_default();
        if state != "up" {
            let note = format!("{driver} 드라이버는 붙었지만 연결이 없다({dev})");
            return self.report(Skip, "Wi-Fi", note);
        }
        self.status("웹 서버에 접속하는 중");
        if web(Some(&dev)).is_ok() {
            return self.report(Pass, "Wi-Fi", format!("{driver}, {dev}, 웹 접속됨"));
        }
        // VPN의 킬 스위치가 켜져 있으면 Wi-Fi로 곧장 나갈 수 없다
        match web(None) {
            Ok(()) => {
                let note = format!("{driver}, {dev} 연결됨. 웹은 VPN 같은 다른 길로 접속됨");
                self.report(Pass, "Wi-Fi", note);
            }
            Err(why) => {
                let note = format!("{driver} 드라이버로 연결됐지만 {why}");
                self.report(Fail, "Wi-Fi", note);
            }
        }
    }

    fn bluetooth(&mut self) {
        if list(format!("{SYS}/class/bluetooth"), "hci").is_empty() {
            return self.report(Fail, "블루투스", "어댑터가 보이지 않는다");
        }
        if !have("bluetoothctl") {
            let note = "어댑터는 있다. bluetoothctl이 없어 더 확인하지 못했다";
            return self.report(Skip, "블루투스", note);
        }
        self.status("블루투스 상태를 묻는 중");
        let (code, out) = run(6000, &["bluetoothctl", "show"]);
        if code != Some(0) {
            let (why, action) = match code {
                None => ("서비스가 대답하지 않는다", "start"),
                Some(_) => ("서비스가 어댑터를 찾지 못했다", "restart"),
            };
            let note = format!("{why}. root로 rc-service bluetooth {action}를 실행한다");
            return self.report(Fail, "블루투스", note);
        }
        if !out.contains("Powered: yes") {
            let note = "꺼져 있다. bluetoothctl power on으로 켠다";
            return self.report(Fail, "블루투스", note);
        }
        match self.wait_for("블루투스 이어폰이나 마우스를 연결하세요", 60, bt_device)
        {
            Some(names) => {
                self.report(Pass, "블루투스", format!("켜짐, 연결된 장치: {names}"));
            }
            None => {
                let note = "켜져 있다. 연결된 장치가 없어 연결은 확인하지 못했다";
                self.report(Skip, "블루투스", note);
            }
        }
    }

    fn net_group(&mut self) {
        self.wifi();
        self.bluetooth();
    }
}

// ---------------------------------------------------------------- 2. 스피커, 마이크, 웹캠

/// 왼쪽에서 1000Hz, 오른쪽에서 1500Hz 소리를 0.7초씩 낸다
fn make_tone() -> Vec<u8> {
    let mut tone = Vec::new();
    for i in 0..RATE * 21 / 10 {
        let t = i as f64 / RATE as f64;
        let left = t < 1.05;
        let (at, hz) = if left {
            (t - 0.2, 1000.0)
        } else {
            (t - 1.2, 1500.0)
        };
        let mut sample = 0;
        if at > 0.0 && at < 0.7 {
            // 시작과 끝에서 딱 소리가 나지 않게 한다
            let edge = (at.min(0.7 - at) / 0.02).min(1.0);
            sample = (9000.0 * edge * (2.0 * PI * hz * at).sin()) as i16;
        }
        let frame = if left { [sample, 0] } else { [0, sample] };
        tone.extend(frame.iter().flat_map(|s| s.to_le_bytes()));
    }
    tone
}

/// play를 내보내면서 want바이트를 녹음해 돌려준다. 한쪽은 비어 있어도 된다. 실패하면 이유를 돌려준다
fn audio(play: &[u8], want: usize) -> Result<Vec<u8>, String> {
    const ARGS: [&str; 10] = [
        "-q", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2", "-",
    ];
    let end = now() + 6.0 + (play.len() + want) as f64 / (RATE * FRAME) as f64;
    let (err_read, err_write) = io::pipe().map_err(|e| e.to_string())?;
    let (mut err, mut err_write) = (Some(err_read), Some(err_write));
    let (mut player, mut recorder) = (None, None);
    let (mut sound_in, mut sound_out) = (None, None);
    let (mut put, mut got) = (0, 0);
    let mut saved = vec![0; want];
    let mut msg = Vec::new();

    let start = |program: &str, stdin: Stdio, stdout: Stdio, stderr: &Option<io::PipeWriter>| {
        let stderr = match stderr {
            Some(pipe) => Stdio::from(pipe.try_clone()?),
            None => Stdio::null(),
        };
        let mut cmd = Command::new(program);
        cmd.args(ARGS).stdin(stdin).stdout(stdout).stderr(stderr);
        cmd.spawn()
    };

    if want > 0 {
        let child = start("arecord", Stdio::null(), Stdio::piped(), &err_write);
        let mut child = child.map_err(|e| format!("arecord: {e}"))?;
        sound_out = child.stdout.take();
        recorder = Some(child);
    }
    while err.is_some() && !stopped() && now() < end {
        // 녹음이 시작된 뒤에 소리를 낸다
        if !play.is_empty() && player.is_none() && (want == 0 || got > 0) {
            match start("aplay", Stdio::piped(), Stdio::null(), &err_write) {
                Ok(mut child) => {
                    sound_in = child.stdin.take();
                    player = Some(child);
                }
                Err(_) => break,
            }
        }
        if play.is_empty() || player.is_some() || sound_out.is_none() {
            err_write = None; // 이제 두 프로그램이 모두 끝나면 err에서 끝을 알 수 있다
        }
        let mut fds = [
            poll_fd(sound_out.as_ref(), c::POLLIN),
            poll_fd(sound_in.as_ref(), c::POLLOUT),
            poll_fd(err.as_ref(), c::POLLIN),
        ];
        if poll(&mut fds, 200) <= 0 {
            continue;
        }
        if fds[0].revents != 0
            && let Some(pipe) = &mut sound_out
        {
            let k = pipe.read(&mut saved[got..]).unwrap_or(0);
            got += k;
            if k == 0 || got == want {
                sound_out = None;
                if let Some(child) = &recorder {
                    c::kill(child.id() as c_int, c::SIGTERM);
                }
            }
        }
        if fds[1].revents != 0
            && let Some(pipe) = &mut sound_in
        {
            // 파이프에 자리가 있을 때 한 쪽(4096바이트)까지는 멈추지 않고 쓸 수 있다
            let part = &play[put..play.len().min(put + 4096)];
            let k = pipe.write(part).unwrap_or(0);
            put += k;
            if k == 0 || put == play.len() {
                sound_in = None;
            }
        }
        if fds[2].revents != 0
            && let Some(pipe) = &mut err
        {
            let mut buf = [0; 400];
            match pipe.read(&mut buf) {
                Ok(k) if k > 0 => msg.extend_from_slice(&buf[..k]),
                _ => err = None,
            }
        }
    }
    let late = err.is_some();
    drop((sound_in, sound_out, err, err_write));
    for child in [&mut recorder, &mut player].into_iter().flatten() {
        if late {
            let _ = child.kill();
        }
    }
    recorder.as_mut().map(reap);
    let played = player.as_mut().and_then(reap) == Some(0) && put == play.len();
    if got == want && (play.is_empty() || played) {
        return Ok(saved);
    }
    if late {
        return Err("소리 장치가 응답하지 않는다".into());
    }
    let msg = String::from_utf8_lossy(&msg);
    Err(match msg.trim_end().lines().last() {
        None => "이유를 알 수 없다".into(),
        Some(line) => line
            .split_once("error: ")
            .map_or(line, |(_, why)| why)
            .into(),
    })
}

/// 녹음한 바이트를 왼쪽, 오른쪽 표본으로 나눈다
fn samples(raw: &[u8]) -> [Vec<i16>; 2] {
    [0, 2].map(|at| {
        raw.as_chunks::<FRAME>()
            .0
            .iter()
            .map(|frame| i16::from_le_bytes([frame[at], frame[at + 1]]))
            .collect()
    })
}

/// 녹음 한 토막에서 주파수 f의 세기를 잰다(Goertzel)
fn power(part: &[i16], f: f64) -> f64 {
    let c = 2.0 * (2.0 * PI * f / RATE as f64).cos();
    let (mut s1, mut s2) = (0.0, 0.0);
    for (i, &x) in part.iter().enumerate() {
        let window = 0.5 - 0.5 * (2.0 * PI * i as f64 / part.len() as f64).cos();
        let s0 = f64::from(x) * window + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - c * s1 * s2
}

/// 그 소리가 이웃한 주파수보다 뚜렷하게 0.25초 넘게 들리면 들린 시각을 돌려준다
fn heard(channels: &[Vec<i16>; 2], f: f64) -> Option<f64> {
    let (len, hop) = (RATE / 10, RATE / 20);
    for channel in channels {
        let mut hits = 0;
        for (i, part) in channel.windows(len).step_by(hop).enumerate() {
            let near = [-130.0, -65.0, 65.0, 130.0]
                .map(|d| power(part, f + d))
                .into_iter()
                .fold(0.0, f64::max);
            hits = if power(part, f) > 20.0 * near {
                hits + 1
            } else {
                0
            };
            if hits == 4 {
                return Some((i * hop) as f64 / RATE as f64);
            }
        }
    }
    None
}

/// 소리를 내면서 마이크로 듣는다. 왼쪽 소리와 오른쪽 소리가 차례로 들리면 참, 실행하지 못하면 이유를 돌려준다
fn loopback() -> Result<bool, String> {
    let rec = samples(&audio(&make_tone(), RATE * 4 * FRAME)?);
    Ok(match (heard(&rec, 1000.0), heard(&rec, 1500.0)) {
        (Some(left), Some(right)) => left < right,
        _ => false,
    })
}

/// 카메라(V4L2)에 쓰는 구조체와 ioctl. linux/videodev2.h와 같다
mod v4l2 {
    use super::Ioctl;

    pub const CAPTURE: u32 = 1; // V4L2_BUF_TYPE_VIDEO_CAPTURE, V4L2_CAP_VIDEO_CAPTURE
    pub const MMAP: u32 = 1; // V4L2_MEMORY_MMAP
    pub const ERROR: u32 = 0x40; // V4L2_BUF_FLAG_ERROR
    pub const YUYV: u32 = u32::from_le_bytes(*b"YUYV");

    #[repr(C)]
    #[derive(Default)]
    pub struct Capability {
        pub driver: [u8; 16],
        pub card: [u8; 32],
        pub bus_info: [u8; 32],
        pub version: u32,
        pub capabilities: u32,
        pub device_caps: u32,
        pub reserved: [u32; 3],
    }

    #[repr(C)]
    pub struct Format {
        pub kind: u32,
        pub pad: u32,
        pub width: u32,
        pub height: u32,
        pub pixelformat: u32,
        pub rest: [u32; 47],
    }

    #[repr(C)]
    pub struct RequestBuffers {
        pub count: u32,
        pub kind: u32,
        pub memory: u32,
        pub rest: [u32; 2],
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct Buffer {
        pub index: u32,
        pub kind: u32,
        pub bytesused: u32,
        pub flags: u32,
        pub field: u32,
        pub timestamp: [i64; 2],
        pub timecode: [u32; 4],
        pub sequence: u32,
        pub memory: u32,
        pub offset: u64, // 커널은 앞의 4바이트만 쓴다
        pub length: u32,
        pub rest: [u32; 2],
    }

    const _: () = assert!(size_of::<Capability>() == 104);
    const _: () = assert!(size_of::<Format>() == 208);
    const _: () = assert!(size_of::<RequestBuffers>() == 20);
    const _: () = assert!(size_of::<Buffer>() == 88);

    const R: u64 = Ioctl::<()>::READ;
    const W: u64 = Ioctl::<()>::WRITE;
    pub const QUERYCAP: Ioctl<Capability> = Ioctl::new(R, b'V', 0);
    pub const S_FMT: Ioctl<Format> = Ioctl::new(R | W, b'V', 5);
    pub const REQBUFS: Ioctl<RequestBuffers> = Ioctl::new(R | W, b'V', 8);
    pub const QUERYBUF: Ioctl<Buffer> = Ioctl::new(R | W, b'V', 9);
    pub const QBUF: Ioctl<Buffer> = Ioctl::new(R | W, b'V', 15);
    pub const DQBUF: Ioctl<Buffer> = Ioctl::new(R | W, b'V', 17);
    pub const STREAMON: Ioctl<u32> = Ioctl::new(W, b'V', 18);
    pub const STREAMOFF: Ioctl<u32> = Ioctl::new(W, b'V', 19);
}

/// 카메라에서 화면 몇 장을 받아 본다. 저장하지 않는다. 받은 장수와 한 가지 색뿐인지를 돌려준다
fn grab(camera: &File) -> io::Result<(u32, bool)> {
    use v4l2::*;
    let mut kind = CAPTURE;
    let memory = MMAP;
    let mut format = Format {
        kind,
        pad: 0,
        width: 640,
        height: 480,
        pixelformat: YUYV,
        rest: [0; 47],
    };
    let mut request = RequestBuffers {
        count: 4,
        kind,
        memory,
        rest: [0; 2],
    };
    S_FMT.call(camera, &mut format)?;
    REQBUFS.call(camera, &mut request)?;
    let mut maps = Vec::new();
    for index in 0..request.count.min(8) {
        let mut b = Buffer {
            index,
            kind,
            memory,
            ..Default::default()
        };
        QUERYBUF.call(camera, &mut b)?;
        let offset = i64::from(b.offset as u32);
        maps.push(Map::file(camera, b.length as usize, offset)?);
        QBUF.call(camera, &mut b)?;
    }
    STREAMON.call(camera, &mut kind)?;
    let (mut frames, mut low, mut high) = (0, 255, 0);
    let end = now() + 6.0;
    while frames < 15 && !stopped() && now() < end {
        let mut b = Buffer {
            kind,
            memory,
            ..Default::default()
        };
        if !ready(camera, c::POLLIN, 500) || DQBUF.call(camera, &mut b).is_err() {
            continue;
        }
        if b.bytesused > 0 && b.flags & ERROR == 0 {
            frames += 1;
        }
        if frames == 15
            && format.pixelformat == YUYV
            && let Some(map) = maps.get(b.index as usize)
        {
            // 짝수 번째가 밝기다
            for &y in map.bytes().iter().take(b.bytesused as usize).step_by(2) {
                low = low.min(y);
                high = high.max(y);
            }
        }
        let _ = QBUF.call(camera, &mut b);
    }
    let _ = STREAMOFF.call(camera, &mut kind);
    Ok((frames, low <= high && high - low < 12))
}

impl App {
    fn sound(&mut self) {
        if !have("aplay") || !have("arecord") {
            let note = "alsa-utils가 없어 확인하지 못했다";
            self.report(Skip, "스피커", note);
            self.report(Skip, "마이크", note);
            return;
        }
        self.status("스피커 왼쪽, 오른쪽에서 차례로 삐 소리를 내고 마이크로 듣는 중");
        let heard = loopback();
        if heard == Ok(true) {
            let note = "왼쪽과 오른쪽에서 낸 소리를 마이크가 모두 들었다";
            self.report(Pass, "스피커", note);
            self.report(Pass, "마이크", "같은 소리로 확인했다");
            return;
        }
        let recorded = "녹음은 된다. 들어 보려면 -a 없이 실행한다";
        if !self.asking() && heard.is_ok() {
            let note = "소리를 냈지만 마이크가 듣지 못했다. 볼륨을 확인한다";
            self.report(Skip, "스피커", note);
            self.report(Skip, "마이크", recorded);
            return;
        }

        // 마이크가 듣지 못했으면 사람에게 묻는다
        self.status("왼쪽, 오른쪽에서 차례로 삐 소리를 내는 중");
        if let Err(why) = audio(&make_tone(), 0) {
            self.report(Fail, "스피커", format!("재생하지 못했다: {why}"));
        } else if !self.asking() {
            let note = "재생은 된다. 마이크로 들어 보지는 못했다";
            self.report(Skip, "스피커", note);
        } else if self.ask(
            "노트북 스피커의 왼쪽, 오른쪽에서 차례로 소리가 났나요?",
            true,
        ) {
            self.report(Pass, "스피커", "왼쪽과 오른쪽에서 소리가 났다");
        } else {
            let note = "소리가 제대로 나지 않는다. 이어폰 연결, 음소거, 볼륨을 확인한다";
            self.report(Fail, "스피커", note);
        }

        if self.asking() {
            self.status("지금 말해 보세요. 5초 동안 녹음해요");
        }
        let rec = match audio(&[], RATE * 5 * FRAME) {
            Ok(rec) => rec,
            Err(why) => {
                let note = format!("녹음하지 못했다: {why}");
                return self.report(Fail, "마이크", note);
            }
        };
        let loud = samples(&rec)
            .concat()
            .iter()
            .map(|s| s.unsigned_abs())
            .max();
        let peak = u32::from(loud.unwrap_or(0));
        if peak == 0 {
            let note = "녹음했지만 아무 소리도 없다. 마이크 음소거를 확인한다";
            return self.report(Fail, "마이크", note);
        }
        if !self.asking() {
            return self.report(Skip, "마이크", recorded);
        }
        self.status("녹음한 소리를 다시 들려주는 중");
        let _ = audio(&rec, 0);
        if self.ask("방금 말한 소리가 다시 들렸나요?", true) {
            self.report(Pass, "마이크", "녹음한 소리가 다시 들렸다");
        } else {
            let percent = peak * 100 / 32768;
            let note = format!("녹음한 소리가 들리지 않는다 (가장 큰 소리: {percent}%)");
            self.report(Fail, "마이크", note);
        }
    }

    fn webcam(&mut self) {
        let mut name = String::new();
        let mut state = Fail;
        let mut why = "장치가 없다. 카메라 차단 스위치를 열고 다시 실행한다".to_string();
        for i in 0..64 {
            if matches!(state, Pass) || stopped() {
                break;
            }
            let path = format!("{DEV}/video{i}");
            let mut options = OpenOptions::new();
            options.read(true).write(true).custom_flags(c::O_NONBLOCK);
            let camera = match options.open(&path) {
                Ok(camera) => camera,
                Err(e) => {
                    if e.kind() == ErrorKind::PermissionDenied {
                        why = format!("{path}를 열 권한이 없다. video 그룹을 확인한다");
                    }
                    continue;
                }
            };
            let mut cap = v4l2::Capability::default();
            if v4l2::QUERYCAP.call(&camera, &mut cap).is_err()
                || cap.device_caps & v4l2::CAPTURE == 0
            {
                continue;
            }
            name = c_text(&cap.card);
            self.status(format_args!("{name}에서 화면을 받는 중"));
            (state, why) = match grab(&camera) {
                Ok((3.., true)) => (
                    Skip,
                    "화면은 오지만 한 가지 색뿐이다. 렌즈 덮개를 확인한다".into(),
                ),
                Ok((frames @ 3.., false)) => (Pass, format!("화면 {frames}장을 받았다")),
                Ok(_) => (state, "화면이 오지 않는다".into()),
                Err(e) if e.raw_os_error() == Some(c::EBUSY) => {
                    (Skip, "다른 프로그램이 쓰고 있다".into())
                }
                Err(e) => (state, format!("화면이 오지 않는다: {e}")),
            };
        }
        let comma = if name.is_empty() { "" } else { ", " };
        self.report(state, "웹캠", format!("{name}{comma}{why}"));
    }

    fn av_group(&mut self) {
        self.sound();
        self.webcam();
    }
}

/// 커널이 0으로 끝을 표시해 준 이름
fn c_text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

// ---------------------------------------------------------------- 3. 화면 밝기, Fn+Q, 터치패드

/// 직접 쓸 수 없으면 로그인 세션 관리자(elogind)에게 부탁한다. 둘 다 root가 필요 없다
fn set_light(dev: &str, value: i64) -> bool {
    let path = format!("{SYS}/class/backlight/{dev}/brightness");
    if let Ok(mut file) = OpenOptions::new().write(true).open(path) {
        return file.write_all(format!("{value}\n").as_bytes()).is_ok();
    }
    let argv = [
        "dbus-send",
        "--system",
        "--print-reply",
        "--dest=org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session.SetBrightness",
        "string:backlight",
        &format!("string:{dev}"),
        &format!("uint32:{value}"),
    ];
    output(3000, &argv).is_some()
}

/// 팬마다 도는 속도
fn fan_speed() -> String {
    let fans: Vec<String> = list(format!("{SYS}/class/hwmon"), "hwmon")
        .iter()
        .flat_map(|dir| list(dir, "fan"))
        .filter(|fan| base(fan).ends_with("_input"))
        .map(|fan| rd_int(fan).unwrap_or(0).to_string())
        .collect();
    fans.join(", ")
}

impl App {
    fn restore_light(&mut self) {
        let Some((dev, value)) = self.dim_old.take() else {
            return;
        };
        let stopped = STOP.swap(false, SeqCst); // Ctrl+C를 누른 뒤에도 밝기는 되돌려야 한다
        set_light(&dev, value);
        STOP.fetch_or(stopped, SeqCst);
    }

    /// 밝기를 잠깐 바꿨다가 되돌린다. 장치 이름들과, 값이 바뀐 장치가 있는지를 돌려준다
    fn blink_light(&mut self) -> (String, bool) {
        let mut names = Vec::new();
        let mut moved = false;
        for path in list(format!("{SYS}/class/backlight"), "") {
            if stopped() {
                break;
            }
            let dev = base(&path);
            let file = path.join("brightness");
            let max = rd_int(path.join("max_brightness")).unwrap_or(0);
            let old = rd_int(&file).unwrap_or(-1);
            names.push(dev.clone());
            if max < 5 || old < 0 {
                continue;
            }
            let to = if old > max / 2 {
                old * 3 / 10
            } else {
                old + max * 4 / 10
            };
            self.dim_old = Some((dev.clone(), old));
            if set_light(&dev, to) {
                nap(900);
                moved |= (rd_int(&file).unwrap_or(old) - to).abs() <= max / 20 + 1;
            }
            self.restore_light();
            nap(400);
        }
        (names.join(", "), moved)
    }

    fn light(&mut self) {
        const NAME: &str = "화면 밝기";
        self.status("화면 밝기를 잠깐 바꿨다가 되돌리는 중. 화면을 보세요");
        let (names, moved) = self.blink_light();
        if names.is_empty() {
            let note = format!("{SYS}/class/backlight에 항목이 없다");
            return self.report(Fail, NAME, note);
        }
        if !self.asking() {
            let (state, what) = match moved {
                true => (Pass, "바뀐다. 화면은 눈으로 확인한다"),
                false => (Skip, "바뀌지 않았다. 밝기 키로 확인한다"),
            };
            return self.report(state, NAME, format!("{names}, 값이 {what}"));
        }
        let (question, problem) = match moved {
            true => (
                "화면 밝기가 변했다가 돌아왔나요?",
                "값은 바뀌는데 화면이 그대로다",
            ),
            false => (
                "밝기 키를 눌러 보세요. 화면 밝기가 변하나요?",
                "밝기가 바뀌지 않는다",
            ),
        };
        if self.ask(question, true) {
            self.report(Pass, NAME, names);
        } else {
            self.report(Fail, NAME, format!("{names}, {problem}"));
        }
    }

    fn fn_q(&mut self) {
        let file = format!("{SYS}/firmware/acpi/platform_profile");
        let modes = rd(format!("{file}_choices")).unwrap_or_default();
        if modes.is_empty() {
            return self.report(Fail, "Fn+Q", format!("{file}이 없다"));
        }
        let wanted = ["low-power", "balanced", "performance"];
        if !wanted.iter().all(|mode| modes.contains(mode)) {
            return self.report(Fail, "Fn+Q", format!("모드가 모자란다: {modes}"));
        }
        let Paint {
            bold, dim, reset, ..
        } = self.paint;
        let first = rd(&file).unwrap_or_default();
        let mut seen = vec![first.clone()];
        let mut cur = first.clone();
        let mut end = now() + 30.0;
        self.raw(true);
        // 한 바퀴를 돌아 처음 모드로 돌아오면 끝난다
        while self.asking() && !stopped() && now() < end && (seen.len() == 1 || cur != first) {
            let changes = seen.len() - 1;
            self.status(format_args!(
                "Fn+Q를 눌러 한 바퀴 돌리세요: {bold}{cur}{reset}, {changes}번 바뀜  {dim}Enter: 끝내기{reset}"
            ));
            if is_enter(self.key(150)) {
                break;
            }
            let next = rd(&file).unwrap_or_default();
            if !next.is_empty() && next != cur {
                seen.push(next.clone());
                cur = next;
                end = now() + 30.0;
            }
        }
        self.raw(false);
        let mut fan = fan_speed();
        if !fan.is_empty() {
            fan.insert_str(0, ", 팬(rpm): ");
        }
        if seen.len() > 1 {
            self.report(Pass, "Fn+Q", format!("{}{fan}", seen.join(" → ")));
        } else {
            let note = format!("지금 {first}{fan}. 누르는 것은 확인하지 못했다");
            self.report(Skip, "Fn+Q", note);
        }
    }

    /// 터미널이 마우스 움직임을 글자로 보내 주게 한다
    fn mouse(&mut self, on: bool) {
        if on == self.mouse_on {
            return;
        }
        let set = if on { 'h' } else { 'l' };
        out!("\x1b[?1003{set}\x1b[?1006{set}");
        flush();
        self.mouse_on = on;
    }

    fn touchpad(&mut self) {
        const NAME: &str = "터치패드";
        let devices = text(format!("{PROC}/bus/input/devices")).unwrap_or_default();
        let name = devices
            .lines()
            .filter_map(|line| line.strip_prefix("N: Name=\"")?.split('"').next())
            .find(|name| name.to_lowercase().contains("touchpad"));
        let Some(name) = name else {
            return self.report(Fail, NAME, "장치가 보이지 않는다");
        };
        if !self.asking() {
            let note = format!("{name} 인식됨. 움직임은 -a 없이 확인한다");
            return self.report(Pass, NAME, note);
        }
        let Paint {
            green, dim, reset, ..
        } = self.paint;
        let what = ["이동", "탭", "스크롤"];
        let mut done = [false; 3];
        let mut mice = MouseReader::default();
        let mut quit = false;
        let end = now() + 30.0;
        self.raw(true);
        self.mouse(true);
        while !stopped() && !quit && now() < end && done != [true; 3] {
            let marks = [0, 1, 2].map(|i| {
                let (color, mark) = if done[i] {
                    (green, "✓")
                } else {
                    (reset, "·")
                };
                format!("{color}{mark} {}{reset}", what[i])
            });
            let marks = marks.join(", ");
            self.status(format_args!(
                "이 창에서 터치패드를 써 보세요: {marks}  {dim}Enter: 끝내기{reset}"
            ));
            let mut buf = [0; 256];
            let k = self.keys(&mut buf, 1000);
            for &byte in &buf[..k] {
                quit |= is_enter(Some(byte));
                match mice.feed(byte) {
                    Some(button) if button & 64 != 0 => done[2] = true, // 스크롤
                    Some(button) if button & 32 != 0 => done[0] = true, // 이동
                    Some(_) => done[1] = true,                          // 클릭
                    None => {}
                }
            }
        }
        self.mouse(false);
        nap(100);
        self.raw(false);
        let left: Vec<&str> = (0..3).filter(|&i| !done[i]).map(|i| what[i]).collect();
        let left = left.join(", ");
        if left.is_empty() {
            let note = format!("{name}, 이동과 탭과 스크롤을 확인했다");
            self.report(Pass, NAME, note);
        } else if !stopped() {
            let question = format!("이 창에서는 확인하지 못했어요: {left}. 실제로는 되나요?");
            if self.ask(&question, true) {
                self.report(Pass, NAME, name);
            } else {
                self.report(Fail, NAME, format!("{name}, 안 되는 것: {left}"));
            }
        }
    }

    fn input_group(&mut self) {
        self.light();
        self.fn_q();
        self.touchpad();
    }
}

/// 터미널이 보내는 ESC [ < 번호 ; 가로 ; 세로 M 에서 번호를 골라낸다
#[derive(Default)]
enum MouseReader {
    #[default]
    Idle,
    Escape,
    Bracket,
    Number(u32),
}

impl MouseReader {
    fn feed(&mut self, byte: u8) -> Option<u32> {
        let mut button = None;
        *self = match (&self, byte) {
            (_, b'\n' | b'\r') => return None,
            (_, 0x1b) => MouseReader::Escape,
            (MouseReader::Escape, b'[') => MouseReader::Bracket,
            (MouseReader::Bracket, b'<') => MouseReader::Number(0),
            (MouseReader::Number(n), b'0'..=b'9') => {
                let digit = u32::from(byte - b'0');
                MouseReader::Number(n.wrapping_mul(10).wrapping_add(digit))
            }
            (MouseReader::Number(n), _) => {
                button = Some(*n);
                MouseReader::Idle
            }
            _ => MouseReader::Idle,
        };
        button
    }
}

// ---------------------------------------------------------------- 4. 절전 후 복귀

/// 드라이버가 대답하면 GPU 이름과 드라이버 버전을 돌려준다
fn nvidia() -> Option<String> {
    let query = "--query-gpu=name,driver_version";
    let out = output(15000, &["nvidia-smi", query, "--format=csv,noheader"])?;
    Some(out.lines().next().unwrap_or_default().to_string())
}

/// 이번 부팅에서 절전에 성공한 횟수와 실패한 횟수
fn suspends() -> (i64, i64) {
    let count = |name| rd_int(format!("{SYS}/power/suspend_stats/{name}")).unwrap_or(0);
    (count("success"), count("fail"))
}

/// 잠든 시간은 BOOTTIME에만 더해진다
fn slept() -> f64 {
    clock(c::CLOCK_BOOTTIME) - now()
}

impl App {
    fn sleep_group(&mut self) {
        const NAME: &str = "절전";
        let before = suspends();
        if !self.asking() || !self.ask("절전에 들어갈까요? 작업을 먼저 저장하세요", false)
        {
            match before.0 {
                0 => self.report(Skip, NAME, "이번 부팅에서 아직 절전에 들어간 적이 없다"),
                n => {
                    let note = format!("이번 부팅에서 {n}번 잠들었다가 깨어났다");
                    self.report(Pass, NAME, note);
                }
            }
            return;
        }
        let slept_before = slept();
        self.status("화면이 꺼지면 10초쯤 뒤에 전원 버튼이나 키보드로 깨우세요");
        if let (Some(1..), _) = run(30000, &["loginctl", "suspend"]) {
            // 세션 관리자가 거절하면 직접 재운다
            out!("{}", self.clear);
            let line = format!("echo mem > {SYS}/power/state");
            as_root(&["sh", "-c", &line], &line);
        }
        let mut after = before;
        let end = now() + 60.0;
        while !stopped() && after == before && now() < end {
            after = suspends();
            nap(500);
        }
        let asleep = slept() - slept_before;
        if after.0 == before.0 {
            if after.1 == before.1 {
                return self.report(Fail, NAME, "1분 안에 절전에 들어가지 않았다");
            }
            let last = |name| {
                rd(format!("{SYS}/power/suspend_stats/last_failed_{name}"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "?".into())
            };
            let (step, dev) = (last("step"), last("dev"));
            let note = format!("잠들지 못했다. 단계: {step}, 장치: {dev}");
            return self.report(Fail, NAME, note);
        }
        if asleep < 3.0 {
            let note = "잠들자마자 깨어났다. 직접 깨우지 않았다면 무언가가 바로 깨운 것이다";
            return self.report(Fail, NAME, note);
        }

        // 깨어난 뒤에 다시 확인한다
        self.raw(true);
        self.status("깨어났어요. 화면 잠금을 풀고 Enter를 누르세요");
        while !stopped() && !is_enter(self.key(1000)) {}
        self.raw(false);
        let (mut works, mut broken) = (Vec::new(), Vec::new());
        let mut add = |ok: bool, what| if ok { &mut works } else { &mut broken }.push(what);

        self.status("깨어난 뒤 인터넷을 확인하는 중");
        let end = now() + 30.0;
        let mut online = web(None).is_ok();
        while !online && !stopped() && now() < end {
            nap(1000);
            online = web(None).is_ok();
        }
        add(online, "인터넷");
        if have("aplay") && have("arecord") {
            self.status("깨어난 뒤 소리를 확인하는 중");
            let ok = loopback() == Ok(true)
                || audio(&make_tone(), 0).is_ok() && self.ask("방금 삐 소리가 났나요?", true);
            add(ok, "소리");
        }
        self.status("깨어난 뒤 화면 밝기를 확인하는 중");
        let ok =
            self.blink_light().1 || self.ask("밝기 키를 눌러 보세요. 화면 밝기가 변하나요?", true);
        add(ok, "화면 밝기");
        if have("nvidia-smi") {
            add(nvidia().is_some(), "NVIDIA");
        }
        if broken.is_empty() {
            let works = works.join(", ");
            let note = format!("{asleep:.0}초 자고 깨어났다. 깨어난 뒤에도 되는 것: {works}");
            self.report(Pass, NAME, note);
        } else {
            let broken = broken.join(", ");
            let note = format!("{asleep:.0}초 자고 깨어났지만 안 되는 것이 있다: {broken}");
            self.report(Fail, NAME, note);
        }
    }
}

// ---------------------------------------------------------------- 5. 외부 모니터, USB 메모리, SD 카드, 게임패드

/// 화면이 연결된 외부 단자들
fn monitor() -> Option<String> {
    let mut ports = Vec::new();
    for path in list(format!("{SYS}/class/drm"), "card") {
        let name = base(&path);
        let Some((_, port)) = name.split_once('-') else {
            continue; // card0-HDMI-A-1 -> HDMI-A-1
        };
        let inside = ["eDP", "LVDS", "DSI"].iter().any(|p| port.starts_with(p));
        if !inside && rd(path.join("status")).as_deref() == Some("connected") {
            ports.push(port.to_string());
        }
    }
    (!ports.is_empty()).then(|| ports.join(", "))
}

/// 커널에 그 파일 시스템의 드라이버가 있는지 본다. lsblk는 드라이버가 없어도 이름을 보여 준다
fn fs_driver(fs: &str) -> bool {
    let module = match fs {
        "ntfs" => "ntfs3", // 드라이버 이름이 다른 것
        "iso9660" => "isofs",
        "BitLocker" | "crypto_LUKS" => "dm-crypt",
        same => same,
    };
    let want = format!("/{module}.ko");
    let release = release();
    // 모듈로 만든 것, 커널에 넣은 것
    ["dep", "builtin"].iter().any(|kind| {
        let modules = text(format!("{MODS}/{release}/modules.{kind}")).unwrap_or_default();
        // 콜론 뒤는 그 모듈이 필요로 하는 다른 모듈이다
        modules
            .lines()
            .filter_map(|line| line.split(':').next())
            .any(|path| path.contains(&want))
    })
}

/// 지금 돌고 있는 커널의 이름 (uname -r)
fn release() -> String {
    rd("/proc/sys/kernel/osrelease").unwrap_or_default()
}

/// lsblk -P의 한 줄에서 이름="값"의 값을 꺼낸다
fn field<'a>(line: &'a str, name: &str) -> &'a str {
    line.split_once(&format!("{name}=\""))
        .and_then(|(_, rest)| rest.split('"').next())
        .unwrap_or("")
}

fn usb_disk() -> Option<String> {
    list(format!("{SYS}/block"), "sd")
        .iter()
        .filter_map(|disk| fs::canonicalize(disk).ok())
        .find(|disk| disk.to_string_lossy().contains("/usb") && rd_int(disk.join("size")) > Some(0))
        .map(|disk| base(&disk))
}

fn sd_card() -> Option<String> {
    list(format!("{SYS}/block"), "mmcblk")
        .iter()
        .find(|card| rd(card.join("device/type")).as_deref() == Some("SD"))
        .map(|card| base(card))
}

/// 열어 둔 게임패드. 기다리는 동안 새로 연결된 것도 연다
#[derive(Default)]
struct Pads([Option<File>; 16]);

impl Pads {
    fn open(&mut self) {
        for (i, pad) in self.0.iter_mut().enumerate() {
            if pad.is_none() {
                let mut options = OpenOptions::new();
                options.read(true).custom_flags(c::O_NONBLOCK);
                let file = options.open(format!("{DEV}/input/js{i}")).ok();
                *pad = file.filter(Pads::is_pad);
            }
        }
    }

    /// keyd 같은 프로그램이 만든 가상 마우스도 js 장치로 나오므로, 게임패드나 조이스틱의 버튼이 있는지 본다
    fn is_pad(file: &File) -> bool {
        const JSIOCGBTNMAP: Ioctl<[u16; 512]> = Ioctl::new(Ioctl::<()>::READ, b'j', 0x34);
        let mut buttons = [0; 512];
        // BTN_JOYSTICK부터 BTN_THUMBR까지. 마우스 버튼은 0x110부터 0x117까지다
        JSIOCGBTNMAP.call(file, &mut buttons).is_ok()
            && buttons.iter().any(|b| (0x120..0x140).contains(b))
    }

    fn name(i: usize, pad: &File) -> String {
        const JSIOCGNAME: Ioctl<[u8; 128]> = Ioctl::new(Ioctl::<()>::READ, b'j', 0x13);
        let mut name = [0; 128];
        match JSIOCGNAME.call(pad, &mut name) {
            Ok(()) => c_text(&name),
            Err(_) => format!("js{i}"),
        }
    }

    fn first(&mut self) -> Option<String> {
        self.open();
        let mut pads = self.0.iter().enumerate();
        pads.find_map(|(i, pad)| Some(Pads::name(i, pad.as_ref()?)))
    }

    /// 눌린 버튼이 있으면 어느 게임패드의 몇 번인지 돌려준다
    fn button(&mut self) -> Option<String> {
        self.open();
        for (i, pad) in self.0.iter().enumerate() {
            let Some(mut pad) = pad.as_ref() else {
                continue;
            };
            // struct js_event: 시각 4바이트, 값 2바이트, 종류 1바이트, 번호 1바이트
            let mut event = [0; 8];
            while pad.read(&mut event).is_ok_and(|k| k == event.len()) {
                let [.., low, high, kind, number] = event;
                if kind == 1 && (low, high) != (0, 0) {
                    let name = Pads::name(i, pad);
                    return Some(format!("{name}, {number}번 버튼이 눌렸다"));
                }
            }
        }
        None
    }
}

impl App {
    /// 꽂은 디스크의 파티션과 파일 시스템을 보고한다
    fn disk(&mut self, title: &str, name: &str) {
        let dev = format!("/dev/{name}");
        let mut parts = Vec::new();
        let mut state = Skip;
        let end = now() + 4.0;
        // 꽂은 직후에는 아직 읽는 중일 수 있다
        while parts.is_empty() && !stopped() && now() < end {
            let argv = ["lsblk", "-P", "-o", "NAME,SIZE,FSTYPE", &dev];
            let Some(out) = output(5000, &argv) else {
                break;
            };
            for line in out.lines() {
                let fs = field(line, "FSTYPE");
                if fs.is_empty() || fs == "swap" {
                    continue;
                }
                let (part, size) = (field(line, "NAME"), field(line, "SIZE"));
                let (next, lack) = match fs_driver(fs) {
                    true => (Pass, ""),
                    false => (Fail, " (이 커널에 드라이버가 없다)"),
                };
                parts.push(format!("{part} {fs} {size}{lack}"));
                if !matches!(state, Fail) {
                    state = next;
                }
            }
            if parts.is_empty() {
                nap(500);
            }
        }
        if parts.is_empty() {
            let note = format!("{name}, 인식은 됐지만 파일 시스템을 알아내지 못했다");
            self.report(Skip, title, note);
        } else {
            self.report(state, title, parts.join(", "));
        }
    }

    fn plug_group(&mut self) {
        match self.wait_for("외부 모니터를 꽂으세요", 60, monitor) {
            None => self.report(Skip, "외부 모니터", "연결된 것이 없다"),
            Some(ports) => {
                if self.asking() && !self.ask("외부 모니터에 화면이 나오나요?", true) {
                    let note = format!("{ports}에 연결됐지만 화면이 나오지 않는다");
                    self.report(Fail, "외부 모니터", note);
                } else {
                    self.report(Pass, "외부 모니터", format!("{ports}에 연결됨"));
                }
            }
        }

        match self.wait_for("USB 메모리를 꽂으세요", 60, usb_disk) {
            Some(name) => self.disk("USB 메모리", &name),
            None => self.report(Skip, "USB 메모리", "꽂힌 것이 없다"),
        }

        match self.wait_for("SD 카드를 넣으세요", 60, sd_card) {
            Some(name) => self.disk("SD 카드", &name),
            None => self.report(Skip, "SD 카드", "들어 있는 것이 없다"),
        }

        let mut pads = Pads::default();
        let Some(name) = self.wait_for("게임패드를 연결하세요", 60, || pads.first())
        else {
            return self.report(Skip, "게임패드", "연결된 것이 없다");
        };
        if !self.asking() {
            let note = format!("{name} 인식됨. 버튼은 -a 없이 확인한다");
            return self.report(Pass, "게임패드", note);
        }
        match self.wait_for("게임패드의 아무 버튼이나 누르세요", 30, || pads.button())
        {
            Some(note) => self.report(Pass, "게임패드", note),
            None => {
                let note = format!("{name}, 버튼을 눌러도 반응이 없다");
                self.report(Fail, "게임패드", note);
            }
        }
    }
}

// ---------------------------------------------------------------- 6. Steam 게임 하나

/// 프로그램이 열어 둔 파일들
fn open_files(process: &Path) -> Vec<PathBuf> {
    list(process.join("fd"), "")
        .iter()
        .filter_map(|fd| fs::read_link(fd).ok())
        .collect()
}

/// Steam이나 Wine이 실행한 게임인지 알아본다
fn is_game(process: &Path) -> bool {
    if rd(process.join("comm")).is_some_and(|name| name.starts_with("steam")) {
        return false;
    }
    let env = text(process.join("environ")).unwrap_or_default();
    env.split('\0')
        .filter_map(|var| var.strip_prefix("SteamAppId="))
        .any(|id| int(id) > 0)
        || is_wine_game(process)
}

/// Wine으로 돌면서 그래픽 장치를 쓰는 윈도우 프로그램인지 본다.
/// WINEPREFIX는 Wine과 상관없는 프로그램도 물려받으므로 보지 않는다
fn is_wine_game(process: &Path) -> bool {
    let exe = fs::read_link(process.join("exe")).unwrap_or_default();
    let exe = base(&exe); // wine, wine64, wine-preloader, wine64-preloader
    if !exe.starts_with("wine") || exe == "wineserver" {
        return false;
    }
    // C:\windows에 있는 것은 Wine이 스스로 띄운 프로그램이다
    let command = text(process.join("cmdline")).unwrap_or_default();
    let command = command.to_lowercase();
    if command
        .get(1..)
        .is_some_and(|path| path.starts_with(r":\windows\"))
    {
        return false;
    }
    let (dri, nvidia) = (format!("{DEV}/dri/"), format!("{DEV}/nvidia"));
    open_files(process).iter().any(|file| {
        let file = file.to_string_lossy();
        file.starts_with(&dri) || file.starts_with(&nvidia)
    })
}

/// 프로그램 목록을 훑어 게임의 수와 /dev/ntsync를 연 프로그램의 수를 센다
fn games() -> (usize, usize) {
    let ntsync = PathBuf::from(format!("{DEV}/ntsync"));
    let (mut found, mut users) = (0, 0);
    for process in processes() {
        found += usize::from(is_game(&process));
        users += usize::from(open_files(&process).contains(&ntsync));
    }
    (found, users)
}

/// NVIDIA를 쓰는 프로그램 가운데 게임을 찾아 이름을 돌려준다
fn game_on_nvidia() -> Option<String> {
    let out = output(15000, &["nvidia-smi", "-q", "-d", "PIDS"])?;
    let mut game = false;
    for line in out.lines() {
        // Process ID : 번호, 그 아래에 Name : 경로
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Process ID" => game = is_game(&Path::new(PROC).join(value)),
            "Name" if game => {
                // 윈도우 게임은 경로에 \를 쓴다
                let cut = if value.contains('\\') { '\\' } else { '/' };
                return value.rsplit(cut).next().map(str::to_string);
            }
            _ => {}
        }
    }
    None
}

impl App {
    fn game_group(&mut self) {
        self.status("NVIDIA 드라이버에 묻는 중");
        let mut gpu = None;
        if !have("nvidia-smi") {
            self.report(Skip, "NVIDIA", "nvidia-smi가 없어 확인하지 못했다");
        } else {
            gpu = nvidia();
            match &gpu {
                Some(name) => self.report(Pass, "NVIDIA", name),
                None => {
                    let note = "드라이버가 대답하지 않는다. root로 emerge -a @module-rebuild를 하고 재부팅한다";
                    self.report(Fail, "NVIDIA", note);
                }
            }
        }
        let ntsync = format!("{DEV}/ntsync");
        if access(&ntsync, c::R_OK) {
            self.report(Pass, "ntsync", format!("{ntsync}가 있다"));
        } else {
            self.report(Fail, "ntsync", format!("{ntsync}가 없다"));
        }

        let game = gpu.and_then(|_| self.wait_for("Steam 게임을 하나 켜세요", 300, game_on_nvidia));
        match (game, games()) {
            (Some(name), (_, 0)) => {
                let note =
                    format!("{name}이(가) NVIDIA로 돌고 있다. ntsync는 쓰지 않는다(그래도 된다)");
                self.report(Pass, "게임", note);
            }
            (Some(name), (_, users)) => {
                let note =
                    format!("{name}이(가) NVIDIA로 돌고 있다. ntsync를 쓰는 프로그램: {users}개");
                self.report(Pass, "게임", note);
            }
            (None, (0, _)) => self.report(Skip, "게임", "켜진 게임이 없다"),
            (None, _) => {
                let note = "켜져 있지만 NVIDIA 목록에 없다. 내장 그래픽으로 돌고 있을 수 있다";
                self.report(Fail, "게임", note);
            }
        }
    }
}

// ---------------------------------------------------------------- 7. GPU 부하와 전력 제한

/// 부하를 거는 프로세스와 함께 보는 메모리. 0으로 채워진 채 시작한다
#[repr(C)]
struct Load {
    loops: AtomicI32,     // 점 하나를 그릴 때 계산을 되풀이하는 횟수
    drawn: AtomicU32,     // 지금까지 그린 화면 수
    why_len: AtomicU32,   // 부하를 걸지 못한 이유의 길이
    why: [AtomicU8; 200], // 부하를 걸지 못한 이유
}

impl Load {
    fn fail(&self, why: &str) {
        for (to, from) in self.why.iter().zip(why.bytes()) {
            to.store(from, SeqCst);
        }
        self.why_len
            .store(why.len().min(self.why.len()) as u32, SeqCst);
    }

    /// 이유가 적혀 있으면 돌려준다
    fn failure(&self) -> Option<String> {
        let len = self.why_len.load(SeqCst) as usize;
        let why: Vec<u8> = self.why[..len].iter().map(|b| b.load(SeqCst)).collect();
        (len > 0).then(|| String::from_utf8_lossy(&why).into_owned())
    }
}

/// 화면 전체를 덮는 삼각형 하나를 그린다
const VERTEX_CODE: &CStr = c"#version 430
out vec2 at;
void main()
{
    at = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2.0;
    gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0);
}
";

/// 바로 전 그림을 읽어 점마다 곱셈과 덧셈을 되풀이한다. 값은 0과 1 사이에서 계속 제멋대로 바뀐다
const PIXEL_CODE: &CStr = c"#version 430
layout(binding = 0) uniform sampler2D before;
layout(location = 0) uniform int loops;
in vec2 at;
out vec4 color;
void main()
{
    vec4 place = vec4(at, 1.0 - at) * 0.3 + 0.1;
    vec4 a = texture(before, at) * 0.5 + place, b = texture(before, at.yx) * 0.5 + place.wzyx;
    vec4 c = a.zwxy * 0.9 + 0.05, d = b.yxwz * 0.9 + 0.05;
    for (int i = 0; i < loops; i++) {
        a *= 3.9 * (1.0 - a);
        b *= 3.9 * (1.0 - b);
        c *= 3.9 * (1.0 - c);
        d *= 3.9 * (1.0 - d);
    }
    color = vec4((a + b + c + d).rgb * 0.25, 0.5);
}
";

/// 보이지 않는 4K 그림을 GPU에 쉬지 않고 그리게 한다. 부모가 멈출 때까지 돌고, 못 하면 이유를 돌려준다.
/// EGL과 OpenGL 함수는 실행할 때 찾으므로, 쓰는 함수와 숫자를 직접 적는다
#[allow(non_snake_case)]
fn gpu_work(load: &Load) -> Result<(), String> {
    type Ptr = *mut c_void;
    const EGL_NONE: c_int = 0x3038;
    const TEXTURE_2D: u32 = 0x0de1; // GL_TEXTURE_2D
    const FRAMEBUFFER: u32 = 0x8d40; // GL_FRAMEBUFFER

    let lib = dlopen("libEGL.so.1", c::RTLD_NOW);
    let find = match lib.is_null() {
        true => null_mut(),
        false => unsafe { c::dlsym(lib, c"eglGetProcAddress".as_ptr()) },
    };
    if find.is_null() {
        return Err("libEGL.so.1이 없다".into());
    }
    let find: unsafe extern "C" fn(*const c_char) -> Ptr = unsafe { std::mem::transmute(find) };

    macro_rules! load_fn {
        ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {$(
            let found = unsafe { find(concat!(stringify!($name), "\0").as_ptr().cast()) };
            if found.is_null() {
                return Err(concat!(stringify!($name), "이 없다").into());
            }
            let $name: unsafe extern "C" fn($($arg),*) $(-> $ret)? =
                unsafe { std::mem::transmute(found) };
        )*};
    }
    load_fn! {
        eglQueryDevicesEXT(c_int, *mut Ptr, *mut c_int) -> u32;
        eglGetPlatformDisplayEXT(u32, Ptr, *const c_int) -> Ptr;
        eglInitialize(Ptr, *mut c_int, *mut c_int) -> u32;
        eglQueryString(Ptr, c_int) -> *const c_char;
        eglBindAPI(u32) -> u32;
        eglChooseConfig(Ptr, *const c_int, *mut Ptr, c_int, *mut c_int) -> u32;
        eglCreateContext(Ptr, Ptr, Ptr, *const c_int) -> Ptr;
        eglCreatePbufferSurface(Ptr, Ptr, *const c_int) -> Ptr;
        eglMakeCurrent(Ptr, Ptr, Ptr, Ptr) -> u32;
    }

    // 내장 그래픽이 아니라 NVIDIA 장치를 고른다
    let mut devices = [null_mut(); 16];
    let mut n = 0;
    if unsafe { eglQueryDevicesEXT(devices.len() as c_int, devices.as_mut_ptr(), &mut n) } == 0 {
        n = 0;
    }
    let gpu = devices.iter().take(n as usize).find_map(|&device| unsafe {
        let display = eglGetPlatformDisplayEXT(0x313f, device, null()); // EGL_PLATFORM_DEVICE_EXT
        if display.is_null() || eglInitialize(display, null_mut(), null_mut()) == 0 {
            return None;
        }
        let maker = eglQueryString(display, 0x3053); // EGL_VENDOR
        let ours = !maker.is_null() && CStr::from_ptr(maker).to_string_lossy().contains(GPU);
        ours.then_some(display)
    });
    let Some(gpu) = gpu else {
        return Err(format!("EGL 장치 {n}개 가운데 {GPU}가 없다"));
    };

    // 화면에 창을 띄우지 않으므로 1x1짜리 자리만 만든다
    let started = unsafe {
        let wanted = [0x3033, 1, 0x3040, 8, EGL_NONE]; // pbuffer, OpenGL
        let size = [0x3057, 1, 0x3056, 1, EGL_NONE]; // 가로, 세로
        let mut config = null_mut();
        eglBindAPI(0x30a2); // EGL_OPENGL_API
        eglChooseConfig(gpu, wanted.as_ptr(), &mut config, 1, &mut n) != 0 && n > 0 && {
            let context = eglCreateContext(gpu, config, null_mut(), null());
            let surface = eglCreatePbufferSurface(gpu, config, size.as_ptr());
            !context.is_null() && eglMakeCurrent(gpu, surface, surface, context) != 0
        }
    };
    if !started {
        return Err("OpenGL을 시작하지 못했다".into());
    }

    load_fn! {
        glCreateShader(u32) -> u32;
        glShaderSource(u32, c_int, *const *const c_char, *const c_int);
        glCompileShader(u32);
        glCreateProgram() -> u32;
        glAttachShader(u32, u32);
        glLinkProgram(u32);
        glGetProgramiv(u32, u32, *mut c_int);
        glUseProgram(u32);
        glUniform1i(c_int, c_int);
        glGenTextures(c_int, *mut u32);
        glBindTexture(u32, u32);
        glTexStorage2D(u32, c_int, u32, c_int, c_int);
        glTexParameteri(u32, u32, c_int);
        glGenFramebuffers(c_int, *mut u32);
        glBindFramebuffer(u32, u32);
        glFramebufferTexture2D(u32, u32, u32, u32, c_int);
        glViewport(c_int, c_int, c_int, c_int);
        glEnable(u32);
        glBlendFunc(u32, u32);
        glDrawArraysInstanced(u32, c_int, c_int, c_int);
        glFenceSync(u32, u32) -> Ptr;
        glClientWaitSync(Ptr, u32, u64) -> u32;
        glDeleteSync(Ptr);
        glFlush();
    }

    let mut image = [0; 2];
    unsafe {
        let program = glCreateProgram();
        // GL_VERTEX_SHADER, GL_FRAGMENT_SHADER
        for (kind, code) in [(0x8b31, VERTEX_CODE), (0x8b30, PIXEL_CODE)] {
            let shader = glCreateShader(kind);
            glShaderSource(shader, 1, &code.as_ptr(), null());
            glCompileShader(shader);
            glAttachShader(program, shader);
        }
        glLinkProgram(program);
        let mut ok = 0;
        glGetProgramiv(program, 0x8b82, &mut ok); // GL_LINK_STATUS
        if ok == 0 {
            return Err("그리는 프로그램을 드라이버가 받지 않는다".into());
        }
        glUseProgram(program);
        glGenTextures(2, image.as_mut_ptr());
        for id in image {
            glBindTexture(TEXTURE_2D, id);
            glTexStorage2D(TEXTURE_2D, 1, 0x881a, 3840, 2160); // GL_RGBA16F
            glTexParameteri(TEXTURE_2D, 0x2801, 0x2601); // GL_TEXTURE_MIN_FILTER, GL_LINEAR
        }
        let mut frame = 0;
        glGenFramebuffers(1, &mut frame);
        glBindFramebuffer(FRAMEBUFFER, frame);
        glViewport(0, 0, 3840, 2160);
        glEnable(0x0be2); // GL_BLEND
        glBlendFunc(0x0302, 0x0303); // GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA
    }

    let mut layers = 1.0_f64; // 한 번에 겹쳐 그리는 장수. 15밀리초쯤 걸리도록 맞춰 간다
    let mut last = now();
    let mut before: Ptr = null_mut(); // 앞 장이 끝났는지 알려 주는 표시
    while !stopped() {
        // 두 장을 번갈아 읽고 그린다
        unsafe {
            glUniform1i(0, load.loops.load(SeqCst));
            glBindTexture(TEXTURE_2D, image[0]);
            glFramebufferTexture2D(FRAMEBUFFER, 0x8ce0, TEXTURE_2D, image[1], 0); // GL_COLOR_ATTACHMENT0
            glDrawArraysInstanced(4, 0, 3, layers as c_int); // GL_TRIANGLES
            let fence = glFenceSync(0x9117, 0); // GL_SYNC_GPU_COMMANDS_COMPLETE
            glFlush();
            if !before.is_null() {
                // 앞 장이 끝나기를 CPU를 쓰지 않고 기다린다. 0x911b는 GL_TIMEOUT_EXPIRED
                while !stopped() && glClientWaitSync(before, 0, 0) == 0x911b {
                    thread::sleep(Duration::from_micros(300));
                }
                glDeleteSync(before);
            }
            before = fence;
        }
        image.swap(0, 1);
        load.drawn.fetch_add(layers as u32, SeqCst);
        let t = now();
        let ratio = 0.015 / (t - last);
        last = t;
        layers = (layers * ratio.clamp(0.5, 2.0)).max(1.0);
    }
    Ok(())
}

/// 부하를 거는 프로세스를 만들고 번호를 돌려준다. 드라이버가 멈춰도 이 프로그램은 멈추지 않게 따로 돌린다
fn start_load(load: &Load) -> c_int {
    flush();
    // 이 프로그램은 스레드를 만들지 않으므로 fork한 자식도 무엇이든 할 수 있다
    let pid = unsafe { c::fork() };
    if pid != 0 {
        return pid;
    }
    unsafe {
        // 이 프로그램이 죽으면 부하도 멈춘다
        c::prctl(c::PR_SET_PDEATHSIG, c::SIGKILL as c_ulong);
        // 내장 그래픽만 쓰게 해 둔 설정이 있어도 NVIDIA를 찾게 한다
        env::remove_var("__EGL_VENDOR_LIBRARY_FILENAMES");
        env::remove_var("__EGL_VENDOR_LIBRARY_DIRS");
    }
    // panic이 나도 부모가 하던 일을 이어서 하지 않고 여기서 끝낸다
    let _ = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        if let Err(why) = gpu_work(load) {
            load.fail(&why);
        }
    }));
    c::_exit(1)
}

#[derive(Default)]
struct Gpu {
    watts: f64, // 지금 쓰는 전력
    limit: f64, // 지금 걸린 제한
    max: f64,   // 목표
    mhz: f64,
    temp: f64,
    busy: f64,
}

fn gpu_now() -> Option<Gpu> {
    let query = "--query-gpu=power.draw,enforced.power.limit,power.max_limit,\
                 clocks.gr,temperature.gpu,utilization.gpu";
    let out = output(
        5000,
        &["nvidia-smi", "--format=csv,noheader,nounits", query],
    )?;
    let mut v = [0.0_f64; 6];
    for (v, s) in v.iter_mut().zip(out.lines().next()?.split(',')) {
        *v = s.trim().parse().unwrap_or(0.0); // 알려 주지 않는 값은 [N/A]로 온다
    }
    let [watts, limit, max, mhz, temp, busy] = v;
    let max = if max > 0.0 {
        max.min(GPU_WATTS)
    } else {
        GPU_WATTS
    };
    (watts > 0.0).then_some(Gpu {
        watts,
        limit,
        max,
        mhz,
        temp,
        busy,
    })
}

fn powerd_on() -> bool {
    processes()
        .iter()
        .any(|process| rd(process.join("comm")).as_deref() == Some("nvidia-powerd"))
}

/// 드라이버가 이 노트북에서는 Dynamic Boost를 쓸 수 없다고 하는지 본다
fn no_boost() -> bool {
    list(format!("{PROC}/driver/nvidia/gpus"), "")
        .iter()
        .filter_map(|gpu| text(gpu.join("power")))
        .any(|power| {
            power
                .lines()
                .any(|line| line.contains("Dynamic Boost") && line.contains("Not Supported"))
        })
}

/// 충전기가 꽂혀 있는지 본다. 알 수 없으면 꽂힌 것으로 친다
fn charger() -> bool {
    let online: Vec<bool> = list(format!("{SYS}/class/power_supply"), "")
        .iter()
        .filter(|supply| rd(supply.join("type")).as_deref() == Some("Mains"))
        .filter_map(|supply| rd_int(supply.join("online")))
        .map(|online| online != 0)
        .collect();
    online.is_empty() || online.contains(&true)
}

fn fast_mode() -> bool {
    match rd(format!("{SYS}/firmware/acpi/platform_profile")) {
        Some(mode) => mode == "performance" || mode == "max-power",
        None => true,
    }
}

/// 부하를 거는 동안 잰 것
#[derive(Default)]
struct Watch {
    gpu: Gpu,   // 마지막으로 잰 값
    top: f64,   // 가장 높았던 전력
    limit: f64, // 가장 높았던 제한
}

impl App {
    /// sec초 동안 전력을 재면서 보여 준다. 뒤쪽 절반의 평균을 돌려주고, 재지 못하면 None
    fn watch_gpu(&self, sec: f64, left: f64, watch: &mut Watch) -> Option<f64> {
        let Paint {
            green,
            yellow,
            dim,
            bar,
            reset,
            ..
        } = self.paint;
        let start = now();
        let (mut sum, mut n) = (0.0, 0);
        loop {
            let t = now() - start;
            if t >= sec || stopped() {
                break;
            }
            watch.gpu = gpu_now()?;
            let Gpu {
                watts,
                limit,
                max,
                mhz,
                temp,
                busy,
            } = watch.gpu;
            watch.top = watch.top.max(watts);
            watch.limit = watch.limit.max(limit);
            if t >= sec / 2.0 {
                sum += watts;
                n += 1;
            }
            let full = (16.0 * watts / max).min(16.0) as usize;
            let rest = 16 - full;
            let color = if watts < 0.8 * max { yellow } else { green };
            let left = left - t;
            self.status(format_args!(
                "GPU 부하 [{color}{bar}{:full$}{reset}{:rest$}] {watts:.0}W / {max:.0}W, \
                 {mhz:.0}MHz, {temp:.0}도, {busy:.0}%  {dim}{left:.0}초 남음{reset}",
                "", ""
            ));
            nap(400);
        }
        (n > 0).then(|| sum / f64::from(n))
    }

    fn gpu_group(&mut self) {
        const NAME: &str = "GPU 부하";
        // 되풀이가 적으면 메모리를, 많으면 계산 장치를 더 많이 쓴다. 첫 번째는 예열이라 비교하지 않는다
        const RECIPE: [i32; 4] = [64, 64, 16, 256];

        let powerd = powerd_on();
        let (state, note) = if powerd {
            (Pass, "nvidia-powerd가 돌고 있다")
        } else if no_boost() {
            (
                Fail,
                "드라이버가 이 노트북은 Dynamic Boost를 지원하지 않는다고 한다",
            )
        } else if have("nvidia-powerd") {
            (
                Fail,
                "nvidia-powerd가 꺼져 있다. root로 rc-update add nvidia-powerd default와 rc-service nvidia-powerd start를 실행한다",
            )
        } else {
            (
                Fail,
                "nvidia-powerd가 없다. nvidia-drivers를 USE=powerd로 다시 설치한다",
            )
        };
        self.report(state, "전력 서비스", note);

        if !have("nvidia-smi") {
            return self.report(Skip, NAME, "nvidia-smi가 없어 확인하지 못했다");
        }
        self.wait_for("켜 둔 게임을 끄세요", 60, || {
            (games().0 == 0).then_some(())
        });
        let plugged = self.wait_for("충전기를 꽂으세요", 60, || charger().then_some(()));
        if plugged.is_none() {
            let note = "배터리로는 전력을 다 쓰지 않는다. 충전기를 꽂고 다시 실행한다";
            return self.report(Skip, NAME, note);
        }
        let fast = self
            .wait_for("Fn+Q로 performance 모드를 고르세요", 60, || {
                fast_mode().then_some(())
            })
            .is_some();
        if stopped() {
            return;
        }
        let Some(idle) = gpu_now() else {
            return self.report(Fail, NAME, "nvidia-smi가 전력을 알려 주지 않는다");
        };

        let map = match Map::shared(size_of::<Load>()) {
            Ok(map) => map,
            Err(e) => return self.report(Fail, NAME, format!("부하를 걸지 못했다: {e}")),
        };
        // 0으로 채워진 메모리는 올바른 Load이고, load보다 map이 오래 산다
        let load: &Load = unsafe { &*map.at.cast() };
        let drawing = || load.drawn.load(SeqCst) > 0;
        load.loops.store(RECIPE[0], SeqCst);
        let pid = start_load(load);
        self.status("GPU에 부하를 거는 중");
        let end = now() + 20.0;
        while !drawing() && load.failure().is_none() && !stopped() && now() < end {
            nap(100);
        }

        // 이 GPU가 전력을 가장 많이 쓰는 부하를 먼저 찾고, 그 부하로 잰다
        let mut watch = Watch::default();
        let mut watts = None;
        if drawing() {
            let (mut most, mut best, mut left) = (0.0, RECIPE[0], 34.0);
            for (i, loops) in RECIPE.into_iter().enumerate() {
                load.loops.store(loops, SeqCst);
                let w = self.watch_gpu(4.0, left, &mut watch).unwrap_or(-1.0);
                if i > 0 && w > most {
                    (most, best) = (w, loops);
                }
                left -= 4.0;
            }
            load.loops.store(best, SeqCst);
            watts = self.watch_gpu(18.0, left, &mut watch);
        }
        let alive = pid > 0 && unsafe { c::waitpid(pid, null_mut(), c::WNOHANG) } == 0;
        if alive {
            c::kill(pid, c::SIGKILL);
            unsafe { c::waitpid(pid, null_mut(), 0) };
        }

        let Some(watts) = watts.filter(|_| alive) else {
            let why = load.failure().unwrap_or_else(|| {
                if !alive {
                    "그래픽 드라이버가 도중에 멈췄다".into()
                } else if drawing() {
                    "nvidia-smi가 전력을 알려 주지 않는다".into()
                } else {
                    "20초 안에 아무것도 그리지 못했다".into()
                }
            });
            return self.report(Fail, NAME, format!("부하를 걸지 못했다: {why}"));
        };
        let Watch { gpu, top, limit } = watch;
        let mut note = format!(
            "평균 {watts:.0}W, 최고 {top:.0}W, {:.0}MHz, {:.0}도",
            gpu.mhz, gpu.temp
        );
        if idle.limit > 0.0 {
            note += &format!(", 제한 {:.0}W → {limit:.0}W", idle.limit);
        }
        if watts >= 0.8 * gpu.max {
            return self.report(Pass, NAME, note);
        }
        let advice = if no_boost() {
            ""
        } else if !powerd {
            ". nvidia-powerd를 켠다"
        } else if !fast {
            ". Fn+Q로 performance 모드를 고른다"
        } else {
            ". 충전기를 꽂은 채 재부팅하고 다시 해 본다"
        };
        let note = format!("{note}. {:.0}W에 못 미친다{advice}", gpu.max);
        self.report(Fail, NAME, note);
    }
}

// ----------------------------------------------------------------

type Test = fn(&mut App);

/// 1번부터 7번까지의 묶음
const GROUPS: [(&str, Test); 7] = [
    ("Wi-Fi, 블루투스", App::net_group),
    ("스피커, 마이크, 웹캠", App::av_group),
    ("화면 밝기, Fn+Q, 터치패드", App::input_group),
    ("절전 후 복귀", App::sleep_group),
    (
        "외부 모니터, USB 메모리, SD 카드, 게임패드",
        App::plug_group,
    ),
    ("Steam 게임 하나", App::game_group),
    ("GPU 부하와 전력 제한", App::gpu_group),
];

/// 묶음의 번호, 제목, 검사
fn groups() -> impl Iterator<Item = (usize, &'static str, Test)> {
    (1..).zip(GROUPS).map(|(i, (title, test))| (i, title, test))
}

extern "C" fn on_signal(_: c_int) {
    STOP.store(true, SeqCst);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut want = [false; 8];
    let mut ask = true;
    for arg in args.iter().skip(1) {
        match arg.as_bytes() {
            b"-a" => ask = false,
            [digit @ b'1'..=b'7'] => want[usize::from(digit - b'0')] = true,
            _ => {
                let program = &args[0];
                out!("사용법: {program} [-a] [1-7 ...]\n");
                out!("  -a  묻거나 기다리지 않고 자동으로 알 수 있는 것만 검사한다\n");
                for (i, title, _) in groups() {
                    out!("  {i}   {title}\n");
                }
                return ExitCode::from(if arg == "-h" { 0 } else { 2 });
            }
        }
    }
    if want == [false; 8] {
        want = [true; 8];
    }

    // 아직 스레드가 없으므로 환경 변수를 바꿔도 된다
    unsafe {
        for sig in [c::SIGINT, c::SIGTERM, c::SIGHUP] {
            c::signal(sig, on_signal);
        }
        if env::var_os("RES_OPTIONS").is_none() {
            env::set_var("RES_OPTIONS", "timeout:3 attempts:1"); // DNS가 막혔을 때 오래 기다리지 않는다
        }
        let path = env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
        env::set_var("PATH", format!("{path}:/usr/sbin:/sbin:/opt/bin"));
    }

    let screen = io::stdout().is_terminal();
    let ask = ask && screen && io::stdin().is_terminal();
    let color = screen && env::var_os("NO_COLOR").is_none();
    let mut app = App {
        tty: if ask { Tty::open() } else { None },
        screen,
        paint: if color { COLORS } else { Paint::default() },
        clear: if screen { "\r\x1b[K" } else { "" },
        mouse_on: false,
        dim_old: None,
        group: 0,
        count: [[0; 3]; 8],
    };
    let Paint {
        red,
        green,
        yellow,
        cyan,
        bold,
        dim,
        reset,
        ..
    } = app.paint;

    let release = release();
    out!("{bold}부팅 후 확인{reset}  {release}\n");
    if !release.contains("-almagentoo") {
        out!(
            "{yellow}직접 빌드한 커널이 아니다. 부트 메뉴에서 -almagentoo로 끝나는 커널을 고른다{reset}\n"
        );
    }
    if c::geteuid() == 0 {
        out!(
            "{yellow}root로 실행하면 소리와 블루투스 검사가 실패할 수 있다. 일반 사용자로 실행한다{reset}\n"
        );
    }
    app.install_missing(&want);

    for (i, title, test) in groups() {
        if !want[i] || stopped() {
            continue;
        }
        app.group = i;
        out!("\n{bold}{cyan}{i}. {title}{reset}\n");
        test(&mut app);
    }

    let mut sum = [0; 3];
    out!("{}\n{bold}결과{reset}\n", app.clear);
    for (i, title, _) in groups() {
        let (color, mark) = match app.count[i] {
            [0, 0, 0] => continue,
            [_, 0, 0] => (green, "✓"),
            [_, 0, _] => (yellow, "–"),
            _ => (red, "✗"),
        };
        out!("  {color}[{mark}]{reset} {title}\n");
        for (sum, n) in sum.iter_mut().zip(app.count[i]) {
            *sum += n;
        }
    }
    let [pass, fail, skip] = sum;
    let red = if fail > 0 { red } else { dim };
    let yellow = if skip > 0 { yellow } else { dim };
    let note = if stopped() {
        "  (도중에 멈췄다)"
    } else {
        ""
    };
    out!(
        "\n  {green}통과 {pass}{reset}  {red}실패 {fail}{reset}  {yellow}확인 못 함 {skip}{reset}{note}\n"
    );
    ExitCode::from(match (stopped(), fail) {
        (true, _) => 130,
        (_, 0) => 0,
        _ => 1,
    })
}
