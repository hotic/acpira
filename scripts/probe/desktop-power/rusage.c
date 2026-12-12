// macOS hardware process-tree rusage sampler (RUSAGE_INFO_V6 + verified responsible-PID / ancestor attribution).
// Usage:
//   rusage-probe --disclaim-exec <bin> [args...]
//   rusage-probe --root-pid <pid> [--engine-pids <p1,p2>] [--agent-pids <p1,p2>]
#include <dlfcn.h>
#include <libproc.h>
#include <mach/mach_time.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

extern char **environ;

typedef int (*resp_fn_t)(int);
typedef int (*disclaim_fn_t)(posix_spawnattr_t *, int);

static int in_list(int pid, const int *list, int n) {
  for (int i = 0; i < n; i++) {
    if (list[i] == pid) return 1;
  }
  return 0;
}

static int parse_csv(const char *s, int *out, int cap, int *truncated) {
  int n = 0;
  if (!s || !*s) return 0;
  char *dup = strdup(s);
  if (!dup) return 0;
  char *tok = strtok(dup, ",");
  while (tok) {
    int p = atoi(tok);
    if (p > 0) {
      if (n < cap) out[n++] = p;
      else if (truncated) *truncated = 1;
    }
    tok = strtok(NULL, ",");
  }
  free(dup);
  return n;
}

static int get_ppid(int pid) {
  struct proc_bsdshortinfo bsd;
  if (proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, &bsd, sizeof(bsd)) == (int)sizeof(bsd)) {
    return (int)bsd.pbsi_ppid;
  }
  return -1;
}

static int is_descendant_of(int pid, int root_pid, const int *engines, int n_engines) {
  int cur = pid;
  for (int depth = 0; depth < 16 && cur > 1; depth++) {
    int ppid = get_ppid(cur);
    if (ppid <= 1 || ppid == cur) break;
    if (ppid == root_pid || in_list(ppid, engines, n_engines)) return 1;
    cur = ppid;
  }
  return 0;
}

static const char *classify_role(int pid, int root_pid, const char *comm,
                                 const int *engines, int n_engines,
                                 const int *agents, int n_agents) {
  if (pid == root_pid) return "app";
  if (strstr(comm, "WebKit.WebContent")) return "webcontent";
  if (strstr(comm, "WebKit.GPU")) return "gpu";
  if (strstr(comm, "WebKit.Networking")) return "networking";
  if (in_list(pid, engines, n_engines) || strstr(comm, "acpira-engine") || strcmp(comm, "acpira") == 0) return "engine";
  if (in_list(pid, agents, n_agents)) return "agent";
  return "other";
}

static void json_escape(const char *s) {
  putchar('"');
  for (; *s; s++) {
    unsigned char c = (unsigned char)*s;
    if (c == '"' || c == '\\') { putchar('\\'); putchar(c); }
    else if (c < 0x20) printf("\\u%04x", c);
    else putchar(c);
  }
  putchar('"');
}

#define MAX_SELECTED 512

typedef struct {
  int pid;
  const char *attribution;
} SelectedProc;

static int has_selected(const SelectedProc *sel, int n, int pid) {
  for (int i = 0; i < n; i++) {
    if (sel[i].pid == pid) return 1;
  }
  return 0;
}

static void add_selected(SelectedProc *sel, int *n_sel, int *sel_truncated, int pid, const char *attr) {
  if (has_selected(sel, *n_sel, pid)) return;
  if (*n_sel >= MAX_SELECTED) {
    *sel_truncated = 1;
    return;
  }
  sel[(*n_sel)++] = (SelectedProc){ pid, attr };
}

