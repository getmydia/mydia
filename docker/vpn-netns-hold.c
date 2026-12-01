/*
 * vpn-netns-hold: create the built-in VPN's network namespace and keep it
 * alive, with no mount. Docker's default AppArmor profile denies every mount,
 * CAP_SYS_ADMIN or not, so `ip netns add` (a bind mount of nsfs under
 * /run/netns) cannot work there. A namespace lives as long as a process is in
 * it, so this program is that process.
 *
 * Usage: vpn-netns-hold UID GID     (as root, from docker/vpn-preflight.sh)
 *
 * 1. unshare(CLONE_NEWNET): a syscall, not a mount.
 * 2. Forks the mydia holder: it drops to UID:GID (user mydia), becomes
 *    dumpable again and sleeps. vpn-exec, running as mydia, enters the
 *    namespace through /proc/<mydia holder>/ns/net (the loop publishes that
 *    path as the symlink /run/mydia-netns/vpn). Opening another process's
 *    /proc/<pid>/ns/net needs a ptrace read check: the same uid and no
 *    capability the opener lacks, or CAP_SYS_PTRACE, which no container has
 *    by default. So mydia needs a holder of its own. Once prepared, it says
 *    so on a pipe.
 * 3. The parent waits for that, clears every capability set, and only then
 *    prints the mydia holder's pid on stdout and closes it, so a pid the
 *    loop reads always names two ready holders. It sleeps as the root
 *    holder: root's tools
 *    enter through /proc/<root holder>/ns/net. pasta drops most of its
 *    capabilities before it opens that path, so a holder that kept the
 *    container's full set would fail pasta's ptrace check; with none, any
 *    root process passes it.
 *
 * The parent never reaps the mydia holder. Mydia can kill it (it is mydia's
 * process), and it then stays a zombie, whose /proc/<pid>/ns/net no longer
 * opens, so vpn-exec fails closed and the pid cannot be reused while the
 * root holder lives. The loop notices and rebuilds the namespace. Only root
 * can kill the root holder.
 *
 * Exit: 2 usage, 1 setup failure. Otherwise it runs until killed.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <linux/capability.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

static int fail(const char *what)
{
	fprintf(stderr, "vpn-netns-hold: %s: %s\n", what, strerror(errno));
	return 1;
}

static int parse_id(const char *s, unsigned long *out)
{
	char *end;

	errno = 0;
	*out = strtoul(s, &end, 10);
	return errno == 0 && end != s && *end == '\0' && *out > 0 && *out < 4294967295UL;
}

static int clear_caps(void)
{
	struct __user_cap_header_struct hdr = {
		.version = _LINUX_CAPABILITY_VERSION_3,
		.pid = 0,
	};
	struct __user_cap_data_struct data[_LINUX_CAPABILITY_U32S_3];

	memset(data, 0, sizeof(data));
	return syscall(SYS_capset, &hdr, data);
}

static void hold(void)
{
	for (;;)
		pause();
}

int main(int argc, char **argv)
{
	unsigned long uid, gid;
	pid_t parent, child;
	int ready[2];
	char byte;
	ssize_t got;

	if (argc != 3 || !parse_id(argv[1], &uid) || !parse_id(argv[2], &gid)) {
		fprintf(stderr, "usage: vpn-netns-hold UID GID (both non-zero)\n");
		return 2;
	}

	if (unshare(CLONE_NEWNET) < 0)
		return fail("unshare");

	/* The child reports on this pipe once it is fully prepared, so the pid
	 * is printed only when both holders' links are ready to open. */
	if (pipe2(ready, O_CLOEXEC) < 0)
		return fail("pipe");

	parent = getpid();
	child = fork();
	if (child < 0)
		return fail("fork");

	if (child == 0) {
		close(ready[0]);
		if (setgroups(0, NULL) < 0 || setgid((gid_t)gid) < 0 ||
		    setuid((uid_t)uid) < 0) {
			fail("drop to mydia");
			_exit(1);
		}
		/* Changing uid leaves the process non-dumpable, which would
		 * keep mydia itself out of /proc/<pid>/ns/net. It holds
		 * nothing worth hiding from mydia. */
		if (prctl(PR_SET_DUMPABLE, 1, 0, 0, 0) < 0 ||
		    prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) < 0 ||
		    clear_caps() < 0) {
			fail("mydia holder setup");
			_exit(1);
		}
		/* Set after the uid change, which clears it. */
		if (prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) < 0 ||
		    getppid() != parent)
			_exit(1);
		byte = 1;
		if (write(ready[1], &byte, 1) != 1)
			_exit(1);
		close(ready[1]);
		hold();
	}

	close(ready[1]);
	do {
		got = read(ready[0], &byte, 1);
	} while (got < 0 && errno == EINTR);
	close(ready[0]);
	if (got != 1) {
		/* The child failed, or exited, before it was ready. */
		kill(child, SIGKILL);
		fprintf(stderr, "vpn-netns-hold: the mydia holder did not get ready\n");
		return 1;
	}

	if (prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) < 0 ||
	    clear_caps() < 0 || prctl(PR_SET_DUMPABLE, 1, 0, 0, 0) < 0) {
		kill(child, SIGKILL);
		return fail("root holder setup");
	}
	/* Both holders are ready: only now does the loop learn the pid. */
	if (printf("%d\n", (int)child) < 0 || fclose(stdout) != 0) {
		kill(child, SIGKILL);
		return fail("print pid");
	}
	hold();
	return 0;
}
