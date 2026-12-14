// BNCSUtil cross-check harness for d2-bnet. Prints JSON.
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <string>
#include <vector>
#include <gmp.h>
#include <bncsutil/mutil.h>
#include <bncsutil/checkrevision.h>
#include <bncsutil/cdkeydecoder.h>
#include <bncsutil/sha1.h>
#include <bncsutil/nls.h>
extern "C" void shim_set_a(nls_t* nls, const unsigned char* a32);
static std::string hex(const void* p, size_t n) { std::string s; char b[3]; for (size_t i = 0; i < n; i++) { snprintf(b, 3, "%02x", ((const unsigned char*)p)[i]); s += b; } return s; }
static void fill(unsigned char* out, size_t n, unsigned seed) { unsigned x = seed; for (size_t i = 0; i < n; i++) { x = x * 1103515245u + 12345u; out[i] = (x >> 16) & 0xff; } }
static void exp32(unsigned char* out, mpz_t v) { memset(out, 0, 32); size_t c; mpz_export(out, &c, -1, 1, 0, 0, v); }
int main(int argc, char** argv) {
    // argv[1]: dir with lcg files; then keys
    std::string dir = argv[1];
    printf("{\"classic\":[");
    const char* formulas[] = {"A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A+B", "A=1 B=1 C=1 4 A=A^S B=B^C C=C^A A=A^B", "A=2112323874 B=1187312545 C=3149823474 4 A=A+S B=B^C C=C-A A=A*B"};
    const char* mpqs[] = {"IX86ver1.mpq", "IX86ver6.mpq", "ver-IX86-0.mpq", "ver-IX86-5.mpq"};
    std::string f1 = dir + "/lcg-1111-5000.bin", f2 = dir + "/lcg-2222-4096.bin";
    bool first = true;
    for (auto f : formulas) for (auto m : mpqs) for (int set = 0; set < 3; set++) {
        const char* files[2]; int n = 0;
        if (set == 0) files[n++] = f1.c_str();
        if (set == 1) files[n++] = f2.c_str();
        if (set == 2) { files[n++] = f1.c_str(); files[n++] = f2.c_str(); }
        unsigned long sum = 0;
        int ok = checkRevision(f, files, n, extractMPQNumber(m), &sum);
        printf("%s{\"formula\":\"%s\",\"mpq\":\"%s\",\"set\":%d,\"ok\":%d,\"checksum\":%lu}", first ? "" : ",", f, m, set, ok, sum & 0xffffffffUL);
        first = false;
    }
    printf("],\"keys\":[");
    for (int i = 2; i < argc; i++) {
        CDKeyDecoder kd(argv[i], strlen(argv[i]));
        char h[20] = {0};
        int valid = kd.isKeyValid();
        size_t hl = valid ? kd.calculateHash(0x0BADF00D, 0x1337C0DE) : 0;
        if (hl) kd.getHash(h);
        char lv[10] = {0}; int ll = 0;
        if (valid && strlen(argv[i]) == 26) ll = kd.getLongVal2(lv);
        printf("%s{\"key\":\"%s\",\"valid\":%d,\"product\":%u,\"public\":%u,\"private\":%u,\"private_long\":\"%s\",\"hash\":\"%s\"}", i == 2 ? "" : ",", argv[i], valid,
               valid ? kd.getProduct() : 0, valid ? kd.getVal1() : 0, valid && !ll ? kd.getVal2() : 0, hex(lv, ll ? 10 : 0).c_str(), hex(h, hl ? 20 : 0).c_str());
    }
    printf("],\"nls\":[");
    struct C { const char* user; const char* pass; unsigned sa, ss, sb; } cases[] = {{"Realm1300", "Secret-Pass1", 1, 2, 3}, {"testuser", "hunter2", 0x10, 0x20, 0x30}, {"a", "b", 7, 8, 9}};
    for (int c = 0; c < 3; c++) {
        unsigned char a[32], salt[32], b[32];
        fill(a, 32, cases[c].sa); fill(salt, 32, cases[c].ss); fill(b, 32, cases[c].sb);
        nls_t* nls = nls_init(cases[c].user, cases[c].pass);
        shim_set_a(nls, a);
        unsigned char v[32] = {0}, A[32] = {0}, B[32], S[32] = {0}, K[40], M1[20], M2[20];
        nls_get_v(nls, (char*)v, (const char*)salt);
        nls_get_A(nls, (char*)A);
        // server side: B = (v + g^b) mod N
        mpz_t N, g, vb, bb, t, Ab, Ss, u;
        mpz_init_set_str(N, "F8FF1A8B619918032186B68CA092B5557E976C78C73212D91216F6658523C787", 16);
        mpz_init_set_ui(g, 0x2F); mpz_inits(vb, bb, t, Ab, Ss, u, NULL);
        mpz_import(vb, 32, -1, 1, 0, 0, v); mpz_import(bb, 32, -1, 1, 0, 0, b); mpz_import(Ab, 32, -1, 1, 0, 0, A);
        mpz_powm(t, g, bb, N); mpz_add(t, t, vb); mpz_mod(t, t, N); exp32(B, t);
        nls_get_S(nls, (char*)S, (const char*)B, (const char*)salt);
        nls_get_K(nls, (char*)K, (const char*)S);
        nls_get_M1(nls, (char*)M1, (const char*)B, (const char*)salt);
        // u: first 4 bytes of SHA1(B), big-endian; server S = (A v^u)^b
        SHA1Context sc; uint8_t hb[20]; SHA1Reset(&sc); SHA1Input(&sc, B, 32); SHA1Result(&sc, hb);
        mpz_set_ui(u, ((unsigned)hb[0] << 24) | (hb[1] << 16) | (hb[2] << 8) | hb[3]);
        mpz_powm(t, vb, u, N); mpz_mul(t, t, Ab); mpz_mod(t, t, N); mpz_powm(Ss, t, bb, N);
        unsigned char Sserver[32]; exp32(Sserver, Ss);
        SHA1Reset(&sc); SHA1Input(&sc, A, 32); SHA1Input(&sc, M1, 20); SHA1Input(&sc, (uint8_t*)K, 40); SHA1Result(&sc, M2);
        int m2ok = nls_check_M2(nls, (const char*)M2, (const char*)B, (const char*)salt);
        printf("%s{\"user\":\"%s\",\"pass\":\"%s\",\"a\":\"%s\",\"salt\":\"%s\",\"b\":\"%s\",\"v\":\"%s\",\"A\":\"%s\",\"B\":\"%s\",\"S\":\"%s\",\"server_S_matches\":%d,\"K\":\"%s\",\"M1\":\"%s\",\"M2\":\"%s\",\"check_M2\":%d}",
               c ? "," : "", cases[c].user, cases[c].pass, hex(a, 32).c_str(), hex(salt, 32).c_str(), hex(b, 32).c_str(), hex(v, 32).c_str(), hex(A, 32).c_str(), hex(B, 32).c_str(),
               hex(S, 32).c_str(), memcmp(S, Sserver, 32) == 0, hex(K, 40).c_str(), hex(M1, 20).c_str(), hex(M2, 20).c_str(), m2ok);
        nls_free(nls);
    }
    printf("]}\n");
}
