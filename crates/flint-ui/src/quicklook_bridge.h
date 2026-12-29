#pragma once
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

void   flint_quicklook_open(const char *path);
void   flint_quicklook_close(void);
bool   flint_quicklook_is_open(void);

#ifdef __cplusplus
}
#endif
