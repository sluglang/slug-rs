# slug-arcade

A 1-bit arcade display, keyboard input, sound, and a 60 Hz frame clock, on
macOS and Linux.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-arcade.clutch/modules/arcade.slug).

A program opens the display once, then repeats: read input, update its
state, `present` a frame of bits, and call `frame`, which shows the frame
and waits for the next 60 Hz tick. `frame` returns false when the player
closes the window (or presses Escape), and the program should then `close`.

A frame is `height` rows of `width` bits, each row `width / 8` bytes, with
the least significant bit of a byte leftmost. With `rotate: true` the frame
is shown turned 90 degrees counter-clockwise, as on an upright arcade
monitor: bit `u` of row `v` appears at column `v`, line `width - 1 - u`.

Headless mode. When the environment variable SLUG_ARCADE_HEADLESS names an
input script, no window opens, frames do not wait, and input comes from the
script. Each script line is one of:

    <frame> <key>...   from this frame on, exactly these keys are held
                       (`-` or no keys means none)
    end <frame>        `frame` returns false once this many frames are done
    dump <frame>       write that frame's bits to $SLUG_ARCADE_OUT/frame-<n>.bin
    shot <frame>       write that frame as PNG to $SLUG_ARCADE_OUT/frame-<n>.png

Frames are numbered from 0; the frame that a `frame` call completes is the
number `frameCount` returned before the call. Input lines must be in frame
order, `#` starts a comment, and SLUG_ARCADE_OUT defaults to the current
directory. SLUG_ARCADE_HEADLESS set to `-` means no input, and the run
then ends after 600 frames. When SLUG_ARCADE_RECORD names a file, every
frame's bits are appended to it; when SLUG_ARCADE_HASHES does, each
frame's 64-bit FNV-1a hash is appended, as 8 little-endian bytes.

Sound. `sound` defines a named sound from 8-bit unsigned mono samples (128
is silence); `play` starts it from the beginning, `loop` plays it over and
over, and `stop` stops it. Headless runs make no sound; when
SLUG_ARCADE_SOUNDS names a file, each `play`, `loop`, and `stop` call is
written to it as a line `<frame> <play|loop|stop> <name>`, with the frame
that the next `frame` call completes.

Failures throw `Error` values whose `type` is `native.arcade`.
