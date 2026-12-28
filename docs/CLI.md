# 拾事 CLI

CLI 与图形界面是同一个 `shishi.exe`：带命令（如 `shishi.exe tasks list`）或 `--help`、`--version` 时作为 CLI 运行，不带命令时打开图形界面。CLI 通过本机接口把请求交给正在运行的拾事，复用页面的业务函数、校验、锁和保存流程。CLI 不直接打开或修改业务数据库。

需要让 agent 操作拾事时，在「使用说明」复制 ShiShi CLI Skill，或让它读取安装目录的 `skills/shishi-cli/SKILL.md`。技能包含命令发现、查询、带版本的修改、异步任务查询及失败核对方式；读取技能本身不会执行操作。

命令默认返回 UTF-8 JSON：成功时 `ok` 为 `true`、结果位于 `data`；失败时 `ok` 为 `false`、原因位于 `error`，进程退出码为 1。命令说明和版本号输出普通文本。

`shishi.exe` 是图形程序，PowerShell 和 cmd 直接运行它时不等它结束。脚本和 agent 应捕获输出，例如 `$r = & .\shishi.exe backend status` 或 `& .\shishi.exe methods | Out-String`，这样会等待结束并设置 `$LASTEXITCODE`；cmd 中用 `start /wait /b shishi.exe <命令>`。管道和重定向照常可用。安装器不自动修改 PATH，可使用完整路径，或自行把安装目录加入 PATH。

```powershell
& "$env:LOCALAPPDATA\Shishi\shishi.exe" --help
& "$env:LOCALAPPDATA\Shishi\shishi.exe" backend status
```

以下示例假定当前目录为安装目录。

## 后台与图形端

```powershell
.\shishi.exe backend start
.\shishi.exe backend status
.\shishi.exe backend stop
.\shishi.exe backend stop --force
.\shishi.exe ui open
.\shishi.exe ui close
```

普通查询和修改在后台未启动时自动启动，并保留 CLI 常驻标识，直到执行 `backend stop`。重复启动不增加计数；关闭终端不会释放这个标识。`backend status` 是只读探测，不会启动后台。

图形端启动会取得图形端标识。窗口叉号仍隐藏到托盘；托盘“退出”或 `ui close` 才释放图形端标识。两端都释放后，后台停止接受新操作，中断本进程拥有的任务，并等待已接受请求和数据库事务收尾。关闭本地后台不会替用户停止已经交接给外部桌面的任务。

另一端仍开启时，默认只退出当前端。图形端确认框默认选择“不强制”；交互式终端使用 `[y/N]`。重定向或其他非交互调用直接采用“不强制”，不会等待输入。`--force` 明确释放两端标识并关闭整个后台；未保存的界面草稿和未完成工作可能中断，已保存数据保留。

两个标识只存在于当前后台内存，异常退出后不恢复旧标识。重启由本次启动入口重新取得标识；正常更新或数据目录迁移会传递当前两端状态。后台按数据目录保持单实例，使用随机凭据保护仅监听回环地址的本机接口。

后台复用桌面宿主，主窗口可以不显示，仍需要 WebView2 Runtime。托盘可以随时打开图形端。

## 查询事项与记忆

```powershell
.\shishi.exe tasks list
.\shishi.exe tasks list --params '{"focus":"被阻塞","limit":20,"offset":0}'
.\shishi.exe tasks list --params '{"status":"待处理","archived":false,"limit":20,"offset":0}'
.\shishi.exe tasks get '<事项ID>'
.\shishi.exe memory read
.\shishi.exe call ai_accuracy --params '{"days":30}'
.\shishi.exe methods
```

`ai_accuracy` 统计最近`days`天（默认30，最多365）AI新建、更新和合并事项的次数，以及其中被你在AI再次改动之前手动修改或合并的次数，按字段列出改了什么。改状态和归档属于正常推进，不算纠正。调整提示词前后各看一次，可以看出改动让哪类判断变好或变差。

