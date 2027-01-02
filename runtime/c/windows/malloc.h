/* See windows.h. The headers of clang look here for these two, which nobody uses. */
#ifndef WEAR_WINDOWS_MALLOC_H
#define WEAR_WINDOWS_MALLOC_H

#define _mm_malloc(size, align) _aligned_malloc(size, align)
#define _mm_free(p) _aligned_free(p)

#endif
