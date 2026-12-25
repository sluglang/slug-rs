/* The codecs are in native/codec-rs, a static library that
 * stage-prerequisites.sh builds and the manifest links. This checks the
 * header against nothing but itself, and gives the build a C source. */
#include "slug_zip.h"