`tasks list` 支持 `query`、`status`、`focus`、`archived`、`limit` 和 `offset`，默认每页 20 条、最多 100 条，返回当前页和总数。结果按有效事项等级从高到低、同等级按更新时间倒序排列；其中延后事项按恢复时间从近到远排列，保留非延后事项的位置。使用 `tasks get` 读取完整事项，再修改需要的字段。

`focus` 与界面关注区一致，可选待处理、处理中、被阻塞或延后处理。四类互斥，排除已结束、归档和合并事项：有效延后优先，其次是阻塞或待回复，最后按底层状态分类。`status` 仍筛选底层状态；同时指定时取交集。列表结果中的 `focus` 表示当前归属，无归属时为 `null`。

`methods` 从同一个业务分发入口列出操作名，并提供常用参数示例。`call` 覆盖页面的业务操作，包括事项编辑与状态、合并、定时事项、标签、来源、插件、提示词、记忆、报表、归档、AI 接入、处置和工具管理。文件选择器 `pick` 属于界面交互；CLI 向对应业务方法直接传文件路径。`storage_change` 可由 CLI 发起，但沿用现有原生迁移进度窗口。

## 等待事项变化

`wait`通过本机后台等待事项写入。默认从调用时的最新位置开始。每个消费者使用独立的`--cursor`名称，重启后沿用原名和筛选条件。

```powershell
$ss = "$env:LOCALAPPDATA\Shishi\shishi.exe"
$r = & $ss wait --cursor review --include-existing --events created,evidence_added,description_changed,reopened --focus '待处理,处理中' --ignore-client review --work-hours-only --timeout 110 | Out-String
& $ss call edit --client-id review --input edit.json | Out-String
```

- `--include-existing`在首次使用游标时先交付当前未结束的事项，标记为`task.existing`。首次调用就保存增量起点。补读期间新增的事项在存量之后交付。默认每批50项，`--limit`可设为1至100。`has_more`表示本轮存量或已确定的变更范围还有下一页，为真时立即用同一名称再调用。夜间积压同样分批续读。
- `--events`接受逗号分隔的`created,updated,evidence_added,description_changed,focus_changed,reopened,status_changed,merged,archived`，可带`task.`前缀。`--focus`按事项当前关注区筛选。`--only-actor`、`--ignore-actor`可选`gui,cli,scan,ai_job,schedule,system`中的单个角色，可重复传入。`--ignore-client`和`--ignore-schedule`也可重复，后者同时排除存量补读与增量事件中对应定时规则生成的事项。写入时显式指定的`--client-id`优先于环境变量`SHISHI_CLIENT_ID`。后台先逐条排除来源，再合并同一事项，保留他人对同一事项的修改。
- `--debounce`指定连续修改静默多少秒后交付，默认4秒，0表示立即返回。`--max-debounce`默认15秒。结果含事件类型、变更字段、来源、首末序号和最新事项快照。`--no-task-snapshot`只取元数据。
- `--work-hours-only`按上海时间、工作日历和上下班设置等待。班外超时返回`outside_work_hours: true`和`next_work_at`，日历尚无已知工作日时为`null`。进入工作时段后从原位置补读。`--stop-outside-work-hours`同样启用工作时段检查，但处于或进入班外时立即返回`outside_work_hours: true`，无需等到`--timeout`，适合每日随下班退出重置的监听进程。后台实际关闭时返回`backend_stopping: true`，这两种返回均保留原游标。
- `--timeout`以秒为单位，默认30，0表示持续等待。外层命令有120秒时限时建议用110秒。防抖未结束就超时的修改留待下次读取。调用方可在本地处理超时和空结果，只在有事项时启动模型。`events_wait_busy`表示已有32个请求在等待。
- 游标位于当前数据目录的`cli-cursors/<名称>.json`，名称限1至64个英数字、下划线或连字符。同名游标一次供一个读取进程使用。`--after`可显式指定起点。游标在结果写到标准输出后原子更新，读取进程在二者之间退出时，最后一批可能再次交付。事件至少保留最近30天和最近20,000条。`cursor_trimmed: true`表示更早的记录已经清理，可用一个新游标加`--include-existing`重新核对现有事项。
- 直接使用`call events_query`立即查询，`call events_wait`等待变化。接口用`after`、`limit`、`timeout_sec`、`debounce_ms`和`max_debounce_ms`。每次将上次返回的`cursor`作为`after`，有`through`或`backfill`时一并原样传回。命名游标自动保存这两项。每个`cursor`表示已经交付的位置，消费者可按`task_id`和`last_seq`记录自己的处理结果。

