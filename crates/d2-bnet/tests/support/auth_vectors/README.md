# Classic logon check vectors

`tests/bnet_auth.rs` holds fixed vectors. Inputs are synthetic (an LCG and hand-built PE32
images, mirrored by `tests/support/synthetic.rs`); no game data.

They were generated once from two independent implementations:

1. bncs.py (MIT), run on the synthetic PE images, gave the expected checks and the CD-key
   inputs (`bncspy.json`).
2. BNCSUtil (LGPL-2.1), built from source in a Linux container with GMP by `build.sh`,
   `harness.cpp` and `shim.c` here:
   `docker run --rm -v <bncsutil checkout>:/src:ro -v <this folder>:/h:ro -v <out dir>:/v:ro rust:1.93-bookworm sh /h/build.sh <keys from bncspy.json>`
   > `<out dir>/bncsutil.json`
3. Both JSON files were merged into `tests/bnet_auth.rs`.

The Python scripts of steps 1 and 3 were retired with the other Python tools of d2-proto;
their last versions are `gen_bncspy.py` and `gen_rust.py` in this folder at commit 1fe0a23.
`pe_bytes_match_the_generator` still pins the synthetic PE bytes to the SHA-1 the script used.

## Extra NLS vectors (2026-12-10)

`NLS_SERVER` in `tests/bnet_auth.rs` comes from `nls_harness.cpp` and `nls_build.sh`: BNCSUtil's NLS
client, called only through its public `nls.h` functions, against a GMP server side written from
BNETDocs document 24, plus the same client with a wrong password. The inputs a, salt and b are the
first 32 bytes of SHA-1 over `a/<user>/0`, `a/<user>/1` (and `s/…`, `b/…`), concatenated:

`docker run --rm -v <bncsutil checkout>:/src:ro -v <this folder>:/h:ro debian:bookworm sh /h/nls_build.sh <user> <password> <a hex> <salt hex> <b hex> ...`

BNCSUtil revision used: `6334e0b`. Its outputs are data; no BNCSUtil code is in d2-bnet.
