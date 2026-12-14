# S2C D2GS frame length sources

The fixed table `crates/d2-gs/src/d2gs_s2c_lengths.rs` gives the total width (opcode included) of the 1.14d
server-to-client frames. It was generated once from these two pinned sources; their SHA-256 hashes are in the
module header:

- [MephisTools/diablo2-protocol data/1.14/d2gs.json](https://github.com/MephisTools/diablo2-protocol/blob/173e55723b90a37aa8baabe913cd8e4dfb3fb9b4/data/1.14/d2gs.json) (toClient).
- [jaenster/libd2 SC_SIZE](https://github.com/jaenster/libd2/blob/1a70dce808bd83975f574dc5b70e0c00f2b3c7df/packages/net/src/sc.zig#L18-L34).

Where the two disagree, the 14 rows of [s2c_1_14d_overrides.json](s2c_1_14d_overrides.json) record both totals
and take the libd2 one. The module header carries the digest of that manifest's canonical JSON.

## Upstream license notices

### MephisTools/diablo2-protocol

    The MIT License (MIT)

    Copyright (c) 2019 Louis Beaumont

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

### jaenster/libd2

    MIT License

    Copyright (c) 2026 jaenster

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

    ---

    NOTE: The clean-room source code in this repository is MIT-licensed. Small
    binary blobs and fixtures under packages/*/src/blobs and packages/*/src/maps are
    DERIVED FROM Blizzard game data and are NOT covered by this license; they are
    included only to build and self-verify the reimplementation. This project is not
    affiliated with or endorsed by Blizzard Entertainment. Diablo II is © Blizzard
    Entertainment.
