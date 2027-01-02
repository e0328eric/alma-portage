// hwcheck.c: 부팅 후 확인 목록(체크리스트 7번)을 한 번에 검사한다. Legion 7 16IRX9, Gentoo용.
//
//   gcc -O2 -Wall -o hwcheck hwcheck.c -lm
//
//   ./hwcheck        일곱 묶음을 차례로 검사한다
//   ./hwcheck 7      7번 묶음만 검사한다 (./hwcheck 1 2처럼 여러 개도 된다)
//   ./hwcheck -a     묻거나 기다리지 않고, 자동으로 알 수 있는 것만 검사한다
//
// 일반 사용자로 실행한다. 검사에 쓰는 것이 없으면 그 패키지를 emerge --ask --oneshot으로 먼저 설치한다.

#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <linux/joystick.h>
#include <linux/videodev2.h>
#include <math.h>
#include <netdb.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#ifndef SYS // 시험할 때 다른 폴더로 바꿀 수 있게 경로를 한곳에 둔다
#define SYS "/sys"
#define PROC "/proc"
#define DEV "/dev"
#define MODS "/lib/modules"
#endif

#ifndef GPU // 시험할 때 다른 드라이버로 바꿀 수 있게 이름을 한곳에 둔다
#define GPU "NVIDIA"
#endif

#define RATE 48000    // 소리 검사에 쓰는 초당 표본 수
#define GPU_WATTS 115 // 이 노트북의 GPU가 제한이 풀렸을 때 쓰는 전력
#define LEN(a) (sizeof(a) / sizeof *(a))

enum state { PASS, FAIL, SKIP }; // 통과, 실패, 확인 못 함

static const char *RED = "\x1b[31m", *GREEN = "\x1b[32m", *YELLOW = "\x1b[33m", *CYAN = "\x1b[36m";
static const char *BOLD = "\x1b[1m", *DIM = "\x1b[2m", *BAR = "\x1b[7m", *RESET = "\x1b[0m", *CLEAR = "\r\x1b[K";

static bool asking = true;         // false면 묻지도 기다리지도 않는다
static bool screen = true;         // 출력이 터미널인지
static volatile sig_atomic_t stop; // Ctrl+C를 누르면 1
static struct termios tty_old;
static bool tty_raw, mouse_on;
static char dim_dev[64]; // 밝기를 바꾼 장치와 원래 값. 도중에 끝나도 되돌린다
static int dim_old = -1;
static int group;       // 지금 검사하는 묶음
static int count[8][3]; // 묶음별 통과, 실패, 확인 못 함

// ---------------------------------------------------------------- 도우미

static double clock_s(clockid_t id)
{
	struct timespec t;
	clock_gettime(id, &t);
	return t.tv_sec + t.tv_nsec / 1e9;
}

static double now(void) { return clock_s(CLOCK_MONOTONIC); }

static void nap(int ms) { poll(NULL, 0, ms); }

static const char *base(const char *path)
{
	const char *p = strrchr(path, '/');
	return p ? p + 1 : path;
}

// 파일의 첫 줄을 읽는다
[[gnu::format(printf, 3, 4)]] static bool rd(char *buf, size_t n, const char *fmt, ...)
{
	char path[512];
	va_list ap;
	va_start(ap, fmt);
	vsnprintf(path, sizeof path, fmt, ap);
	va_end(ap);
	int fd = open(path, O_RDONLY | O_CLOEXEC);
	ssize_t k = fd < 0 ? -1 : read(fd, buf, n - 1);
	if (fd >= 0)
		close(fd);
	buf[k > 0 ? k : 0] = 0;
	buf[strcspn(buf, "\n")] = 0;
	return k > 0;
}

static int rd_int(const char *path, int fallback)
{
	char s[32];
	return rd(s, sizeof s, "%s", path) ? atoi(s) : fallback;
}

// 목록 문자열 뒤에 쉼표로 이어 붙인다
[[gnu::format(printf, 3, 4)]] static void add(char *buf, size_t n, const char *fmt, ...)
{
	size_t k = strlen(buf);
	if (k && k + 3 < n)
		k += snprintf(buf + k, n - k, ", ");
	va_list ap;
	va_start(ap, fmt);
	if (k < n)
		vsnprintf(buf + k, n - k, fmt, ap);
	va_end(ap);
}

static bool have(const char *cmd)
{
	char path[4096], file[4352], *save, *dir;
	snprintf(path, sizeof path, "%s", getenv("PATH") ? getenv("PATH") : "/usr/bin:/bin");
	for (dir = strtok_r(path, ":", &save); dir; dir = strtok_r(NULL, ":", &save)) {
		snprintf(file, sizeof file, "%s/%s", dir, cmd);
		if (!access(file, X_OK))
			return true;
	}
	return false;
}

// ---------------------------------------------------------------- 화면과 키보드

// 한글은 화면에서 두 칸을 차지한다
static int width(const char *s)
{
	int w = 0;
	for (; *s; s++)
		if ((*s & 0xc0) != 0x80)
			w += (unsigned char)*s >= 0xe3 ? 2 : 1;
	return w;
}

__attribute__((format(printf, 3, 4))) static void report(enum state st, const char *name, const char *fmt, ...)
{
	const char *mark[] = { "✓", "✗", "–" }, *color[] = { GREEN, RED, YELLOW };
	char note[1024];
	if (stop)
		return;
	va_list ap;
	va_start(ap, fmt);
	vsnprintf(note, sizeof note, fmt, ap);
	va_end(ap);
	count[group][st]++;
	printf("%s  %s%s%s %s%*s%s%s%s\n", CLEAR, color[st], mark[st], RESET, name, 13 - width(name), "",
	       st == PASS ? DIM : "", note, RESET);
	fflush(stdout);
}

// 결과가 나오기 전까지 같은 줄에 보여 주는 안내
__attribute__((format(printf, 1, 2))) static void status(const char *fmt, ...)
{
	if (!screen)
		return;
	va_list ap;
	va_start(ap, fmt);
	printf("\x1b[?7l%s  %s…%s ", CLEAR, CYAN, RESET); // 창이 좁아도 다음 줄로 넘어가지 않게 한다
	vprintf(fmt, ap);
	printf("\x1b[?7h");
	va_end(ap);
	fflush(stdout);
}

static void raw(bool on)
{
	if (on == tty_raw || !asking)
		return;
	struct termios t = tty_old;
	if (on)
		t.c_lflag &= ~(ICANON | ECHO);
	tcsetattr(0, TCSAFLUSH, &t); // 미리 눌린 키는 버린다
	tty_raw = on;
}

static int key(int ms)
{
	struct pollfd p = { 0, POLLIN, 0 };
	unsigned char c;
	return poll(&p, 1, ms) == 1 && read(0, &c, 1) == 1 ? c : -1;
}

static bool ask(const char *question, bool enter)
{
	unsigned w = 0;
	printf("%s  %s?%s %s %s ", CLEAR, YELLOW, RESET, question, enter ? "[Y/n]" : "[y/N]");
	fflush(stdout);
	raw(true);
	for (;;) {
		int k = key(500);
		if (stop)
			break;
		if (k < 0)
			continue;
		if (k == '\n' || k == '\r')
			break;
		w = (w << 8 | k) & 0xffffff; // 한글 입력 상태에서 누른 y(ㅛ)와 n(ㅜ)도 받는다
		if (k == 'y' || k == 'Y' || w == 0xe3859b) {
			enter = true;
			break;
		}
		if (k == 'n' || k == 'N' || w == 0xe3859c) {
			enter = false;
			break;
		}
	}
	raw(false);
	printf("%s", CLEAR);
	return enter && !stop;
}

// found가 참이 될 때까지 기다린다. Enter를 누르거나 시간이 지나면 그만둔다
static bool wait_for(const char *msg, int sec, bool (*found)(char *, size_t), char *note, size_t n)
{
	bool ok = found(note, n);
	if (ok || !asking)
		return ok;
	raw(true);
	for (double end = now() + sec; !ok && !stop && now() < end;) {
		status("%s  %s%d초 남음, Enter: 건너뛰기%s", msg, DIM, (int)(end - now()) + 1, RESET);
		int k = key(500);
		if (k == '\n' || k == '\r')
			break;
		ok = found(note, n);
	}
	raw(false);
	return ok;
}

// ---------------------------------------------------------------- 명령 실행

static pid_t spawn(char *const argv[], int in, int out, int err)
{
	pid_t pid = fork();
	if (pid)
		return pid;
	int null = open("/dev/null", O_RDWR);
	dup2(in < 0 ? null : in, 0);
	dup2(out < 0 ? null : out, 1);
	dup2(err < 0 ? null : err, 2);
	signal(SIGPIPE, SIG_DFL);
	execvp(argv[0], argv);
	_exit(127);
}

static int reap(pid_t pid)
{
	int st;
	while (waitpid(pid, &st, 0) < 0)
		if (errno != EINTR)
			return -1;
	return WIFEXITED(st) ? WEXITSTATUS(st) : -1;
}

// 명령의 출력을 out에 담고 종료 코드를 돌려준다. 오류 글은 버린다. ms 안에 끝나지 않으면 -1
static int run(char *out, size_t n, int ms, char *const argv[])
{
	int p[2];
	size_t used = 0;
	bool late = false;
	double end = now() + ms / 1000.0;
	out[0] = 0;
	if (pipe2(p, O_CLOEXEC))
		return -1;
	pid_t pid = spawn(argv, -1, p[1], -1);
	close(p[1]);
	for (;;) {
		struct pollfd f = { p[0], POLLIN, 0 };
		char buf[4096];
		int left = (end - now()) * 1000;
		if ((late = stop || left <= 0))
			break;
		if (poll(&f, 1, left) <= 0)
			continue;
		ssize_t k = read(p[0], buf, sizeof buf);
		if (k <= 0)
			break;
		size_t take = (size_t)k < n - 1 - used ? (size_t)k : n - 1 - used;
		memcpy(out + used, buf, take);
		used += take;
	}
	out[used] = 0;
	close(p[0]);
	if (late)
		kill(pid, SIGKILL);
	int code = reap(pid);
	return late ? -1 : code;
}
#define RUN(out, ms, ...) run(out, sizeof out, ms, (char *[]){ __VA_ARGS__, NULL })