## 常驻预研

事项页右上角可选择Agent和工作目录，也可以直接复制完整提示词，交给能执行本机命令的客户端。在发给外部Agent之前，请核对工作范围、补充要求和本机路径。预研只应读取已授权的资料，使用客户端自身的权限和额度。工具权限仍由客户端控制。

- OpenCode会创建会话并发送启动指令。可选的每日启动由拾事后台按当前工作时段与工作日历自动触发，进入工作时段时新建当天会话并发送启动指令，不切换窗口；修改上班时间后自动生效。
- Codex会预填第一句，在客户端确认发送；每日任务也需在客户端确认。停用后拾事拒绝旧计划，请在Codex中移除对应日程。
- Antigravity会唤起客户端并复制首句，在客户端新建对话粘贴发送；每日任务需在客户端确认。停用后拾事拒绝旧计划，请在Antigravity中移除对应日程。
- DSH会打开客户端并复制完整说明，请在所选项目粘贴发送。其他Agent可直接使用“复制提示词”，无需事先配置接入。
- 同一拾事实例只接收一个预研会话。停止本次会立即通知当前监听暂停并使本次编号失效，当天不再自动启动。仍可手动启动，后续工作日的计划不变。原有的独立脚本不受拾事管理，切换前请先停用旧监听，避免重复。

`precheck begin`为复制模式登记本次会话并返回编号。`precheck brief <启动编号>`返回本轮最新说明。`precheck daily <计划编号>`仅供已登记的客户端日程调用。三者成功时直接输出文本。手动启动的会话也按工作时段监听。

主会话按下发的说明调用`wait --precheck <预研编号> --thread-id <会话编号>`。没有客户端会话编号的复制模式只带`--precheck`。两个编号不参与游标计算，每组筛选条件独立续读。普通`wait`不会更新预研心跳。监听用`--ignore-client shishi-precheck`排除自身。

等待期间视为在线。返回事项后，若10分钟内未再次监听，拾事会在工作时段向原OpenCode会话发送提醒，每10分钟最多一次。仍在调查或已有监听时忽略提醒。空闲时读取最新说明，沿用原游标和本次编号。不会新建会话、抢占前台或重复创建日程。

停止本次或退出拾事时，正在等待的命令会在`instruction`中返回暂停指令。`precheck_stopped`、`outside_work_hours`或`backend_stopping`为真时结束本轮，不自行重启。当天工作时段内重启拾事，会通知已有有效心跳的OpenCode会话继续。Codex和复制模式不自动发消息。

用`tasks get <事项ID>`读取最新的`description`、`ai_precheck`和`updated`。只在预研结论有实质变化时提交新的Markdown全文，标题由拾事显示。以下示例中的123替换为最新版本号。

```powershell
.\shishi.exe precheck write '<预研编号>' '<事项ID>' --updated 123 --client-id shishi-precheck --input note.md
```

该命令仅更新独立字段`ai_precheck`，产生`task.updated`，不触发`task.description_changed`。内容相同不写入，事项版本冲突或预研已停止时拒绝写入。

## 修改数据

通用形式为 `shishi.exe call <页面业务方法>`。复杂内容建议使用 JSON 文件或标准输入，避免中文、引号和多行正文在 shell 中被重新解释。

创建事项的 `task.json` 示例：

```json
{"task":{"title":"示例事项","description":"需要跟进的内容","status":"待处理"}}
```

```powershell
.\shishi.exe call edit --input task.json
.\shishi.exe call action --params '{"id":"<事项ID>","action":"done"}'
.\shishi.exe call memory_save --input memory.json
Get-Content -Raw -Encoding utf8 task.json | .\shishi.exe call edit --input -
```

