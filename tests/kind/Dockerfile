# A device: systemd with a session for a normal user, and bubblewrap. The programs of frt are mounted,
# so this has to be a system with the same version of glibc as the one that has built them.
FROM docker.io/library/ubuntu:26.04
RUN printf 'Acquire::Queue-Mode "access";\nAcquire::Languages "none";\nAcquire::Retries "3";\n' > /etc/apt/apt.conf.d/99fast \
 && apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends \
    systemd systemd-sysv dbus-user-session libpam-systemd bubblewrap iproute2 procps \
 && apt-get clean && (! id ubuntu 2>/dev/null || userdel -r ubuntu; useradd -m -u 1000 -s /bin/bash frt) \
 && mkdir -p /var/lib/systemd/linger && touch /var/lib/systemd/linger/frt
# A privileged pod shares the kernel with the computer, so it must not change its settings or modules.
RUN systemctl mask systemd-sysctl.service systemd-modules-load.service systemd-binfmt.service \
    systemd-udevd.service systemd-resolved.service getty.target console-getty.service
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