// 화면과 키보드를 그대로 넘겨주고 실행한다 (doas 비밀번호, emerge 질문)
static int run_here(char *const argv[])
{
	fflush(stdout);
	pid_t pid = fork();
	if (!pid) {
		execvp(argv[0], argv);
		_exit(127);
	}
	return reap(pid);
}

// argv + 1에 든 명령을 root로 실행한다. doas나 sudo가 없으면 같은 일을 하는 line을 su에 넘긴다
static int as_root(char **argv, char *line)
{
	if (!geteuid())
		return run_here(argv + 1);
	if (!have("doas") && !have("sudo"))
		return run_here((char *[]){ "su", "-c", line, NULL });
	argv[0] = have("doas") ? "doas" : "sudo";
	return run_here(argv);
}

// ---------------------------------------------------------------- 필요한 패키지

// 무엇이 깔려 있는지 짐작하지 않고, 이 프로그램이 쓰는 명령과 라이브러리를 모두 찾아본다
static void install_missing(const bool *want)
{
	static const struct {
		const char *groups, *name, *pkg; // 쓰는 묶음, 명령이나 라이브러리, 그것이 든 패키지
	} need[] = {
		{ "1", "bluetoothctl", "net-wireless/bluez" },
		{ "24", "aplay", "media-sound/alsa-utils" },
		{ "24", "arecord", "media-sound/alsa-utils" },
		{ "34", "dbus-send", "sys-apps/dbus" },
		{ "34", "loginctl", "sys-auth/elogind" },
		{ "467", "nvidia-smi", "x11-drivers/nvidia-drivers" },
		{ "5", "lsblk", "sys-apps/util-linux" },
		{ "7", "libEGL.so.1", "media-libs/libglvnd" },
	};
	char *argv[LEN(need) + 5] = { NULL, "emerge", "--ask", "--oneshot" }, line[512] = "emerge --ask --oneshot";
	int n = 4;
	for (size_t i = 0; i < LEN(need); i++) {
		bool used = false;
		for (const char *g = need[i].groups; *g; g++)
			used |= want[*g - '0'];
		if (!used || (strstr(need[i].name, ".so") ? dlopen(need[i].name, RTLD_LAZY) != NULL : have(need[i].name)))
			continue;
		printf("필요한 것이 없다: %s%s%s (%s)\n", YELLOW, need[i].name, RESET, need[i].pkg);
		if (strstr(line, need[i].pkg))
			continue;
		argv[n++] = (char *)need[i].pkg;
		snprintf(line + strlen(line), sizeof line - strlen(line), " %s", need[i].pkg);
	}
	if (n == 4)
		return;
	printf("%s# %s%s\n", BOLD, line, RESET);
	if (!asking || !have("emerge"))
		printf("설치하지 않고 넘어간다. 그것이 필요한 검사는 건너뛴다\n");
	else if (as_root(argv, line))
		printf("%s설치가 끝나지 않았다.%s 그것이 필요한 검사는 건너뛴다\n", YELLOW, RESET);
}

// ---------------------------------------------------------------- 1. Wi-Fi, 블루투스

