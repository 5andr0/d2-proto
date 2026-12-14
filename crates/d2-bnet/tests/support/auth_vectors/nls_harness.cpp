// Extra NLS vectors: BNCSUtil's NLS client (public nls.h calls, run as an external program)
// against a GMP server side written from BNETDocs document 24. Arguments: one or more groups
// of five: user password a salt b (a, salt and b as 64 hex digits, little-endian numbers).
// For each group it prints the client values, the server values and the wrong-password check.
#include <cstdio>
#include <cstring>
#include <string>
#include <gmp.h>
#include <bncsutil/mutil.h>
#include <bncsutil/sha1.h>
#include <bncsutil/nls.h>
extern "C" void shim_set_a(nls_t* nls, const unsigned char* a32);

static void unhex(unsigned char* out, const char* text) {
    for (int i = 0; i < 32; i++) sscanf(text + 2 * i, "%2hhx", &out[i]);
}
static std::string hex(const void* p, size_t n) {
    std::string s; char b[3];
    for (size_t i = 0; i < n; i++) { snprintf(b, 3, "%02x", ((const unsigned char*)p)[i]); s += b; }
    return s;
}
static void exp32(unsigned char* out, mpz_t v) {
    memset(out, 0, 32); size_t n = 0; mpz_export(out, &n, -1, 1, 0, 0, v);
}
static void sha1(uint8_t* out, const void* a, size_t an, const void* b = nullptr, size_t bn = 0, const void* c = nullptr, size_t cn = 0) {
    SHA1Context sc; SHA1Reset(&sc); SHA1Input(&sc, (const uint8_t*)a, an);
    if (b) SHA1Input(&sc, (const uint8_t*)b, bn);
    if (c) SHA1Input(&sc, (const uint8_t*)c, cn);
    SHA1Result(&sc, out);
}

int main(int argc, char** argv) {
    printf("[");
    for (int i = 1; i + 4 < argc; i += 5) {
        const char* user = argv[i]; const char* pass = argv[i + 1];
        unsigned char a[32], salt[32], b[32];
        unhex(a, argv[i + 2]); unhex(salt, argv[i + 3]); unhex(b, argv[i + 4]);
        nls_t* nls = nls_init(user, pass);
        shim_set_a(nls, a);
        unsigned char v[32] = {0}, A[32] = {0}, B[32], S[32] = {0}, K[40], M1[20], M2[20];
        nls_get_v(nls, (char*)v, (const char*)salt);
        nls_get_A(nls, (char*)A);
        // Server (BNETDocs document 24): B = (v + g^b) mod N; u = SHA1(B)[0..4] big-endian;
        // S = (A v^u)^b mod N; M2 = SHA1(A, M1, K).
        mpz_t N, g, vb, bb, t, Ab, Ss, u;
        mpz_init_set_str(N, "F8FF1A8B619918032186B68CA092B5557E976C78C73212D91216F6658523C787", 16);
        mpz_init_set_ui(g, 0x2F); mpz_inits(vb, bb, t, Ab, Ss, u, NULL);
        mpz_import(vb, 32, -1, 1, 0, 0, v); mpz_import(bb, 32, -1, 1, 0, 0, b); mpz_import(Ab, 32, -1, 1, 0, 0, A);
        mpz_mod(bb, bb, N);
        mpz_powm(t, g, bb, N); mpz_add(t, t, vb); mpz_mod(t, t, N); exp32(B, t);
        nls_get_S(nls, (char*)S, (const char*)B, (const char*)salt);
        nls_get_K(nls, (char*)K, (const char*)S);
        nls_get_M1(nls, (char*)M1, (const char*)B, (const char*)salt);
        uint8_t hb[20]; sha1(hb, B, 32);
        mpz_set_ui(u, ((unsigned)hb[0] << 24) | (hb[1] << 16) | (hb[2] << 8) | hb[3]);
        mpz_powm(t, vb, u, N); mpz_mul(t, t, Ab); mpz_mod(t, t, N); mpz_powm(Ss, t, bb, N);
        unsigned char Sserver[32]; exp32(Sserver, Ss);
        sha1(M2, A, 32, M1, 20, K, 40);
        int m2ok = nls_check_M2(nls, (const char*)M2, (const char*)B, (const char*)salt);
        // The same client private key with a wrong password ("x" appended).
        std::string wrong_pass = std::string(pass) + "x";
        nls_t* wrong = nls_init(user, wrong_pass.c_str());
        shim_set_a(wrong, a);
        unsigned char Mw[20];
        nls_get_M1(wrong, (char*)Mw, (const char*)B, (const char*)salt);
        int wrong_m2ok = nls_check_M2(wrong, (const char*)M2, (const char*)B, (const char*)salt);
        printf("%s{\"user\":\"%s\",\"pass\":\"%s\",\"a\":\"%s\",\"salt\":\"%s\",\"b\":\"%s\",\"v\":\"%s\",\"A\":\"%s\",\"B\":\"%s\",\"S\":\"%s\",\"server_S_matches\":%d,\"K\":\"%s\",\"M1\":\"%s\",\"M2\":\"%s\",\"check_M2\":%d,\"wrong_M1\":\"%s\",\"wrong_check_M2\":%d}\n",
               i == 1 ? "" : ",", user, pass, hex(a, 32).c_str(), hex(salt, 32).c_str(), hex(b, 32).c_str(), hex(v, 32).c_str(), hex(A, 32).c_str(), hex(B, 32).c_str(),
               hex(S, 32).c_str(), memcmp(S, Sserver, 32) == 0, hex(K, 40).c_str(), hex(M1, 20).c_str(), hex(M2, 20).c_str(), m2ok, hex(Mw, 20).c_str(), wrong_m2ok);
        nls_free(nls); nls_free(wrong);
    }
    printf("]\n");
}
