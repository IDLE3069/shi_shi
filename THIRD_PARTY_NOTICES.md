# 第三方组件与资源

拾事原创代码采用GNU AGPL v3.0（`AGPL-3.0-only`）；下列第三方组件仍适用各自原有许可证。

- `vendor/wry`：Wry本地补丁版本，保留其MIT、Apache-2.0许可证和上游文档。安装包随附`LICENSE-WRY-MIT`和`LICENSE-WRY-APACHE`。
- Cargo依赖：精确版本以`Cargo.lock`为准，各自适用原许可证。发布前应生成完整依赖许可清单并检查安全公告。
- `rusqlite`、`libsqlite3-sys`（MIT）：静态包含SQLite，SQLite源码以公有领域声明提供。
- `reqwest`、`native-tls`（MIT OR Apache-2.0）与`hyper`、`tokio`（MIT）：HTTP连接与异步I/O；Windows使用SChannel。`sha2`（MIT OR Apache-2.0）提供SHA-256。
- `yaml_serde`（Apache-2.0 OR MIT）、`libyaml-rs`（MIT）：读取DSH供应商配置。
- `tao`、`rfd`、`windows-sys`、`miniz_oxide`、`crc32fast`、`serde`、`serde_json`、`chrono`、`uuid`、`base64`、`thiserror`：MIT或Apache-2.0。
- WebView2 Runtime与WebView2Loader.dll：Microsoft WebView2组件；运行时由用户安装，loader随安装器分发，再分发遵守组件自身许可。
- [yetone/magpie](https://github.com/yetone/magpie)（MIT）：Codex驱动用Codex登录凭据调用ChatGPT Codex后端的做法参考该项目。该后端不是公开API，使用前请自行确认符合OpenAI服务条款。
- [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons)（MIT，Copyright (c) 2020 Microsoft Corporation）：`assets/ui/scripts/icons.js`内联的界面图标路径。
- NSIS、Rust工具链、Node.js：构建或测试工具，不随应用分发。
- `assets/shishi.*`：项目标识资源。公开发布前仍需维护者确认原始素材和使用权。

不要从私人适配器复制第三方数据库、解码库、账号文件或未确认授权的资源进入此仓库。

## Markdown编辑与显示

`assets/ui/vendor/prosemirror.js`使用下列组件，版本与构建入口见`vendor/markdown`。

### MIT

- ProseMirror（commands、history、inputrules、keymap、markdown、model、schema-list、state、transform、view） — Copyright (C) 2015-2017 by Marijn Haverbeke <marijn@haverbeke.berlin> and others
- orderedmap、rope-sequence、w3c-keyname — Copyright (C) 2016 by Marijn Haverbeke <marijn@haverbeke.berlin> and others
- markdown-it — Copyright (c) 2014 Vitaly Puzrin, Alex Kocharin.
- linkify-it — Copyright (c) 2015 Vitaly Puzrin.
- mdurl — Copyright (c) 2015 Vitaly Puzrin, Alex Kocharin. Copyright Joyent, Inc. and other Node contributors. All rights reserved.
- punycode.js、uc.micro — Copyright Mathias Bynens <https://mathiasbynens.be/>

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

### entities (BSD-2-Clause)

Copyright (c) Felix Böhm
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

THIS IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS,
EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
