# Third-party notices

## biliup (upstream)

- Source: <https://github.com/biliup/biliup>
- License: MIT (Copyright (c) 2019 ForgQi)
- bilidown is a heavily modified, trimmed derivative of biliup focused on
  Bilibili live stream recording.

MIT License

Copyright (c) 2019 ForgQi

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

## DanmakuFactory (XML -> ASS layout)

- Source: <https://github.com/hihkm/DanmakuFactory>
- License: MIT (Copyright (c) 2022 hkm)
- Used by `crates/bilidown-danmaku-factory`: the Rust XML-to-ASS layout and
  serialization algorithms are derived from DanmakuFactory (reference commit
  `3813e93b13b087e95901d1822baf9c3540e3f3f6`). The production converter is
  native Rust and does not include the former DanmakuFactory C implementation
  or its PCRE2 dependency.
- Full notice texts: `crates/bilidown-danmaku-factory/THIRD-PARTY-NOTICES.txt`
  and `crates/bilidown-danmaku-factory/LICENSE-DanmakuFactory`.

## Upstream credits inherited from biliup

The upstream project credits `ykdl`, `youtube-dl`, `streamlink`, and
`THMonster/danmaku`. Portions of this codebase (Bilibili live parsing,
credentials, danmaku protocol handling, and XML output) descend from that
codebase and remain under the upstream MIT license.
