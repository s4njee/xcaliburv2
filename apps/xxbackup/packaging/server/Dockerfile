# A server for backups over ssh:// (QA-5). It only takes new backups and lets nobody delete any, unless
# a key says otherwise. The context is a folder with a static xxbackup and start.sh:
#
#   docker build -t xxbackup-server CONTEXT
#   docker run -d -p 2222:22 -v backups:/backups -v keys:/etc/xxbackup-server xxbackup-server
#
# See README.md.
FROM alpine:3
RUN apk add --no-cache openssh-server && adduser -D -s /bin/sh backup && passwd -u backup \
    && mkdir -p /backups /etc/xxbackup-server
COPY xxbackup /usr/bin/xxbackup
COPY start.sh /start.sh
VOLUME ["/backups", "/etc/xxbackup-server"]
EXPOSE 22
CMD ["/bin/sh", "/start.sh"]
