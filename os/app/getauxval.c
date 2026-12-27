/* GCC's support library, as Ubuntu builds it, asks for __getauxval, a name of
 * glibc's. musl has getauxval alone. Python carries this one for itself and
 * for every module it loads. */
#include <sys/auxv.h>
unsigned long __getauxval(unsigned long type) { return getauxval(type); }
