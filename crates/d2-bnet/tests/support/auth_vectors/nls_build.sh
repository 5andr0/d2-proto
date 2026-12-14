# Builds BNCSUtil's NLS client with nls_harness.cpp and runs it on the arguments.
# docker run --rm -v <bncsutil checkout>:/src:ro -v <this folder>:/h:ro debian:bookworm sh /h/nls_build.sh <groups>
set -e
apt-get update -qq >/dev/null && apt-get install -y -qq g++ libgmp-dev >/dev/null
mkdir -p /tmp/b/bncsutil && cp /src/src/bncsutil/*.h /tmp/b/bncsutil/ && cd /tmp/b
for f in /src/src/bncsutil/*.c; do case $f in *nls.c) ;; *) gcc -O1 -c -I/tmp/b -I/src/src/bncsutil "$f" -o "$(basename $f).o";; esac; done
for f in /src/src/bncsutil/*.cpp; do g++ -O1 -c -I/tmp/b -I/src/src/bncsutil "$f" -o "$(basename $f).o"; done
gcc -O1 -c -I/tmp/b -I/src/src/bncsutil /h/shim.c -o shim.o
g++ -O1 -I/tmp/b /h/nls_harness.cpp *.o -lgmp -o nls_harness
./nls_harness "$@"
