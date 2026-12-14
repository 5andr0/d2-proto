# Local PvPGN for the classic logon checks

`d2r-realm classic` (d2r-client `tools/d2r-realm`) runs the classic Battle.net logon paths
against a realm that checks them. PvPGN is that realm: its bnetd asks Diablo II for the A/B/C version check and the CD
keys, and Warcraft III for the NLS (SRP) logon.

```text
docker build -t d2-proto-pvpgn crates/d2-bnet/tests/support/pvpgn
docker run -d --name d2-proto-pvpgn -p 127.0.0.1:16112:16112 -p 127.0.0.1:16113:16113 d2-proto-pvpgn
d2r-realm classic --server 127.0.0.1:16112 --report classic.txt
```

- bnetd listens on 16112, d2cs on 16113 and d2dbs inside the container, bound to
  127.0.0.1 on the host. There is no D2GS, so game creation stays queued.
- `start.sh` points bnetd, d2cs and d2dbs at each other.
- The pin is the release tag `1.99.8.0.1` (master 2d6ff18d, 2026-12-07); the Dockerfile checks the commit. It
  carries every fix the earlier pins needed locally: the NLS (SRP3) name and password copies, the news format
  string (bnetd no longer drops the connection on `SID_NEWS_INFO` while `i18n/w3motd.txt` exists; the file stays)
  and SHA-1 for inputs of 0, 64, 128, ... bytes (4cf624ec, with its test in `bnethash_test`). No local patch is
  applied. The build runs PvPGN's tests before installing.
- The default game file is the local 1.14d `Game.exe`; it is read, never copied.
