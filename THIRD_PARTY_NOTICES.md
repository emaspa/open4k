# Third-party notices

## AMD FidelityFX Super Resolution 1.0

`crates/open4k/src/gpu/shaders/easu.wgsl` and `rcas.wgsl` are WGSL ports of
EASU and RCAS from `ffx_fsr1.h` (FSR 1, v1.20210629).

```
Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

## AMD FidelityFX SDK (FSR 3)

`third_party/fidelityfx/` holds HLSL sources from the AMD FidelityFX SDK
(GPUOpen-LibrariesAndSDKs/FidelityFX-SDK, commit 7539ae8): the FSR 3
upscaler, optical flow, frame interpolation and their shared headers.
`crates/open4k/src/gpu/fsr3/spv/` holds SPIR-V compiled from them. Every
vendored file is in the SDK licence's list of MIT-licensed sources and
carries this notice; the SDK's full `LICENSE.md` is included alongside.
Open4K's edits are described in `third_party/fidelityfx/README.md`.

```
Copyright (C) Advanced Micro Devices, Inc. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

## NVIDIA DLSS

Not included. `crates/open4k/src/gpu/ngx/shim.cpp` is Open4K's own code
written against the DLSS SDK headers, and is only compiled when the SDK is
present at build time (see the README).

## elgato4k-linux

`crates/elgato4k` started as a copy of
[13bm/elgato4k-linux](https://github.com/13bm/elgato4k-linux) (GPL-3.0),
including PR #12 by DominikSLK. Open4K is GPL-3.0-or-later as a result.
