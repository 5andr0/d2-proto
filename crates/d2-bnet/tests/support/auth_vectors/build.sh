set -e
mkdir -p /tmp/b/bncsutil && cp /src/src/bncsutil/*.h /tmp/b/bncsutil/ && cd /tmp/b
for f in /src/src/bncsutil/*.c; do case $f in *nls.c) ;; *) gcc -O1 -c -I/tmp/b -I/src/src/bncsutil "$f" -o "$(basename $f).o";; esac; done
for f in /src/src/bncsutil/*.cpp; do g++ -O1 -c -I/tmp/b -I/src/src/bncsutil "$f" -o "$(basename $f).o"; done
gcc -O1 -c -I/tmp/b -I/src/src/bncsutil /h/shim.c -o shim.o
g++ -O1 -I/tmp/b /h/harness.cpp *.o -lgmp -o harness
./harness /v "$@"