Windows PowerShell 5.1 的管道编码需先设置 `$OutputEncoding = [Text.UTF8Encoding]::new($false)`；直接使用 `--input task.json` 不受管道编码影响。

生成报表使用`call report`，例如传入`{"label":"项目月报","period":"previous:month"}`。最近周期可用`"2:week"`，指定日期可传`from`和`to`，均为上海日期，含结束当天。定时事项的`report_period`使用相同周期，月频率使用`frequency:"monthly"`及`month_day`。

删除单份报表使用`call report_delete`，传入`{"id":"报表编号"}`。关联事项和定时规则会保留。

归档列表按下班归档的执行编号显示。同一轮的`report_detail`默认读取最后提交的一批，可传`batch`选择其他批次，从0开始计数。直接传原始报表编号仍可读取指定批次。

事项编辑可在`task`旁传`changes`。例如`{"task":{"id":"事项ID","updated":123},"changes":[{"field":"evidence.direct","op":"add","value":["消息ID"]}]}`。编号列表和标签支持`set/add/remove`。正文`description`支持覆盖与末尾追加，删除时用`at`指定从零起算的字符位置，`value`为待删除的原文；也支持按标记区块原位更新`{"field":"description","op":"section","key":"区块名","value":"区块正文"}`，以`<!-- 区块名:start -->`与`<!-- 区块名:end -->`为界，保留区块外人工正文，空文本表示删除该区块。CLI快捷命令：

```powershell
.\shishi.exe tasks section '<事项ID>' --key review --updated 123 --client-id review --input note.md
```

`tasks section`直接读取纯文本（`--text`、`--input <文件>`或`--input -`），无需构造或转义JSON；`key`限1至64个英数字及`._:-`且不能含`--`。起止标记各占一行。行内示例和Markdown代码围栏中的标记按普通文本处理。标记重叠、缺失或代码围栏未闭合时，先修正文再更新区块。

修改已有事项必须传入原 `id` 和刚读到的整数 `updated`，并包含需要修改的字段；其余字段沿用原值。事项已变化时提交失败，应重新读取并合并意图。记忆保存使用 `memory_read` 返回的 `revision` 作为整数 `expected`。两类记忆均使用 `expected`、`text`，`kind` 分别为 `temporary` 或 `archived`；临时记忆最多 2000、归档记忆最多 4000 个 Unicode 字符，空字符串表示清空。读取与保存都使用完整文本。版本冲突或保存失败不会覆盖当前记忆。

读取当前配置请使用 `call state`（读取其中的 `config` 字段），局部修改设置请使用 `call settings_patch`；`call config` 仅用于全量覆盖保存完整配置，传入空对象或缺少关键字段的对象会被拒绝。

参数、结果和权限与页面业务一致。AI 或外部工具操作仍可能访问网络或执行较长时间；普通本地编辑不需要模型。

## 长操作

复用现有异步任务接口，提交一次后按编号查询：

```powershell
.\shishi.exe call ai_job_start --params '{"method":"analyze","params":{}}'
.\shishi.exe job '<返回的 job_id>'
```

返回 `done: false` 时继续查询同一编号；终态中 `ok` 和 `data` 或 `error` 表示真实结果。查询不会重新提交操作。异步编号属于当前后台进程，重启后应核对业务状态和日志，不自动重复执行。

CLI 传输失败时不重发业务请求，因为后台可能已经提交。错误会包含请求编号，便于排查。客户端超时、被关闭或断开不等于操作已经撤销。

## 隔离目录

`--root <路径>` 指定安装或隔离目录，后台读取该目录的 `data-location.json`；没有目录设置时使用其 `data` 子目录。服务未运行、服务信息残留和协议不兼容会明确返回状态或错误，不读取另一份数据库冒充结果。

离线验收使用全新的合成目录及 `--no-background-jobs --root <路径>`，禁用扫描、调度和模型后台任务，不使用实际安装数据。
