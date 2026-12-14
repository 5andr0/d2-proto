#!/bin/sh
# Local PvPGN: bnetd 16112, d2cs 16113, d2dbs 16114, all in one container.
set -e
E=/usr/local/etc/pvpgn
sed -i 's|^servaddrs = .*|servaddrs = "0.0.0.0:16112"|; s|^track = .*|track = 0|' $E/bnetd.conf
printf '"D2CS" "local PvPGN" 127.0.0.1:16113\n' >> $E/realm.conf
sed -i 's|^servaddrs.*|servaddrs = 0.0.0.0:16113|; s|^bnetdaddr.*|bnetdaddr = 127.0.0.1:16112|; s|^gameservlist.*|gameservlist = 127.0.0.1|; s|^allow_convert.*|allow_convert = 1|' $E/d2cs.conf
sed -i 's|^servaddrs.*|servaddrs = 0.0.0.0:16114|; s|^gameservlist.*|gameservlist = 127.0.0.1|' $E/d2dbs.conf
V=/usr/local/var/pvpgn
mkdir -p $V/users $V/clans $V/teams $V/charsave $V/charinfo $V/bak/charsave $V/bak/charinfo $V/ladders $V/files
ls -la $V/files || true
/usr/local/sbin/d2dbs -D -f &
/usr/local/sbin/bnetd -D -f &
sleep 2
/usr/local/sbin/d2cs -D -f &
wait
