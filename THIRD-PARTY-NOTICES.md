# Third-party notices

## biliup (upstream)

- Source: https://github.com/biliup/biliup
- License: MIT (Copyright (c) 2019 ForgQi)
- bilidown is a heavily modified, trimmed derivative of biliup focused on
  Bilibili live stream recording. The original MIT copyright and permission
  notice are retained in the root [LICENSE](LICENSE).

## DanmakuFactory (XML → ASS layout)

- Source: https://github.com/hihkm/DanmakuFactory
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
