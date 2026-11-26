/* Debug helpers of the C API. Under include/ but not installed (see CMakeLists.txt). */
#ifndef TK_DETAIL_H
#define TK_DETAIL_H

#include "tk/tk.h"

#ifdef __cplusplus
extern "C" {
#endif

int tk_debug_dump(const tk_ring *r);

#ifdef __cplusplus
}
#endif

#endif
