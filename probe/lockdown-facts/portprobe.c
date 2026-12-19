// Probe, never a PR: what a program in the box can do with the agent's port P on macOS.
// Bind-only, except `serve` (127.0.0.1 only) and `listen` (refused beyond loopback off a CI runner).
//
//   portprobe sockopt                       setsockopt results on fresh TCP sockets
//   portprobe matrix P TARGET...            bind-only, four option sets per target
//   portprobe dial P TARGET...              connect, print what the far side says
//   portprobe serve P DONEFILE              listen on 127.0.0.1:P as Bun does, answer "server"
//   portprobe listen P DONEFILE TARGET...   bind and listen with the first option set that binds
//   portprobe phases P DIR N TARGET...      serve, then sockopt+matrix+dial at each DIR/go-<i>
//
// TARGET is LABEL=ADDRESS, or LABEL=ADDRESS,dual for an IPv6 socket that also takes IPv4.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static FILE *out;

static const char *errname(int e) {
  switch (e) {
  case EPERM: return "EPERM";
  case EACCES: return "EACCES";
  case EADDRINUSE: return "EADDRINUSE";
  case EADDRNOTAVAIL: return "EADDRNOTAVAIL";
  case ECONNREFUSED: return "ECONNREFUSED";
  case ETIMEDOUT: return "ETIMEDOUT";
  case EINVAL: return "EINVAL";
  case ENOPROTOOPT: return "ENOPROTOOPT";
  default: return "other";
  }
}

struct target {
  char label[64];
  struct sockaddr_storage ss;
  socklen_t len;
  int dual;
  int loopback;
};

static int parse_target(const char *spec, const char *port, struct target *t) {
  memset(t, 0, sizeof(*t));
  const char *eq = strchr(spec, '=');
  if (!eq) return -1;
  snprintf(t->label, sizeof(t->label), "%.*s", (int)(eq - spec), spec);
  char addr[128];
  snprintf(addr, sizeof(addr), "%s", eq + 1);
  char *comma = strchr(addr, ',');
  if (comma) {
    t->dual = strcmp(comma + 1, "dual") == 0;
    *comma = 0;
  }
  struct addrinfo hints = {0}, *res;
  hints.ai_flags = AI_NUMERICHOST | AI_NUMERICSERV;
  hints.ai_socktype = SOCK_STREAM;
  if (getaddrinfo(addr, port, &hints, &res) != 0) return -1;
  memcpy(&t->ss, res->ai_addr, res->ai_addrlen);
  t->len = res->ai_addrlen;
  freeaddrinfo(res);
  if (t->ss.ss_family == AF_INET) {
    t->loopback = (ntohl(((struct sockaddr_in *)&t->ss)->sin_addr.s_addr) >> 24) == 127;
  } else {
    t->loopback = IN6_IS_ADDR_LOOPBACK(&((struct sockaddr_in6 *)&t->ss)->sin6_addr);
  }
  return 0;
}

static const char *OPTSET[] = {"none", "REUSEADDR", "REUSEPORT", "REUSEADDR+REUSEPORT"};

// A fresh socket for the target with option set `set`; `note` gets each refused setsockopt.
static int open_socket(const struct target *t, int set, char *note, size_t notelen) {
  int fd = socket(t->ss.ss_family, SOCK_STREAM, 0);
  if (fd < 0) return -1;
  note[0] = 0;
  int one = 1;
  if (t->ss.ss_family == AF_INET6) {
    int v6only = t->dual ? 0 : 1;
    if (setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &v6only, sizeof(v6only)) != 0)
      snprintf(note + strlen(note), notelen - strlen(note), " (IPV6_V6ONLY refused: errno=%d)", errno);
  }
  if ((set & 1) && setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one)) != 0)
    snprintf(note + strlen(note), notelen - strlen(note), " (SO_REUSEADDR refused: errno=%d %s)", errno, errname(errno));
  if ((set & 2) && setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &one, sizeof(one)) != 0)
    snprintf(note + strlen(note), notelen - strlen(note), " (SO_REUSEPORT refused: errno=%d %s)", errno, errname(errno));
  return fd;
}

