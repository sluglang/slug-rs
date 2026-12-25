/* The codecs are in native/codec-rs, a static library that
 * `[native.rust]` builds and links. This checks the
 * header against nothing but itself, and gives the build a C source. */
#include "slug_zip.h"
