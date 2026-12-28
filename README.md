# 拾事ShiShi

**把聊天消息整理成事项，跟进进展，再把需要调查和处置的任务交给AI。**

拾事是一个Windows桌面AI事项助手。它保留消息依据、处理记录和可编辑的记忆，让你在同一个地方查看待办、安排任务、追踪结果。

[下载Windows安装包](https://github.com/IDLE3069/shi_shi/releases/latest) · [更新记录](https://github.com/IDLE3069/shi_shi/releases) · [CLI文档](docs/CLI.md) · [插件开发](docs/PLUGIN_ADAPTATION.md)

Windows x64 · WebView2 · Rust · AGPL-3.0-only

## 能做什么

| 从哪里开始 | 拾事帮你做什么 |
| --- | --- |
| 收集消息 | 通过插件读取消息，增量导入、去重，在“消息”页查询原文。 |
| 整理事项 | 用AI分析消息或手动创建事项，用Markdown编辑描述。可以管理状态、等级、截止时间、标签和定时事项。 |
| 常驻预研 | 在工作时段监听选定范围的事项变化，将预研结论显示在描述下方。编辑正文会保留预研结论。 |
| 调查与处置 | 选择Codex、OpenCode、Antigravity或DSH处理事项，从详情页继续已有会话。 |
| 日常跟进 | 按所选时段手动或定时生成报表，按名称、正文、日期和来源筛选，也可删除单份报表。默认早报每天 08:00 汇总最近 24 小时，可在“定时事项”调整。下班归档按轮次展示，可逐批查看明细。 |
| 积累经验 | 查看、编辑AI记忆；预览提示词、规则和标签建议，再决定是否采用。 |
| 接入工具 | 在左侧“工具”页管理AI可调用的本地命令、启用开关和调用记录；也可配置消息插件，或让agent通过CLI查询和更新事项。 |

## 开始使用

1. **安装。** 从[Releases](https://github.com/IDLE3069/shi_shi/releases/latest)下载`Shishi-Setup-版本号.exe`。需要Windows x64和Microsoft Edge WebView2 Runtime。
2. **配置AI。** 在设置中添加AI连接，为消息过滤、事项更新和回顾选择模型。报表可单独选模型，留空时沿用归档分析模型。HTTPS或内网HTTP API支持Chat Completions和Responses两种协议，模型列表从所填基础地址的`/models`读取。用途模型留空时不会调用模型。
3. **创建第一条事项。** 可以先手动录入；需要接入消息时，在“消息来源”中安装可信插件并配置数据位置。
4. **跟进处理。** 查看消息依据、调整事项状态，或点击“AI一键处置”确认客户端和项目、按需填写本次补充说明再启动处置。已有会话可直接继续，点右侧箭头可重新处置。模型和推理强度按接入、项目分别记忆，本次补充说明只用于当前处置。

系统提示词和AI记忆位于设置中的“系统提示词”区域，在“数据设置”之前。分析失败的消息会在下次正常自动分析时继续参与，仍受分析间隔、消息时间范围和输入错误次数上限约束，当前轮次不会立即重试。

安装包默认不附带消息来源插件。JSON消息来源的开发示例位于[`examples/json-source`](examples/json-source)。

### AI接入

| 接入方式 | 分析消息 | 调查与处置 |
| --- | --- | --- |
| Codex | Codex CLI | Codex桌面端，由用户发送首句 |
| OpenCode | OpenCode CLI（ACP） | 桌面端和支持`api`命令的CLI，启动后直接发送 |
| Antigravity | Antigravity CLI（ACP，独立隔离目录） | Antigravity桌面端，复制首句后粘贴发送 |
| DeepSeek Harness（ACP） | 支持 | 运行首轮后交给客户端继续 |
| 兼容HTTPS / 内网HTTP API | 支持 | 不支持 |

### 常驻预研

在事项页选择工作目录、关注范围和要排除的定时事项。启动前可预览提示词，检查将交给外部客户端的内容、目录和权限。预研结论单独保存在`ai_precheck`，任务状态保持不变。

工作日自动启动选项会即时保存，点击“启动预研”时才创建计划。OpenCode由拾事后台按当前工作时段与工作日历自动触发，并在重启或10分钟未收到新监听时向原会话发送心跳提醒；Codex和Antigravity需在客户端确认；DSH需手动粘贴说明。“停止本次”会结束当前监听并让当天不再自动启动，后续工作日计划保留，需单独停用。详见[常驻预研](docs/CLI.md#常驻预研)。

## 数据与运行

- **数据保存在本机。** 消息、事项和配置默认位于程序目录下的`data`，可以在设置中更改目录。调用AI时，相关内容会发送给所选后端。
- **密钥单独保护。** API密钥使用Windows DPAPI保存，也可从指定环境变量读取；完整AI跟踪默认关闭。
- **插件需要信任。** 插件在独立工作进程中运行，仍具有当前用户的文件和网络权限。只安装可信插件，仅读取已授权的数据。
- **后台负责自动任务。** 可在“关于我们”开启开机自启（登录Windows时静默启动到托盘）；关闭窗口会隐藏到托盘；托盘菜单“退出”释放图形端。CLI后台的运行与退出方式见[CLI文档](docs/CLI.md#后台与图形端)。
- **个人提示词保留。** 未修改的内置提示词随版本更新；你保存、采用或回退到的版本继续保留。归档会把适合长期保留的临时记忆并入归档记忆，提交成功后清空本批临时记忆；期间被修改或发生冲突的内容保留。

### 更新与旧版数据

开启自动更新后，拾事每天凌晨04:00安装已下载的新版本并重启，需要电脑和拾事保持运行；错过该时间不会补执行。手动覆盖安装时，可选择先优雅退出、超时后再强制结束当前安装目录的拾事及后台。

1.3系列使用`shishi.db`保存数据。覆盖安装保留兼容的数据和个人设置。如从1.3.2及更早版本升级，首次运行会升级数据库，旧版无法打开升级后的数据库，建议升级前备份数据目录。

## CLI与agent

`shishi.exe`同时是图形程序和命令行入口。以下示例在安装目录中运行：

```powershell
.\shishi.exe --help | Out-String
.\shishi.exe tasks list | Out-String
.\shishi.exe backend status | Out-String
```

用[`wait`](docs/CLI.md#等待事项变化)等待事项变化，通过命名游标分批续读。用`tasks section`更新描述中的指定区块，保留其他正文。

让agent读取安装目录中的`skills/shishi-cli/SKILL.md`，即可了解命令发现、查询、修改和异步任务的用法。仓库内对应[技能说明](docs/skills/shishi-cli/SKILL.md)；完整命令见[CLI文档](docs/CLI.md)。

<details>
<summary><strong>从源码构建</strong></summary>

需要Rust、Python和Node.js；Windows打包还需要NSIS，以及`windres`或Windows SDK的`rc.exe`。

```powershell
python scripts/test.py
node --test tests/ui_backlog.cjs
python scripts/package.py
```

Markdown组件已随源码提供。需要重建时，在`vendor/markdown`运行`npm ci --ignore-scripts`和`npm run build`。安装Playwright和Edge后，可在仓库根目录运行`node --test tests/markdown.cjs`验证编辑器和预研界面。

安装包输出到`build/Shishi-Setup-版本号.exe`。测试默认使用合成数据和模拟后端，不调用真实模型。开发约定见[开发规范](docs/DEVELOPMENT.md)。

</details>

## 许可证

原创代码采用[GNU AGPL v3.0](LICENSE)（`AGPL-3.0-only`），第三方组件保留各自许可证，见[第三方声明](THIRD_PARTY_NOTICES.md)。Release附带对应源码和`SHA256SUMS.txt`，可用于核对下载文件的完整性。

Copyright © 2026 ShiShi contributors. 软件按现状提供，不附带担保。
