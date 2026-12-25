# Throwaway Ubuntu server with real systemd, for local tests only.
FROM ubuntu:24.04
RUN apt-get update -qq \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends systemd systemd-sysv dbus openssh-server sudo cron >/dev/null \
 && rm -rf /var/lib/apt/lists/* \
 && systemctl disable ssh.socket && systemctl enable ssh.service cron.service \
 && useradd -m -s /bin/bash -G systemd-journal tester && echo 'tester:tester' | chpasswd \
 && echo 'tester ALL=(ALL) NOPASSWD: /usr/bin/systemctl' > /etc/sudoers.d/tester \
 && useradd -m -s /bin/bash plain && echo 'plain:plain' | chpasswd
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
