#include "nls.c"
void shim_set_a(nls_t* nls, const unsigned char* a32) { mpz_import(nls->a, 32, -1, 1, 0, 0, a32); }