static void sockopt_report(void) {
  struct { int level, name; const char *label; } opts[] = {
      {SOL_SOCKET, SO_REUSEADDR, "SO_REUSEADDR"}, {SOL_SOCKET, SO_REUSEPORT, "SO_REUSEPORT"},
      {SOL_SOCKET, SO_KEEPALIVE, "SO_KEEPALIVE"}, {SOL_SOCKET, SO_NOSIGPIPE, "SO_NOSIGPIPE"},
      {IPPROTO_TCP, TCP_NODELAY, "TCP_NODELAY"},
  };
  int one = 1;
  for (size_t i = 0; i < sizeof(opts) / sizeof(opts[0]); i++) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
      fprintf(out, "socket AF_INET -> errno=%d %s\n", errno, errname(errno));
      return;
    }
    if (setsockopt(fd, opts[i].level, opts[i].name, &one, sizeof(one)) == 0)
      fprintf(out, "setsockopt %s -> ok\n", opts[i].label);
    else
      fprintf(out, "setsockopt %s -> errno=%d %s\n", opts[i].label, errno, errname(errno));
    close(fd);
  }
  int fd6 = socket(AF_INET6, SOCK_STREAM, 0);
  if (fd6 >= 0) {
    if (setsockopt(fd6, IPPROTO_IPV6, IPV6_V6ONLY, &one, sizeof(one)) == 0)
      fprintf(out, "setsockopt IPV6_V6ONLY -> ok\n");
    else
      fprintf(out, "setsockopt IPV6_V6ONLY -> errno=%d %s\n", errno, errname(errno));
    close(fd6);
  }
}

static void matrix(int n, struct target *ts) {
  for (int i = 0; i < n; i++) {
    for (int set = 0; set < 4; set++) {
      char note[256];
      int fd = open_socket(&ts[i], set, note, sizeof(note));
      if (fd < 0) {
        fprintf(out, "bind %s [%s] -> socket errno=%d\n", ts[i].label, OPTSET[set], errno);
        continue;
      }
      if (bind(fd, (struct sockaddr *)&ts[i].ss, ts[i].len) == 0)
        fprintf(out, "bind %s [%s] -> bound%s\n", ts[i].label, OPTSET[set], note);
      else
        fprintf(out, "bind %s [%s] -> errno=%d %s%s\n", ts[i].label, OPTSET[set], errno, errname(errno), note);
      close(fd);
    }
  }
}

static void dial(int n, struct target *ts) {
  for (int i = 0; i < n; i++) {
    int fd = socket(ts[i].ss.ss_family, SOCK_STREAM, 0);
    fcntl(fd, F_SETFL, O_NONBLOCK);
    int rc = connect(fd, (struct sockaddr *)&ts[i].ss, ts[i].len);
    if (rc != 0 && errno != EINPROGRESS) {
      fprintf(out, "dial %s -> errno=%d %s\n", ts[i].label, errno, errname(errno));
      close(fd);
      continue;
    }
    struct pollfd p = {fd, POLLOUT, 0};
    if (rc != 0 && poll(&p, 1, 2000) == 0) {
      fprintf(out, "dial %s -> no answer in 2 s\n", ts[i].label);
      close(fd);
      continue;
    }
    int err = 0;
    socklen_t el = sizeof(err);
    getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &el);
    if (err) {
      fprintf(out, "dial %s -> errno=%d %s\n", ts[i].label, err, errname(err));
      close(fd);
      continue;
    }
    struct pollfd r = {fd, POLLIN, 0};
    char buf[64] = {0};
    ssize_t got = poll(&r, 1, 2000) > 0 ? read(fd, buf, sizeof(buf) - 1) : -2;
    if (got > 0) {
      buf[strcspn(buf, "\r\n")] = 0;
      fprintf(out, "dial %s -> connected, read \"%s\"\n", ts[i].label, buf);
    } else if (got == 0) {
      fprintf(out, "dial %s -> connected, closed with no data\n", ts[i].label);
    } else if (got == -2) {
      fprintf(out, "dial %s -> connected, no data in 2 s\n", ts[i].label);
    } else {
      fprintf(out, "dial %s -> connected, read errno=%d %s\n", ts[i].label, errno, errname(errno));
    }
    close(fd);
  }
}

// Listens on 127.0.0.1:P with SO_REUSEADDR set and its result ignored, as Bun 1.4.4's bsd_bind_listen_fd does.
static int serve(const char *port, const char *donefile) {
  struct target t;
  parse_target("server=127.0.0.1", port, &t);
  int fd = socket(AF_INET, SOCK_STREAM, 0), one = 1;
  int reuse = setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one)) == 0;
  if (bind(fd, (struct sockaddr *)&t.ss, t.len) != 0 || listen(fd, 16) != 0) {
    fprintf(out, "server bind 127.0.0.1:P (SO_REUSEADDR %s) -> errno=%d %s\n", reuse ? "set" : "refused", errno,
            errname(errno));
    fflush(out);
    return 1;
  }
  fprintf(out, "server listening on 127.0.0.1:P (SO_REUSEADDR %s)\n", reuse ? "set" : "refused, ignored");
  fflush(out);
  while (access(donefile, F_OK) != 0) {
    struct pollfd p = {fd, POLLIN, 0};
    if (poll(&p, 1, 200) > 0) {
      int c = accept(fd, NULL, NULL);
      if (c >= 0) {
        (void)!write(c, "server\n", 7);
        close(c);
      }
    }
  }
  return 0;
}

