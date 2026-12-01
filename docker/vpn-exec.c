/*
 * vpn-exec: run an allowlisted program (rqbit, curl, ip) inside the "vpn"
 * network namespace.
 *
 * Installed 0750 root:mydia with file capability cap_sys_admin+ep, so the
 * unprivileged BEAM can enter /run/netns/vpn (setns needs CAP_SYS_ADMIN)
 * without holding any capability itself. The target runs with empty
 * inheritable, permitted, effective and ambient sets and no_new_privs. The
 * bounding set is left alone: dropping it needs CAP_SETPCAP, which would be
 * one more cap_add for cap-drop-ALL deployments, and with every other set
 * empty and no_new_privs set, nothing can regain a capability through it.
 *
 * Usage: vpn-exec <rqbit|curl|ip> [args...]
 * Exit:  126 program not on the allowlist, 1 setup failure, else the exec.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/capability.h>
#include <sched.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

#define NETNS_PATH "/run/netns/vpn"
#define RESOLV_SRC "/etc/netns/vpn/resolv.conf"
#define RESOLV_DST "/etc/resolv.conf"

struct entry {
	const char *name;
	const char *path;
};

static const struct entry allowlist[] = {
	{"rqbit", "/usr/local/bin/rqbit"},
	{"curl", "/usr/bin/curl"},
	/* Mydia reads the tunnel's address with `ip -4 -o addr show`. With every
	 * capability dropped, ip can only read. */
	{"ip", "/sbin/ip"},
};

static int fail(const char *what)
{
	fprintf(stderr, "vpn-exec: %s: %s\n", what, strerror(errno));
	return 1;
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

int main(int argc, char **argv)
{
	const char *path = NULL;
	size_t i;
	int fd;

	if (argc < 2) {
		fprintf(stderr, "usage: vpn-exec <rqbit|curl|ip> [args...]\n");
		return 126;
	}

	for (i = 0; i < sizeof(allowlist) / sizeof(allowlist[0]); i++) {
		if (strcmp(argv[1], allowlist[i].name) == 0) {
			path = allowlist[i].path;
			break;
		}
	}
	if (path == NULL) {
		fprintf(stderr, "vpn-exec: %s is not allowed\n", argv[1]);
		return 126;
	}

	fd = open(NETNS_PATH, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return fail("open " NETNS_PATH);
	if (setns(fd, CLONE_NEWNET) < 0)
		return fail("setns");
	close(fd);

	if (unshare(CLONE_NEWNS) < 0)
		return fail("unshare");
	if (mount(NULL, "/", NULL, MS_REC | MS_PRIVATE, NULL) < 0)
		return fail("mount private");
	if (mount(RESOLV_SRC, RESOLV_DST, NULL, MS_BIND, NULL) < 0)
		return fail("bind " RESOLV_SRC);

	if (prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) < 0)
		return fail("clear ambient");
	if (clear_caps() < 0)
		return fail("capset");
	if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0)
		return fail("no_new_privs");

	argv[1] = (char *)path;
	execv(path, argv + 1);
	return fail("exec");
}
