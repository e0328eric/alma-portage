// bootstrap.rs: 저장소를 동기화하고, world의 패키지를 설치하고, 서비스를 등록한다.
//
//   rustc --edition 2024 -o bootstrap bootstrap.rs
//
//   ./bootstrap                  sync, world, services를 차례로 실행한다
//   ./bootstrap world services   고른 단계만 실행한다
//   ./bootstrap -n               실행하지 않고 명령만 출력한다
//
// world가 있는 폴더에서 root로 실행한다. 이미 끝난 일은 건너뛰므로 여러 번 실행해도 된다.
// 한글이 나오지 않는 콘솔에서도 읽을 수 있게 메시지는 영어로 쓴다.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, exit};

/// root로 등록하는 서비스. 새 서비스를 켜면 여기에도 추가한다.
const SYSTEM_SERVICES: &[(&str, &[&str])] = &[
    ("boot", &["elogind", "ufw"]),
    (
        "default",
        &[
            "NetworkManager",
            "bluetooth",
            "chronyd",
            "cronie",
            "cupsd",
            "dhcpcd",
            "display-manager",
            "keyd",
            "nvidia-powerd",
            "sysklogd",
        ],
    ),
];

/// 저장소 주인의 계정으로 default에 등록하는 서비스 (rc-update --user)
const USER_SERVICES: &[&str] = &["pipewire", "wireplumber", "pipewire-pulse"];

const STEPS: &[&str] = &["sync", "world", "services"];
const SIGINT: i32 = 2;

type Res<T = ()> = Result<T, String>;

unsafe extern "C" {
    fn geteuid() -> u32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

extern "C" fn ignore(_: i32) {}

struct User {
    name: String,
    uid: u32,
    gid: u32,
    home: String,
}

impl User {
    /// 현재 폴더의 주인. root로 실행해도 누구의 서비스인지 알 수 있다.
    fn repo_owner() -> Res<User> {
        let uid = fs::metadata(".").map_err(|e| format!(".: {e}"))?.uid();
        if uid == 0 {
            return Err("this directory belongs to root, not to a user".into());
        }
        let passwd = fs::read_to_string("/etc/passwd").map_err(|e| format!("/etc/passwd: {e}"))?;
        for line in passwd.lines() {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() == 7 && f[2].parse() == Ok(uid) {
                let gid = f[3].parse().map_err(|e| format!("/etc/passwd: {e}"))?;
                return Ok(User {
                    name: f[0].into(),
                    uid,
                    gid,
                    home: f[5].into(),
                });
            }
        }
        Err(format!("/etc/passwd: no user with uid {uid}"))
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.uid(self.uid)
            .gid(self.gid)
            .current_dir("/")
            .env("HOME", &self.home)
            .env("USER", &self.name)
            .env("LOGNAME", &self.name)
            .env("XDG_RUNTIME_DIR", format!("/run/user/{}", self.uid))
            .env_remove("XDG_CONFIG_HOME");
        cmd
    }
}

fn run(cmd: &mut Command, dry: bool) -> Res {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
    println!("+ {program} {}", args.join(" "));
    if dry {
        return Ok(());
    }
    match cmd.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{program}: {status}")),
        Err(e) => Err(format!("{program}: {e}")),
    }
}

/// auto-sync가 켜진 모든 저장소를 동기화한다.
fn sync(dry: bool) -> Res {
    run(Command::new("emaint").args(["sync", "--auto"]), dry)
}

fn world(dry: bool) -> Res {
    let text = fs::read_to_string("world").map_err(|e| format!("world: {e}"))?;
    let atoms: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split('#').next()?.split_whitespace().next())
        .collect();
    if atoms.is_empty() {
        return Err("world: no atoms".into());
    }
    run(Command::new("emerge").arg("-avn").args(atoms), dry)
}

/// 하나가 실패해도 나머지는 계속 등록하고, 실패한 것을 마지막에 모아서 알린다.
fn services(dry: bool) -> Res {
    let mut failed = Vec::new();
    for (level, names) in SYSTEM_SERVICES {
        for name in *names {
            if run(Command::new("rc-update").args(["add", name, level]), dry).is_err() {
                failed.push(name.to_string());
            }
        }
    }

    match User::repo_owner() {
        Ok(user) => {
            println!("user services of {}:", user.name);
            // 런레벨 폴더가 없으면 rc-update --user가 실패한다.
            // 폴더를 만들지 못하면 아래 서비스들이 실패로 기록된다.
            let runlevel = format!("{}/.config/rc/runlevels/default", user.home);
            let _ = run(user.command("mkdir").args(["-p", &runlevel]), dry);
            for name in USER_SERVICES {
                let args = ["--user", "add", name, "default"];
                if run(user.command("rc-update").args(args), dry).is_err() {
                    failed.push(name.to_string());
                }
            }
        }
        Err(e) => failed.push(format!("user services ({e})")),
    }

    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("could not add: {}", failed.join(", ")))
    }
}

fn main() {
    let mut dry = false;
    let mut chosen = Vec::new();
    for arg in std::env::args().skip(1) {
        if arg == "-n" {
            dry = true;
        } else if STEPS.contains(&arg.as_str()) {
            chosen.push(arg);
        } else {
            eprintln!("usage: bootstrap [-n] [sync] [world] [services]");
            exit(2);
        }
    }

    if !dry && unsafe { geteuid() } != 0 {
        eprintln!("bootstrap: run this as root, or use -n to only print the commands");
        exit(1);
    }
    // Ctrl-C를 누르면 emerge가 정리를 마칠 때까지 기다린다
    unsafe { signal(SIGINT, ignore) };

    for step in STEPS {
        if !chosen.is_empty() && !chosen.iter().any(|c| c == step) {
            continue;
        }
        println!("== {step}");
        let result = match *step {
            "sync" => sync(dry),
            "world" => world(dry),
            _ => services(dry),
        };
        if let Err(e) = result {
            eprintln!("bootstrap: {step} failed: {e}");
            exit(1);
        }
    }
}