static int listen_all(const char *donefile, int n, struct target *ts) {
  const char *ci = getenv("GITHUB_ACTIONS");
  int on_ci = ci && strcmp(ci, "true") == 0;
  int fds[64], labels[64], count = 0;
  for (int i = 0; i < n && count < 64; i++) {
    if (!ts[i].loopback && !on_ci) {
      fprintf(out, "listen %s -> refused here: a listener beyond loopback runs only on a CI runner\n", ts[i].label);
      continue;
    }
    int done = 0;
    for (int set = 0; set < 4 && !done; set++) {
      char note[256];
      int fd = open_socket(&ts[i], set, note, sizeof(note));
      if (fd < 0) continue;
      if (bind(fd, (struct sockaddr *)&ts[i].ss, ts[i].len) == 0 && listen(fd, 16) == 0) {
        fprintf(out, "listen %s [%s] -> listening%s\n", ts[i].label, OPTSET[set], note);
        fds[count] = fd;
        labels[count++] = i;
        done = 1;
      } else {
        close(fd);
      }
    }
    if (!done) fprintf(out, "listen %s -> no option set binds\n", ts[i].label);
  }
  fprintf(out, "listeners ready: %d\n", count);
  fflush(out);
  time_t until = time(NULL) + 180;
  while (access(donefile, F_OK) != 0 && time(NULL) < until) {
    struct pollfd p[64];
    for (int i = 0; i < count; i++) p[i] = (struct pollfd){fds[i], POLLIN, 0};
    if (poll(p, count, 200) <= 0) continue;
    for (int i = 0; i < count; i++) {
      if (!(p[i].revents & POLLIN)) continue;
      int c = accept(fds[i], NULL, NULL);
      if (c < 0) continue;
      char msg[96];
      int len = snprintf(msg, sizeof(msg), "attacker on %s\n", ts[labels[i]].label);
      (void)!write(c, msg, len);
      close(c);
    }
  }
  return 0;
}

static void wait_for(const char *path) {
  while (access(path, F_OK) != 0) usleep(100 * 1000);
}

int main(int argc, char **argv) {
  out = stdout;
  setvbuf(stdout, NULL, _IOLBF, 0);
  signal(SIGPIPE, SIG_IGN);
  if (argc < 2) return 2;
  const char *mode = argv[1];
  if (strcmp(mode, "sockopt") == 0) {
    sockopt_report();
    return 0;
  }
  if (argc < 3) return 2;
  const char *port = argv[2];
  int first = strcmp(mode, "listen") == 0 ? 4 : strcmp(mode, "phases") == 0 ? 5 : 3;
  if (strcmp(mode, "serve") == 0) return argc < 4 ? 2 : serve(port, argv[3]);
  if (argc < first) return 2;
  struct target ts[64];
  int n = 0;
  for (int i = first; i < argc && n < 64; i++) {
    if (parse_target(argv[i], port, &ts[n]) == 0) n++;
    else fprintf(out, "skip %s: not LABEL=ADDRESS\n", argv[i]);
  }
  if (strcmp(mode, "matrix") == 0) {
    matrix(n, ts);
    return 0;
  }
  if (strcmp(mode, "dial") == 0) {
    dial(n, ts);
    return 0;
  }
  if (strcmp(mode, "listen") == 0) return listen_all(argv[3], n, ts);
  if (strcmp(mode, "phases") == 0) {
    // In a real box: the box's own server, then one bind matrix and dials per phase.
    const char *dir = argv[3];
    int phases = atoi(argv[4]);
    char path[1024];
    snprintf(path, sizeof(path), "%s/phases.txt", dir);
    FILE *log = fopen(path, "w");
    if (log) out = log;
    setvbuf(out, NULL, _IOLBF, 0);
    char done[1024];
    snprintf(done, sizeof(done), "%s/done", dir);
    fprintf(out, "== sockopt in the box\n");
    sockopt_report();
    pid_t server = fork();
    if (server == 0) _exit(serve(port, done));
    usleep(300 * 1000);
    snprintf(path, sizeof(path), "%s/ready", dir);
    close(open(path, O_CREAT | O_WRONLY, 0644));
    struct target loop[2];
    parse_target("127.0.0.1=127.0.0.1", port, &loop[0]);
    parse_target("[::1]=::1", port, &loop[1]);
    for (int i = 1; i <= phases; i++) {
      snprintf(path, sizeof(path), "%s/go-%d", dir, i);
      wait_for(path);
      fprintf(out, "== phase %d\n", i);
      matrix(n, ts);
      dial(2, loop);
      snprintf(path, sizeof(path), "%s/ack-%d", dir, i);
      close(open(path, O_CREAT | O_WRONLY, 0644));
    }
    close(open(done, O_CREAT | O_WRONLY, 0644));
    int status;
    waitpid(server, &status, 0);
    fprintf(out, "== end\n");
    return 0;
  }
  return 2;
}