// 웹 서버에 실제로 접속해 본다. dev를 주면 그 장치로만 내보낸다. 안 되면 이유를 why에 적는다
static bool web(const char *dev, char *why, size_t n)
{
	static const char host[] = "www.gentoo.org";
	struct addrinfo hint = { .ai_flags = AI_ADDRCONFIG, .ai_socktype = SOCK_STREAM }, *list;
	bool ok = false;
	if (getaddrinfo(host, "80", &hint, &list)) {
		snprintf(why, n, "%s의 주소를 찾지 못한다(DNS)", host);
		return false;
	}
	snprintf(why, n, "%s에 접속되지 않는다", host);
	for (struct addrinfo *a = list; a && !ok && !stop; a = a->ai_next) {
		int s = socket(a->ai_family, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
		struct pollfd p = { s, POLLOUT, 0 };
		char buf[128];
		int k = snprintf(buf, sizeof buf, "HEAD / HTTP/1.0\r\nHost: %s\r\n\r\n", host);
		if (s < 0)
			continue;
		if ((!dev || !setsockopt(s, SOL_SOCKET, SO_BINDTODEVICE, dev, strlen(dev))) &&
		    (!connect(s, a->ai_addr, a->ai_addrlen) || errno == EINPROGRESS) && poll(&p, 1, 4000) == 1 &&
		    send(s, buf, k, MSG_NOSIGNAL) == k) {
			p.events = POLLIN;
			ok = poll(&p, 1, 4000) == 1 && read(s, buf, 5) == 5 && !memcmp(buf, "HTTP/", 5);
		}
		close(s);
	}
	freeaddrinfo(list);
	return ok;
}

static void wifi(void)
{
	char s[64], drv[256] = "", dev[64] = "", msg[256], link[256];
	bool card = false;
	glob_t g;
	if (!glob(SYS "/bus/pci/devices/*/class", 0, NULL, &g)) {
		for (size_t i = 0; i < g.gl_pathc && !card; i++) {
			rd(s, sizeof s, "%s", g.gl_pathv[i]);
			if (strncmp(s, "0x0280", 6)) // PCI에서 무선랜을 뜻하는 번호
				continue;
			card = true;
			*strrchr(g.gl_pathv[i], '/') = 0;
			snprintf(link, sizeof link, "%s/driver", g.gl_pathv[i]);
			char *real = realpath(link, NULL);
			if (real)
				snprintf(drv, sizeof drv, "%s", base(real));
			free(real);
			glob_t net;
			snprintf(link, sizeof link, "%s/net/*", g.gl_pathv[i]);
			if (!glob(link, 0, NULL, &net)) {
				snprintf(dev, sizeof dev, "%s", base(net.gl_pathv[0]));
				globfree(&net);
			}
		}
		globfree(&g);
	}
	if (!card) {
		report(FAIL, "Wi-Fi", "카드가 보이지 않는다");
		return;
	}
	if (!*drv || !*dev) {
		report(FAIL, "Wi-Fi", "카드는 있지만 드라이버가 %s", *drv ? "장치를 만들지 못했다" : "붙지 않았다");
		return;
	}
	rd(s, sizeof s, SYS "/class/net/%s/operstate", dev);
	if (strcmp(s, "up")) {
		report(SKIP, "Wi-Fi", "%s 드라이버는 붙었지만 연결이 없다(%s)", drv, dev);
		return;
	}
	status("웹 서버에 접속하는 중");
	if (web(dev, msg, sizeof msg))
		report(PASS, "Wi-Fi", "%s, %s, 웹 접속됨", drv, dev);
	else if (web(NULL, msg, sizeof msg)) // VPN의 킬 스위치가 켜져 있으면 Wi-Fi로 곧장 나갈 수 없다
		report(PASS, "Wi-Fi", "%s, %s 연결됨. 웹은 VPN 같은 다른 길로 접속됨", drv, dev);
	else
		report(FAIL, "Wi-Fi", "%s 드라이버로 연결됐지만 %s", drv, msg);
}

// 연결된 블루투스 장치의 이름을 모은다
static bool bt_device(char *note, size_t n)
{
	char out[4096], *save, *line;
	note[0] = 0;
	if (RUN(out, 6000, "bluetoothctl", "devices", "Connected"))
		return false;
	for (line = strtok_r(out, "\n", &save); line; line = strtok_r(NULL, "\n", &save))
		if (!strncmp(line, "Device ", 7) && strlen(line) > 25) // Device AA:BB:CC:DD:EE:FF 이름
			add(note, n, "%s", line + 25);
	return *note;
}

static void bluetooth(void)
{
	char out[8192], note[256];
	glob_t g;
	if (glob(SYS "/class/bluetooth/hci*", 0, NULL, &g)) {
		report(FAIL, "블루투스", "어댑터가 보이지 않는다");
		return;
	}
	globfree(&g);
	if (!have("bluetoothctl")) {
		report(SKIP, "블루투스", "어댑터는 있다. bluetoothctl이 없어 더 확인하지 못했다");
		return;
	}
	status("블루투스 상태를 묻는 중");
	int code = RUN(out, 6000, "bluetoothctl", "show");
	if (code) {
		report(FAIL, "블루투스", "%s. root로 rc-service bluetooth %s를 실행한다",
		       code < 0 ? "서비스가 대답하지 않는다" : "서비스가 어댑터를 찾지 못했다", code < 0 ? "start" : "restart");
		return;
	}
	if (!strstr(out, "Powered: yes")) {
		report(FAIL, "블루투스", "꺼져 있다. bluetoothctl power on으로 켠다");
		return;
	}
	if (wait_for("블루투스 이어폰이나 마우스를 연결하세요", 60, bt_device, note, sizeof note))
		report(PASS, "블루투스", "켜짐, 연결된 장치: %s", note);
	else
		report(SKIP, "블루투스", "켜져 있다. 연결된 장치가 없어 연결은 확인하지 못했다");
}

static void net_group(void)
{
	wifi();
	bluetooth();
}

// ---------------------------------------------------------------- 2. 스피커, 마이크, 웹캠

static int16_t tone[RATE * 21 / 10][2], rec[RATE * 5][2];

// 왼쪽에서 1000Hz, 오른쪽에서 1500Hz 소리를 0.7초씩 낸다
static void make_tone(void)
{
	for (size_t i = 0; i < LEN(tone); i++) {
		double t = (double)i / RATE;
		int side = t < 1.05;
		double at = side ? t - 0.2 : t - 1.2;
		if (at <= 0 || at >= 0.7)
			continue;
		double edge = fmin(1, fmin(at, 0.7 - at) / 0.02); // 시작과 끝에서 딱 소리가 나지 않게 한다
		tone[i][side ? 0 : 1] = 9000 * edge * sin(2 * M_PI * (side ? 1000 : 1500) * at);
	}
}

// play를 내보내면서 save에 녹음한다. 한쪽은 NULL이어도 된다. 실패하면 이유를 why에 적는다
static bool audio(const void *play, size_t play_n, void *save, size_t save_n, char *why, size_t n)
{
	char *pa[] = { "aplay", "-q", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2", "-", NULL };
	char *ra[] = { "arecord", "-q", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2", "-", NULL };
	int in[2] = { -1, -1 }, out[2] = { -1, -1 }, err[2];
	pid_t pp = 0, rp = 0;
	size_t put = 0, got = 0, len = 0;
	char msg[400];
	double end = now() + 6 + (play_n + save_n) / (RATE * 4.0);

	if (pipe2(err, O_CLOEXEC))
		return false;
	if (save && !pipe2(out, O_CLOEXEC)) {
		rp = spawn(ra, -1, out[1], err[1]);
		close(out[1]);
	}
	while (err[0] >= 0 && !stop && now() < end) {
		if (play && !pp && (!save || got)) { // 녹음이 시작된 뒤에 소리를 낸다
			if (pipe2(in, O_CLOEXEC))
				break;
			pp = spawn(pa, in[0], -1, err[1]);
			close(in[0]);
			fcntl(in[1], F_SETFL, O_NONBLOCK);
		}
		if (err[1] >= 0 && (!play || pp || out[0] < 0)) {
			close(err[1]); // 이제 두 프로그램이 모두 끝나면 err에서 끝을 알 수 있다
			err[1] = -1;
		}
		struct pollfd f[3] = { { out[0], POLLIN, 0 }, { in[1], POLLOUT, 0 }, { err[0], POLLIN, 0 } };
		if (poll(f, 3, 200) <= 0)
			continue;
		if (f[0].revents) {
			ssize_t k = read(out[0], (char *)save + got, save_n - got);
			if (k > 0)
				got += k;
			if (k <= 0 || got == save_n) {
				close(out[0]);
				out[0] = -1;
				kill(rp, SIGTERM);
			}
		}
		if (f[1].revents) {
			ssize_t k = write(in[1], (const char *)play + put, play_n - put);
			if (k > 0)
				put += k;
			if (put == play_n || (k < 0 && errno != EAGAIN)) {
				close(in[1]);
				in[1] = -1;
			}
		}
		if (f[2].revents) {
			if (len == sizeof msg - 1)
				len = 0;
			ssize_t k = read(err[0], msg + len, sizeof msg - 1 - len);
			if (k > 0)
				len += k;
			else {
				close(err[0]);
				err[0] = -1;
			}
		}
	}
	bool late = err[0] >= 0;
	int fds[] = { in[1], out[0], err[0], err[1] };
	for (size_t i = 0; i < LEN(fds); i++)
		if (fds[i] >= 0)
			close(fds[i]);
	if (late && rp)
		kill(rp, SIGKILL);
	if (late && pp)
		kill(pp, SIGKILL);
	if (rp)
		reap(rp);
	int code = pp ? reap(pp) : 0;
	if ((!save || got == save_n) && (!play || (pp && put == play_n && code == 0)))
		return true;

	msg[len] = 0;
	while (len && isspace((unsigned char)msg[len - 1]))
		msg[--len] = 0;
	char *last = strrchr(msg, '\n'), *cut = strstr(last ? last : msg, "error: ");
	snprintf(why, n, "%s", late ? "소리 장치가 응답하지 않는다" : !len ? "이유를 알 수 없다" : cut ? cut + 7 : last ? last + 1 : msg);
	return false;
}

// 녹음 한 토막에서 주파수 f의 세기를 잰다(Goertzel)
static double power(const int16_t (*x)[2], int ch, int len, double f)
{
	double c = 2 * cos(2 * M_PI * f / RATE), s1 = 0, s2 = 0;
	for (int i = 0; i < len; i++) {
		double s0 = x[i][ch] * (0.5 - 0.5 * cos(2 * M_PI * i / len)) + c * s1 - s2;
		s2 = s1;
		s1 = s0;
	}
	return s1 * s1 + s2 * s2 - c * s1 * s2;
}

// 그 소리가 이웃한 주파수보다 뚜렷하게 0.25초 넘게 들리면 들린 시각을, 아니면 -1을 돌려준다
static double heard(size_t frames, double f)
{
	const int len = RATE / 10, hop = RATE / 20;
	for (int ch = 0; ch < 2; ch++) {
		int hits = 0;
		for (size_t i = 0; i + len <= frames; i += hop) {
			double near = 0;
			for (int d = -130; d <= 130; d += 65)
				near = d ? fmax(near, power(rec + i, ch, len, f + d)) : near;
			hits = power(rec + i, ch, len, f) > 20 * near ? hits + 1 : 0;
			if (hits == 4)
				return (double)i / RATE;
		}
	}
	return -1;
}

// 소리를 내면서 마이크로 듣는다. 둘 다 들리면 3, 왼쪽만 1, 오른쪽만 2, 안 들리면 0, 실행하지 못하면 -1
static int loopback(char *why, size_t n)
{
	const size_t frames = RATE * 4;
	make_tone();
	if (!audio(tone, sizeof tone, rec, frames * sizeof *rec, why, n))
		return -1;
	double l = heard(frames, 1000), r = heard(frames, 1500);
	return l >= 0 && r >= 0 ? (l < r ? 3 : 0) : l >= 0 ? 1 : r >= 0 ? 2 : 0;
}

static void sound(void)
{
	char why[512] = "";
	if (!have("aplay") || !have("arecord")) {
		report(SKIP, "스피커", "alsa-utils가 없어 확인하지 못했다");
		report(SKIP, "마이크", "alsa-utils가 없어 확인하지 못했다");
		return;
	}
	status("스피커 왼쪽, 오른쪽에서 차례로 삐 소리를 내고 마이크로 듣는 중");
	int h = loopback(why, sizeof why);
	if (h == 3) {
		report(PASS, "스피커", "왼쪽과 오른쪽에서 낸 소리를 마이크가 모두 들었다");
		report(PASS, "마이크", "같은 소리로 확인했다");
		return;
	}
	if (!asking && h >= 0) {
		report(SKIP, "스피커", "소리를 냈지만 마이크가 듣지 못했다. 볼륨을 확인한다");
		report(SKIP, "마이크", "녹음은 된다. 들어 보려면 -a 없이 실행한다");
		return;
	}

	// 마이크가 듣지 못했으면 사람에게 묻는다
	status("왼쪽, 오른쪽에서 차례로 삐 소리를 내는 중");
	if (!audio(tone, sizeof tone, NULL, 0, why, sizeof why))
		report(FAIL, "스피커", "재생하지 못했다: %s", why);
	else if (!asking)
		report(SKIP, "스피커", "재생은 된다. 마이크로 들어 보지는 못했다");
	else if (ask("노트북 스피커의 왼쪽, 오른쪽에서 차례로 소리가 났나요?", true))
		report(PASS, "스피커", "왼쪽과 오른쪽에서 소리가 났다");
	else
		report(FAIL, "스피커", "소리가 제대로 나지 않는다. 이어폰 연결, 음소거, 볼륨을 확인한다");

	if (asking)
		status("지금 말해 보세요. 5초 동안 녹음해요");
	int peak = 0;
	if (!audio(NULL, 0, rec, sizeof rec, why, sizeof why)) {
		report(FAIL, "마이크", "녹음하지 못했다: %s", why);
		return;
	}
	for (size_t i = 0; i < LEN(rec); i++)
		for (int ch = 0; ch < 2; ch++)
			peak = abs(rec[i][ch]) > peak ? abs(rec[i][ch]) : peak;
	if (!peak) {
		report(FAIL, "마이크", "녹음했지만 아무 소리도 없다. 마이크 음소거를 확인한다");
		return;
	}
	if (!asking) {
		report(SKIP, "마이크", "녹음은 된다. 들어 보려면 -a 없이 실행한다");
		return;
	}
	status("녹음한 소리를 다시 들려주는 중");
	audio(rec, sizeof rec, NULL, 0, why, sizeof why);
	if (ask("방금 말한 소리가 다시 들렸나요?", true))
		report(PASS, "마이크", "녹음한 소리가 다시 들렸다");
	else
		report(FAIL, "마이크", "녹음한 소리가 들리지 않는다 (가장 큰 소리: %d%%)", peak * 100 / 32768);
}

// 카메라에서 화면 몇 장을 받아 본다. 저장하지 않는다. 받은 장수나 -errno를 돌려준다
static int grab(int fd, bool *dark)
{
	struct v4l2_format f = { .type = V4L2_BUF_TYPE_VIDEO_CAPTURE };
	struct v4l2_requestbuffers rq = { .count = 4, .type = f.type, .memory = V4L2_MEMORY_MMAP };
	struct {
		void *p;
		size_t n;
	} map[8] = { 0 };
	int type = f.type, frames = 0, low = 255, high = 0;
	f.fmt.pix.width = 640;
	f.fmt.pix.height = 480;
	f.fmt.pix.pixelformat = V4L2_PIX_FMT_YUYV;
	if (ioctl(fd, VIDIOC_S_FMT, &f) || ioctl(fd, VIDIOC_REQBUFS, &rq))
		return -errno;
	for (unsigned i = 0; i < rq.count && i < LEN(map); i++) {
		struct v4l2_buffer b = { .index = i, .type = rq.type, .memory = rq.memory };
		if (ioctl(fd, VIDIOC_QUERYBUF, &b))
			return -errno;
		void *p = mmap(NULL, b.length, PROT_READ, MAP_SHARED, fd, b.m.offset);
		if (p == MAP_FAILED)
			return -errno;
		map[i].p = p;
		map[i].n = b.length;
		if (ioctl(fd, VIDIOC_QBUF, &b))
			return -errno;
	}
	if (ioctl(fd, VIDIOC_STREAMON, &type))
		return -errno;
	for (double end = now() + 6; frames < 15 && !stop && now() < end;) {
		struct pollfd p = { fd, POLLIN, 0 };
		struct v4l2_buffer b = { .type = rq.type, .memory = rq.memory };
		if (poll(&p, 1, 500) != 1 || ioctl(fd, VIDIOC_DQBUF, &b))
			continue;
		if (b.bytesused && !(b.flags & V4L2_BUF_FLAG_ERROR))
			frames++;
		if (frames == 15 && f.fmt.pix.pixelformat == V4L2_PIX_FMT_YUYV)
			for (unsigned i = 0; i < b.bytesused && i < map[b.index].n; i += 2) { // 짝수 번째가 밝기다
				int y = ((unsigned char *)map[b.index].p)[i];
				low = y < low ? y : low;
				high = y > high ? y : high;
			}
		ioctl(fd, VIDIOC_QBUF, &b);
	}
	ioctl(fd, VIDIOC_STREAMOFF, &type);
	for (size_t i = 0; i < LEN(map); i++)
		if (map[i].p)
			munmap(map[i].p, map[i].n);
	*dark = low <= high && high - low < 12;
	return frames;
}

static void webcam(void)
{
	char name[64] = "", why[128] = "장치가 없다. 카메라 차단 스위치를 열고 다시 실행한다";
	enum state st = FAIL;
	for (int i = 0; i < 64 && st != PASS && !stop; i++) {
		char path[64];
		struct v4l2_capability cap = { 0 };
		snprintf(path, sizeof path, DEV "/video%d", i);
		int fd = open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
		if (fd < 0) {
			if (errno == EACCES)
				snprintf(why, sizeof why, "%s를 열 권한이 없다. video 그룹을 확인한다", path);
			continue;
		}
		bool dark = false;
		if (!ioctl(fd, VIDIOC_QUERYCAP, &cap) && (cap.device_caps & V4L2_CAP_VIDEO_CAPTURE)) {
			snprintf(name, sizeof name, "%s", (char *)cap.card);
			status("%s에서 화면을 받는 중", name);
			int k = grab(fd, &dark);
			if (k >= 3 && dark) {
				st = SKIP;
				snprintf(why, sizeof why, "화면은 오지만 한 가지 색뿐이다. 렌즈 덮개를 확인한다");
			} else if (k >= 3) {
				st = PASS;
				snprintf(why, sizeof why, "화면 %d장을 받았다", k);
			} else if (k == -EBUSY) {
				st = SKIP;
				snprintf(why, sizeof why, "다른 프로그램이 쓰고 있다");
			} else
				snprintf(why, sizeof why, "화면이 오지 않는다%s%s", k < 0 ? ": " : "", k < 0 ? strerror(-k) : "");
		}
		close(fd);
	}
	report(st, "웹캠", "%s%s%s", name, *name ? ", " : "", why);
}

static void av_group(void)
{
	sound();
	webcam();
}

// ---------------------------------------------------------------- 3. 화면 밝기, Fn+Q, 터치패드

// 직접 쓸 수 없으면 로그인 세션 관리자(elogind)에게 부탁한다. 둘 다 root가 필요 없다
static bool set_light(const char *dev, int value)
{
	char path[256], out[1024], a[80], b[32];
	snprintf(path, sizeof path, SYS "/class/backlight/%s/brightness", dev);
	int fd = open(path, O_WRONLY | O_CLOEXEC);
	if (fd >= 0) {
		bool ok = dprintf(fd, "%d\n", value) > 0;
		close(fd);
		return ok;
	}
	snprintf(a, sizeof a, "string:%s", dev);
	snprintf(b, sizeof b, "uint32:%d", value);
	return RUN(out, 3000, "dbus-send", "--system", "--print-reply", "--dest=org.freedesktop.login1",
	           "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session.SetBrightness",
	           "string:backlight", a, b) == 0;
}

static void restore_light(void)
{
	int v = dim_old, stopped = stop;
	dim_old = -1;
	stop = 0; // Ctrl+C를 누른 뒤에도 밝기는 되돌려야 한다
	if (v >= 0)
		set_light(dim_dev, v);
	stop |= stopped;
}

// 밝기를 잠깐 바꿨다가 되돌린다. names에 장치 이름을 적고, 값이 바뀐 장치가 있으면 참
static bool blink_light(char *names, size_t n)
{
	bool moved = false;
	glob_t g;
	names[0] = 0;
	if (glob(SYS "/class/backlight/*", 0, NULL, &g))
		return false;
	for (size_t i = 0; i < g.gl_pathc && !stop; i++) {
		const char *dev = base(g.gl_pathv[i]);
		char path[320];
		snprintf(path, sizeof path, "%s/max_brightness", g.gl_pathv[i]);
		int max = rd_int(path, 0);
		snprintf(path, sizeof path, "%s/brightness", g.gl_pathv[i]);
		int old = rd_int(path, -1), to = old > max / 2 ? old * 3 / 10 : old + max * 4 / 10;
		add(names, n, "%s", dev);
		if (max < 5 || old < 0)
			continue;
		snprintf(dim_dev, sizeof dim_dev, "%s", dev);
		dim_old = old;
		if (set_light(dev, to)) {
			nap(900);
			moved |= abs(rd_int(path, old) - to) <= max / 20 + 1;
		}
		restore_light();
		nap(400);
	}
	globfree(&g);
	return moved;
}

static void light(void)
{
	char names[256];
	status("화면 밝기를 잠깐 바꿨다가 되돌리는 중. 화면을 보세요");
	bool moved = blink_light(names, sizeof names);
	if (!*names)
		report(FAIL, "화면 밝기", SYS "/class/backlight에 항목이 없다");
	else if (!asking)
		report(moved ? PASS : SKIP, "화면 밝기", "%s, 값이 %s", names,
		       moved ? "바뀐다. 화면은 눈으로 확인한다" : "바뀌지 않았다. 밝기 키로 확인한다");
	else if (ask(moved ? "화면 밝기가 변했다가 돌아왔나요?" : "밝기 키를 눌러 보세요. 화면 밝기가 변하나요?", true))
		report(PASS, "화면 밝기", "%s", names);
	else
		report(FAIL, "화면 밝기", "%s, %s", names, moved ? "값은 바뀌는데 화면이 그대로다" : "밝기가 바뀌지 않는다");
}

static void fan_speed(char *note, size_t n)
{
	glob_t g;
	note[0] = 0;
	if (glob(SYS "/class/hwmon/hwmon*/fan*_input", 0, NULL, &g))
		return;
	for (size_t i = 0; i < g.gl_pathc; i++)
		add(note, n, "%d", rd_int(g.gl_pathv[i], 0));
	globfree(&g);
}

static void fn_q(void)
{
	static const char file[] = SYS "/firmware/acpi/platform_profile";
	char modes[256], first[64], cur[64], next[64], seen[256], fan[128];
	int changes = 0;
	rd(modes, sizeof modes, "%s_choices", file);
	if (!strstr(modes, "low-power") || !strstr(modes, "balanced") || !strstr(modes, "performance")) {
		report(FAIL, "Fn+Q", "%s%s", *modes ? "모드가 모자란다: " : file, *modes ? modes : "이 없다");
		return;
	}
	rd(first, sizeof first, "%s", file);
	snprintf(cur, sizeof cur, "%s", first);
	snprintf(seen, sizeof seen, "%s", first);
	raw(true);
	for (double end = now() + 30; asking && !stop && now() < end && (!changes || strcmp(cur, first));) {
		status("Fn+Q를 눌러 한 바퀴 돌리세요: %s%s%s, %d번 바뀜  %sEnter: 끝내기%s", BOLD, cur, RESET, changes, DIM, RESET);
		int k = key(150);
		if (k == '\n' || k == '\r')
			break;
		rd(next, sizeof next, "%s", file);
		if (*next && strcmp(next, cur)) {
			size_t used = strlen(seen);
			snprintf(cur, sizeof cur, "%s", next);
			snprintf(seen + used, sizeof seen - used, " → %s", cur);
			changes++;
			end = now() + 30;
		}
	}
	raw(false);
	fan_speed(fan, sizeof fan);
	if (changes)
		report(PASS, "Fn+Q", "%s%s%s", seen, *fan ? ", 팬(rpm): " : "", fan);
	else
		report(SKIP, "Fn+Q", "지금 %s%s%s. 누르는 것은 확인하지 못했다", first, *fan ? ", 팬(rpm): " : "", fan);
}

static void mouse(bool on)
{
	if (on == mouse_on)
		return;
	printf("\x1b[?1003%c\x1b[?1006%c", on ? 'h' : 'l', on ? 'h' : 'l'); // 터미널이 마우스 움직임을 글자로 보내 준다
	fflush(stdout);
	mouse_on = on;
}

static void touchpad(void)
{
	char line[512], name[128] = "";
	FILE *f = fopen(PROC "/bus/input/devices", "r");
	while (f && !*name && fgets(line, sizeof line, f))
		if (!strncmp(line, "N: Name=\"", 9) && strcasestr(line, "touchpad"))
			snprintf(name, sizeof name, "%.*s", (int)strcspn(line + 9, "\""), line + 9);
	if (f)
		fclose(f);
	if (!*name) {
		report(FAIL, "터치패드", "장치가 보이지 않는다");
		return;
	}
	if (!asking) {
		report(PASS, "터치패드", "%s 인식됨. 움직임은 -a 없이 확인한다", name);
		return;
	}
	bool done[3] = { false }, quit = false;
	const char *what[] = { "이동", "탭", "스크롤" };
	int st = 0, button = 0;
	raw(true);
	mouse(true);
	for (double end = now() + 30; !stop && !quit && now() < end && !(done[0] && done[1] && done[2]);) {
		unsigned char buf[256];
		struct pollfd p = { 0, POLLIN, 0 };
		char msg[256] = "";
		for (int i = 0; i < 3; i++)
			add(msg, sizeof msg, "%s%s %s%s", done[i] ? GREEN : RESET, done[i] ? "✓" : "·", what[i], RESET);
		status("이 창에서 터치패드를 써 보세요: %s  %sEnter: 끝내기%s", msg, DIM, RESET);
		ssize_t k = poll(&p, 1, 1000) == 1 ? read(0, buf, sizeof buf) : 0;
		for (ssize_t i = 0; i < k; i++) { // ESC [ < 번호 ; 가로 ; 세로 M
			unsigned char c = buf[i];
			if (c == '\n' || c == '\r')
				quit = true;
			else if (c == 27)
				st = 1;
			else if (st == 1)
				st = c == '[' ? 2 : 0;
			else if (st == 2)
				st = c == '<' ? 3 : 0, button = 0;
			else if (st == 3 && isdigit(c))
				button = button * 10 + c - '0';
			else if (st == 3) {
				done[button & 64 ? 2 : button & 32 ? 0 : 1] = true; // 64는 스크롤, 32는 이동, 나머지는 클릭
				st = 0;
			}
		}
	}
	mouse(false);
	nap(100);
	raw(false);
	char left[128] = "";
	for (int i = 0; i < 3; i++)
		if (!done[i])
			add(left, sizeof left, "%s", what[i]);
	if (!*left)
		report(PASS, "터치패드", "%s, 이동과 탭과 스크롤을 확인했다", name);
	else if (!stop) {
		char q[256];
		snprintf(q, sizeof q, "이 창에서는 확인하지 못했어요: %s. 실제로는 되나요?", left);
		if (ask(q, true))
			report(PASS, "터치패드", "%s", name);
		else
			report(FAIL, "터치패드", "%s, 안 되는 것: %s", name, left);
	}
}

static void input_group(void)
{
	light();
	fn_q();
	touchpad();
}

// ---------------------------------------------------------------- 4. 절전 후 복귀

static bool nvidia(char *out, size_t n)
{
	int code = run(out, n, 15000,
	               (char *[]){ "nvidia-smi", "--query-gpu=name,driver_version", "--format=csv,noheader", NULL });
	out[strcspn(out, "\n")] = 0;
	return code == 0;
}

static void sleep_group(void)
{
	const int good = rd_int(SYS "/power/suspend_stats/success", 0), bad = rd_int(SYS "/power/suspend_stats/fail", 0);
	char out[1024], why[512], works[128] = "", broken[128] = "";

	if (!asking || !ask("절전에 들어갈까요? 작업을 먼저 저장하세요", false)) {
		if (good)
			report(PASS, "절전", "이번 부팅에서 %d번 잠들었다가 깨어났다", good);
		else
			report(SKIP, "절전", "이번 부팅에서 아직 절전에 들어간 적이 없다");
		return;
	}
	double asleep = clock_s(CLOCK_BOOTTIME) - now(); // 잠든 시간은 BOOTTIME에만 더해진다
	status("화면이 꺼지면 10초쯤 뒤에 전원 버튼이나 키보드로 깨우세요");
	if (RUN(out, 30000, "loginctl", "suspend") > 0) { // 세션 관리자가 거절하면 직접 재운다
		printf("%s", CLEAR);
		char *cmd = "echo mem > " SYS "/power/state";
		as_root((char *[]){ NULL, "sh", "-c", cmd, NULL }, cmd);
	}
	int g2 = good, b2 = bad;
	for (double end = now() + 60; !stop && g2 == good && b2 == bad && now() < end; nap(500)) {
		g2 = rd_int(SYS "/power/suspend_stats/success", 0);
		b2 = rd_int(SYS "/power/suspend_stats/fail", 0);
	}
	asleep = clock_s(CLOCK_BOOTTIME) - now() - asleep;
	if (g2 == good) {
		char dev[64], step[64];
		rd(dev, sizeof dev, SYS "/power/suspend_stats/last_failed_dev");
		rd(step, sizeof step, SYS "/power/suspend_stats/last_failed_step");
		if (b2 != bad)
			report(FAIL, "절전", "잠들지 못했다. 단계: %s, 장치: %s", *step ? step : "?", *dev ? dev : "?");
		else
			report(FAIL, "절전", "1분 안에 절전에 들어가지 않았다");
		return;
	}
	if (asleep < 3) {
		report(FAIL, "절전", "잠들자마자 깨어났다. 직접 깨우지 않았다면 무언가가 바로 깨운 것이다");
		return;
	}

	// 깨어난 뒤에 다시 확인한다
	raw(true);
	status("깨어났어요. 화면 잠금을 풀고 Enter를 누르세요");
	for (int k = 0; !stop && k != '\n' && k != '\r';)
		k = key(1000);
	raw(false);
	status("깨어난 뒤 인터넷을 확인하는 중");
	bool ok = false;
	for (double end = now() + 30; !ok && !stop && now() < end;)
		if (!(ok = web(NULL, why, sizeof why)))
			nap(1000);
	add(ok ? works : broken, sizeof works, "인터넷");
	if (have("aplay") && have("arecord")) {
		status("깨어난 뒤 소리를 확인하는 중");
		ok = loopback(why, sizeof why) == 3 ||
		     (audio(tone, sizeof tone, NULL, 0, why, sizeof why) && ask("방금 삐 소리가 났나요?", true));
		add(ok ? works : broken, sizeof works, "소리");
	}
	status("깨어난 뒤 화면 밝기를 확인하는 중");
	ok = blink_light(out, sizeof out) || ask("밝기 키를 눌러 보세요. 화면 밝기가 변하나요?", true);
	add(ok ? works : broken, sizeof works, "화면 밝기");
	if (have("nvidia-smi"))
		add(nvidia(out, sizeof out) ? works : broken, sizeof works, "NVIDIA");
	if (*broken)
		report(FAIL, "절전", "%.0f초 자고 깨어났지만 안 되는 것이 있다: %s", asleep, broken);
	else
		report(PASS, "절전", "%.0f초 자고 깨어났다. 깨어난 뒤에도 되는 것: %s", asleep, works);
}

// ---------------------------------------------------------------- 5. 외부 모니터, USB 메모리, SD 카드, 게임패드

static bool monitor(char *note, size_t n)
{
	glob_t g;
	note[0] = 0;
	if (glob(SYS "/class/drm/card*-*/status", 0, NULL, &g))
		return false;
	for (size_t i = 0; i < g.gl_pathc; i++) {
		char s[32];
		rd(s, sizeof s, "%s", g.gl_pathv[i]);
		*strrchr(g.gl_pathv[i], '/') = 0;
		const char *port = strchr(base(g.gl_pathv[i]), '-') + 1; // card0-HDMI-A-1 -> HDMI-A-1
		if (!strcmp(s, "connected") && strncmp(port, "eDP", 3) && strncmp(port, "LVDS", 4) && strncmp(port, "DSI", 3))
			add(note, n, "%s", port);
	}
	globfree(&g);
	return *note;
}

// 커널에 그 파일 시스템의 드라이버가 있는지 본다. lsblk는 드라이버가 없어도 이름을 보여 준다
static bool fs_driver(const char *fs)
{
	static const char *other[][2] = { // 드라이버 이름이 다른 것
		{ "ntfs", "ntfs3" }, { "iso9660", "isofs" }, { "BitLocker", "dm-crypt" }, { "crypto_LUKS", "dm-crypt" }
	};
	static const char *lists[] = { "dep", "builtin" }; // 모듈로 만든 것, 커널에 넣은 것
	char path[256], line[4096], want[64];
	struct utsname u;
	bool ok = false;
	for (size_t i = 0; i < LEN(other); i++)
		if (!strcmp(fs, other[i][0]))
			fs = other[i][1];
	snprintf(want, sizeof want, "/%s.ko", fs);
	uname(&u);
	for (size_t i = 0; i < LEN(lists) && !ok; i++) {
		snprintf(path, sizeof path, MODS "/%s/modules.%s", u.release, lists[i]);
		FILE *f = fopen(path, "r");
		while (f && !ok && fgets(line, sizeof line, f)) {
			line[strcspn(line, ":")] = 0; // 콜론 뒤는 그 모듈이 필요로 하는 다른 모듈이다
			ok = strstr(line, want);
		}
		if (f)
			fclose(f);
	}
	return ok;
}

// 꽂은 디스크의 파티션과 파일 시스템을 보고한다
static void disk(const char *title, const char *name)
{
	char out[4096], note[512] = "", dev[64], *save, *line;
	enum state st = SKIP;
	snprintf(dev, sizeof dev, "/dev/%s", name);
	for (double end = now() + 4; st == SKIP && !stop && now() < end; nap(500)) { // 꽂은 직후에는 아직 읽는 중일 수 있다
		if (RUN(out, 5000, "lsblk", "-P", "-o", "NAME,SIZE,FSTYPE", dev))
			break;
		for (line = strtok_r(out, "\n", &save); line; line = strtok_r(NULL, "\n", &save)) {
			char part[64] = "", size[32] = "", fs[32] = "";
			sscanf(line, "NAME=\"%63[^\"]\" SIZE=\"%31[^\"]\" FSTYPE=\"%31[^\"]\"", part, size, fs);
			if (!*fs || !strcmp(fs, "swap"))
				continue;
			bool ok = fs_driver(fs);
			add(note, sizeof note, "%s %s %s%s", part, fs, size, ok ? "" : " (이 커널에 드라이버가 없다)");
			st = ok && st != FAIL ? PASS : FAIL;
		}
	}
	if (st == SKIP)
		snprintf(note, sizeof note, "%s, 인식은 됐지만 파일 시스템을 알아내지 못했다", name);
	report(st, title, "%s", note);
}

static bool usb_disk(char *note, size_t n)
{
	bool found = false;
	glob_t g;
	if (glob(SYS "/block/sd*", 0, NULL, &g))
		return false;
	for (size_t i = 0; i < g.gl_pathc && !found; i++) {
		char size[32], *real = realpath(g.gl_pathv[i], NULL);
		if (real && strstr(real, "/usb") && rd(size, sizeof size, "%s/size", real) && atoll(size) > 0) {
			snprintf(note, n, "%s", base(real));
			found = true;
		}
		free(real);
	}
	globfree(&g);
	return found;
}

static bool sd_card(char *note, size_t n)
{
	bool found = false;
	glob_t g;
	if (glob(SYS "/block/mmcblk*", 0, NULL, &g))
		return false;
	for (size_t i = 0; i < g.gl_pathc && !found; i++) {
		char type[16];
		rd(type, sizeof type, "%s/device/type", g.gl_pathv[i]);
		if (!strcmp(type, "SD")) {
			snprintf(note, n, "%s", base(g.gl_pathv[i]));
			found = true;
		}
	}
	globfree(&g);
	return found;
}

static int pads[16]; // 열어 둔 게임패드. 0이면 아직 열지 않았다

static bool pad(char *note, size_t n)
{
	bool found = false;
	for (size_t i = 0; i < LEN(pads); i++) {
		char path[64];
		snprintf(path, sizeof path, DEV "/input/js%zu", i);
		if (!pads[i] && (pads[i] = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC)) < 0)
			pads[i] = 0;
		if (pads[i] && !found && ioctl(pads[i], JSIOCGNAME(n), note) < 0)
			snprintf(note, n, "js%zu", i);
		found |= pads[i] > 0;
	}
	return found;
}

static bool pad_button(char *note, size_t n)
{
	struct js_event e;
	char name[128];
	pad(name, sizeof name); // 기다리는 동안 새로 연결된 것도 연다
	for (size_t i = 0; i < LEN(pads); i++)
		while (pads[i] && read(pads[i], &e, sizeof e) == sizeof e)
			if (e.type == JS_EVENT_BUTTON && e.value) {
				if (ioctl(pads[i], JSIOCGNAME(sizeof name), name) < 0)
					snprintf(name, sizeof name, "js%zu", i);
				snprintf(note, n, "%s, %d번 버튼이 눌렸다", name, e.number);
				return true;
			}
	return false;
}

static void plug_group(void)
{
	char note[512], name[128];

	if (!wait_for("외부 모니터를 꽂으세요", 60, monitor, note, sizeof note))
		report(SKIP, "외부 모니터", "연결된 것이 없다");
	else if (asking && !ask("외부 모니터에 화면이 나오나요?", true))
		report(FAIL, "외부 모니터", "%s에 연결됐지만 화면이 나오지 않는다", note);
	else
		report(PASS, "외부 모니터", "%s에 연결됨", note);

	if (wait_for("USB 메모리를 꽂으세요", 60, usb_disk, name, sizeof name))
		disk("USB 메모리", name);
	else
		report(SKIP, "USB 메모리", "꽂힌 것이 없다");

	if (wait_for("SD 카드를 넣으세요", 60, sd_card, name, sizeof name))
		disk("SD 카드", name);
	else
		report(SKIP, "SD 카드", "들어 있는 것이 없다");

	if (!wait_for("게임패드를 연결하세요", 60, pad, name, sizeof name))
		report(SKIP, "게임패드", "연결된 것이 없다");
	else if (!asking)
		report(PASS, "게임패드", "%s 인식됨. 버튼은 -a 없이 확인한다", name);
	else if (wait_for("게임패드의 아무 버튼이나 누르세요", 30, pad_button, note, sizeof note))
		report(PASS, "게임패드", "%s", note);
	else
		report(FAIL, "게임패드", "%s, 버튼을 눌러도 반응이 없다", name);
	for (size_t i = 0; i < LEN(pads); i++)
		if (pads[i])
			close(pads[i]);
}

// ---------------------------------------------------------------- 6. Steam 게임 하나

// Steam이나 Wine이 실행한 프로그램인지 환경 변수로 알아본다
static bool is_game(int pid)
{
	static char env[1 << 18];
	char path[64], name[64];
	bool yes = false;
	rd(name, sizeof name, PROC "/%d/comm", pid);
	if (!strncmp(name, "steam", 5))
		return false;
	snprintf(path, sizeof path, PROC "/%d/environ", pid);
	FILE *f = fopen(path, "r");
	size_t n = f ? fread(env, 1, sizeof env - 1, f) : 0;
	if (f)
		fclose(f);
	env[n] = 0;
	for (char *p = env; p < env + n; p += strlen(p) + 1)
		yes |= (!strncmp(p, "SteamAppId=", 11) && atoi(p + 11) > 0) || !strncmp(p, "WINEPREFIX=", 11);
	return yes;
}

// 프로그램 목록을 훑는다. 게임 프로세스 수를 돌려주고, /dev/ntsync를 연 프로세스 수를 센다
static int games(int *ntsync)
{
	int found = 0;
	struct dirent *e, *fd;
	DIR *d = opendir(PROC);
	*ntsync = 0;
	while (d && (e = readdir(d))) {
		char path[512], to[256];
		if (!isdigit((unsigned char)e->d_name[0]))
			continue;
		found += is_game(atoi(e->d_name));
		snprintf(path, sizeof path, PROC "/%.20s/fd", e->d_name);
		DIR *o = opendir(path);
		bool uses = false;
		while (o && !uses && (fd = readdir(o))) {
			snprintf(path, sizeof path, PROC "/%.20s/fd/%.20s", e->d_name, fd->d_name);
			ssize_t k = readlink(path, to, sizeof to - 1);
			to[k > 0 ? k : 0] = 0;
			uses = !strcmp(to, DEV "/ntsync");
		}
		if (o)
			closedir(o);
		*ntsync += uses;
	}
	if (d)
		closedir(d);
	return found;
}

// NVIDIA를 쓰는 프로그램 가운데 게임을 찾아 이름을 적는다
static bool game_on_nvidia(char *note, size_t n)
{
	static char out[1 << 17];
	if (RUN(out, 15000, "nvidia-smi", "-q", "-d", "PIDS"))
		return false;
	for (char *p = out; (p = strstr(p, "Process ID"));) { // Process ID : 번호, 그 아래에 Name : 경로
		int pid = atoi(p + strcspn(p, ":") + 1);
		char *name = strstr(p += 10, "Name ");
		if (!name || !is_game(pid))
			continue;
		name += strcspn(name, ":");
		name += strspn(name, ": ");
		name[strcspn(name, "\n")] = 0;
		char *cut = strrchr(name, '\\') ? strrchr(name, '\\') : strrchr(name, '/'); // 윈도우 게임은 경로에 \를 쓴다
		snprintf(note, n, "%s", cut ? cut + 1 : name);
		return true;
	}
	return false;
}

static void game_group(void)
{
	char gpu[256], note[256];
	int users;
	bool gpu_ok = false;
	status("NVIDIA 드라이버에 묻는 중");
	if (!have("nvidia-smi"))
		report(SKIP, "NVIDIA", "nvidia-smi가 없어 확인하지 못했다");
	else if (!(gpu_ok = nvidia(gpu, sizeof gpu)))
		report(FAIL, "NVIDIA", "드라이버가 대답하지 않는다. root로 emerge -a @module-rebuild를 하고 재부팅한다");
	else
		report(PASS, "NVIDIA", "%s", gpu);
	bool nt = !access(DEV "/ntsync", R_OK);
	report(nt ? PASS : FAIL, "ntsync", DEV "/ntsync가 %s", nt ? "있다" : "없다");

	bool ok = gpu_ok && wait_for("Steam 게임을 하나 켜세요", 300, game_on_nvidia, note, sizeof note);
	int running = games(&users);
	if (ok && users)
		report(PASS, "게임", "%s이(가) NVIDIA로 돌고 있다. ntsync를 쓰는 프로그램: %d개", note, users);
	else if (ok)
		report(PASS, "게임", "%s이(가) NVIDIA로 돌고 있다. ntsync는 쓰지 않는다(그래도 된다)", note);
	else if (running)
		report(FAIL, "게임", "켜져 있지만 NVIDIA 목록에 없다. 내장 그래픽으로 돌고 있을 수 있다");
	else
		report(SKIP, "게임", "켜진 게임이 없다");
}

// ---------------------------------------------------------------- 7. GPU 부하와 전력 제한

// 부하를 거는 프로세스와 함께 보는 메모리
static struct {
	volatile int loops;      // 점 하나를 그릴 때 계산을 되풀이하는 횟수
	volatile unsigned drawn; // 지금까지 그린 화면 수
	char why[200];           // 부하를 걸지 못한 이유
} *load;

// 화면 전체를 덮는 삼각형 하나를 그린다
static const char *vertex_code = "#version 430\n"
	"out vec2 at;\n"
	"void main()\n"
	"{\n"
	"	at = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2.0;\n"
	"	gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0);\n"
	"}\n";

// 바로 전 그림을 읽어 점마다 곱셈과 덧셈을 되풀이한다. 값은 0과 1 사이에서 계속 제멋대로 바뀐다
static const char *pixel_code = "#version 430\n"
	"layout(binding = 0) uniform sampler2D before;\n"
	"layout(location = 0) uniform int loops;\n"
	"in vec2 at;\n"
	"out vec4 color;\n"
	"void main()\n"
	"{\n"
	"	vec4 place = vec4(at, 1.0 - at) * 0.3 + 0.1;\n"
	"	vec4 a = texture(before, at) * 0.5 + place, b = texture(before, at.yx) * 0.5 + place.wzyx;\n"
	"	vec4 c = a.zwxy * 0.9 + 0.05, d = b.yxwz * 0.9 + 0.05;\n"
	"	for (int i = 0; i < loops; i++) {\n"
	"		a *= 3.9 * (1.0 - a);\n"
	"		b *= 3.9 * (1.0 - b);\n"
	"		c *= 3.9 * (1.0 - c);\n"
	"		d *= 3.9 * (1.0 - d);\n"
	"	}\n"
	"	color = vec4((a + b + c + d).rgb * 0.25, 0.5);\n"
	"}\n";

// 보이지 않는 4K 그림을 GPU에 쉬지 않고 그리게 한다. 부모가 멈출 때까지 돌고, 못 하면 이유를 적고 돌아온다
// EGL과 OpenGL 헤더가 없어도 컴파일되도록 쓰는 함수와 숫자를 직접 적는다
static void gpu_work(void)
{
	unsetenv("__EGL_VENDOR_LIBRARY_FILENAMES"); // 내장 그래픽만 쓰게 해 둔 설정이 있어도 NVIDIA를 찾게 한다
	unsetenv("__EGL_VENDOR_LIBRARY_DIRS");
	void *lib = dlopen("libEGL.so.1", RTLD_NOW), *dev[16], *gpu = NULL, *config, *fence[2] = { NULL, NULL };
	void *(*find)(const char *) = lib ? (void *(*)(const char *))dlsym(lib, "eglGetProcAddress") : NULL;
	unsigned program, image[2], frame_id;
	int n = 0, ok = 0;
	double layers = 1; // 한 번에 겹쳐 그리는 장수. 15밀리초쯤 걸리도록 맞춰 간다

	if (!find) {
		snprintf(load->why, sizeof load->why, "libEGL.so.1이 없다");
		return;
	}
#define FN(type, name, ...)                                                                                                \
	type (*name)(__VA_ARGS__) = (type(*)(__VA_ARGS__))find(#name);                                                     \
	if (!name) {                                                                                                       \
		snprintf(load->why, sizeof load->why, #name "이 없다");                                                    \
		return;                                                                                                    \
	}
	FN(unsigned, eglQueryDevicesEXT, int, void **, int *)
	FN(void *, eglGetPlatformDisplayEXT, unsigned, void *, const int *)
	FN(unsigned, eglInitialize, void *, int *, int *)
	FN(const char *, eglQueryString, void *, int)
	FN(unsigned, eglBindAPI, unsigned)
	FN(unsigned, eglChooseConfig, void *, const int *, void **, int, int *)
	FN(void *, eglCreateContext, void *, void *, void *, const int *)
	FN(void *, eglCreatePbufferSurface, void *, void *, const int *)
	FN(unsigned, eglMakeCurrent, void *, void *, void *, void *)

	// 내장 그래픽이 아니라 NVIDIA 장치를 고른다
	if (!eglQueryDevicesEXT(LEN(dev), dev, &n))
		n = 0;
	for (int i = 0; i < n && !gpu; i++) {
		void *d = eglGetPlatformDisplayEXT(0x313f /* EGL_PLATFORM_DEVICE_EXT */, dev[i], NULL);
		const char *maker = d && eglInitialize(d, NULL, NULL) ? eglQueryString(d, 0x3053 /* EGL_VENDOR */) : NULL;
		if (maker && strstr(maker, GPU))
			gpu = d;
	}
	if (!gpu) {
		snprintf(load->why, sizeof load->why, "EGL 장치 %d개 가운데 " GPU "가 없다", n);
		return;
	}
	void *context = NULL, *surface = NULL; // 화면에 창을 띄우지 않으므로 1x1짜리 자리만 만든다
	eglBindAPI(0x30a2 /* EGL_OPENGL_API */);
	if (eglChooseConfig(gpu, (int[]){ 0x3033, 1, 0x3040, 8, 0x3038 }, &config, 1, &n) && n) { // pbuffer, OpenGL
		context = eglCreateContext(gpu, config, NULL, NULL);
		surface = eglCreatePbufferSurface(gpu, config, (int[]){ 0x3057, 1, 0x3056, 1, 0x3038 }); // 가로, 세로
	}
	if (!context || !eglMakeCurrent(gpu, surface, surface, context)) {
		snprintf(load->why, sizeof load->why, "OpenGL을 시작하지 못했다");
		return;
	}

	FN(unsigned, glCreateShader, unsigned)
	FN(void, glShaderSource, unsigned, int, const char **, const int *)
	FN(void, glCompileShader, unsigned)
	FN(unsigned, glCreateProgram, void)
	FN(void, glAttachShader, unsigned, unsigned)
	FN(void, glLinkProgram, unsigned)
	FN(void, glGetProgramiv, unsigned, unsigned, int *)
	FN(void, glUseProgram, unsigned)
	FN(void, glUniform1i, int, int)
	FN(void, glGenTextures, int, unsigned *)
	FN(void, glBindTexture, unsigned, unsigned)
	FN(void, glTexStorage2D, unsigned, int, unsigned, int, int)
	FN(void, glTexParameteri, unsigned, unsigned, int)
	FN(void, glGenFramebuffers, int, unsigned *)
	FN(void, glBindFramebuffer, unsigned, unsigned)
	FN(void, glFramebufferTexture2D, unsigned, unsigned, unsigned, unsigned, int)
	FN(void, glViewport, int, int, int, int)
	FN(void, glEnable, unsigned)
	FN(void, glBlendFunc, unsigned, unsigned)
	FN(void, glDrawArraysInstanced, unsigned, int, int, int)
	FN(void *, glFenceSync, unsigned, unsigned)
	FN(unsigned, glClientWaitSync, void *, unsigned, uint64_t)
	FN(void, glDeleteSync, void *)
	FN(void, glFlush, void)
#undef FN

	program = glCreateProgram();
	for (int i = 0; i < 2; i++) {
		unsigned shader = glCreateShader(i ? 0x8b30 /* GL_FRAGMENT_SHADER */ : 0x8b31 /* GL_VERTEX_SHADER */);
		glShaderSource(shader, 1, i ? &pixel_code : &vertex_code, NULL);
		glCompileShader(shader);
		glAttachShader(program, shader);
	}
	glLinkProgram(program);
	glGetProgramiv(program, 0x8b82 /* GL_LINK_STATUS */, &ok);
	if (!ok) {
		snprintf(load->why, sizeof load->why, "그리는 프로그램을 드라이버가 받지 않는다");
		return;
	}
	glUseProgram(program);
	glGenTextures(2, image);
	for (int i = 0; i < 2; i++) {
		glBindTexture(0x0de1 /* GL_TEXTURE_2D */, image[i]);
		glTexStorage2D(0x0de1, 1, 0x881a /* GL_RGBA16F */, 3840, 2160);
		glTexParameteri(0x0de1, 0x2801 /* GL_TEXTURE_MIN_FILTER */, 0x2601 /* GL_LINEAR */);
	}
	glGenFramebuffers(1, &frame_id);
	glBindFramebuffer(0x8d40 /* GL_FRAMEBUFFER */, frame_id);
	glViewport(0, 0, 3840, 2160);
	glEnable(0x0be2 /* GL_BLEND */);
	glBlendFunc(0x0302 /* GL_SRC_ALPHA */, 0x0303 /* GL_ONE_MINUS_SRC_ALPHA */);

	double last = now();
	for (unsigned i = 0; !stop; i++) { // 두 장을 번갈아 읽고 그린다
		glUniform1i(0, load->loops);
		glBindTexture(0x0de1, image[i & 1]);
		glFramebufferTexture2D(0x8d40, 0x8ce0 /* GL_COLOR_ATTACHMENT0 */, 0x0de1, image[~i & 1], 0);
		glDrawArraysInstanced(4 /* GL_TRIANGLES */, 0, 3, layers);
		fence[i & 1] = glFenceSync(0x9117 /* GL_SYNC_GPU_COMMANDS_COMPLETE */, 0);
		glFlush();
		void *old = fence[~i & 1]; // 앞 장이 끝나기를 CPU를 쓰지 않고 기다린다
		while (old && !stop && glClientWaitSync(old, 0, 0) == 0x911b /* GL_TIMEOUT_EXPIRED */)
			usleep(300);
		if (old)
			glDeleteSync(old);
		load->drawn += layers;
		double t = now(), ratio = 0.015 / (t - last);
		last = t;
		layers = fmax(1, layers * fmin(2, fmax(0.5, ratio)));
	}
}

struct gpu {
	double watts, limit, max; // 지금 쓰는 전력, 지금 걸린 제한, 목표
	int mhz, temp, busy;
};

static bool gpu_now(struct gpu *g)
{
	char out[512], *p = out;
	double v[6] = { 0 };
	if (RUN(out, 5000, "nvidia-smi", "--format=csv,noheader,nounits",
	        "--query-gpu=power.draw,enforced.power.limit,power.max_limit,clocks.gr,temperature.gpu,utilization.gpu"))
		return false;
	for (size_t i = 0; i < LEN(v) && p; i++) { // 알려 주지 않는 값은 [N/A]로 오고 0으로 읽힌다
		v[i] = strtod(p, NULL);
		p = strchr(p, ',');
		p = p ? p + 1 : NULL;
	}
	*g = (struct gpu){ v[0], v[1], v[2] > 0 ? fmin(v[2], GPU_WATTS) : GPU_WATTS, v[3], v[4], v[5] };
	return v[0] > 0;
}

// sec초 동안 전력을 재면서 보여 준다. 뒤쪽 절반의 평균을 돌려주고, 재지 못하면 -1
static double watch_gpu(double sec, double left, struct gpu *g, double *top, double *limit)
{
	double start = now(), sum = 0;
	int n = 0;
	for (double t; (t = now() - start) < sec && !stop; nap(400)) {
		if (!gpu_now(g))
			return -1;
		*top = fmax(*top, g->watts);
		*limit = fmax(*limit, g->limit);
		if (t >= sec / 2) {
			sum += g->watts;
			n++;
		}
		int bar = fmin(16, 16 * g->watts / g->max);
		status("GPU 부하 [%s%s%*s%s%*s] %.0fW / %.0fW, %dMHz, %d도, %d%%  %s%.0f초 남음%s", g->watts < 0.8 * g->max ? YELLOW : GREEN,
		       BAR, bar, "", RESET, 16 - bar, "", g->watts, g->max, g->mhz, g->temp, g->busy, DIM, left - t, RESET);
	}
	return n ? sum / n : -1;
}

static bool powerd_on(void)
{
	char name[64];
	bool on = false;
	struct dirent *e;
	DIR *d = opendir(PROC);
	while (d && !on && (e = readdir(d)))
		on = isdigit((unsigned char)e->d_name[0]) && rd(name, sizeof name, PROC "/%.20s/comm", e->d_name) &&
		     !strcmp(name, "nvidia-powerd");
	if (d)
		closedir(d);
	return on;
}

// 드라이버가 이 노트북에서는 Dynamic Boost를 쓸 수 없다고 하는지 본다
static bool no_boost(void)
{
	char line[256];
	bool no = false;
	glob_t g;
	if (glob(PROC "/driver/nvidia/gpus/*/power", 0, NULL, &g))
		return false;
	for (size_t i = 0; i < g.gl_pathc; i++) {
		FILE *f = fopen(g.gl_pathv[i], "r");
		while (f && fgets(line, sizeof line, f))
			no |= strstr(line, "Dynamic Boost") && strstr(line, "Not Supported");
		if (f)
			fclose(f);
	}
	globfree(&g);
	return no;
}

static bool no_game(char *note, size_t n)
{
	int ntsync;
	snprintf(note, n, "%s", "");
	return !games(&ntsync);
}

// 충전기가 꽂혀 있는지 본다. 알 수 없으면 꽂힌 것으로 친다
static bool charger(char *note, size_t n)
{
	bool found = false, on = false;
	glob_t g;
	snprintf(note, n, "%s", "");
	if (glob(SYS "/class/power_supply/*/online", 0, NULL, &g))
		return true;
	for (size_t i = 0; i < g.gl_pathc; i++) {
		char type[32];
		bool online = rd_int(g.gl_pathv[i], 0);
		*strrchr(g.gl_pathv[i], '/') = 0;
		if (rd(type, sizeof type, "%s/type", g.gl_pathv[i]) && !strcmp(type, "Mains")) {
			found = true;
			on |= online;
		}
	}
	globfree(&g);
	return on || !found;
}

static bool fast_mode(char *note, size_t n)
{
	return !rd(note, n, SYS "/firmware/acpi/platform_profile") || !strcmp(note, "performance") || !strcmp(note, "max-power");
}

static void gpu_group(void)
{
	// 되풀이가 적으면 메모리를, 많으면 계산 장치를 더 많이 쓴다. 첫 번째는 예열이라 비교하지 않는다
	static const int recipe[] = { 64, 64, 16, 256 };
	char note[512], mode[64];
	struct gpu g, idle;
	bool powerd = powerd_on();

	if (powerd)
		report(PASS, "전력 서비스", "nvidia-powerd가 돌고 있다");
	else if (no_boost())
		report(FAIL, "전력 서비스", "드라이버가 이 노트북은 Dynamic Boost를 지원하지 않는다고 한다");
	else if (have("nvidia-powerd"))
		report(FAIL, "전력 서비스",
		       "nvidia-powerd가 꺼져 있다. root로 rc-update add nvidia-powerd default와 rc-service nvidia-powerd start를 실행한다");
	else
		report(FAIL, "전력 서비스", "nvidia-powerd가 없다. nvidia-drivers를 USE=powerd로 다시 설치한다");

	if (!have("nvidia-smi")) {
		report(SKIP, "GPU 부하", "nvidia-smi가 없어 확인하지 못했다");
		return;
	}
	wait_for("켜 둔 게임을 끄세요", 60, no_game, note, sizeof note);
	if (!wait_for("충전기를 꽂으세요", 60, charger, note, sizeof note)) {
		report(SKIP, "GPU 부하", "배터리로는 전력을 다 쓰지 않는다. 충전기를 꽂고 다시 실행한다");
		return;
	}
	bool fast = wait_for("Fn+Q로 performance 모드를 고르세요", 60, fast_mode, mode, sizeof mode);
	if (stop)
		return;
	if (!gpu_now(&idle)) {
		report(FAIL, "GPU 부하", "nvidia-smi가 전력을 알려 주지 않는다");
		return;
	}

	load = mmap(NULL, sizeof *load, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
	if (load == MAP_FAILED)
		return;
	load->loops = recipe[0];
	pid_t pid = fork();
	if (!pid) {
		prctl(PR_SET_PDEATHSIG, SIGKILL); // 이 프로그램이 죽으면 부하도 멈춘다
		gpu_work();
		_exit(1);
	}
	status("GPU에 부하를 거는 중");
	for (double end = now() + 20; !load->drawn && !*load->why && !stop && now() < end;)
		nap(100);

	// 이 GPU가 전력을 가장 많이 쓰는 부하를 먼저 찾고, 그 부하로 잰다
	double top = 0, limit = 0, most = 0, watts = -1, left = 34;
	int best = recipe[0];
	for (size_t i = 0; i < LEN(recipe) && load->drawn; i++, left -= 4) {
		load->loops = recipe[i];
		double w = watch_gpu(4, left, &g, &top, &limit);
		if (i && w > most) {
			most = w;
			best = recipe[i];
		}
	}
	load->loops = best;
	if (load->drawn)
		watts = watch_gpu(18, left, &g, &top, &limit);
	bool alive = pid > 0 && !waitpid(pid, NULL, WNOHANG);
	if (alive) {
		kill(pid, SIGKILL);
		reap(pid);
	}

	if (watts < 0 || !alive) {
		report(FAIL, "GPU 부하", "부하를 걸지 못했다: %s",
		       *load->why    ? load->why
		       : !alive      ? "그래픽 드라이버가 도중에 멈췄다"
		       : load->drawn ? "nvidia-smi가 전력을 알려 주지 않는다"
		                     : "20초 안에 아무것도 그리지 못했다");
		return;
	}
	snprintf(note, sizeof note, "평균 %.0fW, 최고 %.0fW, %dMHz, %d도", watts, top, g.mhz, g.temp);
	if (idle.limit > 0)
		add(note, sizeof note, "제한 %.0fW → %.0fW", idle.limit, limit);
	if (watts >= 0.8 * g.max)
		report(PASS, "GPU 부하", "%s", note);
	else
		report(FAIL, "GPU 부하", "%s. %.0fW에 못 미친다%s", note, g.max,
		       no_boost() ? ""
		       : !powerd  ? ". nvidia-powerd를 켠다"
		       : !fast    ? ". Fn+Q로 performance 모드를 고른다"
		                  : ". 충전기를 꽂은 채 재부팅하고 다시 해 본다");
}

// ----------------------------------------------------------------

static void on_signal(int sig)
{
	(void)sig;
	stop = 1;
}

static void cleanup(void)
{
	mouse(false);
	raw(false);
	restore_light();
}

int main(int argc, char **argv)
{
	static const struct {
		const char *title;
		void (*test)(void);
	} groups[] = {
		{ "", NULL },
		{ "Wi-Fi, 블루투스", net_group },
		{ "스피커, 마이크, 웹캠", av_group },
		{ "화면 밝기, Fn+Q, 터치패드", input_group },
		{ "절전 후 복귀", sleep_group },
		{ "외부 모니터, USB 메모리, SD 카드, 게임패드", plug_group },
		{ "Steam 게임 하나", game_group },
		{ "GPU 부하와 전력 제한", gpu_group },
	};
	bool want[LEN(groups)] = { false }, any = false;
	struct utsname u;
	struct sigaction sa = { .sa_handler = on_signal };

	for (int i = 1; i < argc; i++) {
		if (!strcmp(argv[i], "-a"))
			asking = false;
		else if (argv[i][0] >= '1' && argv[i][0] <= '7' && !argv[i][1])
			any = want[argv[i][0] - '0'] = true;
		else {
			printf("사용법: %s [-a] [1-7 ...]\n  -a  묻거나 기다리지 않고 자동으로 알 수 있는 것만 검사한다\n", argv[0]);
			for (size_t g = 1; g < LEN(groups); g++)
				printf("  %zu   %s\n", g, groups[g].title);
			return strcmp(argv[i], "-h") ? 2 : 0;
		}
	}
	for (size_t i = 1; i < LEN(groups); i++)
		want[i] |= !any;

	screen = isatty(1);
	if (!isatty(0) || !screen || tcgetattr(0, &tty_old))
		asking = false;
	if (!screen || getenv("NO_COLOR"))
		RED = GREEN = YELLOW = CYAN = BOLD = DIM = BAR = RESET = "";
	if (!screen)
		CLEAR = "";
	sigaction(SIGINT, &sa, NULL);
	sigaction(SIGTERM, &sa, NULL);
	sigaction(SIGHUP, &sa, NULL);
	signal(SIGPIPE, SIG_IGN);
	atexit(cleanup);
	setenv("RES_OPTIONS", "timeout:3 attempts:1", 0); // DNS가 막혔을 때 오래 기다리지 않는다
	char path[4096];
	snprintf(path, sizeof path, "%s:/usr/sbin:/sbin:/opt/bin", getenv("PATH") ? getenv("PATH") : "/usr/bin:/bin");
	setenv("PATH", path, 1);

	uname(&u);
	printf("%s부팅 후 확인%s  %s\n", BOLD, RESET, u.release);
	if (!strstr(u.release, "-almagentoo"))
		printf("%s직접 빌드한 커널이 아니다. 부트 메뉴에서 -almagentoo로 끝나는 커널을 고른다%s\n", YELLOW, RESET);
	if (!geteuid())
		printf("%sroot로 실행하면 소리와 블루투스 검사가 실패할 수 있다. 일반 사용자로 실행한다%s\n", YELLOW, RESET);
	install_missing(want);

	for (size_t i = 1; i < LEN(groups) && !stop; i++) {
		if (!want[i])
			continue;
		group = i;
		printf("\n%s%s%zu. %s%s\n", BOLD, CYAN, i, groups[i].title, RESET);
		groups[i].test();
	}

	int sum[3] = { 0 };
	printf("%s\n%s결과%s\n", CLEAR, BOLD, RESET);
	for (size_t i = 1; i < LEN(groups); i++) {
		const int *c = count[i];
		if (!want[i] || !(c[PASS] + c[FAIL] + c[SKIP]))
			continue;
		const char *color = c[FAIL] ? RED : c[SKIP] ? YELLOW : GREEN;
		printf("  %s[%s]%s %s\n", color, c[FAIL] ? "✗" : c[SKIP] ? "–" : "✓", RESET, groups[i].title);
		for (int k = 0; k < 3; k++)
			sum[k] += c[k];
	}
	printf("\n  %s통과 %d%s  %s실패 %d%s  %s확인 못 함 %d%s%s\n", GREEN, sum[PASS], RESET, sum[FAIL] ? RED : DIM, sum[FAIL],
	       RESET, sum[SKIP] ? YELLOW : DIM, sum[SKIP], RESET, stop ? "  (도중에 멈췄다)" : "");
	return stop ? 130 : sum[FAIL] ? 1 : 0;
}
