// Internal C linkage glue of tk_api.cpp. Not public: lives next to the source.
#ifndef TK_BRIDGE_H
#define TK_BRIDGE_H

#include "tk/tk.h"

extern "C" int tk_bridge_sum(const tk_ring *r);

#endif