int main(int argc, char **argv) {
  // Optional launch mode: fail-closed exec with disclaimed responsibility so the isolated app
  // becomes its own responsible PID and macOS attributes all of its WebKit XPC children to it.
  if (argc >= 3 && strcmp(argv[1], "--disclaim-exec") == 0) {
    void *libq = dlopen("/usr/lib/system/libquarantine.dylib", RTLD_LAZY);
    disclaim_fn_t set_disclaim = libq ? (disclaim_fn_t)dlsym(libq, "responsibility_spawnattrs_setdisclaim") : NULL;
    if (!set_disclaim) {
      fprintf(stderr, "rusage-probe: responsibility_spawnattrs_setdisclaim unavailable\n");
      if (libq) dlclose(libq);
      return 127;
    }
    posix_spawnattr_t attr;
    if (posix_spawnattr_init(&attr) != 0) {
      perror("posix_spawnattr_init");
      if (libq) dlclose(libq);
      return 127;
    }
    if (posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETEXEC) != 0) {
      perror("posix_spawnattr_setflags");
      posix_spawnattr_destroy(&attr);
      if (libq) dlclose(libq);
      return 127;
    }
    int dr = set_disclaim(&attr, 1);
    if (dr != 0) {
      fprintf(stderr, "rusage-probe: responsibility_spawnattrs_setdisclaim failed (%d)\n", dr);
      posix_spawnattr_destroy(&attr);
      if (libq) dlclose(libq);
      return 127;
    }
    posix_spawn(NULL, argv[2], NULL, &attr, &argv[2], environ);
    perror("posix_spawn");
    posix_spawnattr_destroy(&attr);
    if (libq) dlclose(libq);
    return 127;
  }

  int root_pid = 0;
  int engines[64], n_engines = 0;
  int agents[64], n_agents = 0;
  int arg_truncated = 0;

  for (int i = 1; i < argc; i++) {
    if (strcmp(argv[i], "--root-pid") == 0 && i + 1 < argc) root_pid = atoi(argv[++i]);
    else if (strcmp(argv[i], "--engine-pids") == 0 && i + 1 < argc) n_engines = parse_csv(argv[++i], engines, 64, &arg_truncated);
    else if (strcmp(argv[i], "--agent-pids") == 0 && i + 1 < argc) n_agents = parse_csv(argv[++i], agents, 64, &arg_truncated);
  }

  void *libq = dlopen("/usr/lib/system/libquarantine.dylib", RTLD_LAZY);
  resp_fn_t get_resp = libq ? (resp_fn_t)dlsym(libq, "responsibility_get_pid_responsible_for_pid") : NULL;

  // proc_listallpids returns a PID count (not bytes); allocate by count and retry with 2x growth if full.
  int est = proc_listallpids(NULL, 0);
  int cap = (est > 0 ? est : 2048) + 1024;
  int *all = NULL;
  int count = 0;
  int truncated = 0;
  for (int attempt = 0; attempt < 5; attempt++) {
    int *next = (int *)realloc(all, (size_t)cap * sizeof(int));
    if (!next) {
      free(all);
      if (libq) dlclose(libq);
      return 1;
    }
    all = next;
    count = proc_listallpids(all, cap * (int)sizeof(int));
    if (count < 0) {
      count = 0;
      truncated = 1;
      break;
    }
    if (count < cap) {
      truncated = 0;
      break;
    }
    truncated = 1;
    cap *= 2;
  }

  SelectedProc selected[MAX_SELECTED];
  int n_sel = 0;
  int sel_truncated = arg_truncated;
  SelectedProc unverified_explicit[128];
  int n_unverified = 0;

  if (root_pid > 0) {
    add_selected(selected, &n_sel, &sel_truncated, root_pid, "root");
  }

  // Only include explicit engine/agent PIDs in verified `procs` if kernel responsible-PID or ancestor chain verifies them.
  for (int i = 0; i < n_engines; i++) {
    int pid = engines[i];
    int resp = get_resp ? get_resp(pid) : -1;
    int verified = (root_pid > 0) && (resp == root_pid || is_descendant_of(pid, root_pid, engines, n_engines));
    if (verified) add_selected(selected, &n_sel, &sel_truncated, pid, "engine_verified");
    else if (n_unverified < 128) unverified_explicit[n_unverified++] = (SelectedProc){ pid, "engine_unverified" };
  }
  for (int i = 0; i < n_agents; i++) {
    int pid = agents[i];
    int resp = get_resp ? get_resp(pid) : -1;
    int verified = (root_pid > 0) && (resp == root_pid || is_descendant_of(pid, root_pid, engines, n_engines));
    if (verified) add_selected(selected, &n_sel, &sel_truncated, pid, "agent_verified");
    else if (n_unverified < 128) unverified_explicit[n_unverified++] = (SelectedProc){ pid, "agent_unverified" };
  }

  // Include only kernel-verified responsible-PID matches (WebKit XPC services) and verified descendants.
  if (root_pid > 0 && count > 0) {
    for (int i = 0; i < count; i++) {
      int pid = all[i];
      if (pid <= 0 || has_selected(selected, n_sel, pid)) continue;
      if (get_resp && get_resp(pid) == root_pid) {
        add_selected(selected, &n_sel, &sel_truncated, pid, "responsible");
        continue;
      }
      if (is_descendant_of(pid, root_pid, engines, n_engines)) {
        add_selected(selected, &n_sel, &sel_truncated, pid, "ancestor");
      }
    }
  }

  mach_timebase_info_data_t tb;
  mach_timebase_info(&tb);
  uint64_t wall_ns = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW);

  printf("{\"wallNs\":%llu,\"pidEnumCount\":%d,\"pidEnumCap\":%d,\"pidEnumTruncated\":%s,\"selectionCap\":%d,\"selectionTruncated\":%s,\"unverifiedExplicitPids\":[",
         (unsigned long long)wall_ns, count, cap, truncated ? "true" : "false", MAX_SELECTED, sel_truncated ? "true" : "false");
  for (int i = 0; i < n_unverified; i++) {
    if (i > 0) putchar(',');
    printf("{\"pid\":%d,\"reason\":", unverified_explicit[i].pid);
    json_escape(unverified_explicit[i].attribution);
    putchar('}');
  }
  printf("],\"procs\":[");
  int emitted = 0;
  for (int i = 0; i < n_sel; i++) {
    int pid = selected[i].pid;
    struct rusage_info_v6 ri;
    memset(&ri, 0, sizeof(ri));
    if (proc_pid_rusage(pid, RUSAGE_INFO_V6, (rusage_info_t *)&ri) != 0) continue;

    char pathbuf[PROC_PIDPATHINFO_MAXSIZE];
    char namebuf[256];
    const char *comm = "unknown";
    if (proc_pidpath(pid, pathbuf, sizeof(pathbuf)) > 0) {
      const char *slash = strrchr(pathbuf, '/');
      comm = slash ? slash + 1 : pathbuf;
    } else if (proc_name(pid, namebuf, sizeof(namebuf)) > 0) {
      comm = namebuf;
    }

    int resp_pid = get_resp ? get_resp(pid) : -1;
    int ppid = get_ppid(pid);
    const char *role = classify_role(pid, root_pid, comm, engines, n_engines, agents, n_agents);
    uint64_t user_ns = (uint64_t)((__uint128_t)ri.ri_user_time * tb.numer / tb.denom);
    uint64_t sys_ns = (uint64_t)((__uint128_t)ri.ri_system_time * tb.numer / tb.denom);

    if (emitted++) putchar(',');
    printf("{\"pid\":%d,\"ppid\":%d,\"responsiblePid\":%d,\"attribution\":", pid, ppid, resp_pid);
    json_escape(selected[i].attribution);
    printf(",\"role\":");
    json_escape(role);
    printf(",\"comm\":");
    json_escape(comm);
    printf(",\"userNs\":%llu,\"sysNs\":%llu,\"cpuNs\":%llu,"
           "\"pkgIdleWkups\":%llu,\"intrWkups\":%llu,\"energyNj\":%llu,"
           "\"physFootprintBytes\":%llu,\"residentBytes\":%llu,"
           "\"pageins\":%llu,\"diskReadBytes\":%llu,\"diskWriteBytes\":%llu}",
           (unsigned long long)user_ns,
           (unsigned long long)sys_ns,
           (unsigned long long)(user_ns + sys_ns),
           (unsigned long long)ri.ri_pkg_idle_wkups,
           (unsigned long long)ri.ri_interrupt_wkups,
           (unsigned long long)ri.ri_energy_nj,
           (unsigned long long)ri.ri_phys_footprint,
           (unsigned long long)ri.ri_resident_size,
           (unsigned long long)ri.ri_pageins,
           (unsigned long long)ri.ri_diskio_bytesread,
           (unsigned long long)ri.ri_diskio_byteswritten);
  }
  printf("]}\n");
  free(all);
  if (libq) dlclose(libq);
  return 0;
}
