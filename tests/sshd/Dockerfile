# Throwaway SSH server for local tests only. Never expose it to a network.
FROM alpine:3
RUN apk add --no-cache openssh-server openssh-sftp-server \
 && ssh-keygen -A \
 && adduser -D -s /bin/sh tester \
 && echo 'tester:tester' | chpasswd
# The tests fail to sign in on purpose, which would get them blocked.
CMD ["/usr/sbin/sshd", "-D", "-e", "-o", "PasswordAuthentication=yes", "-o", "AllowTcpForwarding=yes", "-o", "PerSourcePenalties=no", "-o", "MaxStartups=100"]
